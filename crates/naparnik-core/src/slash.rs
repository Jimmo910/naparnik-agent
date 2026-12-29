//! Slash commands of the interactive front ends (the line dialogue and the TUI): one parser from
//! the typed text to [`Command`] with its arguments, and the table of commands ([`COMMANDS`]) for
//! `/help` and completion. A new `/command` is added here once; the front ends only carry it
//! out.

use crate::background::PsCommand;
use crate::config::{PermissionMode, ThemeName};
use crate::loops::{self, GoalCommand, LoopCommand};
use crate::rules::text as rules;
use crate::session::text as sessions;
use crate::text;
use crate::workmate::{Catalog, Invocation};

pub mod files;
pub use files::FileCommand;
mod mcp;
pub use mcp::McpCommand;

/// A line of the user (after the front end joined its continuation lines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// Nothing but white space.
    Empty,
    /// A message for the model, trimmed.
    Text(String),
    Command(Command),
}

/// A `/command`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Files(FileCommand),
    Help,
    New,
    /// `None`: missing or unknown mode name.
    Mode(Option<PermissionMode>),
    Budget,
    /// The optional instruction for the summary.
    Compact(String),
    Tools,
    /// `/mcp [login|logout <server> | resources [server]]`; `None`: an unknown argument.
    Mcp(Option<McpCommand>),
    /// `/hooks`: the hooks, where they are from and whether they run.
    Hooks,
    /// The session number, if given (`/resume 2`); empty: pick from the list.
    Resume(String),
    /// `/rewind`: back to before an earlier message ([`crate::rewind`]).
    Rewind,
    /// `/rename <title>`, on one line; empty: the title is missing.
    Rename(String),
    /// `/fork`: go on in a new session from the same message.
    Fork,
    /// `/export [file]`; empty: the default name.
    Export(String),
    /// `/copy [код]`; `None`: an unknown argument.
    Copy(Option<CopyWhat>),
    Sessions,
    /// `/status [all]`; `None`: an unknown argument.
    Status(Option<View>),
    /// `/agents [ask | run <name> <task>]`; `None`: an unknown argument.
    Agents(Option<AgentsCommand>),
    Trust(String),
    /// `/memory [text]`: the rule files; with a text, a line for the user's own one.
    Memory(String),
    /// `/add-dir DIR`, as typed without quotes around it; empty: missing.
    AddDir(String),
    /// `/context [all]`: what the context consists of; `None`: an unknown argument.
    Context(Option<View>),
    /// `/diff [stat]`; `None`: an unknown argument.
    Diff(Option<DiffShow>),
    /// A literal search of the loaded TUI transcript; empty returns to the tail.
    Find(String),
    /// `/mouse`: whether the TUI or the terminal has the mouse, switched for this session.
    Mouse,
    /// `/theme [name]`: the colours of the TUI; empty: pick from the list.
    Theme(String),
    /// `/config [name value]`: the settings; empty: the list.
    Config(String),
    /// `/finish`: the running agents finish and return what they have (the TUI, during a turn).
    Finish,
    Research(Option<String>),
    /// `/init`, `/review`, `/commit`: the whole message for the model ([`crate::prompts`]).
    Prompt(String),
    /// `/ps ...`: the background commands ([`crate::background`]); `None`: an unknown argument.
    Ps(Option<PsCommand>),
    /// `/loop ...`: repeat a task in this session ([`crate::loops`]).
    Loop(LoopCommand),
    /// `/goal ...`: work until a condition is met.
    Goal(GoalCommand),
    /// `/btw <question>`: a side question ([`crate::protocol::Op::Btw`]); empty: missing.
    Btw(String),
    Quit,
    /// A command or skill of the `.workmate` directories ([`crate::workmate`]): the front end
    /// expands it ([`Catalog::expand`]) and sends the result as the user's message. Or a prompt of
    /// an MCP server ([`Catalog::has_prompt`]): its text comes from the server.
    Workmate(Invocation),
    /// The whole trimmed input.
    Unknown(String),
}

