//! The command sandbox of a session and of its MCP servers.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use naparnik_core::config::{Dirs, PermissionMode, SandboxSettings, key_file_paths};
use naparnik_core::permissions::Confirmations;
use naparnik_core::sandbox::{self, CommandSandbox, PolicyInputs, SandboxPolicy};

use super::permission_policy;
use crate::context::Context;

/// Protect user settings, the key and its staging file, and any custom key file.
pub(crate) fn protected_files(ctx: &Context) -> Vec<PathBuf> {
    let key = ctx.dirs.default_key_file();
    let mut protected = vec![ctx.dirs.config.clone()];
    if let Ok((target, staging)) = key_file_paths(&key) {
        if target != key {
            protected.push(target);
        }
        protected.push(staging);
    }
    protected.push(key);
    if let Some(file) = &ctx.config.settings.api_key_file {
        protected.push(file.clone());
    }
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
    Arc::new(naparnik_tools::command::command_sandbox(
        settings.mode,
        policy,
    ))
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
    use super::*;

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
