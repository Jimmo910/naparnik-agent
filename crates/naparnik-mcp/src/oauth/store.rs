//! Where the sign-ins lie: a directory in the user's settings with one file per server address, each
//! readable only by its owner. The file is named by a hash of the address and has the address in it.
//! Every program that writes a sign-in holds the lock of its address from the reading of the one before
//! to the end of the writing.

use std::fmt;
use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use naparnik_core::private_file;
use naparnik_core::session::create_private_dir;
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
/// The end of the name of a file that is being written.
const UNFINISHED: &str = ".tmp";

/// The client the authorization server registered for this program: one per server, used by every
/// sign-in after the first.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Registration {
    /// The secret that came with the client id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) client_secret: Option<String>,
    /// The address on this computer it was registered with. The next sign-in listens there again: not
    /// every server lets the port differ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) redirect: Option<String>,
    /// The server does not know this client any more, or the last sign-in with it did not come to an
    /// end (a server may say so only in the browser): the next sign-in registers a new one.
    #[serde(default)]
    pub(super) outdated: bool,
}

/// A sign-in as stored. `Debug` shows nothing of it.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Record {
    /// The canonical address the tokens were issued for.
    server: String,
    #[serde(default)]
    pub(super) registration: Registration,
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
            self.registration.client_secret.clone(),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

fn hash(content: &[u8]) -> String {
    let digest = Sha256::digest(content);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The directory of the sign-ins.
#[derive(Debug, Clone)]
pub(crate) struct Records(PathBuf);

impl Records {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self(dir)
    }

    fn file(&self, address: &Address, extension: &str) -> PathBuf {
        let name = hash(address.as_str().as_bytes());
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

    /// Tells the stored sign-in from another one for `address`; `None`: there is none.
    pub(crate) fn mark(&self, address: &Address) -> Option<String> {
        let record = self.load(address).ok()??;
        let credentials = serde_json::to_vec(&record.credentials).ok()?;
        Some(hash(&credentials))
    }

    /// There is no sign-in for `address`. One that cannot be read is there.
    pub(crate) fn has_none(&self, address: &Address) -> bool {
        matches!(self.file(address, "json").try_exists(), Ok(false))
    }

    /// Replaces the file in one step: a program killed meanwhile leaves the old sign-in. Only under
    /// [`Self::lock`].
    fn save(&self, address: &Address, record: &Record) -> Result<(), String> {
        let path = self.file(address, "json");
        let new = self.file(address, &format!("{}{UNFINISHED}", std::process::id()));
        let write = || {
            private_file::write(&new, &serde_json::to_vec(record)?)?;
            std::fs::rename(&new, &path)
        };
        write().map_err(|e| broken(&path, &e.to_string()))
    }

    /// Removes the sign-in for `address`; `false`: there was none.
    pub(crate) async fn remove(&self, address: &Address) -> Result<bool, String> {
        if !self.0.exists() {
            return Ok(false);
        }
        // Not under the hands of a refresh or a sign-in, which would write it again.
        let _lock = self.lock(address).await?;
        self.forget(address)
    }

    /// Removes the file, and what a program left that was killed while it wrote. Only under
    /// [`Self::lock`].
    fn forget(&self, address: &Address) -> Result<bool, String> {
        let path = self.file(address, "json");
        let files = std::fs::read_dir(&self.0).map_err(|e| broken(&self.0, &e.to_string()))?;
        for file in files.flatten().map(|file| file.path()) {
            let unfinished = file.to_string_lossy().ends_with(UNFINISHED);
            if unfinished && file.with_extension("").with_extension("json") == path {
                std::fs::remove_file(&file).map_err(|e| broken(&file, &e.to_string()))?;
            }
        }
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(broken(&path, &e.to_string())),
        }
    }

    /// Whether the next sign-in at `address` registers a new client ([`Registration::outdated`]). The
    /// tokens stay in use.
    pub(super) async fn outdate(&self, address: &Address, outdated: bool) -> Result<(), String> {
        let _lock = self.lock(address).await?;
        self.outdate_locked(address, outdated)
    }

    fn outdate_locked(&self, address: &Address, outdated: bool) -> Result<(), String> {
        let Some(mut record) = self.load(address)? else {
            return Ok(());
        };
        record.registration.outdated = outdated;
        self.save(address, &record)
    }

    fn open_lock(&self, path: &Path) -> std::io::Result<File> {
        create_private_dir(&self.0)?;
        let mut options = File::options();
        options.create(true).truncate(false).write(true).open(path)
    }

    /// Whether somebody holds [`Self::lock`] now. Not when that cannot be found out: the sign-in can be read
    /// all the same.
    pub(super) fn is_locked(&self, address: &Address) -> bool {
        // Without the file nobody has ever held it.
        let Ok(file) = File::open(self.file(address, "lock")) else {
            return false;
        };
        // Shared, so that those who only look do not take each other for a holder.
        matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
    }

    /// Waits until nobody holds [`Self::lock`], at most as long as for the lock itself.
    pub(super) async fn unlocked(&self, address: &Address) {
        let free = async {
            while self.is_locked(address) {
                tokio::time::sleep(LOCK_STEP).await;
            }
        };
        let _ = tokio::time::timeout(LOCK_LIMIT, free).await;
    }

    /// Held by one process at a time; released when the file is dropped.
    async fn lock(&self, address: &Address) -> Result<File, String> {
        let path = self.file(address, "lock");
        let failed = |e: std::io::Error| broken(&path, &e.to_string());
        let file = self.open_lock(&path).map_err(failed)?;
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

/// Where a sign-in that is under way goes, for `rmcp`: it replaces the one before when it has come to
/// its end, and is written then, not earlier.
pub(super) struct SignInStore {
    pub(super) records: Records,
    pub(super) address: Address,
    pub(super) registration: Registration,
    /// Learns every token that is written, so that no error text shows it.
    pub(super) secrets: Secrets,
}

#[async_trait]
impl CredentialStore for SignInStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        Ok(None)
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let record = Record {
            server: self.address.as_str().to_owned(),
            registration: self.registration.clone(),
            credentials,
        };
        self.secrets.remember(record.secrets());
        let lock = self.records.lock(&self.address).await;
        let _lock = lock.map_err(AuthError::CredentialStoreError)?;
        let saved = self.records.save(&self.address, &record);
        saved.map_err(AuthError::CredentialStoreError)
    }

    async fn clear(&self) -> Result<(), AuthError> {
        Ok(())
    }
}

