//! `/commands` of the editor: the parser of the terminal, and of its commands those that are a
//! message for the model or have an answer in text.

use naparnik_core::context_report::LastUsage;
use naparnik_core::display::sanitize;
use naparnik_core::names::key;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::slash::{self, COMMANDS, Command, Input, McpCommand, View, parse_input_with};
use naparnik_core::workmate::{Catalog, Invocation, Level, clip};
use naparnik_tui::host::StatusSnapshot;
use serde_json::{Value, json};

use super::{Commands, Live};
use crate::commands::acp::prompt::Block;
use crate::commands::acp::{text, view};
use crate::commands::{budget, tui_host};
use crate::errors::describe_api_error_at;
use crate::journal_commands::{self, Export};
use crate::status::StatusFacts;

/// The built-in commands the client is told of; [`Live::answer`] and [`Live::slash`] carry them
/// out. Any other works only in the terminal.
const BUILTIN: [&str; 14] = [
    "/status",
    "/memory",
    "/context",
    "/init",
    "/review",
    "/commit",
    "/research",
    "/budget",
    "/compact",
    "/tools",
    "/mcp",
    "/hooks",
    "/btw",
    "/export",
];

/// What `/status` and `/context` show of the events so far.
#[derive(Default)]
pub(super) struct Known {
    /// The engine has started.
    pub(super) started: bool,
    conversation: Option<String>,
    context_percent: Option<f64>,
    usage: Option<LastUsage>,
}

impl Known {
    pub(super) fn observe(&mut self, event: &Event) {
        LastUsage::track(&mut self.usage, event);
        match event {
            Event::SessionStarted {
                conversation_uuid, ..
            } => {
                self.started = true;
                self.conversation.clone_from(conversation_uuid);
            }
            Event::ConversationStarted { conversation_uuid } => {
                self.conversation = Some(conversation_uuid.clone());
            }
            Event::ResumeFailed { .. } => {
                self.conversation = None;
                self.context_percent = None;
            }
            Event::Compacted { .. } => self.context_percent = None,
            Event::Status {
                context_percent, ..
            } => self.context_percent = *context_percent,
            _ => {}
        }
    }
}

impl Live {
    /// Tells the client the commands, unless it knows them. The files are read once a session, but the
    /// prompts come and go with the MCP servers.
    pub(super) fn tell_commands(&mut self) {
        let commands = self.commands();
        if self.told.as_ref() != Some(&commands) {
            self.update(&commands);
            self.told = Some(commands);
        }
    }

    /// The commands the client may offer. Those of a project without trust are left out.
    fn commands(&self) -> Value {
        let trusted = self.ctx.config.project_trusted;
        let commands = available(&self.session.workmate, trusted);
        json!({"sessionUpdate": "available_commands_update", "availableCommands": commands})
    }

    /// Sends the prompt to the model or carries out the command its first block is, if that is
    /// text: the other blocks are attached to the command.
    pub(super) async fn input(&mut self, blocks: Vec<Block>, commands: &mut Commands) {
        // A long list of a server may have come since the last time.
        self.tell_commands();
        let command = match blocks.first() {
            Some(Block::Text(text)) => self.recognized(text),
            _ => None,
        };
        if blocks.iter().any(|block| matches!(block, Block::Binary(_))) {
            if command.is_some() {
                return self.finish_command(text::NO_ATTACHMENTS);
            }
            return self.file_input(blocks, commands).await;
        }
        let Some(command) = command else {
            let text = self.message(blocks);
            return self.start_turn(Op::UserInput { text });
        };
        self.slash(command, attachments(blocks), commands).await;
    }

    /// The command `text` is. Text that only looks like one (a path) is for the model.
    fn recognized(&self, text: &str) -> Option<Command> {
        let trusted = self.ctx.config.project_trusted;
        let catalog = &self.session.workmate;
        match parse_input_with(text, catalog) {
            Input::Command(Command::Unknown(_)) => None,
            Input::Command(Command::Workmate(call)) if !callable(catalog, trusted, &call.name) => {
                None
            }
            Input::Command(command) => Some(command),
            Input::Text(_) | Input::Empty => None,
        }
    }

