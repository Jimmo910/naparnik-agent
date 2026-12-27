//! Command directories for questions and exit codes for the agent's report.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use naparnik_core::display::{paragraph, sanitize};
use naparnik_core::permissions::resolve_path;
use naparnik_core::protocol::{Event, ToolCallInfo};
use naparnik_tools::RunCommand;
use serde_json::Value;

use super::Ran;

const COMMAND_CHARS: usize = 200;
const EXIT_CODE: &str = "exit code: ";

#[derive(Default)]
pub(super) struct Commands {
    /// Call ids belong to one assistant message.
    calls: Vec<ToolCallInfo>,
    /// Index in `ran` for each command awaiting its result.
    open: HashMap<String, usize>,
    pub(super) ran: Vec<Ran>,
}

impl Commands {
    pub(super) fn directory(&self, id: &str, command: &str, base: &Path) -> Option<PathBuf> {
        let mut calls = self.calls.iter().filter(|call| call.id == id);
        let call = calls.next()?;
        if calls.next().is_some() {
            return None;
        }
        let args: Value = serde_json::from_str(&call.arguments).ok()?;
        if args.get("command")?.as_str()? != command {
            return None;
        }
        let dir = match args.get("cwd") {
            None | Some(Value::Null) => "",
            Some(value) => value.as_str()?,
        };
        Some(resolve_path(Path::new(dir), base))
    }

    pub(super) fn track(&mut self, event: &Event) {
        match event {
            Event::AssistantMessage { tool_calls, .. } => {
                self.open.clear();
                self.calls = tool_calls
                    .iter()
                    .filter(|call| call.name == RunCommand::NAME)
                    .cloned()
                    .collect();
            }
            Event::ToolCallStarted {
                call_id,
                name,
                summary,
                ..
            } if name == RunCommand::NAME => {
                self.open.insert(call_id.clone(), self.ran.len());
                self.ran.push(Ran {
                    command: paragraph(&sanitize(summary), COMMAND_CHARS),
                    exit: None,
                });
            }
            Event::ToolCallFinished {
                call_id,
                output_preview,
                ..
            } => {
                if let Some(index) = self.open.remove(call_id) {
                    let line = output_preview.lines().next();
                    self.ran[index].exit =
                        line.filter(|l| l.starts_with(EXIT_CODE)).map(str::to_owned);
                }
            }
            _ => {}
        }
    }
}
