//! Finding, saving and removing the API key.
//!
//! Order: `NAPARNIK_API_KEY` -> the file from `api_key_file` -> `<config>/naparnik/api_key`
//! (written by `naparnik login`, mode 0600 on Unix) -> (later) the OS keychain.

use std::fmt;
use std::fs::{File, TryLockError};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use naparnik_api::{ApiKey, KeyError};

use super::Settings;
use super::paths::{Dirs, EnvSource};

mod text;

/// Where the key was found. Never contains the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    /// `NAPARNIK_API_KEY`.
    Env,
    /// The `api_key_file` setting.
    SettingsFile(PathBuf),
    /// `<config>/naparnik/api_key`.
    DefaultFile(PathBuf),
}

impl fmt::Display for KeySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Env => f.write_str(text::SOURCE_ENV),
            Self::SettingsFile(p) => write!(f, "{} {}", text::SOURCE_SETTINGS_FILE, p.display()),
            Self::DefaultFile(p) => write!(f, "{} {}", text::SOURCE_DEFAULT_FILE, p.display()),
        }
    }
}

/// The key and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundKey {
    pub key: ApiKey,
    pub source: KeySource,
    /// E.g. the key file is readable by other users.
    pub warnings: Vec<String>,
}

/// Why there is no usable key. Messages never contain the key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyLookupError {
    #[error(
        "{}. {}\n{}\n{}",
        text::KEY_MISSING,
        text::KEY_HELP[0],
        text::KEY_HELP[1],
        text::KEY_HELP[2]
    )]
    Missing,
    #[error("{}: {}", text::KEY_FILE_MISSING, .0.display())]
    ConfiguredFileMissing(PathBuf),
    #[error("{} {path}: {message}", text::READ_FAILED, path = .path.display())]
    Read { path: PathBuf, message: String },
    #[error(
        "{} ({source_desc}): {reason}. {}",
        text::KEY_INVALID,
        text::KEY_LOGIN_HINT
    )]
    Invalid {
        source_desc: String,
        reason: KeyError,
    },
}

/// Finds the key in the documented order.
pub fn find_key(
    settings: &Settings,
    dirs: &Dirs,
    env: &dyn EnvSource,
) -> Result<FoundKey, KeyLookupError> {
    if let Some(raw) = env.var("NAPARNIK_API_KEY").filter(|v| !v.trim().is_empty()) {
        let key = ApiKey::parse(&raw).map_err(|reason| KeyLookupError::Invalid {
            source_desc: KeySource::Env.to_string(),
            reason,
        })?;
        // On Unix the program restarts itself without the variable at the start and
        // passes the key here as this name (`naparnik-cli` `keypipe.rs`); a failed restart is
        // warned about there.
        return Ok(FoundKey {
            key,
            source: KeySource::Env,
            warnings: Vec::new(),
        });
    }
    if let Some(path) = &settings.api_key_file {
        if !path.exists() {
            return Err(KeyLookupError::ConfiguredFileMissing(path.clone()));
        }
        return read_key_file(path, KeySource::SettingsFile(path.clone()));
    }
    let default = dirs.default_key_file();
    if default.exists() {
        return read_key_file(&default, KeySource::DefaultFile(default.clone()));
    }
    Err(KeyLookupError::Missing)
}

fn read_key_file(path: &Path, source: KeySource) -> Result<FoundKey, KeyLookupError> {
    let bytes = std::fs::read(path).map_err(|e| KeyLookupError::Read {
        path: path.to_path_buf(),
        message: e.to_string(),
    })?;
    let raw = decode_key_text(&bytes).ok_or_else(|| KeyLookupError::Invalid {
        source_desc: source.to_string(),
        reason: KeyError::InvalidCharacters,
    })?;
    let key = ApiKey::parse(&raw).map_err(|reason| KeyLookupError::Invalid {
        source_desc: source.to_string(),
        reason,
    })?;
    let warnings = permission_warning(path).into_iter().collect();
    Ok(FoundKey {
        key,
        source,
        warnings,
    })
}