    async fn slash(&mut self, command: Command, attached: Vec<Block>, commands: &mut Commands) {
        match command {
            Command::Prompt(text) | Command::Research(Some(text)) => {
                let text = self.with_attached(text, attached);
                self.start_turn(Op::UserInput { text });
            }
            Command::Btw(text) if !text.is_empty() => {
                let text = self.with_attached(text, attached);
                self.start_turn(Op::Btw { text });
            }
            Command::Workmate(call) => self.workmate(&call, attached, commands).await,
            // Without their question these two only say how they are used.
            command
                if !attached.is_empty()
                    && !matches!(command, Command::Research(_) | Command::Btw(_)) =>
            {
                self.finish_command(text::NO_ATTACHMENTS);
            }
            Command::Compact(instruction) => {
                if let Some(turn) = &mut self.turn {
                    turn.compacting = true;
                }
                self.start_turn(Op::Compact { instruction });
            }
            command => {
                let answer = self.beside(commands, self.answer(&command)).await;
                if matches!(command, Command::Mcp(_)) {
                    // It may have connected a server.
                    self.tell_commands();
                }
                match answer {
                    Some(answer) => self.finish_command(&answer),
                    None => self.end("cancelled"),
                }
            }
        }
    }

    /// The message of a command with what the user attached to it.
    fn with_attached(&mut self, text: String, attached: Vec<Block>) -> String {
        if attached.is_empty() {
            return text;
        }
        format!("{text}\n\n{}", self.message(attached))
    }

    /// Ends the prompt with the answer of a command.
    pub(super) fn finish_command(&mut self, answer: &str) {
        self.update(&view::answer(answer));
        self.end("end_turn");
    }

    /// The prompt is a `/compact` the engine works on.
    pub(super) fn compacting(&self) -> bool {
        self.turn.as_ref().is_some_and(|turn| turn.compacting)
    }

    async fn workmate(&mut self, call: &Invocation, attached: Vec<Block>, commands: &mut Commands) {
        let catalog = &self.session.workmate;
        let tools = &self.session.handle.skill_tools;
        let message = crate::workmate::message(catalog, tools, call);
        match self.beside(commands, message).await {
            None => self.end("cancelled"),
            Some(Ok(message)) => {
                for warning in message.warnings {
                    self.note(format!("{} {warning}", crate::text::WORKMATE_WARNING));
                }
                let text = self.with_attached(message.text, attached);
                self.start_turn(Op::UserInput { text });
            }
            Some(Err(why)) => self.finish_command(&why),
        }
    }

    async fn answer(&self, command: &Command) -> String {
        let session = &self.session;
        match command {
            Command::Status(Some(view)) => self.status(*view).await,
            Command::Status(None) => slash::STATUS_USAGE.to_owned(),
            Command::Context(Some(view)) => {
                let all = *view == View::All;
                session.context.report(self.known.usage, all).await
            }
            Command::Context(None) => slash::CONTEXT_USAGE.to_owned(),
            Command::Budget => match session.client.budget().await {
                Ok(limits) => {
                    let text = budget::render(&limits);
                    self.op(Op::BudgetRead(limits));
                    text
                }
                Err(e) => describe_api_error_at(&e, session.client.base_url()),
            },
            Command::Memory(words) if words.is_empty() => session.rules.files().report,
            Command::Memory(words) => session.rules.remember(words).unwrap_or_else(|why| why),
            Command::Tools => {
                let server = &self.ctx.config.settings.server_tools.auto_accept;
                tui_host::tools_text(&session.tool_names(), server)
            }
            Command::Mcp(Some(McpCommand::Show)) => {
                crate::mcp::session_text(&session.mcp, &session.workmate).await
            }
            Command::Mcp(Some(McpCommand::Resources(server))) => {
                let list = crate::mcp::resources_text(&session.mcp, server.as_deref());
                list.unwrap_or_else(|why| why)
            }
            Command::Mcp(Some(McpCommand::Login(server))) => text::sign_in(server),
            Command::Mcp(Some(McpCommand::Logout(server))) => {
                let end = crate::mcp::logout(&session.mcp, server).await;
                end.unwrap_or_else(|why| why)
            }
            Command::Mcp(None) => slash::MCP_USAGE.to_owned(),
            Command::Hooks => crate::hooks::status_text(&session.hooks),
            Command::Export(file) => self.export(file).await,
            Command::Research(_) => slash::RESEARCH_USAGE.to_owned(),
            Command::Btw(_) => slash::BTW_USAGE.to_owned(),
            other => text::only_in_terminal(other.name().unwrap_or_default()),
        }
    }

