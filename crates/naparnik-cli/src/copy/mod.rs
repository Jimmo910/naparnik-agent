//! `--worktree [name]`: the session works in a copy of the repository on a branch of its own
//! ([`naparnik_tools::worktree::named`]). Everything else sees an ordinary project in another
//! directory; whose trust and rules it has is said in [`naparnik_core::copies`].

pub(crate) mod text;

#[cfg(test)]
mod tests;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{anyhow, bail};
use naparnik_core::config::{Dirs, SettingsLayer, SystemEnv, find_project_root};
use naparnik_core::session::{SessionLock, new_session_id};
use naparnik_tools::worktree::named::{self, Named};
use naparnik_tools::worktree::{self, Closed, Error};

use crate::agents;
use crate::cli::Cli;
use crate::context::{Context, load_config};
use crate::session::sandbox_policy;
use crate::signals;
use crate::text as common;

/// A copy with more files than this is warned about.
const MANY_FILES: usize = 20_000;

/// One run in a named copy may switch sessions. Each leaves its final write roots here.
#[derive(Clone, Debug, Default)]
pub(crate) struct Roots(Arc<Mutex<Vec<PathBuf>>>);

impl Roots {
    pub(crate) fn remember(&self, roots: &[PathBuf]) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for root in roots {
            if !all.contains(root) {
                all.push(root.clone());
            }
        }
    }

    fn apply(&self, tree: &mut Named) {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        tree.remember(&all);
    }
}

/// The copy the session works in; no other session gets it meanwhile.
#[derive(Debug)]
pub struct SessionCopy {
    name: String,
    tree: Named,
    roots: Roots,
    original: PathBuf,
    /// The program's data directory.
    data: PathBuf,
    /// The program was started inside the copy or with `--cwd` there: its directory is not taken
    /// away.
    inside: bool,
    _lock: SessionLock,
}

fn refused(error: &Error) -> anyhow::Error {
    anyhow!(text::no_copy(error))
}

/// One session at a time works in the copy `name` in `parent`.
fn lock(parent: &Path, name: &str) -> anyhow::Result<SessionLock> {
    // `with_extension` of the lock would take a part of `a.b` away.
    SessionLock::acquire(&parent.join(format!("{name}.copy")))
        .map_err(|e| anyhow!(text::busy(name, &e.to_string())))
}

/// The lock for a session whose project at `root` is a copy, started without `--worktree`.
pub fn hold(dirs: &Dirs, root: &Path) -> anyhow::Result<Option<SessionLock>> {
    if dirs.copied_from(root).is_none() {
        return Ok(None);
    }
    let root = root.canonicalize()?;
    let name = root.file_name().and_then(std::ffi::OsStr::to_str);
    let (Some(parent), Some(name)) = (root.parent(), name) else {
        return Ok(None);
    };
    let lock = lock(parent, name)?;
    // The session that held it may have removed the copy at its end.
    if !root.is_dir() {
        bail!("{}: {}", common::CWD_NOT_A_DIR, root.display());
    }
    Ok(Some(lock))
}

/// Whether one of `places` is `root` or lies in it.
fn is_inside(root: &Path, places: [&Path; 2]) -> bool {
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    let within = |place: &Path| place.canonicalize().is_ok_and(|p| p.starts_with(&root));
    places.into_iter().any(within)
}

/// The directories that sandboxed commands of a session in `cwd` may write by its settings.
fn writable(dirs: &Dirs, cwd: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let config = load_config(dirs, cwd, &SettingsLayer::default(), false)?;
    let (root, settings) = (&config.project_root, &config.settings.sandbox);
    Ok(sandbox_policy(dirs, settings, &[], root).write_roots)
}

fn warn(message: &str) {
    eprintln!("{}: {message}", common::WARNING);
}

impl SessionCopy {
    /// With `--worktree`: makes or finds the copy and lets the session start in it.
    pub async fn enter(cli: &mut Cli) -> anyhow::Result<Option<Self>> {
        let Some(args) = cli.session_args_mut() else {
            return Ok(None);
        };
        let Some(name) = args.worktree.clone() else {
            return Ok(None);
        };
        let mut cwd = std::env::current_dir()?;
        let shell = cwd.clone();
        if let Some(dir) = &args.cwd {
            cwd.push(dir);
        }
        if !cwd.is_dir() {
            bail!("{}: {}", common::CWD_NOT_A_DIR, cwd.display());
        }
        let dirs = Dirs::system(&SystemEnv)?;
        let mut closed = writable(&dirs, &cwd)?;
        closed.extend(args.add_dir.iter().map(|dir| shell.join(dir)));
        let copy = Self::open(&dirs, &cwd, &shell, &name, &closed).await?;
        args.cwd = Some(copy.tree.project());
        cli.copy_roots = Some(copy.roots.clone());
        Ok(Some(copy))
    }

