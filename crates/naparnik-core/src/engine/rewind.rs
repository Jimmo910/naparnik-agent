//! What `/rewind` needs from a turn (the places of the messages, the files before and after each
//! edit) and the rewind itself ([`Op::Rewind`](crate::protocol::Op::Rewind)); see
//! [`crate::rewind`].

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, PoisonError};

use super::{State, Stop};
use crate::model_text;
use crate::permissions::resolve_path;
use crate::protocol::Event;
use crate::rewind::{Backups, FileChange, FileState, Mark, NotRestored, Place, Request, text};
use crate::tool::ToolOutcome;

impl State {
    /// The next input starts a new conversation.
    pub(super) fn forget_conversation(&mut self) {
        self.conversation = None;
        self.leaf = None;
        self.pending = None;
        self.steer.refused.clear();
        self.preamble_due = true;
        self.refresh_note = None;
        self.last_usage = None;
        self.compact_hold = None;
        self.compact_limited_warned = false;
        self.compact_failed_warned = false;
        self.last_plan = None;
        self.server.reset();
        self.title = None;
        self.title_by_user = false;
        self.user_context.clear();
        self.config.read_tracker.clear();
        self.forget_rules();
        self.reported.stopped = None;
    }

    fn mark(&self, mark: &Mark) {
        self.journal_write(|sink| sink.mark(mark));
    }

    /// The message of this turn is about to be sent under the leaf.
    pub(super) fn rewind_point(&mut self, conversation: &str) {
        self.kept.clear();
        self.mark(&Mark::Point(Place {
            conversation: conversation.to_owned(),
            parent: self.leaf.clone(),
            preamble: self.preamble_due,
        }));
    }

    /// The model's context changed: send the environment (and the plan) again, and make it
    /// read files again before editing them.
    pub(super) fn after_compaction(&mut self) {
        self.preamble_due = true;
        self.last_usage = None;
        self.config.read_tracker.clear();
        self.forget_rules();
        self.sync_state();
    }

    /// `None`: nothing is kept (no journal, or it is switched off).
    fn backups(&self) -> Option<Arc<Backups>> {
        let journal = self.journal.lock().unwrap_or_else(PoisonError::into_inner);
        journal.sink.as_ref()?;
        self.config.backups.clone()
    }

    /// Keep one copy per turn, but check for intervening edits before every call.
    pub(super) async fn keep_before(
        &mut self,
        changes: &[PathBuf],
        atomic: bool,
    ) -> Result<BTreeMap<PathBuf, FileState>, Stop> {
        let Some(backups) = self.backups() else {
            return Ok(BTreeMap::new());
        };
        let paths = self.real_paths(changes);
        let repeated: HashSet<_> = paths
            .iter()
            .filter(|path| self.kept.contains(*path))
            .cloned()
            .collect();
        let guard = self.policy.guard().clone();
        let copies = Arc::clone(&backups);
        let mut before = states(paths, move |path| {
            if repeated.contains(path) {
                copies.state(path)
            } else {
                copies.keep(path, &guard)
            }
        })
        .await;
        let mut uncovered = Vec::new();
        for (path, state) in &before {
            self.kept.insert(path.clone());
            self.mark(&Mark::Before {
                path: path.clone(),
                state: state.clone(),
            });
            if atomic && *state == FileState::NotCovered {
                uncovered.push(path.clone());
            }
        }
        // Use a fingerprint only for this comparison. The journal still says there is no copy.
        if !uncovered.is_empty() {
            let read = states(uncovered, move |path| backups.state(path));
            before.extend(self.race(read).await?);
        }
        Ok(before)
    }

    /// A patch may change some files even on failure. A competing write can itself
    /// cause an atomic edit to fail. An interrupt can leave its outcome unknown.
    pub(super) async fn note_after(
        &mut self,
        before: &BTreeMap<PathBuf, FileState>,
        status: Option<ToolOutcome>,
        atomic: bool,
        interrupted: bool,
    ) {
        if atomic && status.is_some_and(|outcome| outcome != ToolOutcome::Ok) {
            return;
        }
        let Some(backups) = self.backups() else {
            return;
        };
        let paths = before.keys().cloned().collect();
        let read = states(paths, move |path| backups.state(path));
        for (path, state) in after_states(interrupted, read).await {
            if status != Some(ToolOutcome::Ok) && before.get(&path) == Some(&state) {
                continue;
            }
            // Count a visible change, but without a result we cannot attribute it
            // to the atomic writer. Rewind must still ask before replacing it.
            let state = if atomic && status.is_none() {
                FileState::NotCovered
            } else {
                state
            };
            self.mark(&Mark::After { path, state });
        }
    }

