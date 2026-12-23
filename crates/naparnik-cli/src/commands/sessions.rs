//! `naparnik sessions`: the saved sessions of all projects, the most recently active first;
//! with `--archived` those of the archive.

use jiff::Timestamp;
use naparnik_core::session::{
    format_rfc3339, is_session_id, list_archived_sessions, list_sessions,
};
use serde_json::{Value, json};

use crate::errors::EXIT_OK;
use crate::history;
use crate::text;

pub fn run(json_output: bool, archived: bool) -> anyhow::Result<u8> {
    let data_dir = history::data_dir()?;
    let (sessions, none) = if archived {
        (
            list_archived_sessions(&data_dir),
            text::SESSIONS_ARCHIVE_NONE,
        )
    } else {
        (list_sessions(&data_dir), text::SESSIONS_NONE)
    };
    if json_output {
        // Journal headers are local data, not trusted as arbitrary JSON export fields.
        let rows: Vec<Value> = sessions
            .iter()
            .filter(|s| is_session_id(&s.session_id))
            .filter_map(|s| {
                let created_at = s.created_at.parse::<Timestamp>().ok()?;
                Some(json!({
                    "session_id": s.session_id,
                    "created_at": format!("{created_at:.3}"),
                    "last_activity_at": format_rfc3339(s.modified),
                    "turns": s.turns,
                    "turns_complete": s.turns_complete,
                }))
            })
            .collect();
        println!("{}", serde_json::to_string(&rows)?);
    } else if sessions.is_empty() {
        println!("{none}");
    } else {
        print!("{}", history::table(&sessions));
    }
    Ok(EXIT_OK)
}
