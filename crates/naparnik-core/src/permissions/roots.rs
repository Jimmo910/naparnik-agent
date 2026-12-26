//! The directories a session works in: the project root and those the user added to it
//! (`--add-dir`, `/add-dir`). [`PathGuard`] is the one place that knows them all; the sandbox gets
//! the same directories from what [`PermissionPolicy::add_root`] returns.
//!
//! An added directory counts like the project for the file tools: questions by the mode, git
//! metadata and settings files asked about, secrets refused. Relative rule patterns stay about the
//! project; a path of an added directory is matched as a whole path.

use std::path::{Component, Path, PathBuf};

use super::protected::folded;
use super::{
    PathGuard, PathVerdict, PermissionPolicy, absolute_rule_path, components_under, is_meta_path,
    resolve_path,
};
use crate::rules::text;

/// Why a directory is not added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RootRefusal {
    #[error("{}", text::ROOT_NOT_A_DIR)]
    NotADir,
    /// Not valid Unicode, or control characters: neither the journal nor the sandbox can name it.
    #[error("{}", text::ROOT_BAD_NAME)]
    BadName,
    /// The root of a drive or of the file system.
    #[error("{}", text::ROOT_IS_DRIVE)]
    Drive,
    /// The home directory or a directory above it.
    #[error("{}", text::ROOT_IS_HOME)]
    Home,
    /// A place the program keeps closed, inside one or around one; git metadata, settings.
    #[error("{}", text::ROOT_PROTECTED)]
    Protected,
    #[error("{}", text::ROOT_ALREADY)]
    Already,
}

/// A resolved path as the user and the model read it (Windows: `C:/x`, without `\\?\`).
pub fn shown_root(path: &Path) -> String {
    absolute_rule_path(path)
}

fn is_under(path: &Path, base: &Path) -> bool {
    components_under(path, base).is_some()
}

impl PathGuard {
    /// The directories added to the project, resolved, in the order they were added.
    pub fn extra_roots(&self) -> &[PathBuf] {
        &self.extra
    }

    /// The same protected places for `root` alone, for a walk of it ([`PathGuard::walk_check`]).
    #[must_use]
    pub fn for_root(&self, root: &Path) -> Self {
        Self::new(root, &self.protected)
    }

    /// The guard for work in a copy of the project: `project` is its root there, `copy` the top of
    /// the copy. The original project is closed like a secret, the added directories are outside
    /// again, and a protected directory that contains the copy is closed only around it.
    #[must_use]
    pub fn for_copy(mut self, project: &Path, copy: &Path) -> Self {
        self.extra.clear();
        let original = std::mem::replace(&mut self.root, resolve_path(project, project));
        self.protected.push(original);
        self.copy = Some(resolve_path(copy, copy));
        self
    }

    /// Where a resolved path that is not a secret lands. Every directory that contains it is
    /// asked: a directory added inside or around the project does not open the project's `.git`.
    pub(super) fn place(&self, resolved: &Path, write: bool) -> PathVerdict {
        let mut inside = false;
        for root in std::iter::once(&self.root).chain(&self.extra) {
            let Some(rest) = components_under(resolved, root) else {
                continue;
            };
            if write && is_meta_path(&rest, cfg!(windows)) {
                return PathVerdict::ProjectMeta;
            }
            inside = true;
        }
        if inside {
            PathVerdict::Inside
        } else {
            PathVerdict::Outside
        }
    }

    /// `dir` resolved, if it may be added. `closed`: places the sandbox hides from commands.
    fn check_root(
        &self,
        dir: &Path,
        home: Option<&Path>,
        closed: &[PathBuf],
    ) -> Result<PathBuf, RootRefusal> {
        let real = std::fs::canonicalize(dir).map_err(|_| RootRefusal::NotADir)?;
        if !real.is_dir() {
            return Err(RootRefusal::NotADir);
        }
        if real
            .to_str()
            .is_none_or(|name| name.chars().any(char::is_control))
        {
            return Err(RootRefusal::BadName);
        }
        if real.parent().is_none() {
            return Err(RootRefusal::Drive);
        }
        if home.is_some_and(|home| is_under(&resolve_path(home, home), &real)) {
            return Err(RootRefusal::Home);
        }
        if self.is_closed(&real, closed) {
            return Err(RootRefusal::Protected);
        }
        if self.place(&real, false) == PathVerdict::Inside {
            return Err(RootRefusal::Already);
        }
        Ok(real)
    }

