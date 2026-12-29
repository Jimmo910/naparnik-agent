//! Atomic user settings updates, preserving comments and formatting.

use std::ffi::OsString;
use std::fs::{File, TryLockError};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use toml_edit::{Array, DocumentMut, InlineTable, Item, TableLike, Value, value};

use super::trust::{ProjectPin, canonical};
use crate::text;

/// Allow time for a batch of synced writes on Windows.
const LOCK_TRIES: usize = if cfg!(windows) { 500 } else { 100 };

/// Why the rule could not be saved.
#[derive(Debug, thiserror::Error)]
pub enum PersistError {
    #[error("{path}: {message}")]
    Io { path: PathBuf, message: String },
    #[error("{path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("{path}: {key} is not a list of strings")]
    Shape { path: PathBuf, key: &'static str },
    #[error("{path}: {key} is not a table")]
    NotATable { path: PathBuf, key: &'static str },
    /// A personal rules file or lock file is not a regular file.
    #[error("{path}: {message}")]
    Unsafe { path: PathBuf, message: String },
}

/// Records the decision for `project_root` with the project file content `pin` in the top-level
/// `trusted_projects` list of the user settings file `user_file` (created with its directory if
/// needed; other content is kept). The path is stored canonicalised when possible; earlier
/// entries of the same project (pinned to another content, or bare paths of the format before
/// pinning) are replaced. The format of an entry is described in `config/trust.rs`. Returns the
/// file.
///
/// The user file may be a symbolic link (dotfiles managers keep settings that way): the link is
/// kept and its target is replaced atomically.
pub fn save_trust(
    user_file: &Path,
    project_root: &Path,
    pin: &ProjectPin,
    trusted: bool,
) -> Result<PathBuf, PersistError> {
    let path = link_target(user_file)?;
    let _lock = lock(&path)?;
    let mut doc = read_document(&path)?;
    let root = canonical(project_root);
    let same_root = |listed: Option<&str>| {
        listed.is_some_and(|v| {
            let known = Path::new(v);
            known == root || std::fs::canonicalize(known).is_ok_and(|c| c == root)
        })
    };
    let item = doc.entry("trusted_projects").or_insert(value(Array::new()));
    if let Some(tables) = item.as_array_of_tables_mut() {
        tables.retain(|t| !same_root(t.get("path").and_then(Item::as_str)));
        tables.push(pinned_entry(&root, pin, trusted).into_table());
    } else {
        let list = item.as_array_mut().ok_or_else(|| PersistError::Shape {
            path: path.clone(),
            key: "trusted_projects",
        })?;
        list.retain(|v| {
            !same_root(
                v.as_str()
                    .or_else(|| v.as_inline_table()?.get("path")?.as_str()),
            )
        });
        let mut entry = Value::InlineTable(pinned_entry(&root, pin, trusted));
        entry.decor_mut().set_prefix("\n    ");
        list.push_formatted(entry);
        list.set_trailing("\n");
        list.set_trailing_comma(true);
    }
    write_document(&path, &doc)?;
    Ok(user_file.to_path_buf())
}

/// Sets `[table] key` of the user settings file and nothing else: comments, order and the other
/// text stay. The file and the table are created when absent. A file that is not TOML is refused
/// and left as it is.
pub fn save_setting(
    user_file: &Path,
    table: &'static str,
    key: &str,
    new: impl Into<Value>,
) -> Result<(), PersistError> {
    edit_setting(user_file, table, key, |_| Some(new.into()))
}

/// Edit the current value in place or return a replacement, including for a missing key.
pub(super) fn edit_setting(
    user_file: &Path,
    table: &'static str,
    key: &str,
    edit: impl FnOnce(Option<&mut Value>) -> Option<Value>,
) -> Result<(), PersistError> {
    let path = link_target(user_file)?;
    let _lock = lock(&path)?;
    let mut doc = read_document(&path)?;
    if !doc.contains_key(table) {
        add_table(&mut doc, table);
    }
    let section = doc.entry(table).or_insert(toml_edit::table());
    let section = section
        .as_table_like_mut()
        .ok_or_else(|| PersistError::NotATable {
            path: user_file.to_path_buf(),
            key: table,
        })?;
    if let Some(new) = edit(section.get_mut(key).and_then(Item::as_value_mut)) {
        set_value(section, key, new);
    }
    write_document(&path, &doc)
}

/// A new `[table]` at the end of the file. The comments the file ends with stay above it: left as
/// the document's tail they would be written after the table.
fn add_table(doc: &mut DocumentMut, table: &str) {
    let mut tail = doc.trailing().as_str().unwrap_or_default().to_owned();
    let mut new = toml_edit::Table::new();
    // Without a position it is written after the table before it in the tree, which need not be
    // the last one of the file (the tables of one parent may stand apart).
    new.set_position(Some(isize::MAX));
    if !tail.trim().is_empty() {
        if !tail.ends_with('\n') {
            tail.push('\n');
        }
        tail.push('\n');
        new.decor_mut().set_prefix(tail);
        doc.set_trailing("");
    }
    doc.insert(table, Item::Table(new));
}

/// The new value in the place of the old one, with the comment after it.
fn set_value(section: &mut dyn TableLike, key: &str, mut new: Value) {
    match section.get_mut(key).and_then(Item::as_value_mut) {
        Some(old) => {
            *new.decor_mut() = old.decor().clone();
            *old = new;
        }
        None => {
            section.insert(key, Item::Value(new));
        }
    }
}

/// The file to replace: a symbolic link stays, its target is written.
fn link_target(path: &Path) -> Result<PathBuf, PersistError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            std::fs::canonicalize(path).map_err(|e| io_error(path, &e))
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(io_error(path, &e)),
        _ => Ok(path.to_path_buf()),
    }
}

