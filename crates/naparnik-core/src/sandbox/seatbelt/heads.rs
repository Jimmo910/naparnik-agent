//! Directories that already hold a file named `HEAD` outside every `.git` (bare
//! repository test fixtures). The profile denies writing any file named `HEAD`, but such a
//! directory needs none: a command could write a `config` beside it (`core.fsmonitor` naming a
//! program) and the user's next git there would run it, or move the directory to where the user
//! runs git. So at the first command (and again after the program's own edits, a command run
//! without the sandbox, or [`SCAN_REUSES`] commands) the git roots are walked for them
//! ([`git::head_dirs`], under the scan limits; past them every command is refused), and for each
//! such directory the profile gets literal rules:
//! - its [`GIT_WRITE_DENY`] entries (`config`, `commondir`, `hooks/`, ...) cannot be written, as in
//!   a `.git`, with the directories on the way to a deeper entry (`info`);
//! - it and every directory above it up to its write root cannot be renamed or removed (a
//!   `literal` rule on a directory: its contents stay writable).
//!
//! The walk covers [`SandboxPolicy::git_roots`]. Separate Git directories in
//! write roots get the same rules, including a worktree's common directory.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use super::filters;
use crate::sandbox::git::{self, GIT_WRITE_DENY};
use crate::sandbox::scan_cache::SCAN_REUSES;
use crate::sandbox::{SandboxError, SandboxPolicy, ScanLimits};

/// Profile parameters: entries denied inside a directory with `HEAD`, directories kept.
const PARAM_HEAD_DENY: &str = "HEAD_DIR_DENY_";
const PARAM_HEAD_KEEP: &str = "HEAD_DIR_KEEP_";

/// A walk's result and how many more commands it serves.
type Walked = (Result<Vec<PathBuf>, SandboxError>, usize);

/// The session's walk for directories with a `HEAD`, reused for [`SCAN_REUSES`] commands.
#[derive(Debug, Default)]
pub struct HeadDirs {
    state: Mutex<Option<Walked>>,
}

impl HeadDirs {
    /// The directories with a `HEAD` and the separate Git directories of `policy`.
    pub fn get(&self, policy: &SandboxPolicy) -> Result<Vec<PathBuf>, SandboxError> {
        if policy.git_roots.is_empty() {
            return Ok(Vec::new());
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((result, uses_left)) = state.as_mut().filter(|(_, left)| *left > 0) {
            *uses_left -= 1;
            return result.clone();
        }
        let result = git::profile_dirs(
            &policy.git_roots,
            ScanLimits::default(),
            policy.directory_probe,
            Some(policy),
        );
        *state = match &result {
            Err(error) if error.retry_scan() => None,
            _ => Some((result.clone(), SCAN_REUSES)),
        };
        result
    }

    /// Forget the walk: the next command walks again.
    pub fn invalidate(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// The paths to deny inside `dir` (subpath: [`GIT_WRITE_DENY`]) and the directories on the way
/// to a deeper entry (literal).
fn denied_inside(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut trees = Vec::new();
    let mut ways = Vec::new();
    for entry in GIT_WRITE_DENY {
        let path = dir.join(entry);
        for way in path.ancestors().skip(1) {
            if way == dir {
                break;
            }
            if !ways.iter().any(|w: &PathBuf| w == way) {
                ways.push(way.to_path_buf());
            }
        }
        trees.push(path);
    }
    (trees, ways)
}

/// The rules for `dirs` (directories with a `HEAD`) in a profile of `policy`, recording the
/// parameters; empty when there are none.
pub fn rules(
    policy: &SandboxPolicy,
    dirs: &[PathBuf],
    params: &mut Vec<(String, String)>,
) -> Result<String, SandboxError> {
    let mut deny = Vec::new();
    let mut keep: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        let (trees, ways) = denied_inside(dir);
        deny.extend(trees);
        keep.extend(ways);
        let Some(root) = policy
            .write_roots
            .iter()
            .filter(|root| dir.starts_with(root))
            .min_by_key(|root| root.components().count())
        else {
            continue;
        };
        for up in dir.ancestors() {
            if !keep.iter().any(|k| k == up) {
                keep.push(up.to_path_buf());
            }
            if up == root.as_path() {
                break;
            }
        }
    }
    let mut text = String::new();
    if !deny.is_empty() {
        let deny = filters("subpath", PARAM_HEAD_DENY, &deny, params)?;
        text.push_str(&format!("(deny file-write*{deny})\n"));
    }
    if !keep.is_empty() {
        let keep = filters("literal", PARAM_HEAD_KEEP, &keep, params)?;
        text.push_str(&format!("(deny file-write*{keep})\n"));
    }
    Ok(text)
}

// Seatbelt rules use Unix absolute paths; run these fixtures on Linux and macOS.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::sandbox::seatbelt::{profile_arguments, profile_with};

    #[test]
    fn git_links_have_the_same_targets_above_and_inside_a_checkout() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let temp = fs::canonicalize(tmp.path()).unwrap();
        let main = temp.join("main");
        let sub = main.join("src");
        let entry = main.join(".git");
        let store = temp.join("store");
        let pointer = temp.join("other/files/pointer");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(pointer.parent().unwrap()).unwrap();
        fs::write(&pointer, "gitdir: ../store\n").unwrap();
        let check = |expected: &[PathBuf]| {
            for root in [&main, &sub] {
                let policy = SandboxPolicy {
                    temp_dir: temp.clone(),
                    write_roots: vec![temp.clone()],
                    git_roots: vec![root.clone()],
                    ..SandboxPolicy::default()
                };
                assert_eq!(HeadDirs::default().get(&policy).unwrap(), expected);
            }
        };
        symlink(&store, &entry).unwrap();
        check(&[]);
        fs::create_dir(&store).unwrap();
        check(std::slice::from_ref(&store));
        fs::rename(&entry, temp.join("saved")).unwrap();
        symlink(&pointer, &entry).unwrap();
        check(std::slice::from_ref(&store));
    }

