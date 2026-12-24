//! `.workmate` commands and skills in the TUI ([`naparnik_core::workmate`]). The host gives the
//! session's catalog with [`App::set_workmate`] (again after a session switch); the shared parser
//! finds `/name` in it after the built-in commands. The expansion is shown by its first line and
//! sent as the user's message; a skill with `!tool(...)` calls first asks the host to run them
//! ([`HostRequest::SkillTools`]) and is sent when the results come back.

use std::sync::Arc;

use naparnik_core::display::sanitize;
use naparnik_core::loops::{Run, RunOutcome};
use naparnik_core::names::nfc;
use naparnik_core::protocol::Op;
use naparnik_core::slash::{COMMANDS, Command, parse_with};
use naparnik_core::workmate::{Catalog, Expansion, Invocation, clip};

use super::{App, AppEffect};
use crate::host::HostRequest;
use crate::input::{CommandInfo, InputState};
use crate::text;

/// The `.workmate` part of the app.
#[derive(Debug, Default)]
pub(super) struct Workmate {
    pub(super) catalog: Arc<Catalog>,
    /// The command whose message is still to come. What is typed meanwhile waits for it as for a turn.
    waiting: Option<Waiting>,
    /// The number of the last one: never used again, so a late answer finds nothing.
    last: u64,
}

/// A command the host is making the message of.
#[derive(Debug)]
pub(super) struct Waiting {
    id: u64,
    pub(super) call: Invocation,
    /// The loop run it is the task of.
    pub(super) run: Option<Run>,
    /// A skill whose tools are running; `None`: a prompt of an MCP server (`server_prompts.rs`).
    pub(super) skill: Option<Expansion>,
    /// The words of the command the user typed, if a part of it was pasted (`typed.rs`).
    pub(super) typed: Option<String>,
}

impl Workmate {
    /// The command the answer `id` is for; `None`: it was given up meanwhile.
    pub(super) fn answered(&mut self, id: u64) -> Option<Waiting> {
        self.waiting.take_if(|waiting| waiting.id == id)
    }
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
    /// The `.workmate` catalog of the session: completions and `/name` lookups. A command of the
    /// session before it is not sent any more.
    pub fn set_workmate(&mut self, catalog: Arc<Catalog>) {
        self.workmate.catalog = catalog;
        self.workmate.waiting = None;
        self.refresh_offers();
    }

    /// The shared parser with the session's `.workmate` names.
    pub(super) fn parse(&self, text: &str) -> Option<Command> {
        parse_with(text, &self.workmate.catalog)
    }

    /// Waits for the host's answer to `call`; its number.
    pub(super) fn wait_for(
        &mut self,
        call: &Invocation,
        run: Option<Run>,
        skill: Option<Expansion>,
    ) -> u64 {
        self.workmate.last += 1;
        self.workmate.waiting = Some(Waiting {
            id: self.workmate.last,
            call: call.clone(),
            run,
            skill,
            typed: self.typed.clone(),
        });
        self.workmate.last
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
            self.prompt_call(call, run, fx);
            return true;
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
            let skill = Some(expansion.clone());
            let id = self.wait_for(call, run, skill);
            let request = HostRequest::SkillTools { id, expansion };
            fx.push(AppEffect::Host(request));
        }
        true
    }

    /// A skill whose tools the host is running, or a prompt of a server: its message is still to come.
    pub(super) fn is_workmate_pending(&self) -> bool {
        self.workmate.waiting.is_some()
    }

    /// A turn runs, or a command whose message will start one is being prepared: what is typed waits.
    pub(super) fn is_occupied(&self) -> bool {
        self.turn.is_some() || self.is_workmate_pending()
    }

    /// The host ran the tools of the skill `id`: its message goes now.
    pub(super) fn skill_results(
        &mut self,
        id: u64,
        results: &[String],
        warnings: &[String],
        fx: &mut Vec<AppEffect>,
    ) {
        let Some(waiting) = self.workmate.answered(id) else {
            return;
        };
        for warning in warnings {
            self.note(warning, self.theme.warning(), fx);
        }
        if let Some(skill) = &waiting.skill {
            let message = waiting.call.message(&skill.render(results));
            self.with_typed(waiting.typed, fx, |_, fx| {
                send_message(&message, waiting.run.as_ref(), fx);
            });
        }
    }

    /// Esc, Ctrl+C or a command that leaves the conversation: the command whose message is still to
    /// come is given up, whatever the host answers later. `false`: there is none.
    pub(super) fn stop_waiting(&mut self, fx: &mut Vec<AppEffect>) -> bool {
        let Some(waiting) = self.workmate.waiting.take() else {
            return false;
        };
        if waiting.skill.is_none() {
            fx.push(AppEffect::Host(HostRequest::PromptStop));
        }
        self.quit_armed = None;
        self.note(text::COMMAND_STOPPED, self.theme.dim(), fx);
        self.no_message(waiting.run.is_some(), fx);
        true
    }

    /// No turn follows a command: its loop run failed, and what waited for the turn is the user's
    /// again, as after a turn that was stopped.
    pub(super) fn no_message(&mut self, of_run: bool, fx: &mut Vec<AppEffect>) {
        if of_run {
            self.run_without_turn(RunOutcome::Failed, fx);
        }
        if self.turn.is_none() {
            self.return_queued(fx);
        }
    }
}

/// The message of an expansion; a loop run wraps it ([`Run::message_with`]).
pub(super) fn send_message(text: &str, run: Option<&Run>, fx: &mut Vec<AppEffect>) {
    let text = run.map_or_else(|| text.to_owned(), |run| run.message_with(text));
    fx.push(AppEffect::SendOp(Op::UserInput { text }));
}
