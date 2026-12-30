//! Journal writer and reader tests (temporary directories only).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;
use crate::protocol::{CallStatus, Decision, ToolCallInfo};

const ID_A: &str = "20261201T080000Z-aaaaaa";
const ID_B: &str = "20261210T080000Z-bbbbbb";
const ID_C: &str = "20261105T080000Z-cccccc";

fn fixed_clock() -> SystemTime {
    // 2026-12-18T10:20:30.045Z
    UNIX_EPOCH + Duration::from_millis(1_797_589_230_045)
}

fn day(n: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_797_589_230) - Duration::from_secs(n * 86_400)
}

fn meta(id: &str, root: &str) -> SessionMeta {
    SessionMeta {
        version: JOURNAL_VERSION,
        session_id: id.to_owned(),
        created_at: "2026-12-18T10:20:30.000Z".to_owned(),
        cwd: PathBuf::from(root).join("src"),
        project_root: PathBuf::from(root),
        base_url: "https://code.1c.ai".to_owned(),
        program_version: "0.1.0".to_owned(),
        account: "demo".to_owned(),
    }
}

fn state(conversation: Option<&str>, leaf: Option<&str>) -> SessionState {
    SessionState {
        conversation_uuid: conversation.map(str::to_owned),
        leaf_uuid: leaf.map(str::to_owned),
        unconfirmed_calls: Vec::new(),
        pending_calls: vec![PendingCall {
            id: "call_1".into(),
            name: "read_file".into(),
        }],
        preamble_due: true,
        mode: PermissionMode::AutoEdit,
        title: None,
        extra_dirs: Vec::new(),
    }
}

fn lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn set_mtime(path: &Path, time: SystemTime) {
    OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

/// A journal with the given user messages, an assistant answer to each and a final state.
fn write_session(
    data: &Path,
    id: &str,
    root: &str,
    users: &[&str],
    conversation: Option<&str>,
    modified: SystemTime,
) -> PathBuf {
    let mut w = JournalWriter::create(data, &meta(id, root)).unwrap();
    for (i, text) in users.iter().enumerate() {
        w.op(&Op::UserInput {
            text: format!("{text} + preamble?"),
        })
        .unwrap();
        w.event(&Event::user((*text).to_owned())).unwrap();
        w.event(&Event::AssistantMessage {
            uuid: format!("a{i}"),
            text: format!("answer to {text}"),
            tool_calls: vec![],
            perhaps_cut: false,
        })
        .unwrap();
    }
    w.state(&state(conversation, Some("leaf"))).unwrap();
    let path = w.path().unwrap().to_path_buf();
    set_mtime(&path, modified);
    path
}

// ---- writer -------------------------------------------------------------------------------

#[test]
fn header_op_event_and_state_lines_have_the_exact_shape() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = JournalWriter::create(tmp.path(), &meta(ID_A, "/p"))
        .unwrap()
        .with_clock(fixed_clock);
    let path = w.path().unwrap().to_path_buf();
    assert_eq!(
        path,
        tmp.path()
            .join("sessions")
            .join("2026")
            .join("12")
            .join(format!("{ID_A}.jsonl"))
    );
    w.op(&Op::UserInput {
        text: "Привет".into(),
    })
    .unwrap();
    w.event(&Event::TurnStarted).unwrap();
    w.state(&state(Some("conv-1"), Some("leaf-1"))).unwrap();
    w.state(&SessionState {
        conversation_uuid: None,
        leaf_uuid: None,
        unconfirmed_calls: Vec::new(),
        pending_calls: vec![],
        preamble_due: false,
        mode: PermissionMode::Ask,
        title: None,
        extra_dirs: Vec::new(),
    })
    .unwrap();

    let cwd = serde_json::to_string(&PathBuf::from("/p").join("src")).unwrap();
    assert_eq!(
        lines(&path),
        vec![
            format!(
                r#"{{"type":"session_meta","version":1,"session_id":"{ID_A}","created_at":"2026-12-18T10:20:30.000Z","cwd":{cwd},"project_root":"/p","base_url":"https://code.1c.ai","program_version":"0.1.0","account":"demo"}}"#
            ),
            r#"{"ts":"2026-12-18T10:20:30.045Z","op":{"type":"user_input","text":"Привет"}}"#
                .to_owned(),
            r#"{"ts":"2026-12-18T10:20:30.045Z","event":{"type":"turn_started"}}"#.to_owned(),
            r#"{"type":"state","conversation_uuid":"conv-1","leaf_uuid":"leaf-1","pending_calls":[{"id":"call_1","name":"read_file"}],"preamble_due":true,"mode":"auto-edit"}"#
                .to_owned(),
            r#"{"type":"state","conversation_uuid":null,"leaf_uuid":null,"pending_calls":[],"preamble_due":false,"mode":"ask"}"#
                .to_owned(),
        ]
    );
}

#[test]
fn version_one_headers_with_and_without_an_account_load() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("session.jsonl");
    let mut header = serde_json::to_value(meta(ID_A, "/p")).unwrap();
    header["type"] = "session_meta".into();
    header["future_field"] = true.into();
    fs::write(&path, format!("{header}\n")).unwrap();
    assert_eq!(read_journal(&path).unwrap().meta.account, "demo");
    header.as_object_mut().unwrap().remove("account");
    fs::write(&path, format!("{header}\n")).unwrap();
    assert_eq!(read_journal(&path).unwrap().meta.account, "naparnik");
}

