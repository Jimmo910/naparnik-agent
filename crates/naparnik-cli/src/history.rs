//! Saved sessions for the front ends: finding the one to resume, the list, the recap.

use std::path::{Path, PathBuf};

use anyhow::bail;
use jiff::tz::TimeZone;
use naparnik_core::config::{Dirs, SystemEnv};
use naparnik_core::display::sanitize;
use naparnik_core::named_files;
use naparnik_core::session::{
    Journal, JournalSummary, SessionLock, find_session, latest_for_project, read_journal, recap,
    same_base_url,
};
use naparnik_core::time::local_time;

use crate::text;

/// The first user message in `naparnik sessions` is cut to this many characters.
pub const FIRST_MESSAGE_CHARS: usize = 60;
/// A user message in the recap is cut to this many characters.
pub const RECAP_USER_CHARS: usize = 200;
/// The assistant text in the recap is cut to this many characters.
pub const RECAP_ASSISTANT_CHARS: usize = 400;

/// The data directory of this OS user (`NAPARNIK_DATA_DIR` honoured).
pub fn data_dir() -> anyhow::Result<PathBuf> {
    Ok(Dirs::system(&SystemEnv)?.data)
}

/// A saved session opened to be resumed: its lock and the journal read under it.
#[derive(Debug)]
pub struct Locked {
    pub journal: Journal,
    pub lock: SessionLock,
}

/// Locks the session of the journal at `path`, then reads the journal: what is resumed is what
/// was written before the lock was taken, never a journal another process still appends to. A
/// session held elsewhere is a [`naparnik_core::session::LockError`].
pub fn open(path: &Path) -> anyhow::Result<Locked> {
    let lock = SessionLock::acquire(path)?;
    let journal = read_journal(path)?;
    Ok(Locked { journal, lock })
}

/// The session `id`, locked and read ([`open`]).
pub fn by_id(data_dir: &Path, id: &str) -> anyhow::Result<Locked> {
    match find_session(data_dir, id)? {
        Some(summary) => open(&summary.path),
        None => bail!("{} {id}", text::SESSION_NOT_FOUND),
    }
}

/// The most recently active session of `project_root` that has a conversation, locked and read
/// ([`open`]).
pub fn latest(data_dir: &Path, project_root: &Path) -> anyhow::Result<Locked> {
    match latest_for_project(data_dir, project_root) {
        Some(summary) => open(&summary.path),
        None => bail!(
            "{} {}",
            text::NO_SESSIONS_FOR_PROJECT,
            project_root.display()
        ),
    }
}

/// Refuses to continue `journal` against a server other than the one it was recorded with
/// (its conversations live there).
pub fn check_server(journal: &Journal, base_url: &str) -> anyhow::Result<()> {
    if same_base_url(&journal.meta.base_url, base_url) {
        return Ok(());
    }
    bail!(
        "{} {}, {} {}; {} {}",
        text::SESSION_OTHER_SERVER,
        sanitize(&journal.meta.base_url),
        text::SESSION_OTHER_SERVER_NOW,
        sanitize(base_url),
        text::SESSION_OTHER_SERVER_HINT,
        sanitize(&journal.meta.base_url)
    )
}

/// The working directory to resume `journal` in: `--cwd` if given, else the session's own one
/// if it still exists, else the current directory (`None`).
pub fn resume_cwd(explicit: Option<&Path>, journal: &Journal) -> Option<PathBuf> {
    match explicit {
        Some(dir) => Some(dir.to_path_buf()),
        None => Some(journal.meta.cwd.clone()).filter(|d| d.is_dir()),
    }
}

/// One line for a table or a recap: whitespace runs (newlines too) become one space, control
/// characters are escaped, and the text is cut to `max` characters with `...`.
pub fn one_line(text: &str, max: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = sanitize(&joined);
    if clean.chars().count() <= max {
        return clean.into_owned();
    }
    let mut cut: String = clean.chars().take(max.saturating_sub(3)).collect();
    cut.push_str("...");
    cut
}

