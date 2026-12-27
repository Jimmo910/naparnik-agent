//! Slash commands in the TUI: the parser and the command table are shared with the line dialogue
//! ([`naparnik_core::slash`]); here they are carried out. Those the engine serves become ops; those
//! that need the host (the server's limits, the session list, `git`) become host requests.

use naparnik_core::config::PermissionMode;
use naparnik_core::permissions::mode_label;
use naparnik_core::protocol::Op;
use naparnik_core::rules::ADD_DIR_USAGE;
use naparnik_core::slash::{
    AGENTS_USAGE, AgentsCommand, BTW_USAGE, CONTEXT_USAGE, STATUS_USAGE, View, shell_command,
};

use super::keys::relabel;
use super::{App, AppEffect, Command};
use crate::host::{HostRequest, StatusSnapshot};
use crate::text;

impl App {
    pub(super) fn submit(&mut self, message: String, fx: &mut Vec<AppEffect>) {
        if message.trim().is_empty() {
            return;
        }
        if self.turn.is_none() && self.leaves_conversation(&message) {
            // The message of a command that is still being prepared belongs to this one.
            self.stop_waiting(fx);
        }
        if self.is_occupied() && !self.works_in_turn(&message) {
            self.enqueue(message);
            return;
        }
        if let Some(command) = shell_command(&message) {
            self.run_shell(command, fx);
            return;
        }
        self.echo(&message, fx);
        match self.parse(&message) {
            Some(command) => self.command(command, fx),
            None => self.send_at_transcript_tail(message, fx),
        }
    }

    fn leaves_conversation(&self, message: &str) -> bool {
        self.leaves_session(message) || matches!(self.parse(message), Some(Command::New))
    }

    pub(super) fn set_mode(&mut self, mode: PermissionMode, fx: &mut Vec<AppEffect>) {
        self.status.mode = mode;
        fx.push(AppEffect::SendOp(Op::SetMode { mode }));
    }

    /// `/finish`: every running agent answers with what it has.
    fn finish_agents(&mut self, fx: &mut Vec<AppEffect>) {
        let note = if self.tools.agents_running() {
            fx.push(AppEffect::SendOp(Op::FinishAgents));
            text::AGENTS_FINISH
        } else {
            text::NO_AGENTS
        };
        self.note(note, self.theme.dim(), fx);
    }