    #[test]
    fn submodules_and_inner_worktrees_share_the_name_rules() {
        use std::fs;

        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let policy = SandboxPolicy {
            project_root: root.clone(),
            git_roots: vec![root.clone()],
            write_roots: vec![root.clone()],
            ..SandboxPolicy::default()
        };
        let size = || {
            let dirs = HeadDirs::default().get(&policy).unwrap();
            let profile = profile_with(&policy, &dirs).unwrap();
            let rules = profile.text.matches("(deny ").count();
            let args = profile_arguments("sandbox-exec", profile, &[]);
            let bytes = args.iter().map(|arg| arg.len() + 1).sum::<usize>();
            (dirs.len(), rules, args.len(), bytes)
        };
        let baseline = size();
        assert_eq!(baseline.0, 0);
        let checkout = |name: &str, dir: &str| {
            let tree = root.join(name);
            fs::create_dir(&tree).unwrap();
            fs::create_dir_all(root.join(".git").join(dir)).unwrap();
            fs::write(tree.join(".git"), format!("gitdir: ../.git/{dir}\n")).unwrap();
        };
        for i in 0..1_500 {
            checkout(&format!("sub{i}"), &format!("modules/sub{i}"));
        }
        checkout("copy", "worktrees/topic");
        fs::write(root.join(".git/worktrees/topic/commondir"), "../..\n").unwrap();
        assert_eq!(size(), baseline);

        checkout("other", "store");
        let dirs = HeadDirs::default().get(&policy).unwrap();
        assert_eq!(dirs, [root.join(".git/store")]);
    }

    #[test]
    fn a_common_directory_in_the_write_roots_gets_git_rules() {
        use std::fs;

        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let project = base.join("project");
        let temp = base.join("tmp");
        let shared = temp.join("shared");
        let own = shared.join("worktrees/topic");
        fs::create_dir(&project).unwrap();
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("commondir"), "../..\n").unwrap();
        fs::write(
            project.join(".git"),
            "gitdir: ../tmp/shared/worktrees/topic\n",
        )
        .unwrap();
        let mut policy = SandboxPolicy {
            git_roots: vec![project.clone()],
            write_roots: vec![project],
            ..SandboxPolicy::default()
        };
        let cache = HeadDirs::default();
        assert!(cache.get(&policy).unwrap().is_empty());
        policy.write_roots.push(temp);
        cache.invalidate();
        let dirs = cache.get(&policy).unwrap();
        assert!(dirs.contains(&shared));
        let limits = ScanLimits {
            max_found: 0,
            ..ScanLimits::default()
        };
        assert_eq!(
            git::profile_dirs(&policy.git_roots, limits, None, Some(&policy)).unwrap(),
            dirs
        );
        let mut params = Vec::new();
        rules(&policy, &dirs, &mut params).unwrap();
        let closed = |key: &str, path: &Path| {
            params
                .iter()
                .any(|(k, v)| k.starts_with(key) && Path::new(v) == path)
        };
        assert!(closed(PARAM_HEAD_DENY, &shared.join("config")));
        assert!(closed(PARAM_HEAD_KEEP, &shared));
    }

    /// The rules of two fixtures: their git entries denied (with `info` on the way), each
    /// fixture and the directories above it up to the write root kept, once each.
    #[test]
    fn rules_cover_the_entries_and_the_way_up() {
        let policy = SandboxPolicy {
            write_roots: vec![PathBuf::from("/p"), PathBuf::from("/p/w")],
            ..SandboxPolicy::default()
        };
        let dirs = [PathBuf::from("/p/f/a.git"), PathBuf::from("/p/f/b")];
        let mut params = Vec::new();
        let text = rules(&policy, &dirs, &mut params).unwrap();
        let values = |prefix: &str| -> Vec<String> {
            params
                .iter()
                .filter(|(k, _)| k.starts_with(prefix))
                .map(|(_, v)| v.clone())
                .collect()
        };
        let deny = values(PARAM_HEAD_DENY);
        assert_eq!(deny.len(), 2 * GIT_WRITE_DENY.len());
        for expected in ["/p/f/a.git/config", "/p/f/b/hooks", "/p/f/b/sequencer"] {
            assert!(deny.iter().any(|d| d == expected), "{expected}: {deny:?}");
        }
        assert_eq!(
            values(PARAM_HEAD_KEEP),
            [
                "/p/f/a.git/info",
                "/p/f/a.git",
                "/p/f",
                "/p",
                "/p/f/b/info",
                "/p/f/b"
            ]
        );
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(
            text.contains("(subpath (param \"HEAD_DIR_DENY_0\"))"),
            "{text}"
        );
        assert!(
            text.contains("(literal (param \"HEAD_DIR_KEEP_0\"))"),
            "{text}"
        );
        assert!(rules(&policy, &[], &mut Vec::new()).unwrap().is_empty());
    }
}