    fn is_closed(&self, real: &Path, closed: &[PathBuf]) -> bool {
        let names: Vec<String> = real
            .components()
            .filter(|part| matches!(part, Component::Normal(_)))
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        // The second name of the whole macOS volume: protected paths are not spelled that way.
        let system = cfg!(target_os = "macos") && real.starts_with("/System");
        system
            || is_meta_path(&names, cfg!(windows))
            || self.check(real, real, false) == PathVerdict::Secret
            || self.protected.iter().chain(closed).any(|place| {
                let (place, real) = (folded(place), folded(real));
                is_under(&place, &real) || is_under(&real, &place)
            })
    }
}

impl PermissionPolicy {
    /// Adds `dir` (absolute) to the project until the session ends and returns it resolved. Only
    /// for what the user asked for: no tool, agent or settings file gets here.
    pub fn add_root(
        &mut self,
        dir: &Path,
        home: Option<&Path>,
        closed: &[PathBuf],
    ) -> Result<PathBuf, RootRefusal> {
        let real = self.guard.check_root(dir, home, closed)?;
        self.guard.extra.push(real.clone());
        Ok(real)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{PermissionMode, PermissionRules};
    use crate::permissions::PolicyDecision;
    use crate::protocol::Risk;
    use crate::tool::PathAccess;

    struct Place {
        _tmp: tempfile::TempDir,
        base: PathBuf,
    }

    /// `proj` (a git project), `lib` (a git project to add), `other`, `home/.ssh`, `data`.
    fn place() -> Place {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        for dir in [
            "proj/.git",
            "proj/src",
            "lib/.git/hooks",
            "lib/src",
            "lib2",
            "other",
            "home/.ssh",
            "home/work",
            "data/sessions",
        ] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
        }
        for file in ["proj/a.rs", "lib/src/b.rs", "lib/.env", "other/c.rs"] {
            std::fs::write(base.join(file), "x").unwrap();
        }
        Place { _tmp: tmp, base }
    }

    fn policy(place: &Place, mode: PermissionMode, rules: &PermissionRules) -> PermissionPolicy {
        let secrets = vec![place.base.join("home/.ssh")];
        PermissionPolicy::new(mode, rules, &place.base.join("proj"), secrets).unwrap()
    }

    fn add(
        policy: &mut PermissionPolicy,
        place: &Place,
        dir: &Path,
    ) -> Result<PathBuf, RootRefusal> {
        let home = place.base.join("home");
        policy.add_root(dir, Some(&home), &[place.base.join("data")])
    }

    fn with_lib(place: &Place, mode: PermissionMode) -> PermissionPolicy {
        let mut policy = policy(place, mode, &PermissionRules::default());
        add(&mut policy, place, &place.base.join("lib")).unwrap();
        policy
    }

    fn check(policy: &PermissionPolicy, place: &Place, path: &str, write: bool) -> PathVerdict {
        let cwd = place.base.join("proj");
        policy.guard().check(Path::new(path), &cwd, write)
    }