impl Command {
    /// The command name as typed, for messages (`/quit`); `None` for [`Command::Unknown`].
    pub fn name(&self) -> Option<&'static str> {
        Some(match self {
            Self::Files(command) => command.name(),
            Self::Help => "/help",
            Self::New => "/new",
            Self::Mode(_) => "/mode",
            Self::Budget => "/budget",
            Self::Compact(_) => "/compact",
            Self::Tools => "/tools",
            Self::Mcp(_) => "/mcp",
            Self::Hooks => "/hooks",
            Self::Resume(_) => "/resume",
            Self::Rewind => "/rewind",
            Self::Rename(_) => "/rename",
            Self::Fork => "/fork",
            Self::Export(_) => "/export",
            Self::Copy(_) => "/copy",
            Self::Sessions => "/sessions",
            Self::Trust(_) => "/trust",
            Self::Memory(_) => "/memory",
            Self::AddDir(_) => "/add-dir",
            Self::Status(_) => "/status",
            Self::Agents(_) => "/agents",
            Self::Context(_) => "/context",
            Self::Diff(_) => "/diff",
            Self::Find(_) => "/find",
            Self::Mouse => "/mouse",
            Self::Theme(_) => "/theme",
            Self::Config(_) => "/config",
            Self::Finish => "/finish",
            Self::Research(_) => "/research",
            Self::Prompt(message) => return crate::prompts::name(message),
            Self::Ps(_) => "/ps",
            Self::Loop(_) => "/loop",
            Self::Goal(_) => "/goal",
            Self::Btw(_) => "/btw",
            Self::Quit => "/quit",
            Self::Unknown(_) | Self::Workmate(_) => return None,
        })
    }
}

/// How much `/context` and `/status` show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// One line per part.
    Summary,
    /// `all`: everything.
    All,
}

impl View {
    fn parse(arg: &str) -> Option<Self> {
        match arg {
            "" => Some(Self::Summary),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// What `/copy` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyWhat {
    /// `/copy`: the last answer.
    Answer,
    /// `/copy код` (or `code`): the last code block.
    Code,
}

impl CopyWhat {
    fn parse(arg: &str) -> Option<Self> {
        match arg.to_lowercase().as_str() {
            "" => Some(Self::Answer),
            "code" => Some(Self::Code),
            word => (word == sessions::COPY_CODE_WORD).then_some(Self::Code),
        }
    }
}

/// How `/diff` shows the changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffShow {
    /// `/diff`: the changes by file.
    Files,
    /// `/diff stat`: `git diff --stat`.
    Stat,
}

impl DiffShow {
    fn parse(arg: &str) -> Option<Self> {
        match arg {
            "" => Some(Self::Files),
            "stat" => Some(Self::Stat),
            _ => None,
        }
    }
}

/// What `/agents` does. No command lets the agents work without questions: only the answer to a
/// question does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentsCommand {
    /// `/agents`: says whether they ask, and lists those from files.
    Show,
    /// `/agents ask`: they ask again.
    Ask,
    /// `/agents run <name> <task>`: the message that asks the model to start this agent.
    Run(String),
    /// There is no agent with this name: what to print.
    NoAgent(String),
}

impl AgentsCommand {
    fn parse(arg: &str, workmate: &Catalog) -> Option<Self> {
        match arg {
            "" => Some(Self::Show),
            "ask" => Some(Self::Ask),
            _ => Self::parse_run(arg, workmate),
        }
    }

    fn parse_run(arg: &str, workmate: &Catalog) -> Option<Self> {
        let (word, rest) = arg.split_once(char::is_whitespace)?;
        let (name, task) = rest.trim_start().split_once(char::is_whitespace)?;
        if word != "run" {
            return None;
        }
        Some(match workmate.agent(name) {
            Some(agent) => Self::Run(crate::prompts::request(
                &format!("/agents {arg}"),
                &crate::model_text::agent_request(&agent.name, task.trim()),
            )),
            None => {
                let known: Vec<&str> = workmate.agents().map(|a| a.name.as_str()).collect();
                Self::NoAgent(text::no_agent(name, &known))
            }
        })
    }
}

