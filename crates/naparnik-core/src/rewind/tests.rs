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
fn an_interrupted_creation_does_not_hide_a_later_manual_creation() {
    let path = PathBuf::from("a.txt");
    let mut records = Vec::from(message("create"));
    records.push(mark(Mark::Before {
        path: path.clone(),
        state: FileState::Absent,
    }));
    // No After for the first attempt. Someone else created the file before the retry.
    records.push(mark(Mark::Before {
        path: path.clone(),
        state: state("mine"),
    }));
    records.push(mark(Mark::After {
        path: path.clone(),
        state: state("edited"),
    }));
    let files = plan(&records, 0, |_| state("edited"));
    assert!(files.changes.is_empty());
    assert_eq!(files.conflicts[0].path, path);
}

#[test]
fn a_write_before_the_message_cannot_claim_a_file_after_a_refusal() {
    let path = PathBuf::from("a.txt");
    let mut records = Vec::from(message("create"));
    records.push(mark(Mark::Before {
        path: path.clone(),
        state: FileState::Absent,
    }));
    records.push(mark(Mark::After {
        path: path.clone(),
        state: state("first"),
    }));
    records.extend(message("retry"));
    records.push(mark(Mark::Before {
        path: path.clone(),
        state: FileState::Absent,
    }));
    // No write in this turn. The user recreated a file matching the old version.
    let files = plan(&records, 1, |_| state("first"));
    assert!(files.changes.is_empty());
    assert_eq!(files.conflicts[0].path, path);
}

#[test]
fn two_unknown_states_are_not_evidence_of_an_unchanged_file() {
    let path = PathBuf::from("big");
    let mut records = Vec::from(message("create"));
    records.push(mark(Mark::Before {
        path: path.clone(),
        state: FileState::Absent,
    }));
    records.push(mark(Mark::After {
        path: path.clone(),
        state: FileState::NotCovered,
    }));
    let files = plan(&records, 0, |_| FileState::NotCovered);
    assert!(files.changes.is_empty());
    assert_eq!(files.conflicts[0].path, path);
}

#[test]
fn a_directory_cannot_be_verified_even_if_the_user_agreed_to_restore() {
    let kept = Kept::new();
    let backups = kept.backups(100, 100);
    let path = kept.root.join("a");
    std::fs::create_dir(&path).unwrap();
    for now in [backups.state(&path), state("old")] {
        let change = FileChange {
            path: path.clone(),
            now,
            then: FileState::Absent,
        };
        let why = backups.restore(&change, &kept.guard).unwrap_err();
        assert_eq!(why.to_string(), "не удалось проверить содержимое файла");
        assert!(path.is_dir());
    }
}

#[test]
fn a_large_replacement_is_recognized_even_after_the_question() {
    let kept = Kept::new();
    let backups = kept.backups(4, 100);
    let path = kept.file("big", "12345");
    let change = FileChange {
        now: backups.state(&path),
        path,
        then: FileState::Absent,
    };
    kept.file("big", "ABCDE");
    let result = backups.restore(&change, &kept.guard);
    assert!(matches!(result, Err(NotRestored::Changed)), "{result:?}");
    assert_eq!(std::fs::read(&change.path).unwrap(), b"ABCDE");
    assert_ne!(backups.state(&change.path), change.now);
    assert_eq!(
        backups.keep(&change.path, &kept.guard),
        FileState::NotCovered
    );
    assert!(!backups.dir().exists());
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

/// The umask belongs to the whole process, and other tests run in this one: the check runs in
/// this test binary started again by a shell that has set the umask.
#[cfg(unix)]
#[test]
fn without_a_recorded_mode_a_file_keeps_its_own_or_follows_the_umask() {
    let out = std::process::Command::new("sh")
        .args(["-c", "umask 077; exec \"$@\"", "sh"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "rewind::tests::probe_without_a_recorded_mode"])
        .args(["--ignored", "--nocapture"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("1 passed"), "did not run: {stdout}");
}

#[cfg(unix)]
#[test]
#[ignore = "run under umask 077 by the test above"]
fn probe_without_a_recorded_mode() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let kept = Kept::new();
    let backups = kept.backups(100, 100);
    let there = kept.file("there", "old");
    let gone = kept.file("gone", "old");
    let FileState::File { sha256, .. } = backups.keep(&there, &kept.guard) else {
        panic!("not kept");
    };
    kept.file("there", "new");
    std::fs::set_permissions(&there, PermissionsExt::from_mode(0o640)).unwrap();
    std::fs::remove_file(&gone).unwrap();
    for path in [&there, &gone] {
        let change = FileChange {
            path: path.clone(),
            now: backups.state(path),
            then: state(&sha256),
        };
        backups.restore(&change, &kept.guard).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "old");
    }
    assert_eq!((mode(&there), mode(&gone)), (0o640, 0o600));
    // `restore` refuses a link; one that appeared after that check is replaced and lends no mode.
    let link = kept.root.join("link");
    std::os::unix::fs::symlink(&there, &link).unwrap();
    super::backups::write(&link, b"old", None).unwrap();
    assert!(std::fs::symlink_metadata(&link).unwrap().is_file());
    assert_eq!(mode(&link), 0o600);
}

#[test]
fn a_file_outside_the_active_project_needs_its_own_answer() {
    let a = Kept::new();
    let b = Kept::new();
    let path = a.file("notes.txt", "written");
    let point = points(&message("write")).remove(0);
    let mut files = FilePlan::default();
    files.changes.push(FileChange {
        path: path.clone(),
        now: state("1"),
        then: FileState::Absent,
    });
    let offer = Offer::new(point, files, &b.root);
    let full = path.display().to_string();
    assert!(offer.notes().join("\n").contains(&full));
    assert!(offer.asks(Choice::Files));
    assert!(!offer.asks(Choice::Conversation));
    assert!(offer.outside_lines(false).join("\n").contains(&full));
    let Op::Rewind(no) = offer.request(Choice::Files, true, false) else {
        panic!("expected rewind");
    };
    assert!(no.files.is_empty());
    let Op::Rewind(yes) = offer.request(Choice::Files, false, true) else {
        panic!("expected rewind");
    };
    assert_eq!(yes.files[0].path, path);
}

#[test]
fn both_questions_name_every_file_the_answer_would_affect() {
    let a = Kept::new();
    let b = Kept::new();
    let mut plan = FilePlan::default();
    for i in 0..8 {
        plan.conflicts.push(FileChange {
            path: a.root.join(format!("file-{i}.txt")),
            now: state("mine"),
            then: FileState::Absent,
        });
    }
    let offer = Offer::new(points(&message("write")).remove(0), plan, &b.root);
    assert!(offer.outside_lines(false).is_empty());
    assert_eq!(
        offer.conflict_lines()[0],
        "В этих файлах могут быть ваши правки, правки программ или команд."
    );
    for lines in [offer.conflict_lines(), offer.outside_lines(true)] {
        for change in &offer.plan.conflicts {
            let full = format!("  {}", change.path.display());
            assert!(lines.contains(&full), "{lines:?}");
        }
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
