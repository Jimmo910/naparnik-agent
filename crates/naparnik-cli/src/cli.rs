//! Command-line arguments.

use std::path::PathBuf;
use std::sync::Arc;

use clap::{Args, CommandFactory as _, FromArgMatches as _, Parser, Subcommand, ValueEnum};
use naparnik_core::config::PermissionMode;
use naparnik_core::proxy::ProxyChoice;
use naparnik_tools::worktree::named::is_name;

use crate::attachments::text as files;
use crate::text;

mod help;
mod options;

pub use help::{exit, localized};

#[derive(Debug, Parser)]
#[command(name = "naparnik", version = crate::version::version(), about = text::ABOUT)]
pub struct Cli {
    #[arg(long, global = true, value_name = "URL", help = text::ARG_BASE_URL)]
    pub base_url: Option<String>,

    // The directory that contains the workspace `.workmate` (EDT Naparnik plugin).
    #[arg(long, global = true, value_name = text::VALUE_DIR, help = text::ARG_WORKMATE_WORKSPACE)]
    pub workmate_workspace: Option<PathBuf>,

    // Line-by-line dialogue even on a terminal (no TUI).
    #[arg(long, global = true, help = text::ARG_NO_TUI)]
    pub no_tui: bool,

    // The dialogue continues the latest session of the project.
    #[arg(long = "continue", help = text::ARG_CONTINUE)]
    pub continue_session: bool,

    // An option of `exec` given without it: known here to be refused in words.
    #[arg(long = "output-schema", hide = true)]
    pub misplaced_output_schema: Option<PathBuf>,

    // Session options of the dialogue started without a subcommand.
    #[command(flatten)]
    pub session: SessionArgs,

    // No subcommand: the dialogue (REPL).
    #[command(subcommand)]
    pub command: Option<Command>,

    // Determined once before the first session, never from an argument or setting.
    #[arg(skip)]
    pub(crate) child_command: bool,

    #[arg(skip)]
    pub(crate) marker_warning: Arc<naparnik_core::sandbox::MarkerWarning>,

    // The key from the pipe of the restart (`keypipe.rs`); not an argument.
    #[arg(skip)]
    pub piped_key: crate::keypipe::PipedKey,

    // The proxy chosen at the start (`proxy.rs`); not an argument.
    #[arg(skip)]
    pub proxy: Arc<ProxyChoice>,

    // The renewals of MCP sign-ins the end of the program waits for (`mcp/ending.rs`); not an argument.
    #[arg(skip)]
    pub renewals: naparnik_mcp::Renewals,

    // Shared by every client that publishes readings to the data directory.
    #[arg(skip)]
    pub(crate) budget_writes: Arc<naparnik_core::budget_file::BudgetWrites>,

    // Present while this run holds its copy (`--worktree`), shared with each session.
    #[arg(skip)]
    pub(crate) copy_roots: Option<crate::copy::Roots>,
}

// Options shared by `exec` and the dialogue (no doc comment: clap would take it as `about`).
#[derive(Debug, Clone, Default, Args)]
pub struct SessionArgs {
    #[arg(long, value_name = "РЕЖИМ", value_parser = parse_mode, help = text::ARG_MODE)]
    pub mode: Option<PermissionMode>,
    #[arg(long, value_name = "КАТАЛОГ", help = text::ARG_CWD)]
    pub cwd: Option<PathBuf>,
    #[arg(long, help = text::ARG_TRUST_PROJECT)]
    pub trust_project: bool,
    #[arg(long, visible_alias = "dangerously-skip-all-confirmations", help = text::ARG_YOLO)]
    pub yolo: bool,
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..),
          help = text::ARG_MAX_ROUNDS)]
    pub max_rounds: Option<u32>,
    #[arg(long, value_name = text::VALUE_DIR, help = text::ARG_ADD_DIR)]
    pub add_dir: Vec<PathBuf>,
    // Empty: a name is made.
    #[arg(long, value_name = text::VALUE_NAME, num_args = 0..=1, default_missing_value = "",
          value_parser = parse_copy_name, help = text::ARG_WORKTREE)]
    pub worktree: Option<String>,
}

impl Cli {
    /// The definition the program parses and shows: the derived one with Russian help.
    pub fn definition() -> clap::Command {
        localized(Self::command())
    }

