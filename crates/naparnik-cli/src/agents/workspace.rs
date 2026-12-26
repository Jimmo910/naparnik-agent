//! Where a code agent works: a copy of the project with a command sandbox of its own, and what
//! is left of it at the end: a patch and, if the move check was incomplete, the copy.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use naparnik_core::protocol::Event;
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::tool::ToolContext;
use naparnik_tools::worktree::{self, Change, Litter, Worktree};

use super::host::AgentHost;
use super::runner::Status;
use super::store::{Project, Record, Store};
use super::text;
use crate::session::SandboxEnd;

pub(super) struct Workspace {
    tree: Worktree,
    /// The top directory of the original repository.
    top: PathBuf,
    pub(super) sandbox: Arc<CommandSandbox>,
    /// Closes the sandbox with the copy.
    _sandbox_end: SandboxEnd,
}

/// What a code agent did, from git.
#[derive(Debug)]
pub(super) struct Work {
    pub(super) files: Vec<Change>,
    /// Submodules with changes that are not in the patch.
    pub(super) submodules: Vec<String>,
    /// New by-products of tools that are not in the patch.
    pub(super) litter: Litter,
    pub(super) patch: Saved,
    /// Unapplied patches of other agents with files of this one: `(agent, files)`.
    pub(super) overlaps: Vec<(String, Vec<String>)>,
    /// How many untracked files the copy did not have, and the first of them.
    pub(super) untracked: (usize, Vec<String>),
}

#[derive(Debug)]
pub(super) enum Saved {
    /// The agent changed nothing.
    Empty,
    Patch(Record),
    /// The patch could not be saved: why, where the copy is and which project it belongs to.
    Failed(worktree::Error, PathBuf, Project),
}

/// The top of the repository of `project`, whose copy is `tree`.
fn top_of(project: &Path, tree: &Worktree) -> std::io::Result<PathBuf> {
    let project = project.canonicalize()?;
    let below = tree.project().strip_prefix(tree.root());
    let depth = below.map_or(0, |path| path.components().count());
    Ok(project.ancestors().nth(depth).unwrap_or(&project).into())
}

/// [`top_of`] with the command sandbox of the copy `tree`.
async fn sandbox_of(
    host: &Arc<AgentHost>,
    project: &Path,
    tree: &Worktree,
) -> std::io::Result<(PathBuf, Arc<CommandSandbox>)> {
    let top = top_of(project, tree)?;
    let (host, copy, original) = (Arc::clone(host), tree.root().to_owned(), top.clone());
    // The probe of the sandbox starts a process and waits for it.
    let sandbox = tokio::task::spawn_blocking(move || (host.sandbox)(&copy, &original)).await;
    Ok((top, sandbox.map_err(std::io::Error::other)?))
}

/// Removes the copy of an agent whose patch is saved or empty: the text for the user when it stays.
async fn clear(store: &Store, tree: &Worktree) -> Result<(), String> {
    let root = tree.root();
    let released = store.release(tree).await;
    released.map_err(|error| text::not_released(root, &error, &store.project()))?;
    let removed = store.remove(tree).await;
    removed.map_err(|error| text::copy_left(root, &error, &store.project()))
}

impl Workspace {
    pub(super) async fn create(host: &Arc<AgentHost>, project: &Path) -> worktree::Result<Self> {
        let tree = host.store.copy().await?;
        match sandbox_of(host, project, &tree).await {
            Ok((top, sandbox)) => Ok(Self {
                tree,
                top,
                _sandbox_end: SandboxEnd::new(Arc::clone(&sandbox), None),
                sandbox,
            }),
            Err(error) => {
                host.store.discard(&tree).await;
                Err(error.into())
            }
        }
    }

    pub(super) fn project(&self) -> &Path {
        self.tree.project()
    }

    /// The top of the copy, which its command sandbox leaves open too.
    pub(super) fn copy(&self) -> &Path {
        self.tree.root()
    }

    /// Saves the patch and removes the copy only after a complete check.
    pub(super) async fn finish(
        self,
        store: &Store,
        title: &str,
        status: &Status,
        ctx: &ToolContext,
    ) -> Work {
        let (mut files, mut submodules) = (Vec::new(), Vec::new());
        let mut litter = Litter::default();
        let made = store.finish(&self.tree).await;
        let saved = made.and_then(|patch| {
            let partial = *status != Status::Done;
            let saved = if patch.files.is_empty() {
                Saved::Empty
            } else {
                Saved::Patch(store.save(&patch, partial, &self.top)?)
            };
            (files, submodules, litter) = (patch.files, patch.submodules, patch.litter);
            Ok(saved)
        });
        let patch = match saved {
            // Keep the .unsaved mark too. A later sweep must leave this copy alone.
            Ok(Saved::Patch(record)) if record.ignored.kept.is_some() => Saved::Patch(record),
            Ok(saved) => {
                if let Err(message) = clear(store, &self.tree).await {
                    ctx.emit(Event::Warning { message });
                }
                saved
            }
            Err(e) => {
                let copy = self.tree.root();
                let project = store.project();
                if *status == Status::Stopped {
                    ctx.emit(Event::Warning {
                        message: text::patch_failed(&e, copy, &project),
                    });
                }
                Saved::Failed(e, copy.to_owned(), project)
            }
        };
        if *status == Status::Stopped && !submodules.is_empty() {
            ctx.emit(Event::Warning {
                message: text::stopped_with_submodules(title, &submodules),
            });
        }
        if *status == Status::Stopped && !litter.is_empty() {
            ctx.emit(Event::Notice {
                message: text::stopped_with_litter(title, &litter),
            });
        }
        let mut overlaps = Vec::new();
        if let Saved::Patch(own) = &patch {
            // Nobody reads the result of a call that was interrupted.
            if *status == Status::Stopped {
                ctx.emit(Event::Notice {
                    message: text::partial_patch(title, own),
                });
            }
            for other in store.unapplied() {
                let mut both = other.files;
                both.retain(|file| own.files.contains(file));
                if other.agent != own.agent && !both.is_empty() {
                    overlaps.push((other.agent, both));
                }
            }
        }
        Work {
            files,
            submodules,
            litter,
            patch,
            overlaps,
            untracked: (self.tree.untracked_count, self.tree.untracked_names.clone()),
        }
    }
}