/// What names a session in the lists: its title (`RenameChat`), else its first user message, else
/// that this message is too long for a list to read.
pub fn heading(s: &JournalSummary) -> String {
    let first = || s.first_user_message.as_deref().map(named_files);
    let unread = || {
        s.message_unread
            .then(|| text::SESSION_LONG_START.to_owned())
    };
    let name = s.title().map(str::to_owned).or_else(first).or_else(unread);
    name.map(|m| one_line(&m, FIRST_MESSAGE_CHARS))
        .unwrap_or_default()
}

/// The table of `naparnik sessions` (and `/sessions`): id, start date and local time, turns,
/// project, title or first user message; in the order given (newest first from `list_sessions`).
pub fn table(sessions: &[JournalSummary]) -> String {
    table_in(sessions, &TimeZone::system())
}

/// [`table`] with the start times in `tz`.
fn table_in(sessions: &[JournalSummary], tz: &TimeZone) -> String {
    let mut rows: Vec<[String; 5]> = vec![text::SESSIONS_HEADER.map(str::to_owned)];
    for s in sessions {
        rows.push([
            s.session_id.clone(),
            local_time(&s.created_at, tz),
            if s.turns_complete {
                s.turns.to_string()
            } else {
                format!("{}+", s.turns)
            },
            sanitize(&s.project_root.display().to_string()).into_owned(),
            heading(s),
        ]);
    }
    let mut widths = [0usize; 5];
    for row in &rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let mut out = String::new();
    for row in &rows {
        let mut line = String::new();
        for (i, cell) in row.iter().enumerate() {
            if i + 1 == row.len() {
                line.push_str(cell);
            } else {
                let pad = widths[i] - cell.chars().count();
                line.push_str(cell);
                line.push_str(&" ".repeat(pad + 2));
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// One line of the TUI's `/resume` list: start date and local time, turns, title or first user
/// message.
pub fn label(s: &JournalSummary) -> String {
    label_in(s, &TimeZone::system())
}

/// [`label`] with the start time in `tz`.
fn label_in(s: &JournalSummary, tz: &TimeZone) -> String {
    let turns = if s.turns_complete {
        s.turns.to_string()
    } else {
        format!("{}+", s.turns)
    };
    let first = heading(s);
    format!(
        "{}  {} {turns}  {first}",
        local_time(&s.created_at, tz),
        text::RESUME_TURNS
    )
    .trim_end()
    .to_owned()
}

/// The sessions `/resume` offers: the most recently active ones first.
pub const RESUME_LIST: usize = 20;

/// The sessions of `project_root` that `/resume` offers in the line dialogue: the most recently
/// active first, at most [`RESUME_LIST`], without `current` (the session being run).
pub fn resumable(
    sessions: Vec<JournalSummary>,
    project_root: &Path,
    current: &str,
) -> Vec<JournalSummary> {
    let mut found = of_project(sessions, project_root, current);
    found.truncate(RESUME_LIST);
    found
}

/// All of them: the TUI's list searches them.
pub fn of_project(
    sessions: Vec<JournalSummary>,
    project_root: &Path,
    current: &str,
) -> Vec<JournalSummary> {
    sessions
        .into_iter()
        .filter(|s| s.project_root == project_root && s.session_id != current)
        .collect()
}

/// What typing in the TUI's `/resume` list searches: the title and the first message.
pub fn search_text(s: &JournalSummary) -> String {
    format!(
        "{}\n{}",
        s.title().unwrap_or_default(),
        s.first_user_message.as_deref().unwrap_or_default()
    )
}

/// [`table`] with a number column (from 1) in front, for `/resume`.
pub fn numbered(sessions: &[JournalSummary]) -> String {
    let table = table(sessions);
    let width = sessions.len().to_string().len().max(1);
    let mut out = String::new();
    for (i, line) in table.lines().enumerate() {
        let number = if i == 0 { String::new() } else { i.to_string() };
        out.push_str(&format!("{number:>width$}  {line}\n"));
    }
    out
}

/// The 0-based index of the session numbered `answer` in a list of `count`; `None` when it is
/// not a number from 1 to `count`.
pub fn pick(answer: &str, count: usize) -> Option<usize> {
    let number: usize = answer.trim().parse().ok()?;
    (1..=count).contains(&number).then(|| number - 1)
}

/// The recap printed when a session is resumed: the last user messages and the last assistant
/// text, each cut to one line.
pub fn recap_text(journal: &Journal) -> String {
    let recap = recap(journal);
    let mut out = format!("{} {}:\n", text::RECAP_TITLE, journal.meta.session_id);
    if recap.user_messages.is_empty() && recap.assistant_text.is_none() {
        out.push_str(&format!("  {}\n", text::RECAP_EMPTY));
    }
    for message in &recap.user_messages {
        out.push_str(&format!(
            "  {} {}\n",
            text::RECAP_USER,
            one_line(&named_files(message), RECAP_USER_CHARS)
        ));
    }
    if let Some(answer) = &recap.assistant_text {
        out.push_str(&format!(
            "  {} {}{}\n",
            text::RECAP_ASSISTANT,
            one_line(answer, RECAP_ASSISTANT_CHARS),
            recap.answer_end.note()
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::Offset;
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::Event;
    use naparnik_core::session::{JournalRecord, SessionMeta, SessionState};
    use std::time::SystemTime;

    /// UTC+7, no daylight saving time.
    fn plus7() -> TimeZone {
        TimeZone::fixed(Offset::constant(7))
    }

    fn summary(id: &str, first: Option<&str>, turns: usize) -> JournalSummary {
        JournalSummary {
            session_id: id.to_owned(),
            created_at: "2026-12-17T15:43:28Z".to_owned(),
            cwd: PathBuf::from("/p"),
            project_root: PathBuf::from("/work/проект"),
            base_url: "u".to_owned(),
            first_user_message: first.map(str::to_owned),
            turns,
            turns_complete: true,
            message_unread: false,
            last_state: None,
            path: PathBuf::from("/x.jsonl"),
            modified: SystemTime::now(),
        }
    }

    #[test]
    fn one_line_joins_lines_escapes_and_cuts() {
        assert_eq!(
            one_line("  строка 1\n\nстрока\t2 ", 60),
            "строка 1 строка 2"
        );
        assert_eq!(one_line("a\x1b[2Jb", 60), "a\\x1b[2Jb");
        let long = "я".repeat(70);
        let cut = one_line(&long, 60);
        assert_eq!(cut.chars().count(), 60);
        assert!(cut.ends_with("..."), "{cut}");
        assert_eq!(one_line(&"я".repeat(60), 60), "я".repeat(60));
    }

    #[test]
    fn resume_label_is_date_turns_and_first_message() {
        // The journal keeps UTC, the list shows the reader's time.
        assert_eq!(
            label_in(&summary("a1", Some("Исправь\nопечатку\x1b"), 3), &plus7()),
            "2026-12-17 22:43  ходов: 3  Исправь опечатку\\x1b"
        );
        let mut open = summary("a2", None, 2);
        open.turns_complete = false;
        assert_eq!(label_in(&open, &plus7()), "2026-12-17 22:43  ходов: 2+");
    }

    #[test]
    fn table_has_a_header_and_aligned_rows_in_the_given_order() {
        let long = format!("Исправь\nопечатку {}", "x".repeat(80));
        let sessions = [
            summary("20261217T154328Z-aaaaaa", Some(&long), 3),
            summary("20261216T101010Z-bbbbbb", None, 0),
        ];
        let out = table_in(&sessions, &plus7());
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3, "{out}");
        // The time below is local.
        let header: Vec<&str> = lines[0].split_whitespace().take(3).collect();
        assert_eq!(header, ["Сессия", "Начата", "Ходов"]);
        assert!(lines[1].starts_with("20261217T154328Z-aaaaaa  2026-12-17 22:43  3"));
        assert!(lines[1].contains("/work/проект"), "{out}");
        assert!(lines[1].contains("Исправь опечатку x"), "{out}");
        assert!(!lines[1].contains("x".repeat(60).as_str()), "{out}");
        assert!(lines[1].ends_with("..."), "{out}");
        assert!(lines[2].starts_with("20261216T101010Z-bbbbbb"), "{out}");
        // The project column starts at the same place in every row.
        let col = |l: &str| l.find("/work").unwrap();
        assert_eq!(col(lines[1]), col(lines[2]));
    }

    #[test]
    fn resume_offers_the_other_sessions_of_the_project_numbered() {
        let mut other = summary("20261215T000000Z-cccccc", Some("чужой"), 1);
        other.project_root = PathBuf::from("/other");
        let mut many = vec![
            summary("20261217T154328Z-current", Some("текущая"), 0),
            other,
        ];
        for i in 0..25 {
            many.push(summary(&format!("20261216T0000{i:02}Z-x"), Some("своя"), 2));
        }
        let offered = resumable(many, Path::new("/work/проект"), "20261217T154328Z-current");
        assert_eq!(offered.len(), RESUME_LIST);
        assert_eq!(offered[0].session_id, "20261216T000000Z-x");
        assert!(
            offered
                .iter()
                .all(|s| s.first_user_message.as_deref() == Some("своя"))
        );

        let out = numbered(&offered[..2]);
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[0].starts_with("   Сессия"), "{out}");
        assert!(lines[1].starts_with("1  20261216T000000Z-x"), "{out}");
        assert!(lines[2].starts_with("2  20261216T000001Z-x"), "{out}");

        assert_eq!(pick(" 2 ", 2), Some(1));
        assert_eq!(pick("1", 2), Some(0));
        assert_eq!(pick("0", 2), None);
        assert_eq!(pick("3", 2), None);
        assert_eq!(pick("два", 2), None);
    }

    #[test]
    fn recap_shows_the_last_three_user_messages_and_the_last_answer() {
        let user = |t: &str| JournalRecord::Event {
            ts: String::new(),
            event: Event::UserMessage { text: t.into() },
        };
        let answer = |t: &str| JournalRecord::Event {
            ts: String::new(),
            event: Event::AssistantMessage {
                uuid: "a".into(),
                text: t.into(),
                tool_calls: Vec::new(),
                perhaps_cut: false,
            },
        };
        let journal = Journal {
            path: PathBuf::from("/x.jsonl"),
            meta: SessionMeta::new(PathBuf::from("/p"), PathBuf::from("/p"), "u".into()),
            records: vec![
                user("первый"),
                answer("ответ 1"),
                user("второй"),
                user("третий"),
                user("четвёртый\nс переносом"),
                answer(&"длинный ответ ".repeat(50)),
            ],
            last_state: Some(SessionState {
                conversation_uuid: Some("c".into()),
                leaf_uuid: None,
                unconfirmed_calls: Vec::new(),
                pending_calls: Vec::new(),
                preamble_due: false,
                mode: PermissionMode::Ask,
                title: None,
                extra_dirs: Vec::new(),
            }),
            warnings: Vec::new(),
        };
        let out = recap_text(&journal);
        assert!(!out.contains("первый"), "{out}");
        assert!(out.contains("Вы: второй\n"), "{out}");
        assert!(out.contains("Вы: четвёртый с переносом\n"), "{out}");
        let last = out.lines().last().unwrap();
        assert!(last.starts_with("  Напарник: длинный ответ"), "{out}");
        assert!(last.ends_with("..."), "{out}");
    }

    #[test]
    fn an_attached_file_is_named_in_the_lists_and_the_recap() {
        use naparnik_core::session::{JournalSink, JournalWriter, list_sessions};

        let data = tempfile::tempdir().unwrap();
        let meta = SessionMeta::new("/p".into(), "/p".into(), "http://x".into());
        let mut writer = JournalWriter::create(data.path(), &meta).unwrap();
        let file = naparnik_core::attached_file("/p/garden.txt", "3 груши");
        writer
            .event(&Event::UserMessage {
                text: format!("{file}Сколько груш?"),
            })
            .unwrap();
        drop(writer);
        let sessions = list_sessions(data.path());
        let named = "[вложение garden.txt]Сколько груш?";
        assert_eq!(heading(&sessions[0]), named);
        let shown = table(&sessions);
        assert!(shown.contains(named), "{shown}");
        assert!(label(&sessions[0]).ends_with(named));
        let out = recap_text(&read_journal(&sessions[0].path).unwrap());
        assert!(out.contains(&format!("Вы: {named}\n")), "{out}");
    }

    /// In `/resume` of the full screen (`label`) and of the line dialogue (`numbered`).
    #[test]
    fn a_session_with_a_very_long_first_message_is_named_in_resume() {
        use naparnik_core::protocol::Op;
        use naparnik_core::session::{JournalSink, JournalWriter, summarize};

        let data = tempfile::tempdir().unwrap();
        let file = naparnik_core::attached_file("/p/garden.txt", &"3 груши\n".repeat(30_000));
        let text = format!("{file} Сколько груш?");
        let meta = SessionMeta::new("/p".into(), "/p".into(), "http://x".into());
        let mut writer = JournalWriter::create(data.path(), &meta).unwrap();
        writer.op(&Op::UserInput { text: text.clone() }).unwrap();
        writer.event(&Event::TurnStarted).unwrap();
        writer.event(&Event::UserMessage { text }).unwrap();
        let session = summarize(writer.path().unwrap()).unwrap();
        assert!(!session.turns_complete);
        let ending = "ходов: 1+  [вложение garden.txt] Сколько груш?";
        let shown = label(&session);
        assert!(shown.ends_with(ending), "{shown}");
        let offered = resumable(vec![session], Path::new("/p"), "current");
        let shown = numbered(&offered);
        assert!(shown.contains("[вложение garden.txt] Сколько груш?"));
        assert!(!shown.contains("груши"), "{shown}");

        // Written by an earlier version: the message is not known, the session is still named.
        let mut old = summary("a1", None, 0);
        assert_eq!(heading(&old), "");
        old.turns_complete = false;
        assert_eq!(heading(&old), "");
        old.message_unread = true;
        assert!(label(&old).ends_with(text::SESSION_LONG_START));
        assert!(table(&[old]).contains(text::SESSION_LONG_START));
    }

    /// The title `RenameChat` gave (kept in the journal's state line) names the session
    /// in `naparnik sessions` and in the `/resume` list instead of the first message.
    #[test]
    fn session_title_names_the_session_in_both_lists() {
        use naparnik_core::session::{JournalSink, JournalWriter, list_sessions};

        let data = tempfile::tempdir().unwrap();
        let meta = SessionMeta::new("/p".into(), "/p".into(), "http://x".into());
        let mut writer = JournalWriter::create(data.path(), &meta).unwrap();
        writer
            .event(&Event::UserMessage {
                text: "переименуй диалог".into(),
            })
            .unwrap();
        let mut state = SessionState {
            conversation_uuid: Some("c".into()),
            leaf_uuid: None,
            unconfirmed_calls: Vec::new(),
            pending_calls: Vec::new(),
            preamble_due: false,
            mode: PermissionMode::Ask,
            title: None,
            extra_dirs: Vec::new(),
        };
        writer.state(&state).unwrap();
        let before = list_sessions(data.path());
        assert!(table(&before).contains("переименуй диалог"));
        assert!(label(&before[0]).ends_with("переименуй диалог"));

        state.title = Some("Проба\nназвания".into());
        writer.state(&state).unwrap();
        drop(writer);
        let after = list_sessions(data.path());
        let shown = table(&after);
        assert!(shown.contains("Проба названия"), "{shown}");
        assert!(!shown.contains("переименуй"), "{shown}");
        assert_eq!(
            label_in(&after[0], &plus7()),
            format!(
                "{}  ходов: 1  Проба названия",
                local_time(&after[0].created_at, &plus7())
            )
        );
    }
}
