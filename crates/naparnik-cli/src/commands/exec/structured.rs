//! `exec --output-schema`: the schema goes to the model with the task, its final answer is read as
//! JSON and checked, and a wrong one is asked for again.

mod answer;
mod model_text;
mod schema;
mod text;

use std::io::Read as _;
use std::path::Path;

use anyhow::{Context as _, anyhow, bail};
use naparnik_core::protocol::Event;
use serde_json::Value;

use self::schema::{Mismatch, Schema};

const MAX_SCHEMA_BYTES: u64 = 64 * 1024;
/// The requests to repair the answer, after the task itself.
const REPAIRS: u32 = 2;

/// What a completed turn gave.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Checked {
    /// The answer fits: its JSON on one line.
    Fits(String),
    /// It does not: what to send the model, and what to show.
    Repair { message: String, note: String },
    /// It does not, and no request is left.
    Failed(String),
}

#[derive(Debug)]
pub(super) struct Structured {
    schema: Schema,
    /// The schema as the file has it, for the model.
    source: String,
    /// The text of the turn's last message, unless it has tool calls.
    answer: String,
    repairs: u32,
}

impl Structured {
    /// Reads and checks the schema file.
    pub(super) fn load(path: &Path) -> anyhow::Result<Self> {
        let source = read_schema(path).with_context(|| text::schema_file(path))?;
        // Windows editors like to start a file with a byte order mark.
        let source = source.trim_start_matches('\u{feff}').to_owned();
        let value: Value =
            serde_json::from_str(&source).with_context(|| text::schema_file(path))?;
        let schema = Schema::new(value)
            .map_err(|problem| anyhow!("{}: {problem}", text::schema_file(path)))?;
        Ok(Self {
            schema,
            source,
            answer: String::new(),
            repairs: 0,
        })
    }

    /// The message of the first turn.
    pub(super) fn task(&self, task: &str) -> String {
        model_text::task(task, &self.source)
    }

    /// Follows the events of a turn; `Some` when the turn completed.
    pub(super) fn observe(&mut self, event: &Event) -> Option<Checked> {
        match event {
            Event::TurnStarted => self.answer.clear(),
            Event::AssistantMessage {
                text, tool_calls, ..
            } => {
                self.answer.clear();
                if tool_calls.is_empty() {
                    self.answer.push_str(text);
                }
            }
            Event::TurnCompleted { .. } => return Some(self.check()),
            _ => {}
        }
        None
    }

    fn check(&mut self) -> Checked {
        let errors = match answer::read(&self.answer) {
            Ok((value, line)) => {
                let errors = self.schema.check(&value);
                if errors.is_empty() {
                    return Checked::Fits(line);
                }
                errors
            }
            Err(reason) => vec![Mismatch::new("$", reason)],
        };
        if self.repairs == REPAIRS {
            return Checked::Failed(text::failed(REPAIRS + 1, &errors));
        }
        self.repairs += 1;
        Checked::Repair {
            message: model_text::repair(&errors),
            note: text::repairing(self.repairs, REPAIRS, &errors),
        }
    }
}

/// What to show when the budget stops a repair.
pub(super) fn budget_stop(percent: f64) -> String {
    text::budget_stop(percent)
}

/// The text of the schema file, no more than [`MAX_SCHEMA_BYTES`] of it.
fn read_schema(path: &Path) -> anyhow::Result<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_SCHEMA_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SCHEMA_BYTES {
        bail!(text::SCHEMA_TOO_LARGE);
    }
    String::from_utf8(bytes).map_err(|_| anyhow!(text::SCHEMA_NOT_UTF8))
}
