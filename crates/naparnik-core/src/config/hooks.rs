//! `[[hooks]]`: the user's own commands run on events of a session ([`crate::hooks`]).
//!
//! ```toml
//! [[hooks]]
//! event = "before_tool"                    # see HookEvent
//! tool = "{edit_file,write_file}"          # a glob over tool names, only for before_tool / after_tool
//! command = ["node", "tools/guard.mjs"]    # an argument list, never a shell string
//! timeout_sec = 30                         # default 30, at most 300
//! on_error = "deny"                        # only for before_tool; default "warn"
//! ```
//!
//! Hooks of all layers add up; each remembers the layer that defined it, because project hooks
//! run only in a trusted project and only while the files they name are the trusted ones
//! ([`super::pins`]).

use serde::Deserialize;

use super::checks::{Check, CheckOrigin};
use crate::text;

/// Default of `timeout_sec` of a hook.
pub const DEFAULT_HOOK_TIMEOUT_SEC: u64 = 30;
/// The largest `timeout_sec` of a hook.
pub const MAX_HOOK_TIMEOUT_SEC: u64 = 300;

/// When a hook runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    /// The session has started.
    SessionStart,
    /// The user's message, before it is sent: the hook may add text for the model.
    UserMessage,
    /// A tool call the policy did not refuse, before the question and the run: the hook may
    /// refuse it.
    BeforeTool,
    /// A tool of the program has run: the hook may add a note for the model.
    AfterTool,
    /// The turn is over.
    TurnEnd,
    /// The user is asked something; the hook only learns of it.
    Question,
}

impl HookEvent {
    /// The name in the settings and in the hook's input.
    pub fn name(self) -> &'static str {
        match self {
            Self::SessionStart => "session_start",
            Self::UserMessage => "user_message",
            Self::BeforeTool => "before_tool",
            Self::AfterTool => "after_tool",
            Self::TurnEnd => "turn_end",
            Self::Question => "question",
        }
    }

    /// The event is about one tool call.
    pub fn is_about_tool(self) -> bool {
        matches!(self, Self::BeforeTool | Self::AfterTool)
    }
}

/// What a `before_tool` hook that failed (did not start, crashed, ran out of time) means.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnError {
    /// A warning; the call goes on.
    #[default]
    Warn,
    /// The call is refused.
    Deny,
}

/// One validated `[[hooks]]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "HookEntry")]
pub struct Hook {
    pub event: HookEvent,
    /// Glob over the tool name; `None`: every tool.
    pub tool: Option<String>,
    /// Program and arguments.
    pub command: Vec<String>,
    pub timeout_sec: u64,
    pub on_error: OnError,
    /// Set by [`super::load`]; a parsed entry is [`CheckOrigin::User`].
    pub origin: CheckOrigin,
}

impl Hook {
    /// One line for lists: `before_tool edit_file: node tools/guard.mjs` (raw text: sanitize
    /// before showing).
    pub fn describe(&self) -> String {
        let tool = self.tool.as_ref().map(|tool| format!(" {tool}"));
        format!(
            "{}{}: {}",
            self.event.name(),
            tool.unwrap_or_default(),
            self.command.join(" ")
        )
    }
}

/// `[[hooks]]` as written in the file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HookEntry {
    event: HookEvent,
    tool: Option<String>,
    command: Vec<String>,
    timeout_sec: Option<u64>,
    on_error: Option<OnError>,
}

impl TryFrom<HookEntry> for Hook {
    type Error = String;

    fn try_from(entry: HookEntry) -> Result<Self, Self::Error> {
        let program = entry.command.first();
        if program.is_none_or(|program| program.trim().is_empty()) {
            return Err(text::HOOK_NO_COMMAND.to_owned());
        }
        if let Some(tool) = &entry.tool {
            if !entry.event.is_about_tool() {
                return Err(text::HOOK_TOOL_MISPLACED.to_owned());
            }
            if let Err(e) = Check::matcher(tool) {
                return Err(format!("{} {tool:?}: {}", text::HOOK_BAD_TOOL, e.kind()));
            }
        }
        let timeout_sec = entry.timeout_sec.unwrap_or(DEFAULT_HOOK_TIMEOUT_SEC);
        if !(1..=MAX_HOOK_TIMEOUT_SEC).contains(&timeout_sec) {
            return Err(text::hook_bad_timeout(MAX_HOOK_TIMEOUT_SEC));
        }
        if entry.on_error.is_some() && entry.event != HookEvent::BeforeTool {
            return Err(text::HOOK_ON_ERROR_MISPLACED.to_owned());
        }
        Ok(Self {
            event: entry.event,
            tool: entry.tool,
            command: entry.command,
            timeout_sec,
            on_error: entry.on_error.unwrap_or_default(),
            origin: CheckOrigin::User,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SettingsLayer;

    fn parse(entry: &str) -> Result<Hook, String> {
        SettingsLayer::parse(&format!("[[hooks]]\n{entry}\n"))
            .map(|layer| layer.hooks.unwrap().remove(0))
            .map_err(|(_, message)| message)
    }

    #[test]
    fn an_entry_has_defaults_and_names_its_event() {
        let hook = parse("event = \"turn_end\"\ncommand = [\"beep\", \"x\"]").unwrap();
        assert_eq!(
            hook,
            Hook {
                event: HookEvent::TurnEnd,
                tool: None,
                command: vec!["beep".into(), "x".into()],
                timeout_sec: 30,
                on_error: OnError::Warn,
                origin: CheckOrigin::User,
            }
        );
        assert_eq!(hook.describe(), "turn_end: beep x");
        let events = [
            HookEvent::SessionStart,
            HookEvent::UserMessage,
            HookEvent::BeforeTool,
            HookEvent::AfterTool,
            HookEvent::TurnEnd,
            HookEvent::Question,
        ];
        for event in events {
            let entry = format!("event = {:?}\ncommand = [\"x\"]", event.name());
            assert_eq!(parse(&entry).unwrap().event, event);
        }
        let guard = "event = \"before_tool\"\ntool = \"{edit_file,write_file}\"\n\
                     command = [\"g\"]\ntimeout_sec = 300\non_error = \"deny\"";
        let guard = parse(guard).unwrap();
        assert_eq!((guard.timeout_sec, guard.on_error), (300, OnError::Deny));
        assert_eq!(guard.describe(), "before_tool {edit_file,write_file}: g");
    }

    #[test]
    fn bad_entries_are_refused() {
        for (entry, message) in [
            ("event = \"turn_end\"\ncommand = []", text::HOOK_NO_COMMAND),
            (
                "event = \"turn_end\"\ntool = \"x\"\ncommand = [\"x\"]",
                text::HOOK_TOOL_MISPLACED,
            ),
            (
                "event = \"after_tool\"\ntool = \"[\"\ncommand = [\"x\"]",
                text::HOOK_BAD_TOOL,
            ),
            (
                "event = \"after_tool\"\ncommand = [\"x\"]\non_error = \"deny\"",
                text::HOOK_ON_ERROR_MISPLACED,
            ),
            (
                "event = \"turn_end\"\ncommand = [\"x\"]\ntimeout_sec = 0",
                "timeout_sec",
            ),
            (
                "event = \"turn_end\"\ncommand = [\"x\"]\ntimeout_sec = 301",
                "300",
            ),
            ("event = \"later\"\ncommand = [\"x\"]", "session_start"),
        ] {
            let error = parse(entry).unwrap_err();
            assert!(error.contains(message), "{entry}: {error}");
        }
    }
}