#[test]
fn new_meta_has_version_id_time_and_program_version() {
    let m = SessionMeta::at(
        fixed_clock(),
        PathBuf::from("/p/src"),
        PathBuf::from("/p"),
        "https://code.1c.ai".into(),
    );
    assert_eq!(m.version, 1);
    assert!(m.session_id.starts_with("20261218T102030Z-"));
    assert!(is_session_id(&m.session_id));
    assert_eq!(m.created_at, "2026-12-18T10:20:30.045Z");
    assert_eq!(m.program_version, crate::VERSION);
}

#[test]
fn deltas_and_non_journal_ops_are_not_written() {
    let mut w = JournalWriter::from_writer(Vec::new()).with_clock(fixed_clock);
    w.event(&Event::TextDelta { text: "a".into() }).unwrap();
    w.event(&Event::ReasoningDelta { text: "r".into() })
        .unwrap();
    w.event(&Event::ToolOutputDelta {
        call_id: "c1".into(),
        text: "вывод\n".into(),
    })
    .unwrap();
    w.op(&Op::Interrupt).unwrap();
    w.op(&Op::Shutdown).unwrap();
    assert!(w.into_inner().is_empty());

    let mut w = JournalWriter::from_writer(Vec::new()).with_clock(fixed_clock);
    w.event(&Event::AssistantMessage {
        uuid: "a1".into(),
        text: "итог".into(),
        tool_calls: vec![],
        perhaps_cut: false,
    })
    .unwrap();
    for op in [
        Op::Approval {
            request_id: 1,
            decision: Decision::Allow,
        },
        Op::SetMode {
            mode: PermissionMode::Plan,
        },
        Op::Compact {
            instruction: String::new(),
        },
        Op::NewConversation,
    ] {
        w.op(&op).unwrap();
    }
    let out = String::from_utf8(w.into_inner()).unwrap();
    let kinds: Vec<&str> = out.lines().collect();
    assert_eq!(kinds.len(), 5, "{out}");
    assert!(kinds[0].contains(r#""type":"assistant_message""#));
    assert!(kinds[4].contains(r#""op":{"type":"new_conversation"}"#));
}

/// Counts `write` and `flush` calls.
#[derive(Default)]
struct CountingWriter {
    data: Vec<u8>,
    writes: usize,
    flushes: usize,
}

impl Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writes += 1;
        self.data.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        Ok(())
    }
}

#[test]
fn each_line_is_one_write_and_one_flush() {
    let mut w = JournalWriter::from_writer(CountingWriter::default());
    w.event(&Event::TurnStarted).unwrap();
    w.state(&state(None, None)).unwrap();
    let out = w.into_inner();
    assert_eq!((out.writes, out.flushes), (2, 2));
    assert_eq!(out.data.iter().filter(|b| **b == b'\n').count(), 2);
    assert_eq!(out.data.last(), Some(&b'\n'));
}

struct FailingWriter;

impl Write for FailingWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("disk gone"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_write_failure_is_returned() {
    let mut w = JournalWriter::from_writer(FailingWriter);
    assert!(w.event(&Event::TurnStarted).is_err());
    assert!(w.op(&Op::NewConversation).is_err());
    assert!(w.state(&state(None, None)).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn a_write_failure_of_a_real_file_is_returned() {
    // Writes to /dev/full fail with ENOSPC, for root too.
    let mut w = JournalWriter::append(Path::new("/dev/full")).unwrap();
    assert!(w.event(&Event::TurnStarted).is_err());
}

#[cfg(unix)]
#[test]
fn journal_is_0600_and_its_directories_0700() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let w = JournalWriter::create(&data, &meta(ID_A, "/p")).unwrap();
    let path = w.path().unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    assert_eq!(mode(&data.join("sessions")), 0o700);
}

#[test]
fn create_never_overwrites_and_append_continues() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write_session(tmp.path(), ID_A, "/p", &["one"], Some("c1"), day(0));
    let before = fs::read(&path).unwrap();
    assert!(JournalWriter::create(tmp.path(), &meta(ID_A, "/p")).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(JournalWriter::create(tmp.path(), &meta("bad id", "/p")).is_err());

    let mut w = JournalWriter::append(&path).unwrap();
    w.event(&Event::user("two".into())).unwrap();
    w.state(&state(Some("c1"), Some("leaf-2"))).unwrap();
    let j = read_journal(&path).unwrap();
    assert_eq!(j.user_messages(), vec!["one", "two"]);
    assert_eq!(j.last_state.unwrap().leaf_uuid.as_deref(), Some("leaf-2"));
    assert!(j.warnings.is_empty());
}

#[test]
fn append_after_a_torn_line_starts_a_new_line() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write_session(tmp.path(), ID_A, "/p", &["one"], Some("c1"), day(0));
    // A crash in the middle of a write: the last line has no end.
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(br#"{"ts":"2026-12-18T10:20:30.045Z","event":{"type":"user_mes"#)
        .unwrap();

    let mut w = JournalWriter::append(&path).unwrap();
    w.event(&Event::user("two".into())).unwrap();
    w.state(&state(Some("c1"), Some("leaf-2"))).unwrap();
    let j = read_journal(&path).unwrap();
    assert_eq!(j.user_messages(), vec!["one", "two"]);
    assert_eq!(j.last_state.unwrap().leaf_uuid.as_deref(), Some("leaf-2"));
    // The torn line is now a bad middle line: a warning, nothing else lost.
    assert_eq!(j.warnings.len(), 1, "{:?}", j.warnings);

    // A journal that ends properly gets no empty line.
    let before = fs::read(&path).unwrap();
    drop(JournalWriter::append(&path).unwrap());
    assert_eq!(fs::read(&path).unwrap(), before);
}

// ---- reader -------------------------------------------------------------------------------

#[test]
fn reader_returns_header_records_and_the_last_state() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = JournalWriter::create(tmp.path(), &meta(ID_A, "/p"))
        .unwrap()
        .with_clock(fixed_clock);
    let call = ToolCallInfo {
        id: "c1".into(),
        name: "read_file".into(),
        arguments: "{}".into(),
    };
    w.op(&Op::UserInput { text: "q".into() }).unwrap();
    w.state(&state(Some("conv"), Some("first"))).unwrap();
    w.event(&Event::AssistantMessage {
        uuid: "a1".into(),
        text: String::new(),
        tool_calls: vec![call.clone()],
        perhaps_cut: false,
    })
    .unwrap();
    w.state(&state(Some("conv"), Some("second"))).unwrap();
    let path = w.path().unwrap().to_path_buf();

    let j = read_journal(&path).unwrap();
    assert_eq!(j.meta, meta(ID_A, "/p"));
    assert_eq!(j.path, path);
    assert_eq!(
        j.records,
        vec![
            JournalRecord::Op {
                ts: "2026-12-18T10:20:30.045Z".into(),
                op: Op::UserInput { text: "q".into() },
            },
            JournalRecord::Event {
                ts: "2026-12-18T10:20:30.045Z".into(),
                event: Event::AssistantMessage {
                    uuid: "a1".into(),
                    text: String::new(),
                    tool_calls: vec![call],
                    perhaps_cut: false,
                },
            },
        ]
    );
    assert_eq!(j.last_state, Some(state(Some("conv"), Some("second"))));
    assert!(j.warnings.is_empty());
}

#[test]
fn a_diagnostics_line_is_written_and_read_back() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = JournalWriter::create(tmp.path(), &meta(ID_A, "/p"))
        .unwrap()
        .with_clock(fixed_clock);
    let diagnostics = Diagnostics {
        reanchored: true,
        anchor: Some("a0".into()),
        ignored_tool_call_ids: vec!["c1".into()],
        ..Diagnostics::default()
    };
    w.diagnostics(&diagnostics).unwrap();
    let path = w.path().unwrap().to_path_buf();
    assert_eq!(
        lines(&path)[1],
        r#"{"ts":"2026-12-18T10:20:30.045Z","diagnostics":{"reanchored":true,"anchor":"a0","branch_tail":null,"replay":false,"ignored_tool_call_ids":["c1"],"task_closed":false}}"#
    );
    let journal = read_journal(&path).unwrap();
    assert!(journal.warnings.is_empty(), "{:?}", journal.warnings);
    let expected = JournalRecord::Diagnostics {
        ts: "2026-12-18T10:20:30.045Z".into(),
        report: diagnostics,
    };
    assert_eq!(journal.records, [expected]);
}

#[test]
fn a_torn_last_line_is_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write_session(tmp.path(), ID_A, "/p", &["one"], Some("c1"), day(0));
    let clean = read_journal(&path).unwrap();
    // A crash in the middle of a line, cut inside a two-byte UTF-8 character.
    let torn =
        "{\"ts\":\"2026-12-18T10:20:30.045Z\",\"event\":{\"type\":\"user_message\",\"text\":\"П";
    let mut f = OpenOptions::new().append(true).open(&path).unwrap();
    f.write_all(&torn.as_bytes()[..torn.len() - 1]).unwrap();
    drop(f);

    let j = read_journal(&path).unwrap();
    assert!(j.warnings.is_empty(), "{:?}", j.warnings);
    assert_eq!(j.records, clean.records);
    assert_eq!(j.last_state, clean.last_state);
}

#[test]
fn a_bad_middle_line_is_a_warning_with_its_line_number() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write_session(tmp.path(), ID_A, "/p", &["one"], Some("c1"), day(0));
    let mut text = lines(&path);
    // Line 3 (after the header and the op) becomes garbage, line 4 an unknown event type.
    text.insert(2, "{not json".to_owned());
    text.insert(
        3,
        r#"{"ts":"t","event":{"type":"from_the_future"}}"#.to_owned(),
    );
    fs::write(&path, text.join("\n") + "\n").unwrap();

    let j = read_journal(&path).unwrap();
    let numbers: Vec<usize> = j.warnings.iter().map(|w| w.line).collect();
    assert_eq!(numbers, vec![3, 4]);
    assert!(
        j.warnings[0]
            .to_string()
            .starts_with("ошибка в журнале сеанса, строка 3: "),
        "{}",
        j.warnings[0]
    );
    // The good lines around them are kept.
    assert_eq!(j.user_messages(), vec!["one"]);
    assert_eq!(j.last_state, Some(state(Some("c1"), Some("leaf"))));
}

