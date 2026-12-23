use std::path::{Path, PathBuf};

use super::*;
use crate::permissions::PathGuard;

struct Kept {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    guard: PathGuard,
}

impl Kept {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let guard = PathGuard::new(&root, &[]);
        Self {
            _tmp: tmp,
            root,
            guard,
        }
    }

    fn file(&self, name: &str, content: &str) -> PathBuf {
        let path = self.root.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    fn backups(&self, max_file: u64, max_session: u64) -> Backups {
        Backups::with_limits(&self.root.join("s.jsonl"), max_file, max_session)
    }
}

fn is_kept(state: &FileState) -> bool {
    matches!(state, FileState::File { .. })
}

#[test]
fn secrets_and_what_is_over_the_limits_are_not_copied() {
    let kept = Kept::new();
    let backups = kept.backups(4, 6);
    let secret = kept.file(".env", "K=1");
    assert_eq!(backups.keep(&secret, &kept.guard), FileState::NotCovered);
    assert!(!backups.dir().exists());

    let big = kept.file("big", "12345");
    assert_eq!(backups.keep(&big, &kept.guard), FileState::NotCovered);
    assert!(is_kept(&backups.keep(&kept.file("a", "1234"), &kept.guard)));
    // The same content takes no room; other content does not fit any more, also for the next
    // process.
    assert!(is_kept(&backups.keep(&kept.file("b", "1234"), &kept.guard)));
    let c = kept.file("c", "567");
    assert_eq!(backups.keep(&c, &kept.guard), FileState::NotCovered);
    let next = kept.backups(4, 6);
    assert_eq!(next.keep(&c, &kept.guard), FileState::NotCovered);
    assert!(is_kept(&next.keep(&kept.file("d", "56"), &kept.guard)));
    assert_eq!(next.state(&kept.root.join("none")), FileState::Absent);
    assert_eq!(next.state(&kept.root), FileState::NotCovered);
}

#[test]
fn a_damaged_copy_is_not_put_back() {
    let kept = Kept::new();
    let backups = kept.backups(100, 100);
    let path = kept.file("a", "old");
    let then = backups.keep(&path, &kept.guard);
    kept.file("a", "new");
    let change = FileChange {
        path: path.clone(),
        now: backups.state(&path),
        then: then.clone(),
    };
    let FileState::File { sha256, .. } = then else {
        panic!("not kept");
    };
    std::fs::write(backups.dir().join(sha256), "ol").unwrap();
    let result = backups.restore(&change, &kept.guard);
    assert!(matches!(result, Err(NotRestored::NoCopy)), "{result:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
}

fn mark(mark: Mark) -> JournalRecord {
    JournalRecord::Mark {
        ts: String::new(),
        mark,
    }
}

fn message(text: &str) -> [JournalRecord; 2] {
    let event = Event::UserMessage { text: text.into() };
    let place = Place {
        conversation: "c".into(),
        parent: Some("p".into()),
        preamble: false,
    };
    let ts = String::new();
    [JournalRecord::Event { ts, event }, mark(Mark::Point(place))]
}

fn state(sha256: &str) -> FileState {
    FileState::File {
        sha256: sha256.into(),
        mode: None,
    }
}

/// A file deleted by a patch, one that was not covered, and an edit that was interrupted.
#[test]
fn the_plan_goes_by_the_first_state_since_the_message() {
    let before = |path: &str, state| {
        let path = path.into();
        mark(Mark::Before { path, state })
    };
    let after = |path: &str, state| {
        let path = path.into();
        mark(Mark::After { path, state })
    };
    let mut records = Vec::new();
    records.extend(message("1"));
    records.extend([before("deleted", state("0")), after("deleted", state("1"))]);
    records.extend(message("2"));
    records.extend([
        before("deleted", state("1")),
        after("deleted", FileState::Absent),
        before("big", FileState::NotCovered),
        after("big", state("9")),
        before("broken", state("5")),
    ]);
    let now = |path: &Path| match path.to_str() {
        Some("deleted") => FileState::Absent,
        _ => state("6"),
    };
    let second = plan(&records, 1, now);
    assert_eq!(second.changes.len(), 1);
    assert_eq!(second.changes[0].then, state("1"));
    assert_eq!(second.conflicts.len(), 1);
    assert_eq!(second.conflicts[0].path, Path::new("broken"));
    assert_eq!(second.not_covered, [PathBuf::from("big")]);
    assert_eq!(plan(&records, 0, now).changes[0].then, state("0"));
    let changed: Vec<usize> = points(&records).iter().map(|p| p.changed).collect();
    assert_eq!(changed, [1, 3]);
}

/// The conversation of the message was gone: it was sent again, to a new one.
#[test]
fn a_message_sent_again_has_the_place_of_its_last_sending() {
    let new = Place {
        conversation: "new".into(),
        parent: None,
        preamble: true,
    };
    let mut records = Vec::from(message("1"));
    records.extend(message("2"));
    records.push(mark(Mark::Point(new.clone())));
    let found = points(&records);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].place.conversation, "c");
    assert_eq!((found[1].message, &found[1].place), (1, &new));
}

/// A `/review` is listed by its typed line. A message from the queue has no point of its own: the
/// turn goes back as a whole, and the numbers still count every message.
#[test]
fn points_are_the_messages_that_started_a_turn_as_they_were_typed() {
    let ts = String::new;
    let user = |text: String| JournalRecord::Event {
        ts: ts(),
        event: Event::UserMessage { text },
    };
    let point = || JournalRecord::Mark {
        ts: ts(),
        mark: Mark::Point(Place {
            conversation: "c".into(),
            parent: None,
            preamble: true,
        }),
    };
    let records = [
        user(crate::prompts::message("review", "main")),
        point(),
        user("из очереди".into()),
        user("дальше".into()),
        point(),
    ];
    let found: Vec<(usize, String)> = points(&records)
        .into_iter()
        .map(|p| (p.message, p.text))
        .collect();
    let expected = [(0, "/review main".to_owned()), (2, "дальше".to_owned())];
    assert_eq!(found, expected);
}