    async fn status(&self, view: View) -> String {
        let mode = self.session.handle.policy.borrow().mode();
        let snapshot = StatusSnapshot {
            session_id: None,
            conversation: self.known.conversation.clone(),
            context_percent: self.known.context_percent,
            mode,
            loops: None,
            all: view == View::All,
            // The client wraps the lines.
            width: u16::MAX,
        };
        let facts = StatusFacts::new(&self.ctx, &self.session);
        let (report, reading) = facts.report(&snapshot).await;
        if let Some(budget) = reading {
            self.op(Op::BudgetRead(budget));
        }
        report
    }

    async fn export(&self, file: &str) -> String {
        let what = Export {
            file,
            cwd: &self.ctx.cwd,
            project_root: &self.ctx.config.project_root,
        };
        let guard = self.session.handle.policy.borrow().guard().clone();
        let done = journal_commands::export(&self.session.journal(), what, &guard).await;
        done.unwrap_or_else(|why| why)
    }
}

/// Blocks after the command. White space alone is not an attachment, but can separate two paths.
fn attachments(mut blocks: Vec<Block>) -> Vec<Block> {
    blocks.remove(0);
    if blocks.iter().all(Block::is_blank) {
        blocks.clear();
    }
    blocks
}

/// What of `level` the client is told of.
fn shown(level: Level, trusted: bool) -> bool {
    trusted || level != Level::Project
}

/// `/name` is a command or skill of `.workmate` the client was told of, or a prompt of a server.
fn callable(catalog: &Catalog, trusted: bool, name: &str) -> bool {
    if catalog.has_prompt(name) {
        return true;
    }
    let command = catalog.commands().find(|c| key(&c.name) == key(name));
    let level = command.map(|command| command.level);
    let level = level.or_else(|| catalog.skill(name).map(|skill| skill.level));
    level.is_some_and(|level| shown(level, trusted))
}

/// `availableCommands`: the built-in ones, then commands and skills, then the prompts of servers.
fn available(catalog: &Catalog, trusted: bool) -> Vec<Value> {
    let builtin = COMMANDS.iter().filter(|c| BUILTIN.contains(&c.name));
    let mut out: Vec<Value> = builtin
        .map(|c| entry(c.name.trim_start_matches('/'), c.about, c.args))
        .collect();
    for command in catalog.commands().filter(|c| shown(c.level, trusted)) {
        let mut lines = command.text.lines().map(str::trim);
        let first = lines.find(|line| !line.is_empty()).unwrap_or_default();
        out.push(entry(&command.name, first, text::ARGUMENTS));
    }
    for skill in catalog.skills().filter(|s| shown(s.level, trusted)) {
        let about = Some(skill.description()).filter(|about| !about.is_empty());
        let about = about.unwrap_or_else(|| skill.title());
        out.push(entry(&skill.id, about, text::ARGUMENTS));
    }
    let prompts = catalog.prompts().into_iter();
    out.extend(prompts.map(|prompt| entry(&prompt.name, &prompt.about, &prompt.args)));
    out
}