    #[test]
    fn an_added_directory_counts_like_the_project() {
        let place = place();
        let policy = with_lib(&place, PermissionMode::AutoEdit);
        for (path, write, verdict) in [
            ("../lib/src/b.rs", false, PathVerdict::Inside),
            ("../lib/new/file.rs", true, PathVerdict::Inside),
            ("../lib", false, PathVerdict::Inside),
            ("../lib/.env", false, PathVerdict::Secret),
            ("../lib/.git/config", true, PathVerdict::ProjectMeta),
            ("../lib/.git/config", false, PathVerdict::Inside),
            (
                "../lib/.naparnik/config.toml",
                true,
                PathVerdict::ProjectMeta,
            ),
            // A name that only begins the same, and what `..` leaves.
            ("../lib2/a.rs", false, PathVerdict::Outside),
            ("../lib/../other/c.rs", false, PathVerdict::Outside),
            ("../lib/../proj/a.rs", true, PathVerdict::Inside),
            ("../lib/../proj/.git/config", true, PathVerdict::ProjectMeta),
        ] {
            assert_eq!(check(&policy, &place, path, write), verdict, "{path}");
        }
    }

    #[test]
    fn questions_in_an_added_directory_follow_the_mode() {
        let place = place();
        let decide = |mode, write: bool| {
            let file = place.base.join("lib/src/b.rs");
            let (tool, risk, access) = if write {
                ("edit_file", Risk::Edit, PathAccess::Write(file))
            } else {
                ("read_file", Risk::ReadOnly, PathAccess::Read(file))
            };
            let policy = with_lib(&place, mode);
            policy.decide(tool, risk, "b.rs", &[access], &place.base.join("proj"))
        };
        for mode in PermissionMode::ALL {
            assert_eq!(decide(mode, false), PolicyDecision::Allow, "{mode}");
        }
        assert_eq!(
            decide(PermissionMode::AutoEdit, true),
            PolicyDecision::Allow
        );
        assert_eq!(decide(PermissionMode::Ask, true), PolicyDecision::ask(None));
        assert!(matches!(
            decide(PermissionMode::Plan, true),
            PolicyDecision::Deny { .. }
        ));
    }

    /// A relative rule is about the project; a whole path names a file of the added directory.
    #[test]
    fn rules_name_files_of_an_added_directory_by_the_whole_path() {
        let place = place();
        let whole = format!("edit_file({}/*)", shown_root(&place.base.join("lib/src")));
        for (rule, denied) in [("edit_file(src/*)", false), (whole.as_str(), true)] {
            let rules = PermissionRules {
                deny: vec![rule.to_owned()],
                ..PermissionRules::default()
            };
            let mut policy = policy(&place, PermissionMode::AutoEdit, &rules);
            add(&mut policy, &place, &place.base.join("lib")).unwrap();
            let paths = [PathAccess::Write(place.base.join("lib/src/b.rs"))];
            let cwd = place.base.join("proj");
            let decision = policy.decide("edit_file", Risk::Edit, "x", &paths, &cwd);
            let refused = matches!(decision, PolicyDecision::Deny { .. });
            assert_eq!(refused, denied, "{rule}: {decision:?}");
        }
    }

    #[test]
    fn places_that_are_never_added() {
        let place = place();
        let mut policy = with_lib(&place, PermissionMode::Ask);
        let base = &place.base;
        let drive = base.ancestors().last().unwrap().to_path_buf();
        for (dir, why) in [
            (base.join("no-such"), RootRefusal::NotADir),
            (base.join("other/c.rs"), RootRefusal::NotADir),
            (drive, RootRefusal::Drive),
            (base.join("home"), RootRefusal::Home),
            (base.clone(), RootRefusal::Home),
            (base.join("home/work/.."), RootRefusal::Home),
            (base.join("home/.ssh"), RootRefusal::Protected),
            (base.join("data"), RootRefusal::Protected),
            (base.join("data/sessions"), RootRefusal::Protected),
            (base.join("lib/.git"), RootRefusal::Protected),
            (base.join("lib/.git/hooks"), RootRefusal::Protected),
            (base.join("proj/src"), RootRefusal::Already),
            (base.join("lib"), RootRefusal::Already),
            (base.join("other/../lib/src"), RootRefusal::Already),
        ] {
            assert_eq!(
                add(&mut policy, &place, &dir),
                Err(why),
                "{}",
                dir.display()
            );
        }
        assert_eq!(policy.guard().extra_roots(), [base.join("lib")]);
        add(&mut policy, &place, &base.join("home/work")).unwrap();
        assert_eq!(policy.guard().extra_roots().len(), 2);
    }

