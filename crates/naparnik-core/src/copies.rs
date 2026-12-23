//! The copies of a project a whole session works in (`--worktree`): `<data>/worktrees/<id>/<name>`,
//! `<id>` being the hash of the path of the original. The file [`ORIGINAL`] beside the copies names
//! the original: its trust, "always" rules, own rules and input history hold in the copies too,
//! while the journals are those of the copy, so `resume` finds them there.
//!
//! What a directory outside the program's own one says about itself does not count: a repository
//! could claim to be the copy of a trusted project.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::Dirs;
use crate::config::personal::project_hash;
use crate::session::create_private_dir;

const COPIES: &str = "worktrees";
/// No copy has a name with a dot in front.
const ORIGINAL: &str = ".original";
/// Short: on Windows every character of the path counts.
const ID_LEN: usize = 16;

fn id(original: &Path) -> io::Result<String> {
    let mut hash = project_hash(original)?;
    hash.truncate(ID_LEN);
    Ok(hash)
}

/// The resolved directory `root` lies in. `root` itself may be gone: a session outlives its copy.
fn resolved_parent(root: &Path) -> Option<PathBuf> {
    match root.canonicalize() {
        Ok(root) => root.parent().map(Path::to_path_buf),
        Err(e) if e.kind() == io::ErrorKind::NotFound => root.parent()?.canonicalize().ok(),
        Err(_) => None,
    }
}

/// The original of the project at `root`, if that is a copy in the program's directory `data`, or
/// was one.
pub(crate) fn original_in(data: &Path, root: &Path) -> Option<PathBuf> {
    let copies = resolved_parent(root)?;
    if copies.parent()? != data.join(COPIES).canonicalize().ok()? {
        return None;
    }
    let original = PathBuf::from(fs::read_to_string(copies.join(ORIGINAL)).ok()?);
    let named = copies.file_name()?.to_str()? == id(&original).ok()?;
    named.then_some(original)
}

impl Dirs {
    /// The original of the project at `root` when that is a copy for a session.
    pub fn copied_from(&self, root: &Path) -> Option<PathBuf> {
        original_in(&self.data, root)
    }

    /// The project whose trust, rules and input history count at `root`: the original of a copy,
    /// else `root` itself.
    pub fn original(&self, root: &Path) -> PathBuf {
        self.copied_from(root).unwrap_or_else(|| root.to_path_buf())
    }

    /// Where the copies of `original` lie; makes nothing.
    pub fn copies(&self, original: &Path) -> io::Result<PathBuf> {
        Ok(self.data.join(COPIES).join(id(original)?))
    }

    /// [`Self::copies`], made and marked with its original.
    pub fn open_copies(&self, original: &Path) -> io::Result<PathBuf> {
        let dir = self.copies(original)?;
        create_private_dir(&dir)?;
        let (mark, path) = (dir.join(ORIGINAL), original.to_str());
        let path = path.ok_or(io::ErrorKind::InvalidInput)?;
        // Another session may be reading it.
        if fs::read_to_string(&mark).ok().as_deref() != Some(path) {
            fs::write(mark, path)?;
        }
        Ok(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        LoadOptions, LoadedConfig, SettingsLayer, add_project_allow_rule, load,
        project_config_file, save_trust,
    };
    use crate::permissions::{PathGuard, PathVerdict};

    const SETTINGS: &str = "[permissions]\nallow = [\"edit_file\"]\n";

    struct Place {
        _tmp: tempfile::TempDir,
        dirs: Dirs,
        original: PathBuf,
        copy: PathBuf,
    }

    fn project(root: &Path) {
        let file = project_config_file(root);
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, SETTINGS).unwrap();
    }

    impl Place {
        /// The settings and the data share one directory, as on macOS and Windows.
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let dirs = Dirs::from_bases(tmp.path(), tmp.path());
            let original = tmp.path().join("проект");
            project(&original);
            let copy = dirs.open_copies(&original).unwrap().join("fix");
            project(&copy);
            Self {
                _tmp: tmp,
                dirs,
                original,
                copy,
            }
        }