/// Text of a key file: UTF-8 (a BOM is dropped) or UTF-16 with a BOM, as PowerShell 5.1 writes
/// with `>`. `None` for anything else.
fn decode_key_text(bytes: &[u8]) -> Option<String> {
    let utf16 = |rest: &[u8], le: bool| {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| {
                if le {
                    u16::from_le_bytes(pair)
                } else {
                    u16::from_be_bytes(pair)
                }
            })
            .collect();
        String::from_utf16(&units).ok()
    };
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8(rest.to_vec()).ok(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        _ => String::from_utf8(bytes.to_vec()).ok(),
    }
}

#[cfg(unix)]
fn permission_warning(path: &Path) -> Option<String> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(path).ok()?.permissions().mode();
    (mode & 0o077 != 0).then(|| format!("{} {}", text::KEY_PERMISSIONS, path.display()))
}

#[cfg(not(unix))]
fn permission_warning(_path: &Path) -> Option<String> {
    None
}

const STAGING: &str = "naparnik-new";
const UNLOCKED_STAGING: &str = "naparnik-tmp";
const LOCK: &str = "naparnik-lock";

pub(crate) fn companions(target: &Path) -> [PathBuf; 3] {
    [STAGING, UNLOCKED_STAGING, LOCK].map(|suffix| target.with_added_extension(suffix))
}

/// The file login replaces and the staging file used while holding the lock.
pub fn key_file_paths(path: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let target = key_target(path, |_| {})?;
    target.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let staged = target.with_added_extension(STAGING);
    Ok((target, staged))
}

/// Follow each relative link from its own directory, including on the first login.
fn key_target(path: &Path, mut visit: impl FnMut(&Path)) -> io::Result<PathBuf> {
    let mut target = path.to_path_buf();
    for _ in 0..=40 {
        visit(&target);
        match target.symlink_metadata() {
            Ok(meta) if meta.is_symlink() => target = target.with_file_name(target.read_link()?),
            Ok(_) if target != path => return path.canonicalize(),
            Ok(_) => return Ok(target),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(target),
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::InvalidInput.into())
}

impl Dirs {
    /// Every name of the saved key and the optional configured key, plus the files
    /// used by login and logout beside the saved key.
    pub fn protected_key_files(&self, configured: Option<&Path>) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let key = self.default_key_file();
        if let Some(target) = collect_key_paths(&key, &mut files)
            && target.file_name().is_some()
        {
            files.extend(companions(&target));
        }
        if let Some(file) = configured {
            let _ = collect_key_paths(file, &mut files);
        }
        files
    }
}

fn collect_key_paths(path: &Path, files: &mut Vec<PathBuf>) -> Option<PathBuf> {
    let mut include = |name: &Path| {
        if !files.iter().any(|file| file == name) {
            files.push(name.to_owned());
        }
    };
    let target = key_target(path, &mut include).ok()?;
    include(&target);
    Some(target)
}

/// Only contention requires waiting. Some directories and filesystems offer no lock.
fn key_lock(
    target: &Path,
    attempt: impl Fn(&File) -> Result<(), TryLockError>,
) -> io::Result<Option<File>> {
    let companion = target.with_added_extension(LOCK);
    let Ok(file) = super::persist::open_companion(target, &companion) else {
        return Ok(None);
    };
    match super::persist::retry_lock(|| attempt(&file)) {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::Error(_)) => Ok(None),
        Err(TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            text::PERSIST_BUSY,
        )),
    }
}

/// Publish only a complete, synced key.
pub fn write_key_file(path: &Path, key: &ApiKey) -> io::Result<()> {
    write_key_file_with_warning(path, key, || {})
}

/// Call `warn` before writing if the filesystem cannot provide a lock.
pub fn write_key_file_with_warning(
    path: &Path,
    key: &ApiKey,
    warn: impl FnOnce(),
) -> io::Result<()> {
    save_key(path, key, warn, File::try_lock)
}