    /// `name` empty: a new one. `shell`: where the program was started. `writable`:
    /// [`Closed::writable`].
    async fn open(
        dirs: &Dirs,
        cwd: &Path,
        shell: &Path,
        name: &str,
        writable: &[PathBuf],
    ) -> anyhow::Result<Self> {
        let name = if name.is_empty() {
            new_session_id()
        } else {
            name.to_owned()
        };
        // In a copy the same names mean the same copies as in its original.
        let original = dirs.original(&find_project_root(cwd));
        let closed = Closed {
            writable: writable.to_owned(),
            // Also when this session is started in a copy.
            original: Some(original.clone()),
            data: dirs.data.clone(),
            ..Closed::default()
        };
        if let Err(e) = worktree::check(cwd, &dirs.copies(&original)?, &closed).await
            && !e.is_inconclusive()
        {
            return Err(refused(&e));
        }
        let parent = dirs.open_copies(&original)?;
        let lock = lock(&parent, &name)?;
        let tree = named::find(cwd, &original, &parent, &name, &closed)
            .await
            .map_err(|e| refused(&e))?;
        let inside = is_inside(tree.root(), [shell, cwd]);
        if inside && !tree.exists() {
            // Left by an interrupted start; making it anew would take the directory away.
            return Err(refused(&Error::Unfinished(tree.root().to_owned())));
        }
        if tree.exists() {
            eprintln!("{}", text::again(tree.root()));
        } else {
            eprintln!("{}", text::making(tree.root(), tree.branch()));
            if tree.uncommitted > 0 {
                warn(&text::uncommitted(tree.uncommitted));
            }
            if tree.tracked > MANY_FILES {
                warn(&text::many_files(tree.tracked));
            }
        }
        tree.make(signals::pressed(None))
            .await
            .map_err(|e| refused(&e))?;
        Ok(Self {
            name,
            tree,
            roots: Roots::default(),
            original,
            data: dirs.data.clone(),
            inside,
            _lock: lock,
        })
    }

    /// The end of the session: says what became of the copy.
    pub async fn leave(mut self, interrupted: impl Future<Output = ()>) {
        eprintln!("{}", self.end(interrupted).await);
    }

    /// Removes the copy if there is no work of its own and no ignored file in it, and no patch of an
    /// agent is still to be put into it. `interrupted` while it is looked at leaves it as it is; a
    /// removal that has begun is not cut off, which would leave half of it.
    async fn end(&mut self, interrupted: impl Future<Output = ()>) -> String {
        self.roots.apply(&mut self.tree);
        let (root, branch) = (self.tree.root(), self.tree.branch());
        let patches = agents::unapplied_from(&self.data, root);
        let pending = text::pending(&self.name, &patches);
        let left = tokio::select! {
            biased;
            () = interrupted => Err(Error::Cancelled),
            left = self.tree.left() => left,
        };
        match left {
            Ok(left) if left.only_ignored() => {
                let kept = text::kept_for_ignored(&self.name, root, branch, &left.ignored);
                kept + &pending + &text::how_to_remove_ignored(&self.original, root, branch)
            }
            Ok(left) if self.inside || !left.is_nothing() => {
                let kept = text::kept(&self.name, root, branch, &left);
                let locked = Some(left.locked.is_some());
                kept + &pending + &text::how_to_remove(&self.original, root, branch, locked)
            }
            Ok(_) if !patches.is_empty() => {
                let kept = text::kept_for_patches(root, branch);
                kept + &pending + &text::how_to_remove(&self.original, root, branch, Some(false))
            }
            Ok(_) => self.remove().await,
            Err(e) => self.not_removed(&e, &pending),
        }
    }

    /// Two sessions must not each rely on the other's branch. Hold the same lock from the
    /// second look through deletion of the branch, even for different names.
    async fn remove(&self) -> String {
        let (root, branch) = (self.tree.root(), self.tree.branch());
        let Some(parent) = root.parent() else {
            return self.not_removed(&Error::Ownership, "");
        };
        let _removing = match SessionLock::acquire(&parent.join(".remove")) {
            Ok(lock) => lock,
            Err(e) => return text::removal_blocked(root, branch, &e.to_string()),
        };
        match self.tree.remove().await {
            Ok(with_branch) => text::removed(branch, with_branch),
            Err(e) => self.not_removed(&e, ""),
        }
    }

    /// Include recovery commands when the copy could not be checked.
    fn not_removed(&self, error: &Error, pending: &str) -> String {
        let (root, branch) = (self.tree.root(), self.tree.branch());
        let why = text::not_removed(root, branch, error);
        let advice = match error {
            Error::Settings(_) => text::NOT_LOOKED.to_owned(),
            Error::Unreadable(_) | Error::WalkFailed { .. } => text::after_access(&self.name),
            _ => return why,
        };
        let how = text::how_to_remove(&self.original, root, branch, None);
        format!("{why}. {advice} {pending}{how}")
    }
}

/// The project for the greeting and the header: a copy by its original and its branch.
pub fn place(ctx: &Context) -> String {
    let root = &ctx.config.project_root;
    match about(&ctx.dirs, root) {
        Some((original, copy)) => format!("{} ({copy})", original.display()),
        None => root.display().to_string(),
    }
}

/// For the project at `root` that is a copy: its original, and the copy in words.
pub fn about(dirs: &Dirs, root: &Path) -> Option<(PathBuf, String)> {
    let original = dirs.copied_from(root)?;
    Some((original, text::copy_on(head(root).as_deref())))
}

/// The branch checked out in the worktree at `root`; `None` also without one.
fn head(root: &Path) -> Option<String> {
    let git = fs::read_to_string(root.join(".git")).ok()?;
    let dir = root.join(git.strip_prefix("gitdir:")?.trim());
    let head = fs::read_to_string(dir.join("HEAD")).ok()?;
    let branch = head.strip_prefix("ref: refs/heads/")?;
    Some(branch.trim().to_owned())
}