fn entry(name: &str, about: &str, arguments: &str) -> Value {
    let mut entry = json!({"name": name, "description": sanitize(&clip(about))});
    if !arguments.is_empty() {
        entry["input"] = json!({"hint": arguments});
    }
    entry
}

#[cfg(test)]
mod tests {
    use naparnik_core::workmate::{LoadOptions, Locations};

    use super::*;

    #[test]
    fn compaction_and_failed_resume_clear_the_context_percentage_in_the_editor() {
        let mut known = Known::default();
        let status = Event::Status {
            context_percent: Some(85.0),
            sliding_5h_percent: None,
            weekly_percent: None,
            mode: naparnik_core::config::PermissionMode::Ask,
        };
        known.observe(&status);
        assert_eq!(known.context_percent, Some(85.0));
        known.observe(&Event::Compacted {
            status: "compact_finished".into(),
        });
        assert_eq!(known.context_percent, None);

        known.observe(&status);
        assert_eq!(known.context_percent, Some(85.0));
        known.observe(&Event::ResumeFailed {
            conversation_uuid: "00000000-0000-4000-8000-000000000001".into(),
            kind: naparnik_api::ErrorKind::NotFound,
            message: "missing".into(),
        });
        assert_eq!(known.context_percent, None);
    }

    fn catalog(root: &std::path::Path, trusted: bool) -> Catalog {
        let locations = Locations {
            user: Some(root.join("user")),
            workspace: None,
            project: root.join("project"),
        };
        let options = LoadOptions {
            enabled: true,
            project_trusted: trusted,
            ..LoadOptions::default()
        };
        Catalog::load(&locations, options)
    }

    #[test]
    fn commands_of_a_project_are_offered_only_with_trust() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for (file, content) in [
            ("user/.workmate/commands/mine.md", "\nМоя команда\nдальше"),
            ("project/.workmate/commands/theirs.md", "Команда проекта"),
            (
                "project/.workmate/skills/skilled/SKILL.md",
                "---\ndescription: Навык\n---\nтекст",
            ),
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        for trusted in [true, false] {
            let catalog = catalog(&root, trusted);
            let offered = available(&catalog, trusted);
            let about = |name: &str| {
                let found = offered.iter().find(|entry| entry["name"] == name);
                found.map(|entry| entry["description"].clone())
            };
            assert_eq!(about("mine"), Some(json!("Моя команда")));
            assert_eq!(about("theirs").is_some(), trusted);
            assert_eq!(about("skilled"), trusted.then(|| json!("Навык")));
            assert!(callable(&catalog, trusted, "MINE"));
            assert_eq!(callable(&catalog, trusted, "theirs"), trusted);
            assert_eq!(callable(&catalog, trusted, "skilled"), trusted);
        }
    }

    #[test]
    fn prompts_of_servers_are_offered_also_without_trust() {
        let offers = crate::mcp::stub::OnePrompt("demo:review");
        let catalog = Catalog::default().with_offers(std::sync::Arc::new(offers));
        let offered = available(&catalog, false);
        let expected = json!({
            "name": "demo:review", "description": "About", "input": {"hint": "<file>"}
        });
        assert_eq!(offered.last(), Some(&expected));
        assert!(callable(&catalog, false, "demo:review"));
        assert!(!callable(&catalog, false, "demo:other"));
    }

    #[test]
    fn every_built_in_name_is_a_command_of_the_terminal() {
        let offered = available(&Catalog::default(), true);
        assert_eq!(offered.len(), BUILTIN.len());
        let status = &offered[0];
        assert_eq!(status["name"], "status");
        assert_eq!(status["input"]["hint"], "[all]");
        assert!(offered.iter().all(|entry| entry["name"] != "theme"));
    }
}