/// What `/context` with an unknown argument prints.
pub const CONTEXT_USAGE: &str = text::CONTEXT_USAGE;
/// The same for `/status`.
pub const STATUS_USAGE: &str = text::STATUS_USAGE;
/// The same for `/agents`.
pub const AGENTS_USAGE: &str = text::AGENTS_USAGE;
/// The same for `/mcp`.
pub const MCP_USAGE: &str = mcp::text::USAGE;
/// The same for `/diff`.
pub const DIFF_USAGE: &str = text::DIFF_USAGE;
/// The same for `/copy`.
pub const COPY_USAGE: &str = sessions::COPY_USAGE;
/// Printed when the title is missing.
pub const RENAME_USAGE: &str = sessions::RENAME_USAGE;
/// Printed when the question is missing.
pub const RESEARCH_USAGE: &str = text::CMD_RESEARCH_USAGE;
/// The same for `/btw`.
pub const BTW_USAGE: &str = text::CMD_BTW_USAGE;
/// Message for a front end which does not display adaptive transcript history.
pub const FIND_UNAVAILABLE: &str = text::CMD_FIND_UNAVAILABLE;
/// The same for `/mouse`.
pub const MOUSE_UNAVAILABLE: &str = text::CMD_MOUSE_UNAVAILABLE;
/// The same for `/finish`.
pub const FINISH_UNAVAILABLE: &str = text::CMD_FINISH_UNAVAILABLE;

/// The name of the call of a `!command` ([`crate::protocol::Op::UserCommand`]).
pub const SHELL_CALL: &str = "!";

/// The command of `!command`: only when `!` is the very first character of what the user typed.
/// Front ends ask this for typed lines only, never for loop tasks or `.workmate` texts.
pub fn shell_command(input: &str) -> Option<&str> {
    input.strip_prefix('!').map(str::trim)
}

/// A line of the command table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandHelp {
    /// `/help`.
    pub name: &'static str,
    /// The arguments as shown in the help (`[номер]`), empty if none.
    pub args: &'static str,
    pub about: &'static str,
    /// A second line for `/help` under `about`; empty if none.
    pub note: &'static str,
}

const fn help(name: &'static str, args: &'static str, about: &'static str) -> CommandHelp {
    CommandHelp {
        name,
        args,
        about,
        note: "",
    }
}

/// Every command, in the order of `/help` and of the TUI's completion list.
pub const COMMANDS: [CommandHelp; 40] = [
    help("/help", "", text::CMD_HELP),
    help("/new", "", text::CMD_NEW),
    help("/resume", text::CMD_RESUME_ARGS, text::CMD_RESUME),
    help("/rewind", "", text::CMD_REWIND),
    CommandHelp {
        note: crate::session::text::CMD_SESSIONS_NOTE,
        ..help("/sessions", "", text::CMD_SESSIONS)
    },
    help("/status", text::CMD_VIEW_ARGS, text::CMD_STATUS),
    help("/agents", text::CMD_AGENTS_ARGS, text::CMD_AGENTS),
    help("/trust", "[yes|no]", text::CMD_TRUST),
    help("/memory", rules::CMD_MEMORY_ARGS, rules::CMD_MEMORY),
    help("/add-dir", rules::CMD_ADD_DIR_ARGS, rules::CMD_ADD_DIR),
    CommandHelp {
        note: text::CMD_CONTEXT_NOTE,
        ..help("/context", text::CMD_VIEW_ARGS, text::CMD_CONTEXT)
    },
    help("/diff", text::CMD_DIFF_ARGS, text::CMD_DIFF),
    help("/init", "", text::CMD_INIT),
    help("/review", text::CMD_REVIEW_ARGS, text::CMD_REVIEW),
    help("/commit", text::CMD_COMPACT_ARGS, text::CMD_COMMIT),
    help("/find", text::CMD_FIND_ARGS, text::CMD_FIND),
    help("/research", text::CMD_RESEARCH_ARGS, text::CMD_RESEARCH),
    help("/mode", text::CMD_MODE_ARGS, text::CMD_MODE),
    help("/budget", "", text::CMD_BUDGET),
    help("/compact", text::CMD_COMPACT_ARGS, text::CMD_COMPACT),
    help("/tools", "", text::CMD_TOOLS),
    help("/mcp", mcp::text::ARGS, mcp::text::ABOUT),
    help("/hooks", "", text::CMD_HOOKS),
    help("/mouse", "", text::CMD_MOUSE),
    help("/theme", ThemeName::COMMAND_ARGS, ThemeName::COMMAND_ABOUT),
    help("/config", text::CMD_CONFIG_ARGS, text::CMD_CONFIG),
    help("/finish", "", text::CMD_FINISH),
    help("/ps", text::CMD_PS_ARGS, text::CMD_PS),
    help("/loop", loops::text::CMD_LOOP_ARGS, loops::text::CMD_LOOP),
    help("/goal", loops::text::CMD_GOAL_ARGS, loops::text::CMD_GOAL),
    help("/btw", text::CMD_RESEARCH_ARGS, text::CMD_BTW),
    help("/rename", sessions::CMD_RENAME_ARGS, sessions::CMD_RENAME),
    help("/fork", "", sessions::CMD_FORK),
    help("/copy", sessions::CMD_COPY_ARGS, sessions::CMD_COPY),
    help("/exit", "", text::CMD_EXIT),
    help("/quit", "", text::CMD_QUIT),
    // After `/exit`: `/ex` + Enter keeps leaving the program.
    help("/export", sessions::CMD_EXPORT_ARGS, sessions::CMD_EXPORT),
    help("/attach", files::text::PATH, files::text::ATTACH),
    help("/detach", "N | all", files::text::DETACH),
    help("/attachments", "[forget]", files::text::LIST),
];