    /// [`Parser::try_parse_from`] over [`Self::definition`].
    pub fn read<I, T>(args: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        let mut definition = Self::definition();
        let mut matches = definition.try_get_matches_from_mut(args)?;
        Self::from_arg_matches_mut(&mut matches).map_err(|e| e.format(&mut definition))
    }

    /// The session options of the command that runs; `None`: it has no session.
    fn session_args(&self) -> Option<&SessionArgs> {
        match &self.command {
            None => Some(&self.session),
            Some(Command::Resume { session, .. }) => Some(session),
            Some(Command::Exec(exec)) => Some(&exec.session),
            Some(_) => None,
        }
    }

    /// [`Self::session_args`] to change.
    pub fn session_args_mut(&mut self) -> Option<&mut SessionArgs> {
        match &mut self.command {
            None => Some(&mut self.session),
            Some(Command::Resume { session, .. }) => Some(session),
            Some(Command::Exec(exec)) => Some(&mut exec.session),
            Some(_) => None,
        }
    }

    /// Moves the session options given before the subcommand to those given after it; the error
    /// is what to tell the user.
    fn merge_session_args(&mut self) -> Result<(), String> {
        if self.command.is_none() {
            return Ok(());
        }
        let before = std::mem::take(&mut self.session);
        options::merge(before, self.session_args_mut())
    }

    /// `--add-dir`, as given.
    pub fn add_dirs(&self) -> &[PathBuf] {
        self.session_args()
            .map(|args| args.add_dir.as_slice())
            .unwrap_or_default()
    }

    /// Whether the command works on the project in a session of its own (`acp`: in several).
    pub fn has_session(&self) -> bool {
        self.session_args().is_some() || matches!(self.command, Some(Command::Acp))
    }

    /// Whether the command may send requests.
    pub fn uses_network(&self) -> bool {
        !matches!(
            self.command,
            Some(
                Command::Logout
                    | Command::Attachments(_)
                    | Command::Doctor { offline: true }
                    | Command::Sessions { action: None, .. }
                    | Command::Sandbox(_)
                    | Command::ProjectInfo
                    | Command::Completions { .. }
            )
        )
    }

    /// What clap cannot say: the session options mean the same before the subcommand as after it
    /// ([`Self::merge_session_args`]), `--continue` only without a subcommand, `--output-schema`
    /// only after `exec`, `--yolo` only with `full-auto` (or no `--mode`). Call before using the options.
    pub fn check(&mut self) -> Result<(), clap::Error> {
        let conflict = match self.merge_session_args() {
            _ if self.misplaced_output_schema.is_some() => text::OUTPUT_SCHEMA_ONLY_EXEC.to_owned(),
            _ if self.continue_session && self.command.is_some() => {
                text::CONTINUE_ONLY_DIALOGUE.to_owned()
            }
            Err(conflict) => conflict,
            Ok(()) if self.widens_mode() => text::YOLO_MODE_CONFLICT.to_owned(),
            Ok(()) => return Ok(()),
        };
        Err(Self::definition().error(clap::error::ErrorKind::ArgumentConflict, conflict))
    }

    /// `--yolo` with a `--mode` it would override.
    fn widens_mode(&self) -> bool {
        self.session_args().is_some_and(|args| {
            args.yolo && args.mode.is_some_and(|m| m != PermissionMode::FullAuto)
        })
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(about = text::CMD_BUDGET)]
    Budget {
        #[arg(long, help = text::ARG_BUDGET_JSON)]
        json: bool,
    },
    #[command(about = text::CMD_LOGIN)]
    Login,
    #[command(about = text::CMD_LOGOUT)]
    Logout,
    #[command(about = text::CMD_DOCTOR)]
    Doctor {
        #[arg(long, help = text::ARG_DOCTOR_OFFLINE)]
        offline: bool,
    },
    #[command(about = text::CMD_SESSIONS, args_conflicts_with_subcommands = true)]
    Sessions {
        #[arg(long, help = text::ARG_SESSIONS_JSON)]
        json: bool,
        #[arg(long, help = text::ARG_SESSIONS_ARCHIVED)]
        archived: bool,
        #[command(subcommand)]
        action: Option<SessionsCommand>,
    },
    #[command(about = text::CMD_RESUME)]
    Resume {
        #[arg(value_name = "СЕССИЯ", help = text::ARG_SESSION_ID)]
        session_id: Option<String>,
        #[command(flatten)]
        session: SessionArgs,
    },
    #[command(about = text::CMD_EXEC, override_usage = help::text::EXEC_USAGE)]
    Exec(ExecArgs),
    #[command(about = files::COMMAND, subcommand)]
    Attachments(AttachmentsCommand),
    #[command(about = text::CMD_MCP, subcommand)]
    Mcp(McpCommand),
    #[command(about = text::CMD_SANDBOX, subcommand)]
    Sandbox(SandboxCommand),
    #[command(about = text::CMD_PROJECT_INFO)]
    ProjectInfo,
    #[command(about = text::CMD_ACP)]
    Acp,
    #[command(about = text::CMD_COMPLETIONS)]
    Completions {
        #[arg(value_name = text::VALUE_SHELL, help = text::ARG_COMPLETIONS_SHELL)]
        shell: CompletionShell,
    },
}