/// The stored sign-in of a connection, for `rmcp`, which writes only the tokens it has refreshed, and
/// that under [`CredentialStore::acquire_refresh_guard`].
pub(super) struct RecordStore {
    pub(super) records: Records,
    pub(super) address: Address,
    /// Learns every token that is read or written, so that no error text shows it.
    pub(super) secrets: Secrets,
    /// The server has said that it does not know the client.
    pub(super) client_refused: Arc<AtomicBool>,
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
        let stored = self.records.load(&self.address);
        let stored = stored.map_err(AuthError::CredentialStoreError)?;
        // Only the sign-in the tokens were refreshed from is replaced: none comes back that is gone.
        let Some(mut record) = stored.filter(|r| r.credentials.client_id == credentials.client_id)
        else {
            return Ok(());
        };
        record.credentials = credentials;
        self.secrets.remember(record.secrets());
        let saved = self.records.save(&self.address, &record);
        saved.map_err(AuthError::CredentialStoreError)
    }

    /// Does nothing: `rmcp` clears the store when the metadata of the server are gone or changed, which
    /// may be a failure of the server. The sign-in is not used then, but only the user removes it.
    async fn clear(&self) -> Result<(), AuthError> {
        Ok(())
    }

    /// The tokens stay. Called under the guard.
    async fn on_refresh_token_rejected(&self, _: &StoredCredentials) -> Result<(), AuthError> {
        if !self.client_refused.load(Ordering::Relaxed) {
            return Ok(());
        }
        let outdated = self.records.outdate_locked(&self.address, true);
        outdated.map_err(AuthError::CredentialStoreError)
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

    const ONE: &str = "https://example.com/mcp";

    fn credentials(client: &str, token: &str) -> StoredCredentials {
        let tokens = serde_json::json!({
            "access_token": token, "token_type": "bearer", "refresh_token": "fake-refresh"
        });
        let tokens = serde_json::from_value(tokens).unwrap();
        StoredCredentials::new(client.to_owned(), Some(tokens), Vec::new(), Some(1))
    }

    /// The store of a connection to `address`.
    fn store(records: &Records, address: &str) -> RecordStore {
        RecordStore {
            records: records.clone(),
            address: Address::of(address).unwrap(),
            secrets: Secrets::default(),
            client_refused: Arc::default(),
        }
    }

    async fn sign_in(records: &Records, address: &str, client: &str, token: &str) {
        let store = SignInStore {
            records: records.clone(),
            address: Address::of(address).unwrap(),
            registration: Registration {
                client_secret: Some("fake-client-secret".to_owned()),
                ..Registration::default()
            },
            secrets: Secrets::default(),
        };
        store.save(credentials(client, token)).await.unwrap();
    }

    fn token(records: &Records) -> Option<String> {
        let record = records.load(&Address::of(ONE).unwrap()).unwrap()?;
        record.secrets().first().cloned()
    }

    #[tokio::test]
    async fn a_record_belongs_to_an_address_and_only_the_user_removes_it() {
        let tmp = tempfile::tempdir().unwrap();
        let records = Records::new(tmp.path().join("mcp-auth"));
        let two = "https://example.org/mcp";
        let first = store(&records, ONE);
        assert!(first.load().await.unwrap().is_none());
        sign_in(&records, ONE, "client", "fake-access-1").await;
        assert!(store(&records, two).load().await.unwrap().is_none());

        first.clear().await.unwrap();
        let emptied = StoredCredentials::new("client".to_owned(), None, Vec::new(), None);
        first.save(emptied).await.unwrap();
        let kept = first.load().await.unwrap().unwrap();
        assert!(kept.token_response.is_some());
        assert_eq!(
            first
                .secrets
                .redact("got fake-access-1, fake-refresh and fake-client-secret"),
            "got ***, *** and ***"
        );

        // A file moved under the name of another address is not taken for its sign-in.
        let (own, other) = (Address::of(ONE).unwrap(), Address::of(two).unwrap());
        let copied = records.file(&other, "json");
        std::fs::copy(records.file(&own, "json"), copied).unwrap();
        let error = records.load(&other).unwrap_err();
        assert!(!error.contains("fake-"), "{error}");

        // What a killed program left goes too.
        let unfinished = records.file(&own, "1.tmp");
        std::fs::write(&unfinished, "fake-access-0").unwrap();
        assert_eq!(records.remove(&own).await, Ok(true));
        assert!(!unfinished.exists());
        assert!(records.file(&other, "json").exists());
        assert_eq!(records.remove(&own).await, Ok(false));
    }

    /// A refresh that ends after the sign-in was removed or made again by another program neither
    /// brings the old one back nor takes the place of the new one.
    #[tokio::test]
    async fn a_refresh_replaces_only_the_sign_in_it_is_from() {
        let tmp = tempfile::tempdir().unwrap();
        let records = Records::new(tmp.path().to_owned());
        let store = store(&records, ONE);
        sign_in(&records, ONE, "client-1", "fake-access-1").await;
        let refreshed = credentials("client-1", "fake-access-2");
        store.save(refreshed.clone()).await.unwrap();
        assert_eq!(token(&records).as_deref(), Some("fake-access-2"));
        let secret = records.load(&store.address).unwrap().unwrap().registration;
        assert!(secret.client_secret.is_some(), "kept with new tokens");

        sign_in(&records, ONE, "client-2", "fake-access-3").await;
        store.save(refreshed.clone()).await.unwrap();
        assert_eq!(token(&records).as_deref(), Some("fake-access-3"));

        records.remove(&store.address).await.unwrap();
        store.save(refreshed).await.unwrap();
        assert_eq!(token(&records), None);
    }

    #[test]
    fn a_record_shows_nothing_of_itself() {
        let record = Record {
            server: ONE.to_owned(),
            registration: Registration::default(),
            credentials: credentials("client", "fake-access"),
        };
        assert_eq!(format!("{record:?}"), "Record(***)");
        assert!(!format!("{:?}", record.credentials).contains("fake-"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_the_owner_reads_the_files() {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
        let tmp = tempfile::tempdir().unwrap();
        let records = Records::new(tmp.path().join("mcp-auth"));
        sign_in(&records, ONE, "client", "fake-access-1").await;
        sign_in(&records, ONE, "client", "fake-access-2").await;
        assert_eq!(mode(&records.0), 0o700);
        let files: Vec<_> = std::fs::read_dir(&records.0).unwrap().flatten().collect();
        let with_token = |path: &PathBuf| path.extension().is_none_or(|e| e != "lock");
        let files: Vec<_> = files.iter().map(|f| f.path()).filter(with_token).collect();
        assert_eq!(files.len(), 1, "{files:?}");
        assert_eq!(mode(&files[0]), 0o600);
    }

    /// Two processes do not use one refresh token at the same time, and nobody signs in or out
    /// meanwhile.
    #[tokio::test]
    async fn a_refresh_a_sign_in_and_a_logout_wait_for_each_other() {
        let tmp = tempfile::tempdir().unwrap();
        let records = Records::new(tmp.path().to_owned());
        let store = store(&records, ONE);
        let early = Duration::from_millis(200);
        let first = store.acquire_refresh_guard().await.unwrap();
        let mut second = std::pin::pin!(store.acquire_refresh_guard());
        assert!(tokio::time::timeout(early, &mut second).await.is_err());
        let mut login = std::pin::pin!(sign_in(&records, ONE, "client", "fake-access-1"));
        assert!(tokio::time::timeout(early, &mut login).await.is_err());
        assert_eq!(token(&records), None);
        let mut logout = std::pin::pin!(records.remove(&store.address));
        assert!(tokio::time::timeout(early, &mut logout).await.is_err());
        drop(first);
        drop(second.await.unwrap());
        login.await;
        assert_eq!(logout.await, Ok(true));
    }
}