#[test]
fn a_missing_or_bad_header_or_newer_version_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("x.jsonl");
    fs::write(&p, "").unwrap();
    assert!(matches!(
        read_journal(&p),
        Err(JournalError::BadHeader { .. })
    ));
    fs::write(&p, "{\"ts\":\"t\",\"event\":{\"type\":\"turn_started\"}}\n").unwrap();
    assert!(matches!(
        read_journal(&p),
        Err(JournalError::BadHeader { .. })
    ));
    fs::write(&p, "{\"type\":\"session_meta\",\"vers").unwrap();
    assert!(matches!(
        read_journal(&p),
        Err(JournalError::BadHeader { .. })
    ));
    let mut newer = serde_json::to_value(meta(ID_A, "/p")).unwrap();
    newer["type"] = "session_meta".into();
    newer["version"] = 2.into();
    fs::write(&p, newer.to_string() + "\n").unwrap();
    assert!(matches!(
        read_journal(&p),
        Err(JournalError::UnsupportedVersion { version: 2, .. })
    ));
    assert!(matches!(
        read_journal(&tmp.path().join("missing.jsonl")),
        Err(JournalError::Io { .. })
    ));
}

// ---- summaries ----------------------------------------------------------------------------

#[test]
fn list_is_most_recently_active_first_and_skips_broken_files() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    write_session(data, ID_A, "/p", &["a1", "a2"], Some("ca"), day(1));
    write_session(data, ID_B, "/q", &["b1"], Some("cb"), day(3));
    write_session(data, ID_C, "/p", &[], None, day(0));
    // Not journals or broken: left out.
    let month = sessions_dir(data).join("2026").join("12");
    fs::write(month.join("notes.jsonl"), "x").unwrap();
    fs::write(month.join("20261211T080000Z-dddddd.jsonl"), "garbage\n").unwrap();

    let list = list_sessions(data);
    let ids: Vec<&str> = list.iter().map(|s| s.session_id.as_str()).collect();
    assert_eq!(ids, vec![ID_C, ID_A, ID_B]);
    let a = &list[1];
    assert_eq!(a.first_user_message.as_deref(), Some("a1"));
    assert_eq!(a.turns, 2);
    assert_eq!(a.project_root, PathBuf::from("/p"));
    assert_eq!(a.cwd, PathBuf::from("/p").join("src"));
    assert_eq!(a.created_at, "2026-12-18T10:20:30.000Z");
    assert_eq!(a.modified, day(1));
    assert_eq!(
        a.last_state.as_ref().unwrap().conversation_uuid.as_deref(),
        Some("ca")
    );
    assert_eq!(list[0].turns, 0);
    assert_eq!(list[0].first_user_message, None);
    assert!(list_sessions(&tmp.path().join("nothing")).is_empty());
}

