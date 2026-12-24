//! `.workmate` commands and skills in the TUI ([`naparnik_core::workmate`]). The host gives the
//! session's catalog with [`App::set_workmate`] (again after a session switch); the shared parser
//! finds `/name` in it after the built-in commands. The expansion is shown by its first line and
//! sent as the user's message; a skill with `!tool(...)` calls first asks the host to run them
//! ([`HostRequest::SkillTools`]) and is sent when the results come back.

use std::sync::Arc;

use naparnik_core::display::sanitize;
use naparnik_core::loops::Run;
use naparnik_core::names::nfc;
use naparnik_core::protocol::Op;
use naparnik_core::slash::{COMMANDS, Command, parse_with};
use naparnik_core::workmate::{Catalog, Expansion, Invocation, clip};

use super::{App, AppEffect};
use crate::host::HostRequest;
use crate::input::{CommandInfo, InputState};

/// The `.workmate` part of the app.
#[derive(Debug, Default)]
pub(super) struct Workmate {
    pub(super) catalog: Arc<Catalog>,
    /// The expansion whose tools the host is running, with its call and the loop run it belongs
    /// to.
    pending: Option<(Invocation, Expansion, Option<Run>)>,
    /// The prompt of an MCP server the host asks for (`server_prompts.rs`).
    pub(super) asked: Option<(Invocation, Option<Run>)>,
}

/// The input field with the slash commands as completions (the built-in ones until
/// [`App::set_workmate`] adds the `.workmate` ones).
pub(super) fn input_field(width: u16) -> InputState {
    let mut input = InputState::new();
    input.set_commands(command_infos(&Catalog::default()));
    input.set_width(width.max(1));
    input
}

/// The built-in commands, then the `.workmate` commands and skills and the prompts of MCP servers.
pub(super) fn command_infos(catalog: &Catalog) -> Vec<CommandInfo> {
    let mut infos: Vec<CommandInfo> = COMMANDS
        .iter()
        .map(|c| CommandInfo::new(c.name.trim_start_matches('/'), c.about))
        .collect();
    // Names in NFC: what the keyboard types (a file name may come decomposed).
    for command in catalog.commands() {
        let first = command.text.lines().map(str::trim).find(|l| !l.is_empty());
        infos.push(CommandInfo::new(
            sanitize(&nfc(&command.name)),
            sanitize(&clip(first.unwrap_or_default())),
        ));
    }
    for skill in catalog.skills() {
        infos.push(CommandInfo::new(
            sanitize(&nfc(&skill.id)),
            sanitize(&clip(skill.hint())),
        ));
    }
    for prompt in catalog.prompts() {
        let about = format!("{} {}", prompt.args, prompt.about);
        infos.push(CommandInfo::new(prompt.name, about.trim()));
    }
    infos
}

impl App {
    /// The `.workmate` catalog of the session: completions and `/name` lookups.
    pub fn set_workmate(&mut self, catalog: Arc<Catalog>) {
        self.workmate = Workmate {
            catalog,
            pending: None,
            asked: None,
        };
        self.refresh_offers();
    }

    /// The shared parser with the session's `.workmate` names.
    pub(super) fn parse(&self, text: &str) -> Option<Command> {
        parse_with(text, &self.workmate.catalog)
    }

    /// `/name args` of a `.workmate` command or skill; `run`: the loop run it is the task of.
    /// `false`: nothing is sent (the error is shown).
    pub(super) fn workmate_call(
        &mut self,
        call: &Invocation,
        run: Option<Run>,
        fx: &mut Vec<AppEffect>,
    ) -> bool {
        if self.workmate.catalog.has_prompt(&call.name) {
            return self.prompt_call(call, run, fx);
        }
        let expansion = match self.workmate.catalog.expand(call) {
            Ok(expansion) => expansion,
            Err(e) => {
                self.note(&e.to_string(), self.theme.warning(), fx);
                return false;
            }
        };
        for warning in &expansion.warnings {
            self.note(warning, self.theme.warning(), fx);
        }
        self.note(
            &format!("  {}", expansion.first_line()),
            self.theme.dim(),
            fx,
        );
        if expansion.tool_calls().is_empty() {
            send_message(&call.message(&expansion.text()), run.as_ref(), fx);
        } else {
            fx.push(AppEffect::Host(HostRequest::SkillTools(expansion.clone())));
            self.workmate.pending = Some((call.clone(), expansion, run));
        }
        true
    }

    /// A skill whose tools the host is running, or a prompt of a server: its message is still to come.
    pub(super) fn is_workmate_pending(&self) -> bool {
        self.workmate.pending.is_some() || self.workmate.asked.is_some()
    }

    /// The host ran the tools of the pending skill: its message goes now.
    pub(super) fn skill_results(
        &mut self,
        results: &[String],
        warnings: &[String],
        fx: &mut Vec<AppEffect>,
    ) {
        for warning in warnings {
            self.note(warning, self.theme.warning(), fx);
        }
        if let Some((call, expansion, run)) = self.workmate.pending.take() {
            let message = call.message(&expansion.render(results));
            send_message(&message, run.as_ref(), fx);
        }
    }
}

/// The message of an expansion; a loop run wraps it ([`Run::message_with`]).
pub(super) fn send_message(text: &str, run: Option<&Run>, fx: &mut Vec<AppEffect>) {
    let text = run.map_or_else(|| text.to_owned(), |run| run.message_with(text));
    fx.push(AppEffect::SendOp(Op::UserInput { text }));
}
