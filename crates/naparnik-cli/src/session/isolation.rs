//! The command sandbox of a session and of its MCP servers.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use naparnik_core::config::{Dirs, PermissionMode, SandboxSettings};
use naparnik_core::permissions::Confirmations;
use naparnik_core::sandbox::{self, CommandSandbox, PolicyInputs, SandboxPolicy};

use super::permission_policy;
use crate::context::Context;

/// Protect user settings, the budget reading and the paths of both keys.
pub(crate) fn protected_files(ctx: &Context) -> Vec<PathBuf> {
    let mut protected = vec![ctx.dirs.config.clone(), ctx.dirs.budget_file()];
    #[cfg(target_os = "macos")]
    protected.extend(naparnik_tools::command::Activity::directory());
    let configured = ctx.config.settings.api_key_file.as_deref();
    protected.extend(ctx.dirs.protected_key_files(configured));
    protected
}

/// The command sandbox for this project and settings (`[sandbox]`): the policy and the backend
/// of this OS, probed once. Used by a session and by `naparnik doctor`.
/// `added`: the directories added to the project ([`permission_policy`]); `shown`: more that
/// commands see ([`SandboxPolicy::show_dir`]).
pub(crate) fn command_sandbox(
    ctx: &Context,
    added: &[PathBuf],
    shown: Vec<PathBuf>,
) -> Arc<CommandSandbox> {
    // Before the policy: only an existing directory is protected from the first command. Not
    // creating it leaves that gap; the session reports its own errors with these directories.
    let _ = sandbox::create_program_dirs(&ctx.dirs);
    let settings = &ctx.config.settings.sandbox;
    let protected = protected_files(ctx);
    let mut policy = sandbox_policy(&ctx.dirs, settings, &protected, &ctx.config.project_root);
    for dir in added {
        policy.add_root(dir, sandbox::home_dir().as_deref());
    }
    let original = ctx.dirs.copied_from(&ctx.config.project_root);
    if let Some(original) = original.and_then(|dir| dir.canonicalize().ok())
        && !added.iter().any(|dir| original.starts_with(dir))
    {
        close_original(&mut policy, &original, added);
    }
    // Last: a closed place is not shown.
    shown.into_iter().for_each(|dir| policy.show_dir(dir));
    let mut sandbox = naparnik_tools::command::command_sandbox(settings.mode, policy);
    sandbox.marker_warning = Arc::clone(&ctx.marker_warning);
    Arc::new(sandbox)
}

/// For work in a copy of the repository `original` (its top): it is read-only, also inside the
/// temp directory or a `writable` one, and only its `.git` can be read: the copy needs it, and the
/// secrets of the project stay hidden. The directories the user `added` (resolved) stay open. With one
/// in an original that lies in a write root, commands only read it: the whole original has to be
/// closed there, or they could make new files beside it, and the backends open nothing inside a
/// read-only directory.
pub(crate) fn close_original(policy: &mut SandboxPolicy, original: &Path, added: &[PathBuf]) {
    let original = original.canonicalize();
    let Ok(original) = original else { return };
    let git = original.join(".git");
    hide_around(policy, &original, &git, added);
    let holds_added = added.iter().any(|dir| dir.starts_with(&original));
    let in_write_root = policy
        .write_roots
        .iter()
        .any(|root| original.starts_with(root));
    let read_only = if holds_added && !in_write_root {
        &git
    } else {
        &original
    };
    policy.write_deny.push(read_only.clone());
    policy.delete_deny.push(original);
}

/// Hides what is in `dir`, but `git`, the `added` directories and the way to them.
fn hide_around(policy: &mut SandboxPolicy, dir: &Path, git: &Path, added: &[PathBuf]) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        // A link is left out: a backend would hide its target.
        let link = entry.file_type().is_ok_and(|kind| kind.is_symlink());
        if link || path == git || added.contains(&path) {
            continue;
        }
        if added.iter().any(|dir| dir.starts_with(&path)) {
            hide_around(policy, &path, git, added);
        } else {
            policy.read_deny.push(path);
        }
    }
}