#[test]
fn latest_for_project_needs_the_root_and_a_conversation() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    write_session(data, ID_A, "/p", &["a"], Some("ca"), day(2));
    write_session(data, ID_B, "/p", &["b"], Some("cb"), day(1));
    // The newest one of /p has no conversation yet: nothing to continue there.
    write_session(data, ID_C, "/p", &[], None, day(0));
    write_session(
        data,
        "20261212T080000Z-qqqqqq",
        "/q",
        &["q"],
        Some("cq"),
        day(0),
    );

    let latest = latest_for_project(data, Path::new("/p")).unwrap();
    assert_eq!(latest.session_id, ID_B);
    assert_eq!(
        latest_for_project(data, Path::new("/q"))
            .unwrap()
            .session_id,
        "20261212T080000Z-qqqqqq"
    );
    assert_eq!(latest_for_project(data, Path::new("/r")), None);
}

#[test]
fn find_session_by_id() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write_session(tmp.path(), ID_A, "/p", &["a"], Some("ca"), day(0));
    let found = find_session(tmp.path(), ID_A).unwrap().unwrap();
    assert_eq!(found.path, path);
    assert_eq!(found.first_user_message.as_deref(), Some("a"));
    assert_eq!(find_session(tmp.path(), ID_B).unwrap(), None);
    assert_eq!(find_session(tmp.path(), "../../etc/passwd").unwrap(), None);
    fs::write(&path, "broken\n").unwrap();
    assert!(find_session(tmp.path(), ID_A).is_err());
}

#[test]
fn recap_has_the_last_three_user_messages_and_the_last_assistant_text() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write_session(
        tmp.path(),
        ID_A,
        "/p",
        &["m1", "m2", "m3", "m4"],
        Some("c"),
        day(0),
    );
    // A final tool-call message without text does not hide the last text.
    let mut w = JournalWriter::append(&path).unwrap();
    w.event(&Event::AssistantMessage {
        uuid: "a9".into(),
        text: " ".into(),
        tool_calls: vec![],
        perhaps_cut: false,
    })
    .unwrap();
    let r = recap(&read_journal(&path).unwrap());
    assert_eq!(r.user_messages, vec!["m2", "m3", "m4"]);
    assert_eq!(r.assistant_text.as_deref(), Some("answer to m4"));

    // Without UserMessage events the UserInput ops are the user's messages.
    let mut w = JournalWriter::create(tmp.path(), &meta(ID_B, "/p")).unwrap();
    w.op(&Op::UserInput {
        text: "only".into(),
    })
    .unwrap();
    let j = read_journal(w.path().unwrap()).unwrap();
    assert_eq!(
        recap(&j),
        Recap {
            user_messages: vec!["only".into()],
            assistant_text: None,
            answer_end: AnswerEnd::Whole,
        }
    );
    assert_eq!(j.summary(day(0)).turns, 1);
}

