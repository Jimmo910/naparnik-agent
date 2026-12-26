//! Run the actual CLI against synthetic local journals, without a stored key.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

fn run(home: &Path, args: &[&str]) -> std::io::Result<Output> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_naparnik"));
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("NAPARNIK_") {
            command.env_remove(name);
        }
    }
    command
        .current_dir(home)
        .env("NAPARNIK_CONFIG_DIR", home.join("config"))
        .env("NAPARNIK_DATA_DIR", home.join("data"))
        .env("NAPARNIK_WORKMATE_HOME", home)
        .env("NAPARNIK_BASE_URL", "https://offline.invalid")
        .env("HOME", home)
        .stdin(Stdio::null())
        .args(args)
        .output()
}

#[test]
fn sessions_json_without_journals_is_one_empty_array() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let r = run(home.path(), &["sessions", "--json"])?;
    assert!(r.status.success(), "{:?}", r.stderr);
    let stdout = String::from_utf8(r.stdout)?;
    assert!(stdout.lines().eq(["[]"]), "{stdout:?}");
    assert!(r.stderr.is_empty(), "{:?}", r.stderr);
    Ok(())
}

#[test]
fn sessions_json_omits_a_journal_with_an_invalid_header_date() -> anyhow::Result<()> {
    const ID: &str = "20261217T100000Z-aaaaaa";
    let home = tempfile::tempdir()?;
    write_inventory_journal(home.path(), ID, 1, 1_797_589_230, false)?;
    let data = home.path().join("data");
    let path = naparnik_core::session::journal_path(&data, ID)
        .ok_or_else(|| anyhow::anyhow!("invalid synthetic session ID: {ID}"))?;
    let journal = std::fs::read_to_string(&path)?;
    std::fs::write(
        path,
        journal.replace("2026-12-17T10:00:00.000Z", "private date marker"),
    )?;

    let r = run(home.path(), &["sessions", "--json"])?;
    assert!(r.status.success(), "{:?}", r.stderr);
    let stdout = String::from_utf8(r.stdout)?;
    assert!(stdout.lines().eq(["[]"]), "{stdout:?}");
    Ok(())
}

#[test]
fn sessions_json_lists_only_metadata_in_last_activity_order() -> anyhow::Result<()> {
    const OLDER_ID: &str = "20261217T100000Z-aaaaaa";
    const NEWER_ID: &str = "20261218T100000Z-bbbbbb";
    let home = tempfile::tempdir()?;
    write_inventory_journal(home.path(), NEWER_ID, 2, 1_797_589_230, true)?;
    write_inventory_journal(home.path(), OLDER_ID, 1, 1_797_589_240, false)?;

    let r = run(home.path(), &["sessions", "--json"])?;
    assert!(r.status.success(), "{:?}", r.stderr);
    assert!(r.stderr.is_empty(), "{:?}", r.stderr);
    let stdout = String::from_utf8(r.stdout)?;
    assert_eq!(stdout.lines().count(), 1);
    let actual: Value = serde_json::from_str(&stdout)?;
    assert_eq!(
        actual,
        json!([
            {
                "session_id": OLDER_ID,
                "created_at": "2026-12-17T10:00:00.000Z",
                "last_activity_at": "2026-12-18T10:20:40.000Z",
                "turns": 1,
                "turns_complete": true
            },
            {
                "session_id": NEWER_ID,
                "created_at": "2026-12-18T10:00:00.000Z",
                "last_activity_at": "2026-12-18T10:20:30.000Z",
                "turns": 2,
                "turns_complete": false
            }
        ])
    );

    let table = run(home.path(), &["sessions"])?;
    assert!(table.status.success(), "{:?}", table.stderr);
    let table = String::from_utf8(table.stdout)?;
    let rows: Vec<_> = table.lines().skip(1).collect();
    assert_eq!(rows.len(), 2, "{table}");
    assert!(rows[0].starts_with(OLDER_ID) && rows[1].starts_with(NEWER_ID));
    assert!(rows[0].contains("private prompt marker"));
    Ok(())
}

#[test]
fn a_session_with_a_very_long_first_message_is_named_in_the_table() -> anyhow::Result<()> {
    use naparnik_core::protocol::{Event, Op};
    use naparnik_core::session::{JournalSink, JournalWriter, SessionMeta};

    let home = tempfile::tempdir()?;
    let file = naparnik_core::attached_file("/p/garden.txt", &"3 груши\n".repeat(30_000));
    let text = format!("{file} Сколько груш?");
    let meta = SessionMeta::new("/p".into(), "/p".into(), "https://example.invalid".into());
    let mut journal = JournalWriter::create(&home.path().join("data"), &meta)?;
    journal.op(&Op::UserInput { text: text.clone() })?;
    journal.event(&Event::TurnStarted)?;
    journal.event(&Event::UserMessage { text })?;
    drop(journal);

    let r = run(home.path(), &["sessions"])?;
    assert!(r.status.success(), "{:?}", r.stderr);
    let table = String::from_utf8(r.stdout)?;
    let row = table.lines().nth(1).unwrap_or_default();
    assert!(row.starts_with(&meta.session_id), "{table}");
    assert!(
        row.ends_with("[вложение garden.txt] Сколько груш?"),
        "{table}"
    );
    Ok(())
}

fn write_inventory_journal(
    home: &Path,
    id: &str,
    turns: usize,
    modified: u64,
    long: bool,
) -> anyhow::Result<()> {
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::Event;
    use naparnik_core::session::{
        JOURNAL_VERSION, JournalSink, JournalWriter, SUMMARY_HEAD_BYTES, SessionMeta, SessionState,
        journal_path,
    };

    let data = home.join("data");
    let path = journal_path(&data, id)
        .ok_or_else(|| anyhow::anyhow!("invalid synthetic session ID: {id}"))?;
    let day = id
        .get(6..8)
        .ok_or_else(|| anyhow::anyhow!("missing day in synthetic session ID: {id}"))?;
    let meta = SessionMeta {
        version: JOURNAL_VERSION,
        session_id: id.to_owned(),
        created_at: format!("2026-12-{day}T10:00:00.000Z"),
        cwd: home.join("private-working-directory"),
        project_root: home.join("private-project-root"),
        base_url: "https://example.invalid/private-server-marker".to_owned(),
        program_version: "0.0.0".to_owned(),
    };
    let mut journal = JournalWriter::create(&data, &meta)?;
    for _ in 0..turns {
        journal.event(&Event::UserMessage {
            text: "private prompt marker".to_owned(),
        })?;
    }
    if long {
        journal.event(&Event::UserMessage {
            text: "x".repeat(usize::try_from(SUMMARY_HEAD_BYTES)?),
        })?;
    }
    journal.state(&SessionState {
        conversation_uuid: Some("00000000-0000-4000-8000-000000000001".to_owned()),
        leaf_uuid: None,
        unconfirmed_calls: Vec::new(),
        pending_calls: Vec::new(),
        preamble_due: false,
        mode: PermissionMode::Ask,
        title: None,
        extra_dirs: Vec::new(),
    })?;
    drop(journal);
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(modified))?;
    Ok(())
}