/// The sandbox of the MCP servers with `sandbox = true`: the rules of [`command_sandbox`] and the
/// directories of `--add-dir`, but one of their own. They live longer than a session that `/resume`
/// replaces, and what they do must not count as work of the session's commands.
/// `shown`: the working directories the user gave them.
pub(crate) fn server_sandbox(ctx: &Context, shown: Vec<PathBuf>) -> Arc<CommandSandbox> {
    let policy = permission_policy(ctx, PermissionMode::Plan, Confirmations::Normal);
    // The start of the session reports a directory that cannot be added.
    let added = policy.map(|policy| policy.guard().extra_roots().to_vec());
    command_sandbox(ctx, &added.unwrap_or_default(), shown)
}

/// The sandbox policy of these settings for the project at `project_root`.
pub(crate) fn sandbox_policy(
    dirs: &Dirs,
    settings: &SandboxSettings,
    protected_files: &[PathBuf],
    project_root: &Path,
) -> SandboxPolicy {
    SandboxPolicy::build(PolicyInputs {
        project_root,
        home: sandbox::home_dir().as_deref(),
        dirs,
        protected_files,
        temp_dir: &std::env::temp_dir(),
        settings,
    })
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "macos")]
    #[test]
    fn the_sandbox_includes_the_private_command_directory() {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(root.path(), "https://example.org", "test-only").unwrap();
        let protected = protected_files(&ctx);
        let policy = sandbox_policy(
            &ctx.dirs,
            &ctx.config.settings.sandbox,
            &protected,
            &ctx.cwd,
        );
        assert!(
            policy
                .read_deny
                .contains(&naparnik_tools::command::Activity::directory().unwrap())
        );
    }

    use super::*;
    use naparnik_core::permissions::PolicyDecision;
    use naparnik_core::protocol::Risk;
    use naparnik_core::refusal::DenyReason;
    use naparnik_core::tool::PathAccess;

    #[test]
    fn the_budget_file_is_private_to_the_program() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let root = ctx.config.project_root.canonicalize().unwrap();
        ctx.dirs.data = root.join("data");
        std::fs::create_dir(&ctx.dirs.data).unwrap();
        let file = ctx.dirs.data.join("budget.json");
        let protected = protected_files(&ctx);
        assert!(protected.contains(&file));
        let sandbox = sandbox_policy(&ctx.dirs, &ctx.config.settings.sandbox, &protected, &root);
        assert!(sandbox.read_deny.iter().any(|dir| file.starts_with(dir)));
        let policy =
            permission_policy(&ctx, PermissionMode::FullAuto, Confirmations::SkipAll).unwrap();
        for access in [PathAccess::Read(file.clone()), PathAccess::Write(file)] {
            let decision = policy.decide("file", Risk::Edit, "budget", &[access], &root);
            assert!(matches!(
                decision,
                PolicyDecision::Deny {
                    reason: DenyReason::SecretFile(_)
                }
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn protected_key_paths_are_resolved() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let config = &ctx.dirs.config;
        std::fs::create_dir_all(config).unwrap();
        let root = &ctx.config.project_root;
        std::fs::create_dir(root.join("nested")).unwrap();
        std::os::unix::fs::symlink(root.join("nested"), config.join("dir")).unwrap();
        std::os::unix::fs::symlink("dir/../personal", ctx.dirs.default_key_file()).unwrap();
        let files = protected_files(&ctx);
        let policy = sandbox_policy(&ctx.dirs, &ctx.config.settings.sandbox, &files, root);
        let target = root.canonicalize().unwrap().join("personal");
        assert!(policy.read_deny.contains(&target));
        let staged = target.with_added_extension("naparnik-new");
        assert!(policy.read_deny.contains(&staged));
    }

    #[cfg(unix)]
    #[test]
    fn the_session_protects_every_link_to_the_key() {
        use naparnik_core::permissions::PathGuard;
        use naparnik_core::sandbox::SandboxError;
        use naparnik_core::sandbox::bwrap::refuse_protected_symlinks;
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let root = ctx.config.project_root.canonicalize().unwrap();
        let first = root.join("first");
        let second = root.join("sub/second");
        let target = root.join("personal");
        std::fs::create_dir_all(&ctx.dirs.config).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        symlink(&first, ctx.dirs.default_key_file()).unwrap();
        symlink("sub/second", &first).unwrap();
        symlink("../personal", &second).unwrap();

        for saved in [false, true] {
            if saved {
                std::fs::write(&target, "fake-saved").unwrap();
            }
            let files = protected_files(&ctx);
            let guard = PathGuard::new(&root, &files);
            let walk = guard.walk_check();
            let policy = SandboxPolicy::build(PolicyInputs {
                project_root: &root,
                home: None,
                dirs: &ctx.dirs,
                protected_files: &files,
                temp_dir: &root.join("tmp"),
                settings: &ctx.config.settings.sandbox,
            });
            for link in [&first, &second] {
                assert!(files.contains(link));
                assert!(walk(link.strip_prefix(&root).unwrap()));
                assert!(guard.is_protected(link, &root));
                assert!(policy.symlink_free.contains(link));
                assert!(policy.read_deny.contains(link));
            }
            assert!(policy.read_deny.contains(&target));
            assert!(guard.is_protected(&target, &root));
            assert!(!walk(Path::new("sub/other")));
            assert!(matches!(
                refuse_protected_symlinks(&policy),
                Err(SandboxError::ProtectedSymlink(path)) if path == first
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_session_allows_cleanup_of_key_companions() {
        use naparnik_core::sandbox::bwrap::Baseline;

        let tmp = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let root = &ctx.config.project_root;
        let target = root.join("personal");
        let staged = target.with_added_extension("naparnik-new");
        let pending = target.with_added_extension("naparnik-tmp");
        let lock = target.with_added_extension("naparnik-lock");
        std::fs::create_dir_all(&ctx.dirs.config).unwrap();
        let key = ctx.dirs.default_key_file();
        std::os::unix::fs::symlink(&target, &key).unwrap();
        std::fs::write(&staged, "fake-partial").unwrap();
        std::fs::write(&pending, "fake-pending").unwrap();
        std::fs::write(&lock, "").unwrap();
        let files = protected_files(&ctx);
        // As with a settings directory outside the project, only the target is in a write root.
        let policy = SandboxPolicy::build(PolicyInputs {
            project_root: root,
            home: None,
            dirs: &ctx.dirs,
            protected_files: &files,
            temp_dir: &root.join("tmp"),
            settings: &ctx.config.settings.sandbox,
        });
        let baseline = Baseline::default();
        baseline.record(&policy);
        assert!(policy.read_deny.contains(&staged.canonicalize().unwrap()));
        assert!(policy.read_deny.contains(&pending.canonicalize().unwrap()));
        assert!(policy.read_deny.contains(&lock.canonicalize().unwrap()));
        std::fs::remove_file(pending).unwrap();
        assert_eq!(baseline.check(&policy), Ok(()));
        naparnik_core::config::remove_key_file(&key).unwrap();
        assert!(!staged.exists() && !target.exists());
        assert_eq!(baseline.check(&policy), Ok(()));
        std::fs::remove_file(lock).unwrap();
        assert_eq!(baseline.check(&policy), Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn the_session_tracks_the_published_key_and_other_protected_files() {
        use naparnik_core::sandbox::bwrap::Baseline;

        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let root = &ctx.config.project_root;
        let target = root.join("personal");
        let staged = target.with_added_extension("naparnik-new");
        let other = root.join("separate.naparnik-new");
        std::fs::create_dir_all(&ctx.dirs.config).unwrap();
        std::os::unix::fs::symlink(&target, ctx.dirs.default_key_file()).unwrap();
        std::fs::write(&staged, "fake-partial").unwrap();
        std::fs::write(&other, "fake-other").unwrap();
        ctx.config.settings.api_key_file = Some(other.clone());
        let files = protected_files(&ctx);
        let policy = sandbox_policy(&ctx.dirs, &ctx.config.settings.sandbox, &files, root);
        let baseline = Baseline::default();
        baseline.record(&policy);
        assert!(policy.read_deny.contains(&staged.canonicalize().unwrap()));
        std::fs::rename(&staged, &target).unwrap();
        assert_eq!(baseline.check(&policy), Ok(()));
        assert!(policy.read_deny.contains(&target.canonicalize().unwrap()));
        std::fs::remove_file(other).unwrap();
        assert!(baseline.check(&policy).is_err());
    }

    #[test]
    fn a_command_naming_the_consent_file_is_denied_even_with_an_allow_rule() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let mut policy =
            permission_policy(&ctx, PermissionMode::FullAuto, Confirmations::SkipAll).unwrap();
        policy.add_allow_rule("run_command").unwrap();
        for command in [
            "echo text > attachment-consent.toml",
            "Set-Content $path/ATTACHMENT-CONSENT.toml text",
            "git grep attachment-consent.toml",
        ] {
            let decision = policy.decide("run_command", Risk::Execute, command, &[], &ctx.cwd);
            assert!(matches!(decision, PolicyDecision::Deny { .. }));
        }
    }

    #[test]
    fn consent_in_relative_settings_stays_private_in_every_mode_and_agent_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let env = std::collections::HashMap::from([
            (
                "NAPARNIK_CONFIG_DIR".to_owned(),
                "local-settings".to_owned(),
            ),
            ("NAPARNIK_DATA_DIR".to_owned(), "local-data".to_owned()),
        ]);
        ctx.dirs = Dirs::system(&env).unwrap();
        let config = std::env::current_dir().unwrap().join("local-settings");
        let root = &ctx.config.project_root;
        let copy = tmp.path().join("copy");
        std::fs::create_dir(&copy).unwrap();
        let files = protected_files(&ctx);
        for project in [root, &copy] {
            let sandbox = sandbox_policy(&ctx.dirs, &ctx.config.settings.sandbox, &files, project);
            assert!(sandbox.read_deny.contains(&config));
            assert!(sandbox.delete_deny.contains(&config));
        }
        use PermissionMode::{Ask, AutoEdit, FullAuto, Plan};
        for mode in [Ask, AutoEdit, Plan, FullAuto] {
            for prompts in [Confirmations::Normal, Confirmations::SkipAll] {
                let policy = permission_policy(&ctx, mode, prompts).unwrap();
                let agent = policy.clone().for_copy(&copy, &copy);
                for (policy, cwd) in [(&policy, root), (&agent, &copy)] {
                    for name in [
                        "attachment-consent.toml",
                        "attachment-consent.toml.lock",
                        "attachment-consent.toml.withdraw",
                    ] {
                        let write = [PathAccess::Write(config.join(name))];
                        let decision = policy.decide("write_file", Risk::Edit, name, &write, cwd);
                        assert!(matches!(
                            decision,
                            PolicyDecision::Deny {
                                reason: DenyReason::SecretFile(_)
                            }
                        ));
                    }
                }
            }
        }
    }

    /// `--worktree` with `--add-dir <original>/docs/api`: what the user added is open, the rest of
    /// the original is not.
    #[test]
    fn an_added_directory_of_the_original_stays_open() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().canonicalize().unwrap();
        for dir in [".git", "src", "docs/api/v1", "docs/internal"] {
            std::fs::create_dir_all(original.join(dir)).unwrap();
        }
        std::fs::write(original.join("docs/plan.txt"), "x").unwrap();
        let closed_in = |write_roots: &[PathBuf], added: &[PathBuf]| {
            let mut policy = SandboxPolicy::default();
            policy.write_roots.extend_from_slice(write_roots);
            close_original(&mut policy, &original, added);
            policy.read_deny.sort();
            (policy.read_deny, policy.write_deny)
        };
        let closed = |added: &[PathBuf]| closed_in(&[], added);
        let places = |names: &[&str]| -> Vec<PathBuf> {
            names.iter().map(|name| original.join(name)).collect()
        };

        let (hidden, read_only) = closed(&[]);
        assert_eq!(hidden, places(&["docs", "src"]));
        assert_eq!(read_only, std::slice::from_ref(&original));

        let (hidden, read_only) = closed(&places(&["docs/api"]));
        assert_eq!(hidden, places(&["docs/internal", "docs/plan.txt", "src"]));
        assert_eq!(read_only, places(&[".git"]));

        let (hidden, _) = closed(&places(&["docs", "src"]));
        assert!(hidden.is_empty(), "{hidden:?}");

        // The original in a write root: with the added directory open only for reading, no new
        // file can appear beside it.
        let above = [original.parent().unwrap().to_path_buf()];
        let (hidden, read_only) = closed_in(&above, &places(&["docs/api"]));
        assert_eq!(hidden, places(&["docs/internal", "docs/plan.txt", "src"]));
        assert_eq!(read_only, std::slice::from_ref(&original));
    }
}