#[test]
fn a_cut_answer_is_kept_for_the_recap_and_the_export() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = JournalWriter::create(tmp.path(), &meta(ID_A, "/p"))
        .unwrap()
        .with_clock(fixed_clock);
    let path = w.path().unwrap().to_path_buf();
    w.event(&Event::user("q".into())).unwrap();
    let place = StoppedAt {
        leaf: Some("u1".into()),
        answer: Some("a1".into()),
        accepted: Vec::new(),
    };
    w.cut_answer("Нача", &place).unwrap();
    assert_eq!(
        lines(&path)[2],
        r#"{"ts":"2026-12-18T10:20:30.045Z","cut_answer":{"text":"Нача","leaf":"u1","answer":"a1"}}"#
    );
    // An answer stopped before its first word hides nothing.
    w.cut_answer("", &StoppedAt::default()).unwrap();
    let journal = read_journal(&path).unwrap();
    let places: Vec<_> = journal
        .records
        .iter()
        .filter_map(|record| match record {
            JournalRecord::CutAnswer { place, .. } => Some(place.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(places, [place, StoppedAt::default()]);
    assert!(journal.warnings.is_empty(), "{:?}", journal.warnings);
    let last = recap(&journal);
    assert_eq!(last.assistant_text.as_deref(), Some("Нача"));
    assert_eq!(last.answer_end, AnswerEnd::Cut);
    let exported = markdown(&journal);
    assert!(
        exported.ends_with("## Напарник (ответ прерван)\n\nНача\n"),
        "{exported}"
    );
}

/// The mark is a field of the event: a journal without it is read as before.
#[test]
fn an_answer_that_may_be_cut_is_marked_in_the_recap_and_the_export() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = JournalWriter::create(tmp.path(), &meta(ID_A, "/p")).unwrap();
    let path = w.path().unwrap().to_path_buf();
    let line = |mark: &str| {
        let event = r#""type":"assistant_message","uuid":"a1","text":"Ответ","tool_calls":[]"#;
        format!("{{\"ts\":\"2026-12-18T10:20:30.045Z\",\"event\":{{{event}{mark}}}}}\n")
    };
    w.event(&Event::user("q".into())).unwrap();
    let begin = fs::read_to_string(&path).unwrap();
    for (mark, end, heading) in [
        ("", AnswerEnd::Whole, "## Напарник\n\nОтвет\n"),
        (
            r#","perhaps_cut":true"#,
            AnswerEnd::PerhapsCut,
            "## Напарник (ответ может быть неполным)\n\nОтвет\n",
        ),
    ] {
        fs::write(&path, format!("{begin}{}", line(mark))).unwrap();
        let journal = read_journal(&path).unwrap();
        assert_eq!(journal.records.len(), 2, "{:?}", journal.warnings);
        let last = recap(&journal);
        assert_eq!(last.assistant_text.as_deref(), Some("Ответ"));
        assert_eq!(last.answer_end, end);
        let exported = markdown(&journal);
        assert!(exported.ends_with(heading), "{exported}");
    }
}

/// No state line follows a cut answer: the lists must find the one before it.
#[test]
fn a_long_cut_answer_does_not_hide_the_state_from_the_lists() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = JournalWriter::create(tmp.path(), &meta(ID_A, "/p")).unwrap();
    let path = w.path().unwrap().to_path_buf();
    let place = StoppedAt::default();
    for _ in 0..3 {
        w.cut_answer(&"я".repeat(CUT_ANSWER_BYTES), &place).unwrap();
    }
    let last = state(Some("conv"), Some("leaf"));
    w.state(&last).unwrap();
    // The worst case: every character takes six bytes.
    let worst = "\u{1}".repeat(2 * CUT_ANSWER_BYTES);
    w.cut_answer(&worst, &place).unwrap();
    let found = summarize(&path).unwrap();
    assert!(!found.turns_complete);
    assert_eq!(found.last_state, Some(last));
}

#[test]
fn a_summary_does_not_count_inputs_the_budget_gate_refused() {
    let tmp = tempfile::tempdir().unwrap();
    // New format: every turn has `TurnStarted`; the refused one has no `UserMessage`.
    let mut w = JournalWriter::create(tmp.path(), &meta(ID_A, "/p")).unwrap();
    w.op(&Op::UserInput {
        text: "refused".into(),
    })
    .unwrap();
    w.event(&Event::TurnStarted).unwrap();
    w.event(&Event::TurnCompleted {
        last_message_uuid: None,
        denied_calls: 0,
        executed_calls: 0,
        stopped_by_user: false,
    })
    .unwrap();
    let path = w.path().unwrap().to_path_buf();
    drop(w);
    let summary = summarize(&path).unwrap();
    assert_eq!((summary.turns, summary.first_user_message), (0, None));
    // The same as the full read.
    assert!(read_journal(&path).unwrap().user_messages().is_empty());
}

// ---- retention ----------------------------------------------------------------------------