/// The data file is replaced on each save. Its neighbour stays in place so all writers lock
/// the same file from the initial read through the rename.
fn lock(path: &Path) -> Result<File, PersistError> {
    let mut name = OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(".lock");
    lock_companion(path, &path.with_file_name(name))
}

pub(super) fn lock_companion(path: &Path, companion: &Path) -> Result<File, PersistError> {
    let file = open_companion(path, companion)?;
    wait_for_lock(path, || file.try_lock())?;
    Ok(file)
}

pub(super) fn open_companion(path: &Path, companion: &Path) -> Result<File, PersistError> {
    if let Some(dir) = companion.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_error(path, &e))?;
    }
    match companion.symlink_metadata() {
        Ok(meta) if !meta.is_file() => {
            return Err(PersistError::Unsafe {
                path: companion.to_owned(),
                message: text::PERSIST_NOT_REGULAR.into(),
            });
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(io_error(companion, &e)),
        _ => {}
    }
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(companion).map_err(|e| io_error(companion, &e))
}

fn wait_for_lock(
    path: &Path,
    attempt: impl FnMut() -> Result<(), TryLockError>,
) -> Result<(), PersistError> {
    match retry_lock(attempt) {
        Ok(()) => Ok(()),
        Err(TryLockError::Error(e)) if e.kind() == io::ErrorKind::Unsupported => Ok(()),
        Err(TryLockError::Error(e)) => Err(io_error(path, &e)),
        Err(TryLockError::WouldBlock) => Err(PersistError::Io {
            path: path.to_owned(),
            message: text::PERSIST_BUSY.into(),
        }),
    }
}

pub(super) fn retry_lock(
    mut attempt: impl FnMut() -> Result<(), TryLockError>,
) -> Result<(), TryLockError> {
    for _ in 0..LOCK_TRIES {
        match attempt() {
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
            result => return result,
        }
    }
    Err(TryLockError::WouldBlock)
}

/// `{ path = "<root>", config_sha256 = "<hex>", sections = { <key> = "<hex>", ... } }`, with
/// `files = { "<path>" = "<hex>", ... }` when the project has such files.
fn pinned_entry(root: &Path, pin: &ProjectPin, trusted: bool) -> InlineTable {
    let mut sections = InlineTable::new();
    for (key, hash) in &pin.sections {
        sections.insert(key.as_str(), Value::from(hash.as_str()));
    }
    let mut entry = InlineTable::new();
    entry.insert("path", Value::from(root.to_string_lossy().as_ref()));
    entry.insert("config_sha256", Value::from(pin.sha256.as_str()));
    entry.insert("source", Value::from(pin.source.as_str()));
    if !trusted {
        entry.insert("declined", Value::from(true));
    }
    entry.insert("sections", Value::InlineTable(sections));
    // Versions before hooks do not know this key: only where it says something.
    if !pin.files.is_empty() {
        let mut files = InlineTable::new();
        for (name, hash) in &pin.files {
            files.insert(name.as_str(), Value::from(hash.as_str()));
        }
        entry.insert("files", Value::InlineTable(files));
    }
    entry
}

pub(super) fn io_error(path: &Path, e: &std::io::Error) -> PersistError {
    PersistError::Io {
        path: path.to_path_buf(),
        message: e.to_string(),
    }
}

