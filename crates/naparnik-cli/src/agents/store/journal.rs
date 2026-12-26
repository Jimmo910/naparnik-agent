//! Keep unapplied patches if the session could not create a journal.

use std::fs;
use std::io;
use std::path::Path;

use naparnik_core::protocol::Event;
use tokio::sync::mpsc::UnboundedSender;

use super::{Store, load, text};

const NO_JOURNAL: &str = "no-journal";
const PATCHES_TOLD: &str = "patches-told";

impl Store {
    pub(super) fn update_journal_mark(&self) -> io::Result<()> {
        let mark = self.dir.join(NO_JOURNAL);
        if self.journal.as_ref().is_some_and(|path| path.is_file()) {
            for path in [mark, self.dir.join(PATCHES_TOLD)] {
                if path.try_exists()? {
                    fs::remove_file(path)?;
                }
            }
        } else if !mark.try_exists()? {
            fs::File::create_new(mark)?.sync_all()?;
        }
        Ok(())
    }
}

/// Without a journal, absence at startup tells us nothing about deletion. A missing or
/// unreadable record is not proof that its patch was applied, either.
pub(super) fn keep_patches(dir: &Path, events: &UnboundedSender<Event>) -> bool {
    if matches!(dir.join(NO_JOURNAL).try_exists(), Ok(false)) {
        return false;
    }
    let Ok(mut entries) = fs::read_dir(dir) else {
        return true;
    };
    let pending = entries.any(|entry| {
        let Ok(entry) = entry else { return true };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.strip_suffix(".patch")
            .is_some_and(|agent| load(dir, agent).is_none_or(|r| !r.applied))
    });
    let told = dir.join(PATCHES_TOLD);
    if pending && !told.exists() {
        let message = text::patches_left(dir);
        if events.send(Event::Warning { message }).is_ok() {
            let _ = fs::File::create_new(told);
        }
    }
    pending
}