#[test]
fn expired_sessions_are_those_inactive_longer_than_keep_days() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    write_session(data, ID_A, "/p", &["a"], Some("ca"), day(31));
    write_session(data, ID_B, "/p", &["b"], Some("cb"), day(29));
    write_session(data, ID_C, "/q", &["c"], Some("cc"), day(45));
    let now = day(0);

    let ids =
        |v: Vec<JournalSummary>| -> Vec<String> { v.into_iter().map(|s| s.session_id).collect() };
    assert_eq!(ids(expired_sessions(data, 30, now)), vec![ID_A, ID_C]);
    assert_eq!(ids(expired_sessions(data, 40, now)), vec![ID_C]);
    assert!(expired_sessions(data, 0, now).is_empty());
    // The server conversation to delete comes with the summary.
    let expired = expired_sessions(data, 40, now);
    assert_eq!(
        expired[0]
            .last_state
            .as_ref()
            .unwrap()
            .conversation_uuid
            .as_deref(),
        Some("cc")
    );
}

#[test]
fn remove_journal_files_removes_only_the_listed_files() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let a = write_session(data, ID_A, "/p", &["a"], None, day(0));
    let b = write_session(data, ID_B, "/p", &["b"], None, day(0));
    let c = write_session(data, ID_C, "/p", &["c"], None, day(0));
    let other = data.join("keep.txt");
    fs::write(&other, "x").unwrap();
    let missing = journal_path(data, "20260101T000000Z-zzzzzz").unwrap();

    let failed = remove_journal_files(&[c.clone(), a.clone(), other.clone(), missing.clone()]);
    let failed: Vec<(PathBuf, io::ErrorKind)> =
        failed.into_iter().map(|(p, e)| (p, e.kind())).collect();
    assert_eq!(
        failed,
        vec![
            (other.clone(), io::ErrorKind::InvalidInput),
            (missing, io::ErrorKind::NotFound),
        ]
    );
    assert!(!a.exists());
    assert!(!c.exists());
    assert!(b.exists());
    assert!(other.exists());
    // November became empty: its month and year directories are gone; December keeps B.
    let sessions = sessions_dir(data);
    assert!(!sessions.join("2026").join("11").exists());
    assert!(sessions.join("2026").join("12").is_dir());
    assert!(sessions.is_dir());

    // The last journal of the year: month and year go, `sessions` stays.
    assert!(remove_journal_files(std::slice::from_ref(&b)).is_empty());
    assert!(!sessions.join("2026").exists());
    assert!(sessions.is_dir());
}

#[test]
fn remove_journal_files_keeps_directories_outside_the_layout() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("elsewhere");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{ID_A}.jsonl"));
    File::create(&file).unwrap();
    assert!(remove_journal_files(std::slice::from_ref(&file)).is_empty());
    assert!(!file.exists());
    assert!(
        dir.is_dir(),
        "an empty directory outside sessions/YYYY/MM stays"
    );
}

// ---------------------------------------------------------------- session lock

/// An empty journal file in a temporary directory.
fn lockable_journal() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join(format!("{ID_A}.jsonl"));
    fs::write(&journal, "{}\n").unwrap();
    (tmp, journal)
}

#[test]
fn a_second_handle_in_the_same_process_is_refused_until_the_first_is_dropped() {
    let (_tmp, journal) = lockable_journal();
    let lock = SessionLock::acquire(&journal).unwrap();
    assert_eq!(lock.path(), lock_path(&journal));
    let err = SessionLock::acquire(&journal).unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("сессия уже открыта другим процессом"),
        "{message}"
    );
    if cfg!(windows) {
        // Windows denies I/O through a second handle while the exclusive lock is held.
        assert!(matches!(err, LockError::Held { info: None, .. }));
        assert!(message.contains("pid неизвестен"), "{message}");
    } else {
        assert!(
            matches!(err, LockError::Held { info: Some(i), .. } if i.pid == std::process::id())
        );
        assert!(
            message.contains(&format!("pid {}", std::process::id())),
            "{message}"
        );
    }

    // Releasing closes the file and keeps it: the next handle locks the same file. `flock` belongs
    // to the open file description, and another test of this process that starts a child at this
    // moment holds a copy of it between `fork` and `exec` (the descriptor is CLOEXEC, so only until
    // the `exec`): the release is then seen a moment later. Hence a bounded wait, not one try (the
    // single try failed now and then on loaded hosts and in CI).
    drop(lock);
    let lock_file = lock_path(&journal);
    assert!(lock_file.exists());
    let info: LockInfo = serde_json::from_slice(&fs::read(lock_file).unwrap()).unwrap();
    assert_eq!(info.pid, std::process::id());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let again = loop {
        match SessionLock::acquire(&journal) {
            Ok(lock) => break lock,
            Err(LockError::Held { .. }) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => panic!("the released lock is not free again: {e}"),
        }
    };
    assert!(SessionLock::acquire(&journal).is_err());
    drop(again);
}

#[test]
fn a_lock_file_left_behind_without_a_holder_does_not_lock() {
    // What a killed holder leaves: the file with its data, but no OS lock.
    let (_tmp, journal) = lockable_journal();
    fs::write(
        lock_path(&journal),
        r#"{"pid": 4242, "started_at": "2026-12-18T08:00:00Z"}"#,
    )
    .unwrap();
    let lock = SessionLock::acquire(&journal).unwrap();
    let path = lock.path().to_owned();
    drop(lock);
    let info: LockInfo = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(info.pid, std::process::id());
}