    /// The agent's copy is reviewed as a patch: what is outside it is not the agent's to edit.
    #[test]
    fn a_copy_has_no_added_directories() {
        let place = place();
        let other = place.base.join("other");
        let copy = with_lib(&place, PermissionMode::AutoEdit).for_copy(&other, &other);
        assert!(copy.guard().extra_roots().is_empty());
        assert_eq!(
            check(&copy, &place, "../lib/src/b.rs", true),
            PathVerdict::Outside
        );
    }

    #[cfg(unix)]
    #[test]
    fn links_from_one_directory_to_another() {
        use std::os::unix::fs::symlink;
        let place = place();
        let base = &place.base;
        symlink(base.join("other"), base.join("lib/out")).unwrap();
        symlink(base.join("lib"), base.join("proj/lib")).unwrap();
        symlink(base.join("proj/.git"), base.join("lib/git")).unwrap();
        symlink(base.join("home"), base.join("other/home")).unwrap();
        symlink(base.join("lib/.env"), base.join("proj/env.txt")).unwrap();
        let mut policy = with_lib(&place, PermissionMode::Ask);
        for (path, write, verdict) in [
            // Out of the added directory.
            ("../lib/out/c.rs", false, PathVerdict::Outside),
            ("../lib/out/new.rs", true, PathVerdict::Outside),
            // From the project into it, and `..` after the link is taken there.
            ("lib/src/b.rs", true, PathVerdict::Inside),
            ("lib/../other/c.rs", false, PathVerdict::Outside),
            ("lib/../proj/a.rs", true, PathVerdict::Inside),
            // Into the git metadata and the secrets of the other one.
            ("../lib/git/config", true, PathVerdict::ProjectMeta),
            ("env.txt", false, PathVerdict::Secret),
        ] {
            assert_eq!(check(&policy, &place, path, write), verdict, "{path}");
        }
        // A link to a place that is not added is refused like the place.
        let link = base.join("other/home");
        assert_eq!(add(&mut policy, &place, &link), Err(RootRefusal::Home));
        // A directory replaced by a link after it was added leads outside.
        std::fs::rename(base.join("lib"), base.join("moved")).unwrap();
        symlink(base.join("other"), base.join("lib")).unwrap();
        assert_eq!(
            check(&policy, &place, "../lib/c.rs", false),
            PathVerdict::Outside
        );
    }

    /// Drive letters, separators, case, the `\\?\` prefix, trailing dots.
    #[cfg(windows)]
    #[test]
    fn windows_spellings_of_an_added_directory() {
        let place = place();
        let policy = with_lib(&place, PermissionMode::Ask);
        let lib = shown_root(&place.base.join("lib"));
        assert!(!lib.contains('\\'), "{lib}");
        let back = lib.replace('/', "\\");
        for (path, write, verdict) in [
            (format!("{lib}/src/b.rs"), true, PathVerdict::Inside),
            (format!("{back}\\src\\b.rs"), true, PathVerdict::Inside),
            (format!(r"\\?\{back}\src\b.rs"), true, PathVerdict::Inside),
            (
                format!("{}/NEW.RS", lib.to_uppercase()),
                true,
                PathVerdict::Inside,
            ),
            (
                format!("{lib}/.git./config"),
                true,
                PathVerdict::ProjectMeta,
            ),
            (format!("{lib}/../lib2/a.rs"), false, PathVerdict::Outside),
        ] {
            assert_eq!(check(&policy, &place, &path, write), verdict, "{path}");
        }
        let mut policy = policy;
        for drive in [r"C:\", "C:/", r"\\?\C:\"] {
            let refused = add(&mut policy, &place, Path::new(drive));
            assert_eq!(refused, Err(RootRefusal::Drive), "{drive}");
        }
    }
}