fn save_key(
    path: &Path,
    key: &ApiKey,
    warn: impl FnOnce(),
    attempt: impl Fn(&File) -> Result<(), TryLockError>,
) -> io::Result<()> {
    let (target, staging) = key_file_paths(path)?;
    let lock = key_lock(&target, attempt)?;
    if lock.is_none() {
        warn();
    }
    let mut staged = start_staging(&target, &staging, lock.is_some())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        staged
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    writeln!(staged, "{}", key.expose_secret())?;
    staged.as_file().sync_all()?;
    staged.persist(target).map_err(|e| e.error)?;
    Ok(())
}

/// Create each staging file exclusively. Only its creator removes the unlocked file.
fn start_staging(
    target: &Path,
    staging: &Path,
    locked: bool,
) -> io::Result<tempfile::NamedTempFile> {
    let dir = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let pending = target.with_added_extension(UNLOCKED_STAGING);
    clean_staging(staging, locked)?;
    clean_staging(&pending, false)?;
    let path = if locked { staging } else { &pending };
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    tempfile::Builder::new()
        .prefix(name)
        .rand_bytes(0)
        .tempfile_in(dir)
}

/// Removes the saved key file (`naparnik logout`). `Ok(false)` if there was none.
pub fn remove_key_file(path: &Path) -> io::Result<bool> {
    let result = remove_key_files(path)?;
    result.staged?;
    Ok(result.removed)
}

/// The key and its temporary file can be removed independently.
#[derive(Debug)]
pub struct KeyRemoval {
    pub removed: bool,
    pub link_target: Option<PathBuf>,
    pub staged: io::Result<bool>,
}

/// Report cleanup separately even if the link could not be resolved.
pub fn remove_key_files(path: &Path) -> io::Result<KeyRemoval> {
    let paths = key_file_paths(path);
    let lock = match &paths {
        Ok((target, _)) => {
            let dir = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
            if !dir.as_os_str().is_empty() && matches!(dir.try_exists(), Ok(false)) {
                // A dangling link may be the only entry. Leave its missing directory alone.
                return Ok(KeyRemoval {
                    removed: path.is_symlink() && remove_if_present(path)?,
                    link_target: (target != path).then(|| target.clone()),
                    staged: Ok(false),
                });
            }
            key_lock(target, File::try_lock)?
        }
        Err(_) => None,
    };
    // Even a loop is a link we can remove. Resolve a relative fallback from its directory.
    let link_target = std::fs::read_link(path).ok().map(|link| match &paths {
        Ok((target, _)) => target.clone(),
        Err(_) => path.with_file_name(link),
    });
    let staged = paths
        .map_err(|e| {
            let source = text::SOURCE_DEFAULT_FILE;
            io::Error::new(e.kind(), format!("{source} {}: {e}", path.display()))
        })
        .and_then(|(target, staging)| {
            let removed = clean_staging(&staging, lock.is_some())?;
            clean_staging(&target.with_added_extension(UNLOCKED_STAGING), false)?;
            Ok(removed)
        });
    Ok(KeyRemoval {
        removed: remove_if_present(path)?,
        link_target,
        staged,
    })
}

fn clean_staging(staging: &Path, locked: bool) -> io::Result<bool> {
    let failed = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", staging.display()));
    if locked {
        return remove_if_present(staging).map_err(failed);
    }
    // Another login may still be writing it.
    match staging.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(failed(e)),
        Ok(_) => Err(io::Error::other(text::staging_unlocked(staging))),
    }
}