#[test]
fn removing_a_journal_removes_its_stale_lock() {
    let (_tmp, journal) = lockable_journal();
    let lock = lock_path(&journal);
    fs::write(&lock, "torn").unwrap();
    assert!(remove_journal_files(std::slice::from_ref(&journal)).is_empty());
    assert!(!lock.exists());
}

// ---------------------------------------------------------------- bounded summaries

/// A reader that counts the bytes it hands out.
struct Counting<R> {
    inner: R,
    read: u64,
}

impl<R: io::Read> io::Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        Ok(n)
    }
}

impl<R: io::Seek> io::Seek for Counting<R> {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

#[test]
fn a_summary_of_a_long_journal_reads_only_its_head_and_tail() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = JournalWriter::create(tmp.path(), &meta(ID_A, "/p")).unwrap();
    w.event(&Event::user("первый вопрос".into())).unwrap();
    w.state(&state(Some("c-old"), Some("leaf-old"))).unwrap();
    let answer = "ответ ".repeat(200);
    for i in 0..8_000 {
        w.event(&Event::AssistantMessage {
            uuid: format!("a{i}"),
            text: answer.clone(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        })
        .unwrap();
    }
    w.event(&Event::user("второй вопрос".into())).unwrap();
    w.state(&state(Some("c-new"), Some("leaf-new"))).unwrap();
    let path = w.path().unwrap().to_path_buf();
    drop(w);
    let bytes = fs::read(&path).unwrap();
    let len = bytes.len() as u64;
    assert!(len > 4 * (SUMMARY_HEAD_BYTES + SUMMARY_TAIL_BYTES), "{len}");

    let mut reader = Counting {
        inner: io::Cursor::new(bytes),
        read: 0,
    };
    let summary = super::reader::summarize_from(&mut reader, len, &path, day(0)).unwrap();
    assert!(
        reader.read <= SUMMARY_HEAD_BYTES + SUMMARY_TAIL_BYTES,
        "{} bytes read",
        reader.read
    );
    assert_eq!(summary.session_id, ID_A);
    assert_eq!(summary.first_user_message.as_deref(), Some("первый вопрос"));
    assert_eq!(
        summary.last_state.unwrap().conversation_uuid.as_deref(),
        Some("c-new")
    );
    assert_eq!((summary.turns, summary.turns_complete), (1, false));
    // The file version reads the same.
    let from_file = summarize(&path).unwrap();
    assert_eq!(
        from_file.first_user_message.as_deref(),
        Some("первый вопрос")
    );
    assert!(!from_file.turns_complete);
}

/// A message with an attached file of `lines` lines, in the order the engine journals it. The
/// session is written at `day(0)`; `old` leaves out what earlier versions did not write.
fn write_long_message(data: &Path, lines: usize, old: bool) -> (PathBuf, String) {
    let file = crate::attached_file("/p/garden.txt", &"3 груши\n".repeat(lines));
    let text = format!("{file} Сколько груш?");
    let mut w = JournalWriter::create(data, &meta(ID_A, "/p")).unwrap();
    w.op(&Op::UserInput { text: text.clone() }).unwrap();
    w.event(&Event::TurnStarted).unwrap();
    w.event(&Event::user(text.clone())).unwrap();
    w.state(&state(Some("c"), Some("leaf"))).unwrap();
    let path = w.path().unwrap().to_path_buf();
    drop(w);
    if old {
        let journal = fs::read_to_string(&path).unwrap();
        let (before, rest) = journal.split_once(r#""begins":"#).unwrap();
        let (_, after) = rest.split_once(r#","op":"#).unwrap();
        fs::write(&path, format!(r#"{before}"op":{after}"#)).unwrap();
    }
    (path, text)
}

/// 12 000 lines: the op is in the part read, its event is not. 30 000 lines: the op is cut too.
#[test]
fn a_very_long_first_message_is_found_in_the_part_read() {
    let first = |summary: &JournalSummary| {
        let message = summary.first_user_message.as_deref();
        message.map(crate::named_files)
    };
    let named = Some("[вложение garden.txt] Сколько груш?".to_owned());
    for (lines, old, expected, turns) in [
        (12_000, false, named.clone(), 1),
        (12_000, true, named.clone(), 1),
        (30_000, false, named, 1),
        (30_000, true, None, 0),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (path, text) = write_long_message(tmp.path(), lines, old);
        let bytes = fs::read(&path).unwrap();
        let len = bytes.len() as u64;
        let mut reader = Counting {
            inner: io::Cursor::new(bytes),
            read: 0,
        };
        let summary = super::reader::summarize_from(&mut reader, len, &path, day(0)).unwrap();
        assert!(reader.read <= SUMMARY_HEAD_BYTES + SUMMARY_TAIL_BYTES);
        assert_eq!(first(&summary), expected, "{lines} {old}");
        assert_eq!((summary.turns, summary.turns_complete), (turns, false));
        assert_eq!(summary.message_unread, turns == 0, "{lines} {old}");
        // The message itself is whole, and nothing in the journal is a warning.
        let journal = read_journal(&path).unwrap();
        assert!(journal.warnings.is_empty(), "{:?}", journal.warnings);
        assert_eq!(journal.user_messages(), [text.as_str()]);
    }
}

#[test]
fn only_a_long_message_has_its_beginning_in_front() {
    let line = |text: String| {
        let mut w = JournalWriter::from_writer(Vec::new()).with_clock(fixed_clock);
        w.op(&Op::UserInput { text }).unwrap();
        String::from_utf8(w.into_inner()).unwrap()
    };
    assert!(!line("я".repeat(16 * 1024)).contains("begins"));
    let long = line(format!("a \"b\",\"op\":\n{}", "я".repeat(16 * 1024)));
    let start = r#"{"ts":"2026-12-18T10:20:30.045Z","begins":"a \"b\",\"op\": яяя"#;
    assert!(long.starts_with(start));
    let whole: serde_json::Value = serde_json::from_str(&long).unwrap();
    let begins = whole["begins"].as_str().unwrap();
    assert_eq!(begins.chars().count(), 200);
    let cut = &long.as_bytes()[..long.len() / 2];
    assert_eq!(super::beginning::beginning_in(cut).as_deref(), Some(begins));
}

/// The budget gate refused it: it was never sent, though the journal goes on far beyond.
#[test]
fn a_long_message_that_was_refused_is_not_the_first() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = JournalWriter::create(tmp.path(), &meta(ID_A, "/p")).unwrap();
    let text = "refused ".repeat(5_000);
    w.op(&Op::UserInput { text }).unwrap();
    w.event(&Event::TurnStarted).unwrap();
    w.event(&Event::TurnInterrupted).unwrap();
    let message = "x".repeat(usize::try_from(SUMMARY_HEAD_BYTES).unwrap());
    w.event(&Event::Warning { message }).unwrap();
    let summary = summarize(w.path().unwrap()).unwrap();
    assert!(!summary.message_unread);
    assert_eq!((summary.turns, summary.first_user_message), (0, None));
}

/// The part read has no message, but not because a message is long.
#[test]
fn a_long_output_of_a_command_is_not_a_long_message() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = JournalWriter::create(tmp.path(), &meta(ID_A, "/p")).unwrap();
    let command = "cat big.log".to_owned();
    w.op(&Op::UserCommand { command }).unwrap();
    w.event(&Event::TurnStarted).unwrap();
    w.event(&Event::ToolCallFinished {
        call_id: "c1".into(),
        status: CallStatus::Ok,
        output_preview: "x".repeat(usize::try_from(SUMMARY_HEAD_BYTES).unwrap()),
        missing: false,
    })
    .unwrap();
    let text = "Что в журнале?".to_owned();
    w.op(&Op::UserInput { text: text.clone() }).unwrap();
    w.event(&Event::user(text)).unwrap();
    let summary = summarize(w.path().unwrap()).unwrap();
    assert!(!summary.turns_complete);
    assert!(!summary.message_unread);
    assert_eq!((summary.turns, summary.first_user_message), (0, None));
}

// ---- archive ------------------------------------------------------------------------------

#[test]
fn an_archived_session_is_listed_apart_and_never_expires() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let a = write_session(data, ID_A, "/p", &["a"], Some("ca"), day(31));
    write_session(data, ID_B, "/p", &["b"], Some("cb"), day(29));
    let before = fs::read(&a).unwrap();
    let written = fs::metadata(&a).unwrap().modified().unwrap();
    let ids =
        |v: Vec<JournalSummary>| -> Vec<String> { v.into_iter().map(|s| s.session_id).collect() };

    archive(&a).unwrap();
    assert!(is_archived(&a));
    // The journal is as it was.
    assert_eq!(fs::read(&a).unwrap(), before);
    assert_eq!(fs::metadata(&a).unwrap().modified().unwrap(), written);
    assert_eq!(ids(list_sessions(data)), vec![ID_B]);
    assert_eq!(ids(list_archived_sessions(data)), vec![ID_A]);
    assert!(expired_sessions(data, 30, day(0)).is_empty());
    let latest = latest_for_project(data, Path::new("/p")).unwrap();
    assert_eq!(latest.session_id, ID_B);

    // Brought back, it has a new term, and its last activity stays: it is not the one
    // `--continue` takes.
    unarchive(&a, day(0)).unwrap();
    assert!(!is_archived(&a));
    assert_eq!(fs::metadata(&a).unwrap().modified().unwrap(), written);
    assert_eq!(ids(list_sessions(data)), vec![ID_B, ID_A]);
    let latest = latest_for_project(data, Path::new("/p")).unwrap();
    assert_eq!(latest.session_id, ID_B);
    assert!(expired_sessions(data, 30, day(0)).is_empty());
    // The new term ends too.
    let later = day(0) + Duration::from_secs(31 * 86_400);
    assert_eq!(ids(expired_sessions(data, 30, later)), vec![ID_B, ID_A]);
    // Nothing is touched for one that is not archived.
    let marked = fs::metadata(restored_path(&a)).unwrap().modified().unwrap();
    unarchive(&a, day(5)).unwrap();
    let kept = fs::metadata(restored_path(&a)).unwrap().modified().unwrap();
    assert_eq!(kept, marked);

    // The marks go with their journal.
    archive(&a).unwrap();
    assert!(remove_journal_files(std::slice::from_ref(&a)).is_empty());
    assert!(!a.exists() && !archive_path(&a).exists() && !restored_path(&a).exists());
}