    /// With the links followed. The journal is JSON: a path that is not UTF-8 is left out.
    fn real_paths(&self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let real = paths.iter().map(|p| resolve_path(p, &self.config.cwd));
        real.filter(|p| p.to_str().is_some()).collect()
    }

    pub(super) async fn rewind(&mut self, request: Request) {
        let mut restored = 0;
        for change in request.files {
            let path = change.path.clone();
            match self.restore(change).await {
                Ok(()) => restored += 1,
                Err(why) => self.warn(text::rewind_file_failed(&path, &why.to_string())),
            }
        }
        // The model must read the files again before it edits them.
        self.config.read_tracker.clear();
        self.config.sandbox.files_changed();
        let conversation = request.to.is_some();
        if let Some(place) = request.to {
            self.files.history.rewind(request.message);
            self.go_to(place);
        }
        if self.leaf.is_some() {
            self.refresh_note = Some(model_text::REWOUND_NOTE);
        }
        self.sync_state();
        self.emit(Event::Notice {
            message: text::rewound(restored, conversation),
        });
    }

    /// Puts one file back; journaled like an edit, so a later rewind sees it.
    async fn restore(&mut self, change: FileChange) -> Result<(), NotRestored> {
        let backups = self.backups().ok_or(NotRestored::NoCopy)?;
        let guard = self.policy.guard().clone();
        let done = tokio::task::spawn_blocking(move || {
            let before = backups.keep(&change.path, &guard);
            backups.restore(&change, &guard)?;
            Ok::<_, NotRestored>((before, change))
        });
        let (before, change) = done.await.map_err(std::io::Error::other)??;
        let path = change.path;
        self.mark(&Mark::Before {
            path: path.clone(),
            state: before,
        });
        self.mark(&Mark::After {
            path,
            state: change.then,
        });
        Ok(())
    }

    /// The next message goes under `place`: the model knows only what is above it.
    fn go_to(&mut self, place: Place) {
        let same = self.conversation.as_deref() == Some(place.conversation.as_str());
        let title = self.title.take().filter(|_| same);
        let by_user = self.title_by_user && same;
        let commands = std::mem::take(&mut self.user_context);
        self.forget_conversation();
        if place.parent.is_some() {
            self.conversation = Some(place.conversation);
            self.leaf = place.parent;
            let replaced = self.config.rules.as_ref().is_some_and(|r| r.replaced());
            self.preamble_due = place.preamble || replaced;
            self.title = title;
            self.title_by_user = by_user;
            self.user_context = commands;
        }
    }
}

/// One deadline for the entire edit, including a patch with several paths.
/// Only the engine writes marks, so a late blocking read cannot journal a result.
async fn after_states(
    interrupted: bool,
    read: impl Future<Output = BTreeMap<PathBuf, FileState>>,
) -> BTreeMap<PathBuf, FileState> {
    if interrupted {
        tokio::time::timeout(std::time::Duration::from_secs(2), read)
            .await
            .unwrap_or_default()
    } else {
        read.await
    }
}

/// `state` of each path, off the engine's task.
async fn states(
    paths: Vec<PathBuf>,
    state: impl Fn(&PathBuf) -> FileState + Send + 'static,
) -> BTreeMap<PathBuf, FileState> {
    if paths.is_empty() {
        return BTreeMap::new();
    }
    let look = move || {
        let with_state = |path: PathBuf| {
            let state = state(&path);
            (path, state)
        };
        paths.into_iter().map(with_state).collect()
    };
    tokio::task::spawn_blocking(look).await.unwrap_or_default()
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn only_an_interrupted_call_has_a_deadline_for_the_last_read() {
    let slow = || async {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        BTreeMap::from([(PathBuf::from("file"), FileState::Absent)])
    };
    let start = tokio::time::Instant::now();
    assert!(after_states(true, slow()).await.is_empty());
    assert!(start.elapsed() <= std::time::Duration::from_millis(2100));
    assert_eq!(after_states(false, slow()).await.len(), 1);
}
