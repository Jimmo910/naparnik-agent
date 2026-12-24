//! Where the sign-ins lie: a directory in the user's settings with one file per server address, each
//! readable only by its owner. The file is named by a hash of the address and has the address in it.

use std::fmt;
use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use naparnik_core::private_file;
use rmcp::transport::auth::{
    AuthError, CredentialRefreshGuard, CredentialStore, StoredCredentials,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::Address;
use crate::secrets::Secrets;
use crate::text;

/// How long to wait for another process that refreshes the same token: longer than one request.
const LOCK_LIMIT: Duration = Duration::from_secs(40);
const LOCK_STEP: Duration = Duration::from_millis(50);

/// A sign-in as stored. `Debug` shows nothing of it.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Record {
    /// The canonical address the tokens were issued for.
    server: String,
    /// The secret that came with a client id the server registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) client_secret: Option<String>,
    pub(super) credentials: StoredCredentials,
}

impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Record(***)")
    }
}

impl Record {
    /// The texts that must not be shown.
    fn secrets(&self) -> Vec<String> {
        let tokens = serde_json::to_value(&self.credentials.token_response).unwrap_or_default();
        let token = |name: &str| tokens[name].as_str().map(str::to_owned);
        [
            token("access_token"),
            token("refresh_token"),
            self.client_secret.clone(),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// The directory of the sign-ins.
#[derive(Debug, Clone)]
pub(crate) struct Records(PathBuf);

impl Records {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self(dir)
    }

    fn file(&self, address: &Address, extension: &str) -> PathBuf {
        let digest = Sha256::digest(address.as_str().as_bytes());
        let name: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        self.0.join(name).with_extension(extension)
    }

    /// The sign-in for `address`, if there is one.
    pub(super) fn load(&self, address: &Address) -> Result<Option<Record>, String> {
        let path = self.file(address, "json");
        let content = match std::fs::read(&path) {
            Ok(content) => content,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(broken(&path, &e.to_string())),
        };
        // The error of the parser may quote the file.
        let record: Record =
            serde_json::from_slice(&content).map_err(|_| broken(&path, text::RECORD_UNREADABLE))?;
        if record.server != address.as_str() {
            return Err(broken(&path, text::RECORD_UNREADABLE));
        }
        Ok(Some(record))
    }

    /// Replaces the file in one step: a program killed meanwhile leaves the old sign-in.
    fn save(&self, address: &Address, record: &Record) -> std::io::Result<()> {
        let content = serde_json::to_vec(record)?;
        let new = self.file(address, &format!("{}.tmp", std::process::id()));
        private_file::write(&new, &content)?;
        std::fs::rename(&new, self.file(address, "json"))
    }

    /// Removes the sign-in for `address`; `false`: there was none.
    pub(crate) async fn remove(&self, address: &Address) -> Result<bool, String> {
        let path = self.file(address, "json");
        if !path.exists() {
            return Ok(false);
        }
        // Not under the hands of a refresh, which would write it again.
        let _lock = self.lock(address).await?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(broken(&path, &e.to_string())),
        }
    }

    /// Held by one process at a time; released when the file is dropped.
    async fn lock(&self, address: &Address) -> Result<File, String> {
        let path = self.file(address, "lock");
        let failed = |e: std::io::Error| broken(&path, &e.to_string());
        std::fs::create_dir_all(&self.0).map_err(failed)?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(failed)?;
        let taken = async {
            loop {
                match file.try_lock() {
                    Ok(()) => return Ok(()),
                    Err(TryLockError::WouldBlock) => tokio::time::sleep(LOCK_STEP).await,
                    Err(TryLockError::Error(e)) => return Err(failed(e)),
                }
            }
        };
        match tokio::time::timeout(LOCK_LIMIT, taken).await {
            Ok(taken) => taken?,
            Err(_) => return Err(broken(&path, text::RECORD_BUSY)),
        }
        Ok(file)
    }
}

fn broken(path: &Path, why: &str) -> String {
    format!("{} {}: {why}", text::RECORD, path.display())
}

/// The sign-in of one server, for `rmcp`.
pub(super) struct RecordStore {
    records: Records,
    address: Address,
    client_secret: Option<String>,
    /// Learns every token that is read or written, so that no error text shows it.
    secrets: Secrets,
}

impl RecordStore {
    pub(super) fn new(
        records: Records,
        address: Address,
        client_secret: Option<String>,
        secrets: Secrets,
    ) -> Self {
        Self {
            records,
            address,
            client_secret,
            secrets,
        }
    }
}

#[async_trait]
impl CredentialStore for RecordStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let record = self.records.load(&self.address);
        let record = record.map_err(AuthError::CredentialStoreError)?;
        if let Some(record) = &record {
            self.secrets.remember(record.secrets());
        }
        Ok(record.map(|record| record.credentials))
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        // `rmcp` drops the tokens so when the server names another authorization server.
        if credentials.token_response.is_none() {
            return Ok(());
        }
        let record = Record {
            server: self.address.as_str().to_owned(),
            client_secret: self.client_secret.clone(),
            credentials,
        };
        self.secrets.remember(record.secrets());
        self.records
            .save(&self.address, &record)
            .map_err(|e| AuthError::CredentialStoreError(e.to_string()))
    }

    /// Does nothing: `rmcp` clears the store when the metadata of the server are gone or changed, which
    /// may be a failure of the server. The sign-in is not used then, but only the user removes it.
    async fn clear(&self) -> Result<(), AuthError> {
        Ok(())
    }

    async fn acquire_refresh_guard(&self) -> Result<Option<CredentialRefreshGuard>, AuthError> {
        let lock = self.records.lock(&self.address).await;
        let lock = lock.map_err(AuthError::CredentialStoreError)?;
        Ok(Some(CredentialRefreshGuard::new(lock)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials(token: &str) -> StoredCredentials {
        let tokens = serde_json::json!({
            "access_token": token, "token_type": "bearer", "refresh_token": "fake-refresh"
        });
        let tokens = serde_json::from_value(tokens).unwrap();
        StoredCredentials::new("client".to_owned(), Some(tokens), Vec::new(), Some(1))
    }

    fn store(records: &Records, address: &str) -> RecordStore {
        RecordStore::new(
            records.clone(),
            Address::of(address).unwrap(),
            Some("fake-client-secret".to_owned()),
            Secrets::default(),
        )
    }

    #[tokio::test]
    async fn a_record_belongs_to_an_address_and_only_the_user_removes_it() {
        let tmp = tempfile::tempdir().unwrap();
        let records = Records::new(tmp.path().join("mcp-auth"));
        let (one, two) = ("https://example.com/mcp", "https://example.org/mcp");
        let first = store(&records, one);
        assert!(first.load().await.unwrap().is_none());
        first.save(credentials("fake-access-1")).await.unwrap();
        assert!(store(&records, two).load().await.unwrap().is_none());

        first.clear().await.unwrap();
        let emptied = StoredCredentials::new("client".to_owned(), None, Vec::new(), None);
        first.save(emptied).await.unwrap();
        let kept = first.load().await.unwrap().unwrap();
        assert!(kept.token_response.is_some());
        assert_eq!(
            first.secrets.redact("got fake-access-1 and fake-refresh"),
            "got *** and ***"
        );

        // A file moved under the name of another address is not taken for its sign-in.
        let (own, other) = (Address::of(one).unwrap(), Address::of(two).unwrap());
        let copied = records.file(&other, "json");
        std::fs::copy(records.file(&own, "json"), copied).unwrap();
        let error = records.load(&other).unwrap_err();
        assert!(!error.contains("fake-"), "{error}");

        assert_eq!(records.remove(&own).await, Ok(true));
        assert_eq!(records.remove(&own).await, Ok(false));
    }

    #[test]
    fn a_record_shows_nothing_of_itself() {
        let record = Record {
            server: "https://example.com/mcp".to_owned(),
            client_secret: Some("fake-client-secret".to_owned()),
            credentials: credentials("fake-access"),
        };
        assert_eq!(format!("{record:?}"), "Record(***)");
        assert!(!format!("{:?}", record.credentials).contains("fake-"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_the_owner_reads_the_files() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let records = Records::new(tmp.path().to_owned());
        let store = store(&records, "https://example.com/mcp");
        store.save(credentials("fake-access-1")).await.unwrap();
        store.save(credentials("fake-access-2")).await.unwrap();
        let files: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().collect();
        assert_eq!(files.len(), 1);
        for file in files {
            let mode = file.unwrap().metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    /// Two processes do not use one refresh token at the same time.
    #[tokio::test]
    async fn a_refresh_waits_for_the_one_before_it() {
        let tmp = tempfile::tempdir().unwrap();
        let records = Records::new(tmp.path().to_owned());
        let store = store(&records, "https://example.com/mcp");
        let first = store.acquire_refresh_guard().await.unwrap();
        let mut second = std::pin::pin!(store.acquire_refresh_guard());
        let early = tokio::time::timeout(Duration::from_millis(200), &mut second).await;
        assert!(early.is_err());
        drop(first);
        assert!(second.await.unwrap().is_some());
    }
}