// The shells of `naparnik completions` (no doc comments: clap would show them as help).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
    #[value(name = "powershell")]
    PowerShell,
}

// `naparnik mcp …` (no doc comment: clap would take it as `about`).
#[derive(Debug, Clone, Subcommand)]
pub enum McpCommand {
    #[command(about = text::CMD_MCP_LIST)]
    List,
    #[command(about = text::CMD_MCP_LOGIN)]
    Login {
        #[arg(value_name = text::VALUE_SERVER, help = text::ARG_MCP_SERVER)]
        server: String,
        #[arg(long, help = text::ARG_NO_BROWSER)]
        no_browser: bool,
    },
    #[command(about = text::CMD_MCP_LOGOUT)]
    Logout {
        #[arg(value_name = text::VALUE_SERVER, help = text::ARG_MCP_SERVER)]
        server: String,
    },
}

// `naparnik sessions delete|archive|unarchive`.
#[derive(Debug, Clone, Subcommand)]
pub enum SessionsCommand {
    #[command(about = text::CMD_SESSIONS_DELETE)]
    Delete {
        #[arg(value_name = text::VALUE_SESSION, help = text::ARG_SESSION_PREFIX)]
        id: String,
        #[arg(long, help = text::ARG_SESSIONS_YES)]
        yes: bool,
    },
    #[command(about = text::CMD_SESSIONS_ARCHIVE)]
    Archive {
        #[arg(value_name = text::VALUE_SESSION, help = text::ARG_SESSION_PREFIX)]
        id: String,
    },
    #[command(about = text::CMD_SESSIONS_UNARCHIVE)]
    Unarchive {
        #[arg(value_name = text::VALUE_SESSION, help = text::ARG_SESSION_PREFIX)]
        id: String,
    },
}

// `naparnik sandbox …`.
#[derive(Debug, Clone, Subcommand)]
pub enum SandboxCommand {
    #[command(about = text::CMD_SANDBOX_CLEAN)]
    Clean {
        #[arg(value_name = text::VALUE_DIR, help = text::ARG_SANDBOX_CLEAN)]
        path: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Copy, Subcommand)]
pub enum AttachmentsCommand {
    #[command(about = files::CONSENT)]
    Consent,
    #[command(about = files::STATUS)]
    Status,
    #[command(about = files::FORGET)]
    Forget,
}

// Options of `exec`.
#[derive(Debug, Clone, Args)]
#[expect(clippy::struct_excessive_bools)] // gates: existing offender
pub struct ExecArgs {
    #[arg(value_name = "ЗАДАЧА", help = text::ARG_PROMPT,
          required = false, required_unless_present = "attach",
          default_value_if("attach", clap::builder::ArgPredicate::IsPresent, ""))]
    pub prompt: String,
    #[arg(long, value_name = text::VALUE_FILE, help = files::ATTACH)]
    pub attach: Vec<PathBuf>,
    // The conversation is kept by default; `--keep` stays as a no-op alias.
    #[arg(long, hide = true, conflicts_with_all = ["no_session", "ephemeral"])]
    pub keep: bool,
    #[arg(long, help = text::ARG_JSON)]
    pub json: bool,
    #[arg(long, value_name = "СЕССИЯ", help = text::ARG_EXEC_RESUME,
          conflicts_with = "no_session")]
    pub resume: Option<String>,
    #[arg(long, help = text::ARG_NO_SESSION, conflicts_with = "ephemeral")]
    pub no_session: bool,
    #[arg(long, help = text::ARG_EPHEMERAL)]
    pub ephemeral: bool,
    #[arg(long, help = text::ARG_IGNORE_BUDGET)]
    pub ignore_budget: bool,
    #[arg(long, value_name = "ID", help = text::ARG_SKILL)]
    pub skill: Option<String>,
    #[arg(long, value_name = text::VALUE_PARAMS, requires = "skill", help = text::ARG_PARAMS)]
    pub params: Option<String>,
    #[arg(long, value_name = text::VALUE_FILE, help = text::ARG_OUTPUT_SCHEMA)]
    pub output_schema: Option<PathBuf>,
    #[command(flatten)]
    pub session: SessionArgs,
}