        fn load(&self, cwd: &Path) -> LoadedConfig {
            load(LoadOptions {
                dirs: &self.dirs,
                cwd,
                env: &std::collections::HashMap::new(),
                args: &SettingsLayer::default(),
                trust_project: false,
            })
            .unwrap()
        }

        fn trust(&self, root: &Path, yes: bool) {
            let pin = self.load(root).project_pin;
            save_trust(&self.dirs.user_config_file(), root, &pin, yes).unwrap();
        }
    }

    #[test]
    fn a_copy_knows_its_original_and_nothing_else_is_one() {
        let place = Place::new();
        let dirs = &place.dirs;
        assert_eq!(dirs.copied_from(&place.copy), Some(place.original.clone()));
        assert_eq!(dirs.copied_from(&place.original), None);
        assert_eq!(dirs.original(&place.original), place.original);
        assert_eq!(dirs.copied_from(&place.copy.join(".git")), None);
        assert_eq!(dirs.copied_from(&place.copy.join("gone")), None);
        // Its sessions are still there when the copy is gone.
        let gone = place.copy.with_file_name("gone");
        assert_eq!(dirs.copied_from(&gone), Some(place.original.clone()));
        // The same tree outside the program's directory, and a mark that names another project.
        let elsewhere = Dirs::from_bases(&place.original, &place.original);
        assert_eq!(elsewhere.copied_from(&place.copy), None);
        let mark = place.copy.parent().unwrap().join(ORIGINAL);
        fs::write(mark, place.copy.to_str().unwrap()).unwrap();
        assert_eq!(dirs.copied_from(&place.copy), None);
    }

    #[test]
    fn the_answers_about_the_original_hold_for_the_same_settings_only() {
        let place = Place::new();
        assert!(!place.load(&place.copy).project_trusted);
        place.trust(&place.original, true);
        add_project_allow_rule(&place.dirs, &place.original, "read_file").unwrap();
        let config = place.load(&place.copy);
        assert!(config.project_trusted);
        assert_eq!(
            config.settings.permissions.allow,
            ["read_file", "edit_file"]
        );

        let changed = format!("{SETTINGS}deny = [\"web_fetch\"]\n");
        fs::write(project_config_file(&place.copy), changed).unwrap();
        let config = place.load(&place.copy);
        assert!(!config.project_trusted && config.trust_change.is_some());
        // An answer given in the copy is about the copy.
        place.trust(&place.copy, true);
        assert!(place.load(&place.copy).project_trusted);
        assert!(place.load(&place.original).project_trusted);
        fs::write(project_config_file(&place.copy), SETTINGS).unwrap();
        place.trust(&place.original, false);
        assert!(place.load(&place.copy).project_declined);
    }

    /// The program's directory stays closed around the copy.
    #[test]
    fn the_path_guard_opens_the_copy_alone() {
        let place = Place::new();
        let own = &place.dirs.config;
        let guard = PathGuard::new(&place.copy, &[own.clone(), own.join("api_key")]);
        let check = |path: &Path| guard.check(path, &place.copy, true);
        assert_eq!(check(Path::new("a.rs")), PathVerdict::Inside);
        assert_eq!(check(&own.join("api_key")), PathVerdict::Secret);
        let beside = place.copy.parent().unwrap();
        assert_eq!(check(&beside.join("other/a.rs")), PathVerdict::Secret);
        // A project that merely lies there is not opened.
        let plain = own.join("plain");
        fs::create_dir_all(&plain).unwrap();
        let guard = PathGuard::new(&plain, std::slice::from_ref(own));
        assert_eq!(
            guard.check(Path::new("a.rs"), &plain, true),
            PathVerdict::Secret
        );
    }
}