fn remove_if_present(path: &Path) -> io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const KEY: &str = "nk-test-0123456789";

    struct Fixture {
        _tmp: tempfile::TempDir,
        dirs: Dirs,
        root: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs::from_bases(&tmp.path().join("config"), &tmp.path().join("data"));
        let root = tmp.path().to_path_buf();
        Fixture {
            _tmp: tmp,
            dirs,
            root,
        }
    }

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn save(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    #[test]
    fn env_wins_and_is_normalised() {
        let f = fixture();
        save(&f.dirs.default_key_file(), "from-file");
        let found = find_key(
            &Settings::default(),
            &f.dirs,
            &env(&[("NAPARNIK_API_KEY", " Bearer nk-env \n")]),
        )
        .unwrap();
        assert_eq!(found.key.expose_secret(), "nk-env");
        assert_eq!(found.source, KeySource::Env);
        assert!(found.warnings.is_empty());
    }

    #[test]
    fn empty_env_falls_through_to_files() {
        let f = fixture();
        save(&f.dirs.default_key_file(), KEY);
        let found = find_key(
            &Settings::default(),
            &f.dirs,
            &env(&[("NAPARNIK_API_KEY", "  ")]),
        )
        .unwrap();
        assert_eq!(
            found.source,
            KeySource::DefaultFile(f.dirs.default_key_file())
        );
    }

    #[test]
    fn settings_file_before_default_file() {
        let f = fixture();
        save(&f.dirs.default_key_file(), "nk-default");
        let custom = f.root.join("custom").join("key.txt");
        save(&custom, "Bearer nk-custom\r\n");
        let settings = Settings {
            api_key_file: Some(custom.clone()),
            ..Settings::default()
        };
        let found = find_key(&settings, &f.dirs, &HashMap::new()).unwrap();
        assert_eq!(found.key.expose_secret(), "nk-custom");
        assert_eq!(found.source, KeySource::SettingsFile(custom));
        assert!(found.warnings.is_empty());
    }

    #[test]
    fn default_file_is_trimmed() {
        let f = fixture();
        save(&f.dirs.default_key_file(), &format!("\n  {KEY}  \n"));
        let found = find_key(&Settings::default(), &f.dirs, &HashMap::new()).unwrap();
        assert_eq!(found.key.expose_secret(), KEY);
        assert_eq!(
            found.source,
            KeySource::DefaultFile(f.dirs.default_key_file())
        );
    }

    #[test]
    fn bom_and_utf16_key_files() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        let found = |bytes: &[u8]| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            find_key(&Settings::default(), &f.dirs, &HashMap::new())
        };
        let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
        utf8_bom.extend_from_slice(format!("{KEY}\r\n").as_bytes());
        assert_eq!(found(&utf8_bom).unwrap().key.expose_secret(), KEY);

        let text = format!("{KEY}\r\n");
        let mut le = vec![0xFF, 0xFE];
        le.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(found(&le).unwrap().key.expose_secret(), KEY);
        let mut be = vec![0xFE, 0xFF];
        be.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(found(&be).unwrap().key.expose_secret(), KEY);

        let err = found(&[0xC3, 0x28, b'k']).unwrap_err();
        assert!(matches!(err, KeyLookupError::Invalid { .. }), "{err:?}");
        assert!(err.to_string().contains("naparnik login"));
    }

    #[test]
    fn configured_file_must_exist() {
        let f = fixture();
        save(&f.dirs.default_key_file(), KEY);
        let missing = f.root.join("nope");
        let settings = Settings {
            api_key_file: Some(missing.clone()),
            ..Settings::default()
        };
        assert_eq!(
            find_key(&settings, &f.dirs, &HashMap::new()),
            Err(KeyLookupError::ConfiguredFileMissing(missing))
        );
    }

    #[test]
    fn no_key_anywhere_points_to_login() {
        let f = fixture();
        let err = find_key(&Settings::default(), &f.dirs, &HashMap::new()).unwrap_err();
        assert_eq!(err, KeyLookupError::Missing);
        let msg = err.to_string();
        assert!(
            msg.contains("naparnik login") && msg.contains("NAPARNIK_API_KEY"),
            "{msg}"
        );
        // Where a user gets an own key: the portal section and the tariff page.
        assert!(
            msg.contains("portal.1c.ru, раздел \"Ключи доступа\"")
                && msg.contains("code.1c.ai/tokens"),
            "{msg}"
        );
        assert_eq!(msg.lines().count(), 3, "{msg}");
    }

    #[test]
    fn invalid_key_error_does_not_show_it() {
        let f = fixture();
        save(&f.dirs.default_key_file(), "two words-secret");
        let err = find_key(&Settings::default(), &f.dirs, &HashMap::new()).unwrap_err();
        assert!(matches!(
            err,
            KeyLookupError::Invalid {
                reason: KeyError::InvalidCharacters,
                ..
            }
        ));
        let msg = err.to_string();
        assert!(
            !msg.contains("secret") && msg.contains("naparnik login"),
            "{msg}"
        );
        let err = find_key(
            &Settings::default(),
            &f.dirs,
            &env(&[("NAPARNIK_API_KEY", "a b")]),
        )
        .unwrap_err();
        assert!(matches!(err, KeyLookupError::Invalid { .. }));
    }

    #[test]
    fn write_then_find_then_remove() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        write_key_file(&path, &ApiKey::parse(KEY).unwrap()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{KEY}\n"));
        let found = find_key(&Settings::default(), &f.dirs, &HashMap::new()).unwrap();
        assert_eq!(found.key.expose_secret(), KEY);
        assert!(found.warnings.is_empty());
        assert!(remove_key_file(&path).unwrap());
        assert!(!path.exists());
        assert!(!remove_key_file(&path).unwrap());
    }

    #[test]
    fn staging_inspection_errors_identify_the_path() {
        let bad = Path::new("staging-name\0");
        let error = clean_staging(bad, false).unwrap_err();
        assert!(error.to_string().contains("staging-name"), "{error}");
    }

    #[test]
    fn login_and_logout_wait_for_the_same_lock_before_cleaning_up() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        let staged = path.with_added_extension("naparnik-new");
        save(&path, "fake-old");
        save(&staged, "fake-partial");
        let lock = std::fs::File::create(path.with_added_extension("naparnik-lock")).unwrap();
        lock.try_lock().unwrap();
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| write_key_file(&path, &ApiKey::parse(KEY).unwrap()));
            let remover = scope.spawn(|| remove_key_files(&path));
            assert!(writer.join().unwrap().is_err());
            assert!(remover.join().unwrap().is_err());
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fake-old");
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "fake-partial");
        drop(lock);
        write_key_file(&path, &ApiKey::parse(KEY).unwrap()).unwrap();
        assert!(remove_key_file(&path).unwrap());
    }

    #[test]
    fn an_unsupported_lock_warns_before_saving() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        let mut warned = false;
        save_key(
            &path,
            &ApiKey::parse(KEY).unwrap(),
            || {
                assert!(!path.exists());
                warned = true;
            },
            |_| Err(TryLockError::Error(io::ErrorKind::Unsupported.into())),
        )
        .unwrap();
        assert!(warned);
        assert_eq!(std::fs::read_to_string(path).unwrap(), format!("{KEY}\n"));
    }

    #[cfg(unix)]
    #[test]
    fn logout_removes_a_link_into_a_read_only_directory() {
        use std::fs::{Permissions, set_permissions};
        use std::os::unix::fs::PermissionsExt as _;

        let f = fixture();
        let dir = f.root.join("managed");
        let target = dir.join("key");
        let path = f.dirs.default_key_file();
        save(&target, KEY);
        std::fs::create_dir_all(&f.dirs.config).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        set_permissions(&dir, Permissions::from_mode(0o555)).unwrap();
        // A privileged process can still write there.
        if File::create(dir.join("probe")).is_ok() {
            set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
            return;
        }
        let result = remove_key_files(&path);
        set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
        let result = result.unwrap();
        assert!(result.removed && !result.staged.unwrap());
        assert!(!path.is_symlink());
        assert_eq!(std::fs::read_to_string(target).unwrap(), KEY);
    }

    #[test]
    fn unlocked_logout_leaves_staging_to_the_writer() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        save(&path, KEY);
        let staged = path.with_added_extension("naparnik-new");
        save(&staged, "fake-partial");
        std::fs::create_dir(path.with_added_extension("naparnik-lock")).unwrap();
        let result = remove_key_files(&path).unwrap();
        assert!(result.removed && !path.exists());
        assert!(result.staged.is_err());
        assert_eq!(std::fs::read_to_string(staged).unwrap(), "fake-partial");
    }

    #[test]
    fn unlocked_login_reserves_staging_for_one_writer() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        save(&path, "fake-saved");
        let second = ApiKey::parse("fake-second").unwrap();
        for suffix in ["naparnik-new", "naparnik-tmp"] {
            let staged = path.with_added_extension(suffix);
            save(&staged, "fake-first");
            let error = save_key(
                &path,
                &second,
                || {},
                |_| Err(TryLockError::Error(io::ErrorKind::Unsupported.into())),
            )
            .unwrap_err();
            let message = error.to_string();
            assert!(message.contains(&staged.display().to_string()));
            assert!(!message.contains("fake-second") && !message.contains("fake-first"));
            assert!(std::fs::read_to_string(&path).unwrap() == "fake-saved");
            assert!(std::fs::read_to_string(&staged).unwrap() == "fake-first");
            std::fs::remove_file(staged).unwrap();
        }
    }

    #[test]
    fn login_and_logout_leave_the_unlocked_writer_its_file() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        save(&path, "fake-saved");
        let (_, staged) = key_file_paths(&path).unwrap();
        let pending = start_staging(&path, &staged, false).unwrap();
        assert_eq!(pending.path(), path.with_added_extension("naparnik-tmp"));
        let name = pending.path().display().to_string();
        let second = ApiKey::parse("fake-second").unwrap();
        let login = write_key_file(&path, &second).unwrap_err();
        assert!(login.to_string().contains(&name));
        assert!(std::fs::read_to_string(&path).unwrap() == "fake-saved");
        let logout = remove_key_files(&path).unwrap();
        assert!(logout.removed);
        assert!(logout.staged.unwrap_err().to_string().contains(&name));
        assert!(pending.path().is_file());
        drop(pending);
        write_key_file(&path, &second).unwrap();
    }

    #[test]
    fn concurrent_logins_each_publish_a_complete_key() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        let keys = ["fake-one", "fake-two", "fake-three", "fake-four"];
        let start = std::sync::Barrier::new(keys.len());
        std::thread::scope(|scope| {
            let (start, path) = (&start, &path);
            for key in &keys {
                scope.spawn(move || {
                    let value = ApiKey::parse(key).unwrap();
                    start.wait();
                    write_key_file(path, &value).unwrap();
                });
            }
        });
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(keys.contains(&saved.trim_end()));
        assert!(!path.with_added_extension("naparnik-new").exists());
    }

    #[test]
    fn login_retries_an_interrupted_save_with_or_without_a_previous_key() {
        for saved in [true, false] {
            let f = fixture();
            let path = f.dirs.default_key_file();
            let staged = path.with_added_extension("naparnik-new");
            if saved {
                save(&path, "fake-old");
            }
            save(&staged, "fake-partial");
            write_key_file(&path, &ApiKey::parse(KEY).unwrap()).unwrap();
            assert!(std::fs::read_to_string(&path).unwrap() == format!("{KEY}\n"));
            assert!(!staged.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn login_unlinks_a_staging_link_without_writing_to_its_target() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        let other = f.root.join("other");
        save(&path, "fake-old");
        save(&other, "unchanged");
        let staged = path.with_added_extension("naparnik-new");
        std::os::unix::fs::symlink(&other, &staged).unwrap();
        write_key_file(&path, &ApiKey::parse(KEY).unwrap()).unwrap();
        assert!(std::fs::read_to_string(&other).unwrap() == "unchanged");
        assert!(!staged.is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn login_creates_the_missing_target_of_a_relative_link() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        std::fs::create_dir_all(&f.dirs.config).unwrap();
        std::os::unix::fs::symlink("../key.txt", &path).unwrap();
        let target = f.dirs.config.parent().unwrap().join("key.txt");
        write_key_file(&path, &ApiKey::parse(KEY).unwrap()).unwrap();
        assert!(path.is_symlink());
        assert!(std::fs::read_to_string(target).unwrap() == format!("{KEY}\n"));
    }

    #[cfg(unix)]
    #[test]
    fn configured_key_links_end_at_the_file_named_by_the_last_link() {
        let f = fixture();
        let configured = f.root.join("configured");
        let link = f.root.join("second");
        let target = f.root.join("personal");
        std::os::unix::fs::symlink("second", &configured).unwrap();
        std::os::unix::fs::symlink("personal", &link).unwrap();
        let files = f.dirs.protected_key_files(Some(&configured));
        assert!(files.contains(&configured) && files.contains(&link));
        assert!(files.contains(&target));
        assert!(!files.contains(&target.with_added_extension("naparnik-new")));
    }

    #[cfg(unix)]
    #[test]
    fn login_preserves_both_links_to_a_missing_key() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        std::fs::create_dir_all(&f.dirs.config).unwrap();
        let middle = f.dirs.config.join("middle");
        std::os::unix::fs::symlink("middle", &path).unwrap();
        std::os::unix::fs::symlink("../key.txt", &middle).unwrap();
        write_key_file(&path, &ApiKey::parse(KEY).unwrap()).unwrap();
        assert!(path.is_symlink() && middle.is_symlink());
        let target = f.dirs.config.parent().unwrap().join("key.txt");
        assert!(std::fs::read_to_string(target).unwrap() == format!("{KEY}\n"));
    }

    #[cfg(unix)]
    #[test]
    fn logout_unlinks_a_loop_even_when_staging_cannot_be_resolved() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        std::fs::create_dir_all(&f.dirs.config).unwrap();
        std::os::unix::fs::symlink(&path, &path).unwrap();
        let error = remove_key_file(&path).unwrap_err();
        assert!(
            error.to_string().contains(&path.display().to_string()),
            "{error}"
        );
        assert!(!path.is_symlink());
    }

    #[test]
    fn failed_staging_leaves_the_saved_key_intact() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        write_key_file(&path, &ApiKey::parse(KEY).unwrap()).unwrap();
        std::fs::create_dir(path.with_added_extension("naparnik-new")).unwrap();
        let replacement = ApiKey::parse("fake-replacement").unwrap();
        assert!(write_key_file(&path, &replacement).is_err());
        assert!(std::fs::read_to_string(&path).unwrap() == format!("{KEY}\n"));
    }

    #[test]
    fn logout_cleans_up_an_interrupted_save_even_before_first_login() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        let staged = path.with_added_extension("naparnik-new");
        for saved in [false, true] {
            if saved {
                save(&path, KEY);
            }
            save(&staged, "fake-partial");
            remove_key_file(&path).unwrap();
            assert!(!path.exists() && !staged.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn saving_through_a_link_replaces_the_target_in_one_step() {
        let f = fixture();
        let path = f.dirs.default_key_file();
        let target = f.root.join("dotfiles").join("key.txt");
        let personal = target.with_added_extension("new");
        save(&personal, "unchanged");
        let previous = f.root.join("previous");
        save(&target, "fake-old");
        std::fs::hard_link(&target, &previous).unwrap();
        std::fs::create_dir_all(&f.dirs.config).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();

        write_key_file(&path, &ApiKey::parse(KEY).unwrap()).unwrap();
        assert!(path.is_symlink());
        assert!(std::fs::read_to_string(&target).unwrap() == format!("{KEY}\n"));
        assert!(std::fs::read_to_string(previous).unwrap() == "fake-old");
        assert!(std::fs::read_to_string(&personal).unwrap() == "unchanged");
        let staged = target.with_added_extension("naparnik-new");
        save(&staged, "fake-partial");
        remove_key_file(&path).unwrap();
        assert!(!staged.exists());
        assert!(std::fs::read_to_string(personal).unwrap() == "unchanged");
    }

    #[cfg(unix)]
    #[test]
    fn key_file_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let f = fixture();
        let path = f.dirs.default_key_file();
        // An existing world-readable file is tightened by `write_key_file`.
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let found = find_key(&Settings::default(), &f.dirs, &HashMap::new()).unwrap();
        assert_eq!(found.warnings.len(), 1);
        assert!(
            found.warnings[0].contains("chmod 600"),
            "{:?}",
            found.warnings
        );

        write_key_file(&path, &ApiKey::parse(KEY).unwrap()).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(
            find_key(&Settings::default(), &f.dirs, &HashMap::new())
                .unwrap()
                .warnings
                .is_empty()
        );

        // A brand-new file is created with 0600 too.
        let fresh = f.root.join("fresh").join("api_key");
        write_key_file(&fresh, &ApiKey::parse(KEY).unwrap()).unwrap();
        assert_eq!(
            std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