impl ExecArgs {
    /// The conversation is deleted on exit (`--no-session`, `--ephemeral`).
    pub fn deletes_conversation(&self) -> bool {
        self.no_session || self.ephemeral
    }
}

fn parse_mode(s: &str) -> Result<PermissionMode, String> {
    PermissionMode::parse(s).ok_or_else(|| text::BAD_MODE.to_owned())
}

/// Empty: `--worktree` without a name. In `--worktree resume` the command would be taken for a name.
fn parse_copy_name(s: &str) -> Result<String, String> {
    if !s.is_empty() && !is_name(s) {
        return Err(text::BAD_WORKTREE_NAME.to_owned());
    }
    let program = Cli::command();
    if s == "help" || program.get_subcommands().any(|c| c.get_name() == s) {
        return Err(text::WORKTREE_NAME_IS_COMMAND.to_owned());
    }
    Ok(s.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn leading_information_flags_end_argument_processing() {
        use clap::error::ErrorKind;

        for command in Cli::definition().get_subcommands() {
            let args = ["naparnik", "--help", command.get_name()];
            assert_eq!(Cli::read(args).unwrap_err().kind(), ErrorKind::DisplayHelp);
        }
        let args = ["naparnik", "--version", "--json"];
        assert_eq!(
            Cli::read(args).unwrap_err().kind(),
            ErrorKind::DisplayVersion
        );
    }

    #[test]
    fn worktree_has_an_optional_name_in_every_command_with_a_session() {
        for (args, wanted) in [
            (&["naparnik"][..], None),
            (&["naparnik", "--worktree"], Some("")),
            (
                &["naparnik", "--worktree", "fix", "--continue"],
                Some("fix"),
            ),
            (
                &["naparnik", "--worktree=fix", "resume", "id1"],
                Some("fix"),
            ),
            (&["naparnik", "resume", "--worktree", "fix"], Some("fix")),
            (&["naparnik", "exec", "--worktree", "fix", "q"], Some("fix")),
            (&["naparnik", "exec", "q", "--worktree"], Some("")),
        ] {
            let mut cli = Cli::try_parse_from(args).unwrap();
            cli.check().unwrap();
            let session = cli.session_args_mut().unwrap();
            assert_eq!(session.worktree.as_deref(), wanted, "{args:?}");
        }
        for args in [
            &["naparnik", "--worktree", "../fix"][..],
            &["naparnik", "exec", "--worktree", "fix it"],
        ] {
            let error = Cli::try_parse_from(args).unwrap_err().to_string();
            assert!(error.contains(text::BAD_WORKTREE_NAME), "{error}");
        }
    }

    /// The options of a session act the same before the subcommand and after it.
    #[test]
    fn session_options_before_the_command_are_those_after_it() {
        let mut cli = Cli::try_parse_from([
            "naparnik",
            "--mode",
            "full-auto",
            "--trust-project",
            "--yolo",
            "--cwd",
            "sub",
            "--max-rounds",
            "3",
            "--add-dir",
            "a",
            "exec",
            "--add-dir",
            "b",
            "q",
        ])
        .unwrap();
        cli.check().unwrap();
        assert_eq!(cli.add_dirs(), ["a", "b"].map(PathBuf::from));
        let Some(Command::Exec(ExecArgs { session, .. })) = cli.command else {
            panic!("not exec");
        };
        assert_eq!(session.mode, Some(PermissionMode::FullAuto));
        assert!(session.trust_project && session.yolo);
        assert_eq!(session.cwd, Some(PathBuf::from("sub")));
        assert_eq!(session.max_rounds, Some(3));

        let args = ["naparnik", "--mode", "plan", "resume", "id1", "--mode=plan"];
        let mut cli = Cli::try_parse_from(args).unwrap();
        cli.check().unwrap();
        let Some(Command::Resume { session, .. }) = cli.command else {
            panic!("not resume");
        };
        assert_eq!(session.mode, Some(PermissionMode::Plan));
    }

    /// Two values of one option, and a command without a session, are refused by name; `--yolo`
    /// meets `--mode` across the command.
    #[test]
    fn session_options_that_do_not_agree_are_refused() {
        let refused = |args: &[&str]| {
            let mut cli = Cli::try_parse_from(args).unwrap();
            let error = cli.check().expect_err(&args.join(" "));
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
            error.to_string()
        };
        for (args, option) in [
            (
                &["--mode", "plan", "exec", "--mode", "full-auto", "q"][..],
                "--mode",
            ),
            (
                &["--mode", "full-auto", "resume", "--mode", "ask"],
                "--mode",
            ),
            (&["--cwd", "a", "exec", "--cwd", "b", "q"], "--cwd"),
            (
                &["--max-rounds", "1", "resume", "--max-rounds", "2"],
                "--max-rounds",
            ),
            (&["--worktree=a", "exec", "--worktree=b", "q"], "--worktree"),
        ] {
            let error = refused(&[&["naparnik"][..], args].concat());
            assert!(error.contains(&format!("{option} задан")), "{error}");
        }
        for (args, option) in [
            (&["--mode", "plan", "sessions"][..], "--mode"),
            (&["--cwd", "x", "project-info"], "--cwd"),
            (&["--trust-project", "doctor"], "--trust-project"),
            (&["--yolo", "acp"], "--yolo"),
            (&["--max-rounds", "1", "login"], "--max-rounds"),
            (&["--add-dir", "a", "mcp", "list"], "--add-dir"),
        ] {
            let error = refused(&[&["naparnik"][..], args].concat());
            assert!(
                error.contains(&format!("{option} действует только")),
                "{error}"
            );
        }
        for args in [
            &["naparnik", "--yolo", "exec", "--mode", "ask", "q"][..],
            &["naparnik", "--mode", "plan", "resume", "--yolo"],
        ] {
            let error = refused(args);
            assert!(error.contains(text::YOLO_MODE_CONFLICT), "{error}");
        }
    }

    #[test]
    fn worktree_takes_no_command_for_a_name_and_needs_a_session() {
        for args in [
            &["naparnik", "--worktree", "resume"][..],
            &["naparnik", "--worktree", "exec"],
            &["naparnik", "exec", "q", "--worktree=project-info"],
            &["naparnik", "--worktree", "help"],
        ] {
            let error = Cli::try_parse_from(args).unwrap_err().to_string();
            assert!(error.contains(text::WORKTREE_NAME_IS_COMMAND), "{error}");
        }
        for args in [
            &["naparnik", "--worktree=fix", "sessions"][..],
            &["naparnik", "--worktree=fix", "acp"],
            &["naparnik", "--worktree", "fix", "doctor", "--offline"],
        ] {
            let mut cli = Cli::try_parse_from(args).unwrap();
            let error = cli.check().unwrap_err().to_string();
            let wanted = options::text::without_session("--worktree");
            assert!(error.contains(&wanted), "{error}");
        }
        let mut cli = Cli::try_parse_from(["naparnik", "--worktree=fix", "resume"]).unwrap();
        assert!(cli.check().is_ok());
    }

    #[test]
    fn arguments_are_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn base_url_is_global() {
        let cli =
            Cli::try_parse_from(["naparnik", "exec", "--keep", "q", "--base-url", "http://x"])
                .unwrap();
        assert_eq!(cli.base_url.as_deref(), Some("http://x"));
        assert!(matches!(cli.command, Some(Command::Exec(ref e)) if e.keep && e.prompt == "q"));
    }

    #[test]
    fn output_schema_is_an_option_of_exec_only() {
        let mut cli = Cli::try_parse_from([
            "naparnik",
            "exec",
            "--output-schema",
            "s.json",
            "--resume",
            "id1",
            "--skill",
            "a",
            "q",
        ])
        .unwrap();
        assert!(cli.check().is_ok());
        assert!(matches!(cli.command, Some(Command::Exec(ref e))
            if e.output_schema == Some(PathBuf::from("s.json"))));
        for args in [
            &["naparnik", "--output-schema", "s.json"][..],
            &["naparnik", "--output-schema", "s.json", "exec", "q"],
        ] {
            let mut cli = Cli::try_parse_from(args).unwrap();
            let error = cli.check().unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
            assert!(
                error.to_string().contains(text::OUTPUT_SCHEMA_ONLY_EXEC),
                "{error}"
            );
        }
    }

    #[test]
    fn exec_session_options() {
        let cli = Cli::try_parse_from([
            "naparnik",
            "exec",
            "--mode",
            "full-auto",
            "--json",
            "--cwd",
            "sub",
            "--max-rounds",
            "3",
            "--trust-project",
            "q",
        ])
        .unwrap();
        let Some(Command::Exec(ExecArgs { json, session, .. })) = cli.command else {
            panic!("not exec");
        };
        assert!(json);
        assert_eq!(session.mode, Some(PermissionMode::FullAuto));
        assert_eq!(session.cwd, Some(PathBuf::from("sub")));
        assert_eq!(session.max_rounds, Some(3));
        assert!(session.trust_project);
        assert!(Cli::try_parse_from(["naparnik", "exec", "--mode", "yolo", "q"]).is_err());
        assert!(Cli::try_parse_from(["naparnik", "exec", "--max-rounds", "0", "q"]).is_err());
    }

    #[test]
    fn exec_session_flags() {
        let exec = |args: &[&str]| {
            let mut all = vec!["naparnik", "exec"];
            all.extend_from_slice(args);
            match Cli::try_parse_from(all).map(|c| c.command) {
                Ok(Some(Command::Exec(e))) => Ok(e),
                Ok(other) => panic!("{other:?}"),
                Err(e) => Err(e),
            }
        };
        let e = exec(&["q"]).unwrap();
        assert!(!e.deletes_conversation() && e.resume.is_none() && !e.ignore_budget);
        assert!(exec(&["--ignore-budget", "q"]).unwrap().ignore_budget);
        assert!(exec(&["--no-session", "q"]).unwrap().deletes_conversation());
        assert!(exec(&["--ephemeral", "q"]).unwrap().deletes_conversation());
        assert!(!exec(&["--keep", "q"]).unwrap().deletes_conversation());
        let e = exec(&["--resume", "id1", "--ephemeral", "q"]).unwrap();
        assert_eq!(e.resume.as_deref(), Some("id1"));
        assert!(exec(&["--resume", "id1", "--no-session", "q"]).is_err());
        assert!(exec(&["--no-session", "--ephemeral", "q"]).is_err());
        assert!(exec(&["--keep", "--ephemeral", "q"]).is_err());
    }

    #[test]
    fn sessions_resume_and_continue() {
        let cli = Cli::try_parse_from(["naparnik", "sessions"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Sessions {
                json: false,
                archived: false,
                action: None
            })
        ));
        let cli = Cli::try_parse_from(["naparnik", "sessions", "--json"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Sessions { json: true, .. })
        ));
        let cli = Cli::try_parse_from(["naparnik", "sessions", "--archived"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Sessions { archived: true, .. })
        ));
        let cli = Cli::try_parse_from(["naparnik", "sessions", "delete", "2026", "--yes"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Sessions {
                action: Some(SessionsCommand::Delete { ref id, yes: true }),
                ..
            }) if id == "2026"
        ));
        assert!(Cli::try_parse_from(["naparnik", "sessions", "--json", "delete", "x"]).is_err());
        assert!(Cli::try_parse_from(["naparnik", "sessions", "archive"]).is_err());
        let cli = Cli::try_parse_from(["naparnik", "resume", "id1", "--mode", "plan"]).unwrap();
        let Some(Command::Resume {
            session_id,
            session,
        }) = cli.command
        else {
            panic!("not resume");
        };
        assert_eq!(session_id.as_deref(), Some("id1"));
        assert_eq!(session.mode, Some(PermissionMode::Plan));
        let cli = Cli::try_parse_from(["naparnik", "resume"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Resume {
                session_id: None,
                ..
            })
        ));
        let cli = Cli::try_parse_from(["naparnik", "--continue", "--no-tui"]).unwrap();
        assert!(cli.continue_session && cli.command.is_none());
    }

    #[test]
    fn continue_starts_a_dialogue_without_a_subcommand() {
        for args in [
            &["naparnik", "--continue", "exec", "q"][..],
            &["naparnik", "--continue", "resume", "id1"],
            &["naparnik", "--continue", "budget"],
        ] {
            let mut cli = Cli::read(args).unwrap();
            let error = cli.check().unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
            let shown = error.to_string();
            assert!(shown.contains("naparnik --continue"), "{shown}");
            assert!(shown.contains("exec --resume ИД"), "{shown}");
            assert!(shown.contains("naparnik sessions"), "{shown}");
        }
        for args in [
            &["naparnik", "--continue"][..],
            &["naparnik", "--worktree", "fix", "--continue"],
        ] {
            let mut cli = Cli::read(args).unwrap();
            cli.check().unwrap();
            assert!(cli.continue_session && cli.command.is_none());
        }
    }

    #[test]
    fn yolo_goes_with_full_auto_only() {
        for args in [
            &["naparnik", "--yolo"][..],
            &[
                "naparnik",
                "--dangerously-skip-all-confirmations",
                "--no-tui",
            ],
            &["naparnik", "--continue", "--yolo", "--mode", "full-auto"],
            &["naparnik", "exec", "--yolo", "q"],
            &["naparnik", "exec", "--mode", "full-auto", "--yolo", "q"],
            &["naparnik", "resume", "id1", "--yolo"],
        ] {
            let mut cli = Cli::try_parse_from(args).unwrap();
            assert!(cli.check().is_ok(), "{args:?}");
        }
        let cli = Cli::try_parse_from(["naparnik", "exec", "--yolo", "q"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Exec(ref e)) if e.session.yolo));
        let cli = Cli::try_parse_from(["naparnik", "--yolo"]).unwrap();
        assert!(cli.session.yolo);
        for args in [
            &["naparnik", "--yolo", "--mode", "ask"][..],
            &["naparnik", "exec", "--yolo", "--mode", "plan", "q"],
            &["naparnik", "resume", "--mode", "auto-edit", "--yolo"],
        ] {
            let mut cli = Cli::try_parse_from(args).unwrap();
            let err = cli.check().unwrap_err();
            assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
            assert!(err.to_string().contains(text::YOLO_MODE_CONFLICT), "{err}");
        }
        assert!(
            !Cli::try_parse_from(["naparnik", "exec", "q"])
                .unwrap()
                .session
                .yolo
        );
    }

    #[test]
    fn add_dir_is_repeatable_and_belongs_to_the_session() {
        for args in [
            &["naparnik", "--add-dir", "a", "--add-dir", "b"][..],
            &["naparnik", "exec", "--add-dir", "a", "--add-dir", "b", "q"],
            &["naparnik", "resume", "--add-dir=a", "id1", "--add-dir=b"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(cli.add_dirs(), ["a", "b"].map(PathBuf::from), "{args:?}");
        }
        let cli = Cli::try_parse_from(["naparnik", "sessions"]).unwrap();
        assert!(cli.add_dirs().is_empty());
    }

    #[test]
    fn mcp_list() {
        let cli = Cli::try_parse_from(["naparnik", "mcp", "list"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Mcp(McpCommand::List))));
        assert!(Cli::try_parse_from(["naparnik", "mcp"]).is_err());
        assert!(Cli::try_parse_from(["naparnik", "mcp", "login"]).is_err());
        let login = ["naparnik", "mcp", "login", "demo", "--no-browser"];
        let cli = Cli::try_parse_from(login).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Mcp(McpCommand::Login { server, no_browser: true })) if server == "demo"
        ));
    }

    #[test]
    fn sandbox_clean_takes_a_directory_or_nothing() {
        for (args, wanted) in [
            (&["naparnik", "sandbox", "clean"][..], None),
            (&["naparnik", "sandbox", "clean", "x"], Some("x")),
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            let Some(Command::Sandbox(SandboxCommand::Clean { path })) = cli.command else {
                panic!("not sandbox clean");
            };
            assert_eq!(path, wanted.map(PathBuf::from));
        }
        assert!(Cli::try_parse_from(["naparnik", "sandbox"]).is_err());
    }

    #[test]
    fn no_subcommand_is_the_dialogue() {
        let cli = Cli::try_parse_from(["naparnik", "--no-tui", "--mode", "plan"]).unwrap();
        assert!(cli.command.is_none());
        assert!(cli.no_tui);
        assert_eq!(cli.session.mode, Some(PermissionMode::Plan));
    }
}