    pub(super) fn command(&mut self, command: Command, fx: &mut Vec<AppEffect>) {
        match command {
            Command::Files(command) => self.file_command(command, fx),
            Command::Help => {
                let help = text::help(&self.workmate.catalog);
                self.note_text(&relabel(&self.keys, &help), fx);
            }
            Command::New => {
                self.clear_files(fx);
                self.reset_transcript_search_scope();
                self.conversation = None;
                self.context_usage = None;
                self.status.context_percent = None;
                self.stop_background(fx);
                self.stop_goal(fx);
                fx.push(AppEffect::SendOp(Op::NewConversation));
                self.note(text::NEW_CONVERSATION, self.theme.dim(), fx);
            }
            Command::Mode(None) => self.note(text::MODE_USAGE, self.theme.warning(), fx),
            Command::Mode(Some(mode)) => {
                self.set_mode(mode, fx);
                let label = mode_label(mode, self.status.confirmations);
                self.note(&format!("{} {label}", text::MODE_SET), self.theme.dim(), fx);
            }
            Command::Compact(instruction) => {
                fx.push(AppEffect::SendOp(Op::Compact { instruction }));
            }
            Command::Budget => fx.push(AppEffect::Host(HostRequest::Budget)),
            Command::Tools => fx.push(AppEffect::Host(HostRequest::Tools)),
            Command::Mcp(command) => self.mcp_command(command, fx),
            Command::Hooks => fx.push(AppEffect::Host(HostRequest::Hooks)),
            Command::Rewind => fx.push(AppEffect::Host(HostRequest::RewindList)),
            Command::Sessions => fx.push(AppEffect::Host(HostRequest::Sessions)),
            Command::Memory(words) => fx.push(AppEffect::Host(HostRequest::Memory(words))),
            Command::AddDir(dir) if dir.is_empty() => {
                self.note(ADD_DIR_USAGE, self.theme.warning(), fx);
            }
            // The engine tells how it went.
            Command::AddDir(dir) => fx.push(AppEffect::SendOp(Op::AddDir { path: dir.into() })),
            Command::Trust(arg) if arg.trim().is_empty() => {
                fx.push(AppEffect::Host(HostRequest::TrustQuestion));
            }
            Command::Trust(arg) => fx.push(AppEffect::Host(HostRequest::Trust(arg))),
            Command::Diff(show) => self.diff_command(show, fx),
            Command::Rename(title) => self.rename_command(title, fx),
            Command::Fork => fx.push(AppEffect::Host(HostRequest::Fork)),
            Command::Export(file) => fx.push(AppEffect::Host(HostRequest::Export(file))),
            Command::Copy(what) => self.copy_command(what, fx),
            Command::Find(query) => self.find_transcript(&query),
            Command::Mouse => self.switch_mouse(fx),
            Command::Theme(name) => self.theme_command(&name, fx),
            Command::Config(arg) => self.config_command(&arg, fx),
            Command::Finish => self.finish_agents(fx),
            Command::Research(None) => {
                self.note(naparnik_core::slash::RESEARCH_USAGE, self.theme.dim(), fx)
            }
            Command::Research(Some(text)) | Command::Prompt(text) => {
                self.send_at_transcript_tail(text, fx);
            }
            Command::Context(Some(view)) => fx.push(AppEffect::Host(HostRequest::Context {
                all: view == View::All,
                usage: self.context_usage,
            })),
            Command::Context(None) => self.note(CONTEXT_USAGE, self.theme.warning(), fx),
            Command::Ps(command) => self.note_text(&self.background.command(command), fx),
            Command::Loop(command) => self.loop_command(command, fx),
            Command::Goal(command) => self.goal_command(command, fx),
            Command::Btw(question) => self.btw_command(question, fx),
            Command::Status(view) => self.status_request(view, fx),
            Command::Agents(command) => self.agents_command(command, fx),
            Command::Resume(number) => {
                self.resume_pick = Some(number).filter(|n| !n.trim().is_empty());
                fx.push(AppEffect::Host(HostRequest::ResumeList));
            }
            Command::Quit => fx.push(AppEffect::Quit),
            Command::Workmate(call) => {
                self.workmate_call(&call, None, fx);
            }
            Command::Unknown(name) => self.note(
                &format!("{} {name}", text::UNKNOWN_COMMAND),
                self.theme.warning(),
                fx,
            ),
        }
    }

    /// `/mode` changes permissions for running agents too. `/trust` changes nothing in this session.
    /// `/agents`, `/finish`, `/ps`, `/goal` and `/goal stop` concern what may be running now.
    /// Other commands wait in the queue, `/agents run` as a message. The same applies while the
    /// message of a command is being prepared ([`Self::is_occupied`]).
    pub(super) fn works_in_turn(&self, message: &str) -> bool {
        let command = self.parse(message);
        let waits = match &command {
            Some(Command::Agents(Some(AgentsCommand::Run(_)))) => true,
            Some(Command::Goal(goal)) => !goal.at_once(),
            _ => false,
        };
        !waits
            && matches!(
                command,
                Some(
                    Command::Trust(_)
                        | Command::Mode(_)
                        | Command::Agents(_)
                        | Command::Finish
                        | Command::Ps(_)
                        | Command::Goal(_)
                )
            )
    }

    fn agents_command(&mut self, command: Option<AgentsCommand>, fx: &mut Vec<AppEffect>) {
        match command {
            Some(AgentsCommand::Show) => fx.push(AppEffect::Host(HostRequest::Agents)),
            // The engine tells how it went.
            Some(AgentsCommand::Ask) => fx.push(AppEffect::SendOp(Op::AgentsAsk)),
            Some(AgentsCommand::Run(text)) => self.send_at_transcript_tail(text, fx),
            Some(AgentsCommand::NoAgent(why)) => self.note(&why, self.theme.warning(), fx),
            None => self.note(AGENTS_USAGE, self.theme.warning(), fx),
        }
    }

    /// `/btw`: the engine answers it as a turn.
    fn btw_command(&mut self, text: String, fx: &mut Vec<AppEffect>) {
        if text.is_empty() {
            self.note(BTW_USAGE, self.theme.warning(), fx);
            return;
        }
        self.follow_transcript_tail();
        fx.push(AppEffect::SendOp(Op::Btw { text }));
    }

    fn status_request(&self, view: Option<View>, fx: &mut Vec<AppEffect>) {
        let Some(view) = view else {
            self.note(STATUS_USAGE, self.theme.warning(), fx);
            return;
        };
        fx.push(AppEffect::Host(HostRequest::Status(StatusSnapshot {
            session_id: self.status.session_id.clone(),
            conversation: self.conversation.clone(),
            context_percent: self.status.context_percent,
            mode: self.status.mode,
            loops: self.loops_view(),
            all: view == View::All,
            width: self.width,
        })));
    }
}