/// Text, a command or nothing (without `.workmate` commands).
pub fn parse_input(input: &str) -> Input {
    parse_input_with(input, &Catalog::default())
}

/// Text, a command or nothing; an unknown `/name` that `workmate` knows is
/// [`Command::Workmate`].
pub fn parse_input_with(input: &str, workmate: &Catalog) -> Input {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Input::Empty;
    }
    match parse_with(trimmed, workmate) {
        Some(command) => Input::Command(command),
        None => Input::Text(trimmed.to_owned()),
    }
}

/// `Some` when `input` is a command (starts with `/` after white space); without `.workmate`.
pub fn parse(input: &str) -> Option<Command> {
    parse_with(input, &Catalog::default())
}

/// `name` (lower case, without the slash) is a built-in command or its alias: a `.workmate`
/// file with this name is never invoked.
pub fn is_builtin(name: &str) -> bool {
    !name.is_empty()
        && builtin(name, "", &Catalog::default()).is_some_and(|c| !matches!(c, Command::Unknown(_)))
}

/// Like [`parse`]; a name that is not built in is looked up in `workmate` (built-in commands
/// always win), also for the task of `/loop`.
pub fn parse_with(input: &str, workmate: &Catalog) -> Option<Command> {
    let trimmed = input.trim();
    let rest = trimmed.strip_prefix('/')?;
    let (name, arg) = rest
        .split_once(char::is_whitespace)
        .map_or((rest, ""), |(name, arg)| (name, arg.trim()));
    match builtin(name, arg, workmate) {
        Some(command) => Some(command),
        None if workmate.knows(name) || workmate.has_prompt(name) => {
            Some(Command::Workmate(Invocation {
                name: name.to_owned(),
                args: arg.to_owned(),
            }))
        }
        None => Some(Command::Unknown(trimmed.to_owned())),
    }
}

/// The message of `/research <question>`.
fn research(question: &str) -> String {
    let typed = format!("/research {question}");
    crate::prompts::request(&typed, &crate::model_text::research_request(question))
}

/// A path in quotes, as shells and file managers give one with spaces.
fn unquoted(arg: &str) -> &str {
    let inner = |quote| arg.strip_prefix(quote)?.strip_suffix(quote);
    inner('"').or_else(|| inner('\'')).unwrap_or(arg)
}

