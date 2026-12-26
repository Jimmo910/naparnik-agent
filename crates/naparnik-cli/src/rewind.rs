//! `/rewind` for both front ends: what the journal of the running session offers.

use std::path::Path;

use naparnik_core::named_files;
use naparnik_core::rewind::{Backups, Offer, Point, plan, points};
use naparnik_core::session::{Journal, read_journal};
use naparnik_core::time::local_time;

use crate::history::one_line;
use crate::text;

/// Characters of a message in the list.
const MESSAGE_CHARS: usize = 80;

/// The messages that can be gone back to, the newest first.
pub async fn list(journal: Option<&Path>) -> Result<Vec<Point>, String> {
    let read = |journal: Journal, _: &Path| {
        let mut points = points(&journal.records);
        points.reverse();
        points
    };
    with_journal(journal, read).await
}

/// What going back to `message` means now.
pub async fn offer(
    journal: Option<&Path>,
    message: usize,
    project_root: &Path,
) -> Result<Offer, String> {
    let root = project_root.to_owned();
    let read = move |journal: Journal, path: &Path| {
        let mut points = points(&journal.records).into_iter();
        let point = points.find(|point| point.message == message)?;
        let backups = Backups::beside(path);
        let plan = plan(&journal.records, message, |file| backups.state(file));
        Some(Offer::new(point, plan, &root))
    };
    let offer = with_journal(journal, read).await?;
    offer.ok_or_else(|| text::REWIND_GONE.to_owned())
}

async fn with_journal<T: Send + 'static>(
    journal: Option<&Path>,
    read: impl FnOnce(Journal, &Path) -> T + Send + 'static,
) -> Result<T, String> {
    let path = journal.ok_or(text::REWIND_NO_JOURNAL)?.to_owned();
    let work = move || {
        let journal = read_journal(&path).map_err(|e| e.to_string())?;
        Ok(read(journal, &path))
    };
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// One line of the list: local time, changed files, the message.
pub fn label(point: &Point) -> String {
    let time = local_time(&point.ts, &jiff::tz::TimeZone::system());
    let message = one_line(&named_files(&point.text), MESSAGE_CHARS);
    let files = match point.changed {
        0 => String::new(),
        count => format!("  {} {count}", text::REWIND_CHANGED_FILES),
    };
    format!("{time}{files}  {message}")
}

#[cfg(test)]
mod tests {
    use naparnik_core::rewind::Place;

    use super::*;

    #[test]
    fn an_attached_file_is_named_in_the_list() {
        let file = naparnik_core::attached_file("/p/garden.txt", "3 груши");
        let point = Point {
            message: 0,
            ts: String::new(),
            text: format!("{file}Сколько груш?"),
            place: Place {
                conversation: "c".into(),
                parent: None,
                preamble: false,
            },
            changed: 0,
        };
        let shown = label(&point);
        assert!(
            shown.ends_with("  [вложение garden.txt]Сколько груш?"),
            "{shown}"
        );
    }
}