/// The mode Shift+Tab switches to: ask -> auto-edit -> plan -> ask. Full-auto is never reached
/// by a key press (only by `/mode full-auto` or `--mode`); from it the cycle goes back to ask.
pub fn next_mode(mode: PermissionMode) -> PermissionMode {
    match mode {
        PermissionMode::Ask => PermissionMode::AutoEdit,
        PermissionMode::AutoEdit => PermissionMode::Plan,
        PermissionMode::Plan | PermissionMode::FullAuto => PermissionMode::Ask,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use naparnik_core::protocol::{Event, ToolKind};

    use super::*;
    use crate::app::{AppInput, AppOptions};

    #[test]
    fn compaction_and_new_clear_only_the_context_percentage() {
        let mut app = App::new(AppOptions {
            width: 60,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        for new in [false, true] {
            app.handle(AppInput::Engine(Event::Status {
                context_percent: Some(85.0),
                sliding_5h_percent: Some(98.0),
                weekly_percent: Some(3.0),
                mode: PermissionMode::Plan,
            }));
            assert_eq!(app.status.context_percent, Some(85.0));
            if new {
                app.command(Command::New, &mut Vec::new());
            } else {
                app.handle(AppInput::Engine(Event::Compacted {
                    status: "compact_finished".into(),
                }));
            }
            assert_eq!(app.status.context_percent, None);
            assert_eq!(app.status.sliding_5h_percent, Some(98.0));
            assert_eq!(app.status.weekly_percent, Some(3.0));
            assert_eq!(app.status.mode, PermissionMode::Plan);
        }
    }

    /// `/finish` acts in a running turn, typed or picked from the list; `/status` waits.
    #[test]
    fn finish_asks_the_running_agents() {
        let mut app = App::new(AppOptions {
            width: 60,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        let enter = |app: &mut App, text: &str| {
            app.input.set_text(text);
            let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            let effects = app.handle(AppInput::Key(key, Instant::now()));
            app.last_key = None;
            effects.contains(&AppEffect::SendOp(Op::FinishAgents))
        };
        assert!(!enter(&mut app, "/finish"), "no turn");
        app.handle(AppInput::Engine(Event::TurnStarted));
        assert!(!enter(&mut app, "/finish"), "no agents");
        app.handle(AppInput::Engine(Event::ToolCallStarted {
            call_id: "c1".into(),
            name: "run_agent".into(),
            summary: "run: T".into(),
            kind: ToolKind::Client,
        }));
        assert!(enter(&mut app, "/finish"));
        assert!(app.input.is_empty());
        app.input.set_text("/finish");
        app.input
            .handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert!(app.input.is_popup_open());
        let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let effects = app.handle(AppInput::Key(key, Instant::now()));
        assert!(effects.contains(&AppEffect::SendOp(Op::FinishAgents)));
        app.last_key = None;
        assert!(!enter(&mut app, "/status"));
        assert!(app.input.is_empty());
        assert_eq!(app.queue_lines(60).len(), 2);
    }

    /// `/agents ask` reaches the engine at once, also while a turn runs; `/agents` asks the host.
    #[test]
    fn agents_works_with_and_without_a_turn() {
        let mut app = App::new(AppOptions {
            width: 60,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        for turn in [false, true] {
            if turn {
                app.handle(AppInput::Engine(Event::TurnStarted));
            }
            for (typed, effect) in [
                ("/agents ask", Some(AppEffect::SendOp(Op::AgentsAsk))),
                ("/agents", Some(AppEffect::Host(HostRequest::Agents))),
                ("/agents free", None),
            ] {
                app.input.set_text(typed);
                app.input
                    .handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
                let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
                let effects = app.handle(AppInput::Key(key, Instant::now()));
                app.last_key = None;
                assert!(app.input.is_empty(), "{typed} {turn}");
                let mut asked = effects
                    .into_iter()
                    .filter(|e| matches!(e, AppEffect::SendOp(_) | AppEffect::Host(_)));
                assert_eq!(asked.next(), effect, "{typed} {turn}");
                assert_eq!(asked.next(), None, "{typed} {turn}");
            }
        }
    }

    /// `/agents run` is a message to the model, so a running turn does not take it.
    #[test]
    fn agents_run_sends_a_message_between_turns() {
        use naparnik_core::workmate::{AgentRole, Catalog, LoadOptions, Locations};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".workmate/agents");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("x.md"), "---\ndescription: d\n---\ntext").unwrap();
        let locations = Locations {
            project: tmp.path().to_owned(),
            ..Locations::default()
        };
        let options = LoadOptions {
            enabled: true,
            project_trusted: true,
            roles: vec![AgentRole {
                name: "research",
                tools: Vec::new(),
            }],
            ..LoadOptions::default()
        };
        let mut app = App::new(AppOptions {
            width: 60,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_workmate(std::sync::Arc::new(Catalog::load(&locations, options)));
        assert!(app.works_in_turn("/agents"));
        assert!(!app.works_in_turn("/agents run x task"));
        let mut fx = Vec::new();
        app.submit("/agents run x task".into(), &mut fx);
        // The typed line, which names the session, then the request for the model.
        let text = "/agents run x task\n\n[naparnik command]\nStart one run_agent with agent \
                    \"x\" for this task:\ntask"
            .to_owned();
        assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: text.clone() })));

        let queue = naparnik_core::queue::MessageQueue::default();
        app.set_queue(queue.clone());
        app.handle(AppInput::Engine(Event::TurnStarted));
        app.submit("/agents run x task".into(), &mut Vec::new());
        assert_eq!(queue.take_messages()[0].text, text);

        // Its line has lost the line break behind the paste: back in the field, it is known all the same.
        app.input.set_text("/agents run x see ");
        app.input.paste("@srv:a\n");
        let press = |app: &mut App, code| {
            app.last_key = None;
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            app.handle(AppInput::Key(key, Instant::now()));
        };
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Up);
        assert!(queue.snapshot().is_empty() && !app.input.is_empty());
        press(&mut app, KeyCode::Enter);
        let typed = queue.take_messages()[0].typed.clone();
        assert_eq!(typed.as_deref(), Some("/agents run x see \n"));
    }

    /// `/memory` asks the host, its list opens the chosen file in the editor; `/add-dir` is an op.
    #[test]
    fn memory_lists_files_and_add_dir_reaches_the_engine() {
        let mut app = App::new(AppOptions {
            width: 80,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        let enter = |app: &mut App, text: &str| {
            app.input.set_text(text);
            app.input
                .handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            app.last_key = None;
            let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            app.handle(AppInput::Key(key, Instant::now()))
        };
        let host = |words: &str| AppEffect::Host(HostRequest::Memory(words.into()));
        assert!(enter(&mut app, "/memory").contains(&host("")));
        assert!(enter(&mut app, "/memory Пиши тесты").contains(&host("Пиши тесты")));
        let path = std::path::PathBuf::from("../a b");
        let added = AppEffect::SendOp(Op::AddDir { path });
        assert!(enter(&mut app, "/add-dir ../a b").contains(&added));
        let missing = enter(&mut app, "/add-dir");
        assert!(!missing.iter().any(|e| matches!(e, AppEffect::SendOp(_))));

        let file = |name: &str| crate::host::RuleEntry {
            label: name.into(),
            path: name.into(),
        };
        app.handle(AppInput::Host(crate::host::HostReply::RuleFiles {
            report: "Правила".into(),
            files: vec![file("AGENTS.md"), file("MEMORY.md")],
        }));
        let press = |app: &mut App, code| {
            app.last_key = None;
            app.handle(AppInput::Key(
                KeyEvent::new(code, KeyModifiers::NONE),
                Instant::now(),
            ))
        };
        press(&mut app, KeyCode::Down);
        let effects = press(&mut app, KeyCode::Enter);
        assert!(app.resume.is_none());
        assert!(!effects.iter().any(|e| matches!(e, AppEffect::Resume(_))));
        let shown = format!("{effects:?}");
        assert!(shown.contains("MEMORY.md"), "{shown}");
        assert!(effects.contains(&AppEffect::EditFile("MEMORY.md".into())));
    }

    #[test]
    fn shift_tab_cycles_without_full_auto() {
        let mut mode = PermissionMode::Ask;
        let mut seen = Vec::new();
        for _ in 0..4 {
            mode = next_mode(mode);
            seen.push(mode);
        }
        assert_eq!(
            seen,
            [
                PermissionMode::AutoEdit,
                PermissionMode::Plan,
                PermissionMode::Ask,
                PermissionMode::AutoEdit
            ]
        );
        assert_eq!(next_mode(PermissionMode::FullAuto), PermissionMode::Ask);
    }
}