/// The built-in command `name`; `None` for any other name.
fn builtin(name: &str, arg: &str, workmate: &Catalog) -> Option<Command> {
    Some(match name {
        "help" | "?" => Command::Help,
        "attach" => Command::Files(FileCommand::attach(arg)),
        "detach" => Command::Files(FileCommand::detach(arg)),
        "attachments" => Command::Files(FileCommand::list(arg)),
        "new" => Command::New,
        "mode" => Command::Mode(PermissionMode::parse(arg)),
        "budget" => Command::Budget,
        "compact" => Command::Compact(arg.to_owned()),
        "tools" => Command::Tools,
        "mcp" => Command::Mcp(McpCommand::parse(arg)),
        "hooks" => Command::Hooks,
        "resume" => Command::Resume(arg.to_owned()),
        "rewind" => Command::Rewind,
        "rename" => Command::Rename(arg.split_whitespace().collect::<Vec<_>>().join(" ")),
        "fork" => Command::Fork,
        "export" => Command::Export(arg.to_owned()),
        "copy" => Command::Copy(CopyWhat::parse(arg)),
        "sessions" => Command::Sessions,
        "trust" => Command::Trust(arg.to_owned()),
        "memory" => Command::Memory(arg.to_owned()),
        "add-dir" => Command::AddDir(unquoted(arg).to_owned()),
        "status" => Command::Status(View::parse(arg)),
        "agents" => Command::Agents(AgentsCommand::parse(arg, workmate)),
        "context" => Command::Context(View::parse(arg)),
        "diff" => Command::Diff(DiffShow::parse(arg)),
        "find" => Command::Find(arg.to_owned()),
        "mouse" => Command::Mouse,
        "theme" => Command::Theme(arg.to_owned()),
        "config" => Command::Config(arg.to_owned()),
        "finish" => Command::Finish,
        "research" => Command::Research((!arg.is_empty()).then(|| research(arg))),
        "init" | "review" | "commit" => Command::Prompt(crate::prompts::message(name, arg)),
        "ps" => Command::Ps(PsCommand::parse(arg)),
        "loop" => Command::Loop(loops::parse_command_with(arg, workmate)),
        "goal" => Command::Goal(GoalCommand::parse(arg)),
        "btw" => Command::Btw(arg.to_owned()),
        "quit" | "exit" => Command::Quit,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(s: &str) -> Command {
        match parse_input(s) {
            Input::Command(c) => c,
            other => panic!("{s}: {other:?}"),
        }
    }

    /// A name that works must also be offered while it is typed and listed by `/help`.
    #[test]
    fn every_accepted_name_is_in_the_table() {
        let source = include_str!("slash.rs");
        let arms = source.split("fn builtin(").nth(1).unwrap();
        let arms = arms.split("_ => return None").next().unwrap();
        let mut names = Vec::new();
        for line in arms.lines().filter(|l| l.starts_with("        \"")) {
            let pattern = line.split("=>").next().unwrap();
            names.extend(pattern.split('|').map(|name| name.trim().trim_matches('"')));
        }
        assert!(names.contains(&"exit") && names.len() >= COMMANDS.len());
        for name in names.into_iter().filter(|name| *name != "?") {
            assert!(is_builtin(name), "{name}");
            let listed = COMMANDS
                .iter()
                .any(|c| c.name.strip_prefix('/') == Some(name));
            assert!(listed, "/{name} works but is not in COMMANDS");
        }
    }

    #[test]
    fn research_is_an_interactive_shortcut_only() {
        assert_eq!(cmd("/research"), Command::Research(None));
        let request = crate::model_text::research_request("cancel");
        assert_eq!(
            cmd("/research cancel"),
            Command::Research(Some(crate::prompts::request("/research cancel", &request)))
        );
        assert!(matches!(
            loops::parse_command("2m /research a question"),
            LoopCommand::Invalid(_)
        ));
    }

    /// Moved from the line dialogue (`repl.rs`) and the TUI (`app/commands.rs`): both parsed
    /// the same way, so one table covers them.
    #[test]
    fn the_attachment_commands_are_explicit_and_cannot_run_in_a_loop() {
        use FileCommand::*;

        for (line, request) in [
            ("/attach", Pick),
            ("/attach --clipboard", Clipboard),
            (r#"/attach "one two/a.PDF""#, Add("one two/a.PDF".into())),
            (r"/attach 'C:\a b\file.JPG'", Add(r"C:\a b\file.JPG".into())),
            ("/attach ~/a b.xlsx", Add("~/a b.xlsx".into())),
            ("/detach 2", Remove(1)),
            ("/detach 0", BadNumber),
            ("/detach all", Clear),
            ("/attachments", List),
            ("/attachments forget", Forget),
            ("/attachments delete", BadList),
        ] {
            assert_eq!(cmd(line), Command::Files(request));
            assert!(matches!(
                loops::parse_command(&format!("1m {line}")),
                LoopCommand::Invalid(loops::LoopError::Forbidden(_))
            ));
        }
    }

    #[test]
    fn commands_are_parsed() {
        assert_eq!(cmd("/find   a b"), Command::Find("a b".into()));
        assert_eq!(cmd("/find"), Command::Find(String::new()));
        assert_eq!(cmd("/help"), Command::Help);
        assert_eq!(cmd(" /help "), Command::Help);
        assert_eq!(cmd("/?"), Command::Help);
        assert!(include_str!("../../../README.md").contains("`/?`"));
        assert_eq!(cmd("  /new  "), Command::New);
        assert_eq!(
            cmd("/mode auto-edit"),
            Command::Mode(Some(PermissionMode::AutoEdit))
        );
        assert_eq!(cmd("/mode"), Command::Mode(None));
        assert_eq!(cmd("/mode yolo"), Command::Mode(None));
        assert_eq!(cmd("/budget"), Command::Budget);
        assert_eq!(cmd("/compact"), Command::Compact(String::new()));
        assert_eq!(
            cmd("/compact  оставь решения "),
            Command::Compact("оставь решения".into())
        );
    }

    #[test]
    fn commands_of_the_session_and_the_project_are_parsed() {
        assert_eq!(cmd("/tools"), Command::Tools);
        assert_eq!(cmd("/mcp"), Command::Mcp(Some(McpCommand::Show)));
        assert_eq!(
            cmd("/mcp login  demo "),
            Command::Mcp(Some(McpCommand::Login("demo".into())))
        );
        assert_eq!(
            cmd("/mcp logout demo"),
            Command::Mcp(Some(McpCommand::Logout("demo".into())))
        );
        for (typed, server) in [
            ("/mcp resources", None),
            ("/mcp resources  demo", Some("demo".to_owned())),
        ] {
            let command = Command::Mcp(Some(McpCommand::Resources(server)));
            assert_eq!(cmd(typed), command);
        }
        for bad in [
            "/mcp login",
            "/mcp demo",
            "/mcp login a b",
            "/mcp resources a b",
        ] {
            assert_eq!(cmd(bad), Command::Mcp(None), "{bad}");
        }
        assert_eq!(cmd("/hooks"), Command::Hooks);
        assert_eq!(cmd("/resume"), Command::Resume(String::new()));
        assert_eq!(cmd("/resume 3"), Command::Resume("3".into()));
        assert_eq!(cmd("/rewind"), Command::Rewind);
        assert_eq!(cmd("/sessions"), Command::Sessions);
        assert_eq!(cmd("/diff"), Command::Diff(Some(DiffShow::Files)));
        assert_eq!(cmd("/diff  stat "), Command::Diff(Some(DiffShow::Stat)));
        assert_eq!(cmd("/diff x"), Command::Diff(None));
        assert_eq!(cmd("/memory"), Command::Memory(String::new()));
        assert_eq!(cmd("/memory  a  b "), Command::Memory("a  b".into()));
        assert_eq!(cmd("/add-dir"), Command::AddDir(String::new()));
        assert_eq!(cmd("/add-dir ../a b"), Command::AddDir("../a b".into()));
        assert_eq!(
            cmd("/add-dir \"C:\\a b\""),
            Command::AddDir("C:\\a b".into())
        );
        assert_eq!(cmd("/quit"), Command::Quit);
        assert_eq!(cmd("/exit"), Command::Quit);
        assert_eq!(cmd("/what x"), Command::Unknown("/what x".into()));
        assert_eq!(cmd("/"), Command::Unknown("/".into()));
        assert_eq!(parse("hello"), None);
        assert_eq!(parse(" /help "), Some(Command::Help));
    }

    #[test]
    fn every_listed_command_is_parsed_under_its_name() {
        for entry in COMMANDS {
            let parsed = parse(entry.name);
            assert!(
                !matches!(parsed, Some(Command::Unknown(_)) | None),
                "{}",
                entry.name
            );
            // Two names of one command.
            let name = entry.name.replace("/exit", "/quit");
            assert_eq!(parsed.and_then(|c| c.name()), Some(name.as_str()));
        }
    }

    #[test]
    fn session_commands_take_their_arguments() {
        let title = "Разбор  формы\nзаказа";
        assert_eq!(
            cmd(&format!("/rename {title}")),
            Command::Rename("Разбор формы заказа".into())
        );
        assert_eq!(cmd("/rename"), Command::Rename(String::new()));
        assert_eq!(cmd("/fork"), Command::Fork);
        assert_eq!(cmd("/export"), Command::Export(String::new()));
        assert_eq!(
            cmd("/export мой разговор.md"),
            Command::Export("мой разговор.md".into())
        );
        assert_eq!(cmd("/copy"), Command::Copy(Some(CopyWhat::Answer)));
        for code in ["код", "Код", "code"] {
            let typed = format!("/copy {code}");
            assert_eq!(cmd(&typed), Command::Copy(Some(CopyWhat::Code)), "{typed}");
        }
        assert_eq!(cmd("/copy всё"), Command::Copy(None));
    }

    #[test]
    fn help_lists_trust_and_mouse() {
        for name in ["/trust", "/mouse"] {
            assert_eq!(COMMANDS.iter().filter(|c| c.name == name).count(), 1);
        }
    }

    #[test]
    fn theme_takes_a_name_or_nothing() {
        assert_eq!(cmd("/theme"), Command::Theme(String::new()));
        assert_eq!(cmd("/theme  light "), Command::Theme("light".into()));
    }

    #[test]
    fn context_takes_all_or_nothing() {
        assert_eq!(cmd("/context"), Command::Context(Some(View::Summary)));
        assert_eq!(cmd(" /context  all "), Command::Context(Some(View::All)));
        assert_eq!(cmd("/context все"), Command::Context(None));
        assert_eq!(cmd("/context all x"), Command::Context(None));
    }

    #[test]
    fn status_takes_all_and_agents_takes_ask_only() {
        assert_eq!(cmd("/status"), Command::Status(Some(View::Summary)));
        assert_eq!(cmd("/status  all "), Command::Status(Some(View::All)));
        assert_eq!(cmd("/status full"), Command::Status(None));
        assert_eq!(cmd("/agents"), Command::Agents(Some(AgentsCommand::Show)));
        assert_eq!(
            cmd("/agents ask"),
            Command::Agents(Some(AgentsCommand::Ask))
        );
        for arg in ["free", "always", "a", "off", "ask no"] {
            assert_eq!(cmd(&format!("/agents {arg}")), Command::Agents(None));
        }
    }

    #[test]
    fn ps_lists_and_stops() {
        assert_eq!(cmd("/ps"), Command::Ps(Some(PsCommand::List)));
        assert_eq!(cmd("/ps stop 2"), Command::Ps(Some(PsCommand::Stop(2))));
        assert_eq!(cmd("/ps stop all"), Command::Ps(Some(PsCommand::StopAll)));
        assert_eq!(cmd("/ps 2"), Command::Ps(None));
    }

    #[test]
    fn goal_and_btw_take_their_text() {
        let goal = |arg: &str| match cmd(arg) {
            Command::Goal(command) => command,
            other => panic!("{arg}: {other:?}"),
        };
        assert_eq!(goal("/goal"), GoalCommand::Show);
        assert_eq!(goal("/goal  stop "), GoalCommand::Stop);
        assert_eq!(goal("/goal ыещз"), GoalCommand::Stop);
        for condition in ["тесты проходят", "stop the leak", "/status"] {
            let set = GoalCommand::Set(condition.into());
            assert_eq!(goal(&format!("/goal {condition}")), set);
        }
        assert_eq!(cmd("/btw"), Command::Btw(String::new()));
        assert_eq!(cmd("/btw  что это? "), Command::Btw("что это?".into()));
        for task in ["/goal x", "/btw x"] {
            assert!(matches!(
                loops::parse_command(&format!("5m {task}")),
                LoopCommand::Invalid(loops::LoopError::Forbidden(_))
            ));
        }
    }

    #[test]
    fn text_and_empty_input() {
        assert_eq!(parse_input("   "), Input::Empty);
        assert_eq!(parse_input(""), Input::Empty);
        assert_eq!(
            parse_input("  исправь опечатку \n"),
            Input::Text("исправь опечатку".into())
        );
        assert_eq!(
            parse_input("строка 1\nстрока 2"),
            Input::Text("строка 1\nстрока 2".into())
        );
    }
}