fn read_document(path: &Path) -> Result<DocumentMut, PersistError> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(io_error(path, &e)),
    };
    raw.parse()
        .map_err(|e: toml_edit::TomlError| PersistError::Parse {
            path: path.to_path_buf(),
            message: e.message().to_owned(),
        })
}

/// Writes `doc` to a temporary file next to `path` and renames it over `path` (the permissions
/// of an existing file are kept). The rename replaces the directory entry itself, so it never
/// follows a link that appeared at `path` in the meantime.
pub(super) fn write_document(path: &Path, doc: &DocumentMut) -> Result<(), PersistError> {
    let io = |e: std::io::Error| io_error(path, &e);
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(dir).map_err(io)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".config.toml.")
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(io)?;
    tmp.write_all(with_line_ends_of(path, doc.to_string()).as_bytes())
        .map_err(io)?;
    tmp.as_file().sync_all().map_err(io)?;
    if let Ok(meta) = std::fs::metadata(path) {
        std::fs::set_permissions(tmp.path(), meta.permissions()).map_err(io)?;
    }
    tmp.persist(path).map_err(|e| io(e.error))?;
    Ok(())
}

/// `text` with CRLF line ends when the file it replaces has them (`toml_edit` drops `\r`).
fn with_line_ends_of(path: &Path, text: String) -> String {
    if std::fs::read_to_string(path).is_ok_and(|old| old.contains("\r\n")) {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{PinnedProject, SettingsLayer, TrustedProject};

    fn add_trusted_project(
        path: &Path,
        project: &Path,
        pin: &ProjectPin,
    ) -> Result<PathBuf, PersistError> {
        save_trust(path, project, pin, true)
    }

    #[test]
    fn trusted_project_is_added_once_and_content_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let user = tmp.path().join("config").join("config.toml");
        let pin = ProjectPin::of("mode = \"ask\"\n");
        // Created from nothing, then kept: comments, other keys and tables.
        add_trusted_project(&user, &project, &pin).unwrap();
        let canon = std::fs::canonicalize(&project).unwrap();
        let layer = SettingsLayer::from_file(&user).unwrap().unwrap();
        assert_eq!(layer.trusted_projects.unwrap(), [pinned(&canon, &pin)]);

        let original =
            "# mine\nmode = \"auto-edit\"\n\n[permissions]\ndeny = [\"run_command(rm *)\"]\n";
        std::fs::write(&user, original).unwrap();
        add_trusted_project(&user, &project, &pin).unwrap();
        add_trusted_project(&user, &project, &pin).unwrap();
        let text = std::fs::read_to_string(&user).unwrap();
        assert!(text.starts_with("# mine\nmode = \"auto-edit\"\n"), "{text}");
        assert!(text.contains("deny = [\"run_command(rm *)\"]"), "{text}");
        let layer = SettingsLayer::from_file(&user).unwrap().unwrap();
        assert_eq!(layer.trusted_projects.unwrap(), [pinned(&canon, &pin)]);
        assert_eq!(layer.mode, Some(crate::config::PermissionMode::AutoEdit));
    }

    fn pinned(root: &Path, pin: &ProjectPin) -> TrustedProject {
        TrustedProject::Pinned(PinnedProject {
            path: root.to_path_buf(),
            config_sha256: pin.sha256.clone(),
            source: Some(pin.source.clone()),
            declined: false,
            sections: pin.sections.clone(),
            files: pin.files.clone(),
        })
    }

    /// The persisted entry pins the file content (whole-file SHA-256 and a short hash per
    /// top-level key), replaces earlier entries of the same project (a bare path of the format
    /// before pinning, or another content) and keeps the entries of other projects.
    #[test]
    fn a_trusted_project_is_stored_pinned_to_its_file_content() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let other = tmp.path().join("other");
        std::fs::create_dir_all(&project).unwrap();
        let canon = std::fs::canonicalize(&project).unwrap();
        let user = tmp.path().join("config.toml");
        std::fs::write(
            &user,
            format!(
                "# mine\ntrusted_projects = [{:?}, {:?}, {{ path = {:?}, config_sha256 = \"00\" }}]\n",
                project.to_str().unwrap(),
                other.to_str().unwrap(),
                canon.to_str().unwrap(),
            ),
        )
        .unwrap();
        let pin = ProjectPin::of(
            "[permissions]\nallow = [\"x\"]\n[[checks]]\nglob = \"*\"\ncommand = [\"c\"]\n",
        );
        add_trusted_project(&user, &project, &pin).unwrap();
        let text = std::fs::read_to_string(&user).unwrap();
        assert!(text.starts_with("# mine\ntrusted_projects = ["), "{text}");
        assert!(text.contains(",\n    { path = "), "{text}");
        assert!(text.ends_with(" },\n]\n"), "{text}");
        let layer = SettingsLayer::from_file(&user).unwrap().unwrap();
        assert_eq!(
            layer.trusted_projects.unwrap(),
            [TrustedProject::Unpinned(other), pinned(&canon, &pin)]
        );

        // `[[trusted_projects]]` written by hand is kept in that shape.
        std::fs::write(
            &user,
            format!(
                "[[trusted_projects]]\npath = {:?}\nconfig_sha256 = \"00\"\n",
                project.to_str().unwrap()
            ),
        )
        .unwrap();
        add_trusted_project(&user, &project, &pin).unwrap();
        let text = std::fs::read_to_string(&user).unwrap();
        assert_eq!(text.matches("[[trusted_projects]]").count(), 1, "{text}");
        let layer = SettingsLayer::from_file(&user).unwrap().unwrap();
        assert_eq!(layer.trusted_projects.unwrap(), [pinned(&canon, &pin)]);
    }

    #[test]
    fn only_unsupported_locks_allow_an_unlocked_save() {
        let path = Path::new("config.toml");
        let failed =
            |kind: io::ErrorKind| wait_for_lock(path, || Err(TryLockError::Error(kind.into())));
        assert!(failed(io::ErrorKind::Unsupported).is_ok());
        assert!(failed(io::ErrorKind::PermissionDenied).is_err());
        assert!(failed(io::ErrorKind::Other).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_slow_batch_of_writes_can_hold_the_lock_for_over_a_second() {
        let mut attempts = 0;
        wait_for_lock(Path::new("config.toml"), || {
            attempts += 1;
            if attempts <= 100 {
                Err(TryLockError::WouldBlock)
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(attempts, 101);
    }

    #[test]
    fn concurrent_saves_keep_each_setting() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("config.toml");
        let keys = ["one", "two", "three", "four", "five", "six"];
        let start = std::sync::Barrier::new(keys.len());
        std::thread::scope(|scope| {
            let (start, user) = (&start, &user);
            for key in keys {
                scope.spawn(move || {
                    start.wait();
                    save_setting(user, "options", key, true).unwrap();
                });
            }
        });
        let doc = read_document(&user).unwrap();
        for key in keys {
            assert_eq!(doc["options"][key].as_bool(), Some(true));
        }
    }

    #[test]
    fn a_busy_settings_file_reports_an_error_and_keeps_its_contents() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("config.toml");
        let original = "[tui]\ntheme = \"light\"\n";
        std::fs::write(&target, original).unwrap();
        let lock = std::fs::File::create(tmp.path().join(".config.toml.lock")).unwrap();
        lock.try_lock().unwrap();
        #[cfg(unix)]
        let user = {
            let link = tmp.path().join("link.toml");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            link
        };
        #[cfg(not(unix))]
        let user = target.clone();
        let error = save_setting(&user, "tui", "theme", "dark").unwrap_err();
        let message = error.to_string();
        assert!(message.contains("файл занят"), "{message}");
        assert!(message.contains("повторите"), "{message}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), original);
        drop(lock);
        save_setting(&user, "tui", "theme", "dark").unwrap();
        assert_eq!(
            std::fs::read_to_string(target).unwrap(),
            original.replace("light", "dark")
        );
    }

    #[test]
    fn a_directory_error_names_the_settings_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("config");
        std::fs::write(&dir, "not a directory").unwrap();
        let user = dir.join("config.toml");
        let error = lock(&user).unwrap_err();
        assert!(matches!(error, PersistError::Io { path, .. } if path == user));
    }

    #[test]
    fn a_setting_changes_its_value_and_keeps_the_rest_of_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("config").join("config.toml");
        save_setting(&user, "tui", "theme", "light").unwrap();
        let layer = SettingsLayer::from_file(&user).unwrap().unwrap();
        assert_eq!(layer.tui.unwrap().theme.as_deref(), Some("light"));

        let original = "# mine\nmode = \"ask\"\n\n[tui]\n# colours\ntheme = \"light\" # was dark\n\
                        mouse = false\n\n[sessions]\nkeep_days = 7\n";
        std::fs::write(&user, original).unwrap();
        save_setting(&user, "tui", "theme", "contrast").unwrap();
        let text = std::fs::read_to_string(&user).unwrap();
        assert_eq!(text, original.replace("= \"light\" #", "= \"contrast\" #"));

        let original = "# mine\nmode = \"ask\"\n";
        std::fs::write(&user, original).unwrap();
        save_setting(&user, "tui", "theme", "dark").unwrap();
        let text = std::fs::read_to_string(&user).unwrap();
        assert!(text.starts_with(original), "{text}");
        assert!(text.contains("[tui]\ntheme = \"dark\"\n"), "{text}");

        std::fs::write(&user, "tui = { mouse = false }\n").unwrap();
        save_setting(&user, "tui", "theme", "light").unwrap();
        let tui = SettingsLayer::from_file(&user)
            .unwrap()
            .unwrap()
            .tui
            .unwrap();
        assert_eq!(
            (tui.theme.as_deref(), tui.mouse),
            (Some("light"), Some(false))
        );
    }

    #[test]
    fn a_new_table_goes_after_the_last_table_of_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("config.toml");
        // The last table of the tree (the second server) is not the last one of its parent.
        let original = "[mcp_servers.a]\ncommand = [\"a\"]\n\n[permissions]\ndeny = []\n\n\
                        [mcp_servers.b]\ncommand = [\"b\"]\n\n# the last word\n";
        std::fs::write(&user, original).unwrap();
        save_setting(&user, "tui", "theme", "light").unwrap();
        let text = std::fs::read_to_string(&user).unwrap();
        assert_eq!(text, format!("{original}\n[tui]\ntheme = \"light\"\n"));
    }

    #[test]
    fn a_new_table_goes_after_the_comments_the_file_ends_with() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("config.toml");
        for original in [
            "# mine\n",
            "# mine",
            "mode = \"ask\"\n# the last word\n",
            "[sessions]\nkeep_days = 7\n\n# the last word\n",
        ] {
            std::fs::write(&user, original).unwrap();
            save_setting(&user, "tui", "theme", "light").unwrap();
            let text = std::fs::read_to_string(&user).unwrap();
            assert!(text.starts_with(original), "{original:?} -> {text:?}");
            assert!(text.ends_with("\n\n[tui]\ntheme = \"light\"\n"), "{text:?}");
        }
    }

    #[test]
    fn a_file_with_crlf_line_ends_keeps_them() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("config.toml");
        let original = "# mine\r\nmode = \"ask\"\r\n\r\n[tui]\r\ntheme = \"light\"\r\n";
        std::fs::write(&user, original).unwrap();
        save_setting(&user, "tui", "theme", "dark").unwrap();
        let text = std::fs::read_to_string(&user).unwrap();
        assert_eq!(text, original.replace("light", "dark"));
        save_setting(&user, "tui", "mouse", false).unwrap();
        let text = std::fs::read_to_string(&user).unwrap();
        assert_eq!(
            text.matches('\n').count(),
            text.matches("\r\n").count(),
            "{text:?}"
        );
    }

    #[test]
    fn a_setting_is_not_saved_into_a_broken_file() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("config.toml");
        for broken in ["[tui\ntheme = 1\n", "tui = 5\n"] {
            std::fs::write(&user, broken).unwrap();
            assert!(save_setting(&user, "tui", "theme", "light").is_err());
            assert_eq!(std::fs::read_to_string(&user).unwrap(), broken);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_saved_setting_keeps_the_rights_of_the_file() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("config.toml");
        std::fs::write(&user, "").unwrap();
        std::fs::set_permissions(&user, std::fs::Permissions::from_mode(0o640)).unwrap();
        save_setting(&user, "tui", "theme", "light").unwrap();
        let mode = std::fs::metadata(&user).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    #[test]
    fn trusted_projects_of_a_wrong_shape_are_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("config.toml");
        std::fs::write(&user, "trusted_projects = \"x\"\n").unwrap();
        assert!(matches!(
            add_trusted_project(&user, tmp.path(), &ProjectPin::of("")),
            Err(PersistError::Shape { .. })
        ));
        assert_eq!(
            std::fs::read_to_string(&user).unwrap(),
            "trusted_projects = \"x\"\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_user_file_stays_a_link_and_its_target_is_updated() {
        let tmp = tempfile::tempdir().unwrap();
        let dotfiles = tmp.path().join("dotfiles").join("naparnik.toml");
        std::fs::create_dir_all(dotfiles.parent().unwrap()).unwrap();
        std::fs::write(&dotfiles, "# mine\n").unwrap();
        let user = tmp.path().join("config").join("config.toml");
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&dotfiles, &user).unwrap();
        add_trusted_project(&user, tmp.path(), &ProjectPin::of("")).unwrap();
        assert!(
            std::fs::symlink_metadata(&user)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let text = std::fs::read_to_string(&dotfiles).unwrap();
        assert!(text.contains("# mine\n"), "{text}");
        assert!(text.contains("trusted_projects"), "{text}");
    }
}
