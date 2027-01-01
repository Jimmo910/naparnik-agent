//! `run_command`: runs a shell command in its own process tree.
//!
//! While it runs, the output goes to the front end as `ToolOutputDelta` events (see [`live`]);
//! the result for the model does not depend on them.
//!
//! Result for the model: the first line is `exit code: N` (or why there is none), then the merged
//! stdout and stderr, capped at `ToolLimits::max_output_chars` (head and tail kept).
//!
//! Statuses: a finished command is `Ok` whatever its exit code - the code is in the text and the
//! model decides what a non-zero code means (`grep` with no matches exits with 1); the timeout is
//! `Timeout`; an interrupt is `Error` ("прервана"); bad arguments, a missing working directory
//! and spawn failures are `Error`.
//!
//! Sandbox: the command runs under the session's sandbox ([`ToolContext::sandbox`], see
//! [`sandboxed`]). With `unsandboxed: true` and a `reason` the call is an escalation
//! ([`Tool::escalation`]): the engine always asks the user, and only then
//! ([`ToolContext::unsandboxed`]) the command runs without the sandbox. A sandboxed command that
//! fails with a denial-looking output gets one hint line for the model.
//!
//! Background: [`RunCommand`] waits for the end of the command and refuses `background: true`. The
//! `run_command` of an interactive session is [`SessionCommand`], which can also leave the command
//! running ([`naparnik_core::background`]); how both run it is in `execute`. There an output over
//! the limit stays readable in parts (`kept`). `exec` and the agents have it without the background
//! ([`SessionCommand::foreground_only`]).

mod activity;
mod background;
pub(crate) mod check;
mod clixml;
mod execute;
mod git_env;
mod go_env;
pub(crate) mod hook;
mod kept;
#[cfg(target_os = "linux")]
pub mod landlock;
mod live;
pub(crate) mod model_text;
mod output;
#[cfg(any(windows, test))]
mod powershell;
mod probe;
mod process;
mod program_git;
mod sandboxed;
#[cfg(windows)]
mod windows;
#[cfg(any(windows, test))]
mod windows_line;

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use naparnik_core::protocol::Risk;
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use process::{Ending, Finished};

pub use activity::Activity;
pub use background::{CommandOutput, CommandStop, SessionCommand};
/// The first line of the result of a command that exited with `code` (`exit code: 0`).
pub use model_text::exit_code_line;
pub use probe::{SystemProbeRunner, command_sandbox, platform_backend};
pub use program_git::git_output;
pub use sandboxed::hidden_variables;
#[cfg(windows)]
pub use windows::{Cleaned, WindowsBackend, child_main, clean};

/// The `run_command` tool.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunCommand;

impl RunCommand {
    pub const NAME: &str = "run_command";

    /// Commands that need a separate attachment confirmation for each invocation.
    pub fn needs_attachment_approval(command: &str) -> bool {
        let lower = command.to_ascii_lowercase();
        let marker = naparnik_core::tool::CHILD_COMMAND_VAR.to_ascii_lowercase();
        lower.contains(&marker)
            || lower.contains("attachment-consent")
            || naparnik_core::danger::naparnik_launch(command)
    }
}

/// Validated arguments.
#[derive(Debug)]
struct Args {
    command: String,
    timeout: Duration,
    cwd: PathBuf,
    /// Asked to run without the sandbox (with a reason).
    unsandboxed: bool,
    background: bool,
}

/// `unsandboxed` and `reason`: `Ok(Some(reason))` for an escalation, `Ok(None)` for an ordinary
/// call.
fn parse_escalation(args: &Value) -> Result<Option<String>, &'static str> {
    let unsandboxed = match args.get("unsandboxed") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or(model_text::BAD_UNSANDBOXED)?,
    };
    if !unsandboxed {
        return Ok(None);
    }
    args.get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| Some(r.to_owned()))
        .ok_or(model_text::NO_REASON)
}

fn parse_args(args: &Value, ctx: &ToolContext) -> Result<Args, String> {
    let command = args
        .get("command")
        .and_then(Value::as_str)
        .filter(|c| !c.trim().is_empty())
        .ok_or(model_text::NO_COMMAND)?
        .to_owned();
    let timeout = match args.get("timeout_sec") {
        None | Some(Value::Null) => ctx.limits.command_timeout,
        Some(v) => {
            let secs = v
                .as_f64()
                .filter(|s| s.is_finite() && *s > 0.0)
                .ok_or(model_text::BAD_TIMEOUT)?;
            let max = ctx.limits.max_command_timeout;
            if secs >= max.as_secs_f64() {
                max
            } else {
                Duration::from_secs_f64(secs)
            }
        }
    };
    let cwd = match args.get("cwd") {
        None | Some(Value::Null) => ctx.cwd.clone(),
        Some(Value::String(dir)) if dir.is_empty() => ctx.cwd.clone(),
        Some(Value::String(dir)) => ctx.resolve(Path::new(dir)),
        Some(_) => return Err(model_text::BAD_CWD_ARG.to_owned()),
    };
    if !cwd.is_dir() {
        return Err(format!("{}: {}", model_text::CWD_MISSING, cwd.display()));
    }
    let unsandboxed = parse_escalation(args)?.is_some();
    Ok(Args {
        command,
        timeout,
        cwd,
        unsandboxed,
        background: wants_background(args)?,
    })
}

fn wants_background(args: &Value) -> Result<bool, &'static str> {
    match args.get("background") {
        None | Some(Value::Null) => Ok(false),
        Some(v) => v.as_bool().ok_or(model_text::BAD_BACKGROUND),
    }
}

#[async_trait]
impl Tool for RunCommand {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: Self::NAME.into(),
            description: model_text::RUN_DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout_sec": {"type": "integer", "minimum": 1, "description": model_text::PARAM_TIMEOUT},
                    "cwd": {"type": "string"},
                    "unsandboxed": {"type": "boolean", "description": model_text::PARAM_UNSANDBOXED},
                    "reason": {"type": "string", "description": model_text::PARAM_REASON},
                },
                "required": ["command"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::Execute
    }

    /// The `cwd` argument, as a read: the policy then asks for a working directory outside the
    /// project in every mode (plan mode denies commands anyway) and denies a secret path. A read,
    /// not a write: a command in `.git/` is judged like any other command.
    fn paths(&self, args: &Value, _ctx: &ToolContext) -> Vec<PathAccess> {
        match args.get("cwd").and_then(Value::as_str) {
            Some(dir) if !dir.is_empty() => vec![PathAccess::Read(PathBuf::from(dir))],
            _ => Vec::new(),
        }
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        args.get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }

    fn must_ask(&self, args: &Value, _ctx: &ToolContext) -> Option<String> {
        Self::needs_attachment_approval(args.get("command")?.as_str()?)
            .then(|| crate::text::ATTACHMENT_COMMAND.to_owned())
    }

    /// `unsandboxed: true` with a non-empty `reason`. Without a reason it is not an escalation:
    /// the call fails in [`RunCommand::run`] before anything starts.
    fn escalation(&self, args: &Value) -> Option<String> {
        parse_escalation(args).ok().flatten()
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        execute::execute(&args, ctx, None, None).await
    }
}

/// `output` with the sandbox's notice after the command appended ([`Launch::finish`]).
fn with_notice(mut output: ToolOutput, notice: Option<String>) -> ToolOutput {
    if let Some(notice) = notice {
        if !output.text.is_empty() && !output.text.ends_with('\n') {
            output.text.push('\n');
        }
        output.text.push_str(&notice);
    }
    output
}

/// The output as text; on Windows PowerShell's serialized error stream (CLIXML) as plain text.
fn decode_output(bytes: &[u8]) -> String {
    let text = output::decode(bytes);
    if cfg!(windows) {
        clixml::to_text(&text)
    } else {
        text
    }
}

/// The result with `body`, the output of the command as the model gets it.
fn to_output(finished: &Finished, timeout: Duration, body: &str) -> ToolOutput {
    let with_head = |head: &str| {
        if body.is_empty() {
            head.to_owned()
        } else {
            format!("{head}\n{body}")
        }
    };
    match &finished.ending {
        Ending::Exited(status) if finished.children_running => ToolOutput::ok(with_head(&format!(
            "{}\n{}",
            status_line(*status),
            model_text::CHILDREN_RUNNING
        ))),
        Ending::Exited(status) => ToolOutput::ok(with_head(&status_line(*status))),
        Ending::TimedOut => ToolOutput::timeout(with_head(&model_text::timed_out_line(
            timeout.as_secs().max(1),
        ))),
        Ending::Cancelled => ToolOutput::error(with_head(model_text::CANCELLED_LINE)),
    }
}

/// The sandbox hint line when the command (or a check after an edit) failed and its output `text`
/// looks like a sandbox denial ([`naparnik_core::sandbox::CommandSandbox::denial_hint`]); the user
/// is told about a known limitation of the sandbox. One more line when git found no repository in
/// `cwd`, the command's directory, though one lies above
/// ([`naparnik_core::sandbox::CommandSandbox::git_above_hint`]), and one, for both, when the output
/// names a path the sandbox does not show
/// ([`naparnik_core::sandbox::CommandSandbox::hidden_path`]).
fn denial_hint(text: &str, finished: &Finished, cwd: &Path, ctx: &ToolContext) -> Option<String> {
    let failed = matches!(&finished.ending, Ending::Exited(status) if !status.success());
    if failed && let Some(message) = ctx.sandbox.limitation(text) {
        ctx.emit(naparnik_core::protocol::Event::Warning {
            message: message.to_owned(),
        });
    }
    if !failed {
        return None;
    }
    let hint = ctx.sandbox.denial_hint(text, ctx.unsandboxed_asks);
    let git_above = ctx.sandbox.git_above_hint(text, cwd, ctx.unsandboxed_asks);
    let hidden = ctx.sandbox.hidden_path(text).map(|hidden| {
        ctx.emit(naparnik_core::protocol::Event::Notice {
            message: hidden.screen,
        });
        hidden.model
    });
    let lines: Vec<String> = hint.into_iter().chain(git_above).chain(hidden).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn status_line(status: std::process::ExitStatus) -> String {
    if let Some(code) = status.code() {
        return model_text::exit_code_line(code);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return model_text::exit_signal_line(signal);
        }
    }
    model_text::EXIT_UNKNOWN.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> ToolContext {
        ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
    }

    #[test]
    fn spec_risk_and_summary() {
        let tool = RunCommand;
        let spec = tool.spec();
        assert_eq!(spec.name, "run_command");
        assert_eq!(spec.parameters["required"], json!(["command"]));
        let args = json!({"command": "cargo test -p x"});
        assert_eq!(tool.risk(&args, &ctx()), Risk::Execute);
        assert_eq!(tool.summary(&args, &ctx()), "cargo test -p x");
        assert!(tool.paths(&args, &ctx()).is_empty());
    }

    #[test]
    fn attachment_commands_need_a_one_time_decision() {
        check_approvals(&[
            (
                "cp target/release/naparnik ~/.local/bin/naparnik && ~/.local/bin/naparnik --version",
                false,
            ),
            ("cp naparnik np && ./np --help", false),
            ("cp naparnik np && ./np acp", true),
            ("tmux kill-session -t naparnik", false),
            ("tmux split-window -h -t naparnik", false),
            ("screen -S naparnik -p 0 -X stuff 'ls'", false),
            ("tmux new -s x 'naparnik acp'", true),
            ("naparnik doctor --help", false),
            ("Measure-Command { naparnik exec q; echo done }", true),
            (
                "echo naparnik > names.txt; python3 count.py names.txt",
                false,
            ),
            ("timeout 60 cargo build --bin=naparnik", false),
            ("naparnik --version 2>&1", false),
            ("naparnik --help | head", false),
            ("Measure-Command { naparnik exec q }", true),
            ("$(which naparnik) exec q", true),
        ]);
    }

    fn check_approvals(cases: &[(&str, bool)]) {
        let session = SessionCommand::new(Default::default());
        let foreground = SessionCommand::foreground_only(Default::default());
        let tools: [&dyn Tool; 3] = [&RunCommand, &session, &foreground];
        for &(command, asks) in cases {
            let args = json!({"command": command});
            for tool in tools {
                assert_eq!(tool.must_ask(&args, &ctx()).is_some(), asks, "{command}");
            }
        }
    }

    #[test]
    fn approvals_for_session_names_queries_and_script_commands() {
        check_approvals(&[
            ("screen -d naparnik", true),
            ("screen -d -m naparnik acp", true),
            ("naparnik --help exec", true),
            ("naparnik --version --json", true),
            ("$name = 'naparnik'; $b = $name; & $B acp", true),
            (
                "$name = 'naparnik'; Where-Object { $name -eq $_.Name }",
                true,
            ),
            ("naparnik exec --help 2>&1 | head", true),
            ("naparnik 2>&1 --help", false),
            (r#"naparnik 2>&1"exec"'--' --help"#, cfg!(windows)),
            (r#"cmd /c naparnik 2>&1"exec"'--' --help"#, cfg!(windows)),
            ("naparnik > log{exec}'--' --help", cfg!(windows)),
            (r"dir C:\; naparnik acp", cfg!(windows)),
            (r"cd src\; cargo run --bin naparnik", cfg!(windows)),
            (r"cd src\; cargo build --bin naparnik", false),
            (r#"cd "src\"; start naparnik acp; cd "..\""#, cfg!(windows)),
            (r#"echo "$(cd src\; start naparnik acp)""#, cfg!(windows)),
            (r#"git commit -m "say \"naparnik\"""#, false),
            (
                "$App = 'naparnik.cmd'; if (Test-Path x) { & $app acp }",
                cfg!(windows),
            ),
            (
                "Set-Alias Tool naparnik.cmd; if (Test-Path x) { tool acp }",
                cfg!(windows),
            ),
            (r#"iex 2>&1"naparnik acp""#, cfg!(windows)),
            ("$App = 'naparnik'; & $app acp", cfg!(windows)),
            ("Set-Alias Tool naparnik; tool acp", cfg!(windows)),
            ("script - naparnik acp", true),
            ("script -qT time log -c 'naparnik acp'", true),
            ("script -o100 -- strace naparnik acp", true),
            ("script -o 100 log -c 'naparnik exec q'", true),
            ("script -t 0 log naparnik exec q", true),
            ("script -t 0 log grep -c naparnik file", false),
        ]);
    }

    #[test]
    fn approvals_for_program_names_and_shell_parameters() {
        check_approvals(&[
            ("env -i N=naparnik sh -c '$N acp'", true),
            ("set naparnik acp; \"$@\"", true),
            ("$r =naparnik exec q", true),
            ("$p =Start-Process naparnik -PassThru", true),
            ("$r =echo naparnik", false),
            ("runuser -u demo -- naparnik acp", true),
            ("runuser --user=demo naparnik", true),
            ("runuser --user=naparnik -- echo ok", false),
            ("strace -f -o log naparnik acp", true),
            ("strace -f -o naparnik ls", false),
            ("cargo run -pnaparnik-cli -- exec q", true),
        ]);
    }

    #[test]
    fn approvals_for_commands_scripts_and_settings() {
        check_approvals(&[
            ("echo NAPARNIK_CHILD_COMMAND", true),
            ("echo naparnik_child_command", true),
            ("cat settings/attachment-consent.toml", true),
            ("naparnik.exe exec --ATTACH page.pdf", true),
            ("NAPARNIK attachments consent", true),
            ("naparnik", true),
            ("env -i LANG=C naparnik --no-tui < lines.txt", true),
            ("env -i naparnik acp < messages.json", true),
            (r#"& "C:\Program Files\Naparnik\NAPARNIK.EXE" acp"#, true),
            ("./bin/naparnik --help && ./bin/naparnik acp", true),
            ("echo $(naparnik exec question)", true),
            ("sh -c 'naparnik --no-tui'", true),
            ("env -i command ./bin/naparnik acp", true),
            ("env -S 'naparnik acp'", true),
            (r#"env -S"naparnik acp""#, true),
            ("env --split-string='naparnik acp'", true),
            ("setsid -f pkexec --user demo naparnik acp", true),
            ("N=naparnik; $N acp", true),
            ("CMD='naparnik exec q'; sh -c \"$CMD\"", true),
            ("tool=./bin/naparnik; \"${tool}\" exec q", true),
            ("alias agent=naparnik; agent exec q", true),
            ("cargo run -p naparnik-cli -- exec q", true),
            ("schtasks /Create /TN check /TR 'naparnik exec q'", true),
            ("$r = naparnik exec q", true),
            ("$r=naparnik exec q", true),
            ("$app = 'naparnik'; & $app acp", true),
            ("iex 'naparnik exec q'", true),
            ("Invoke-Expression -Command 'naparnik acp'", true),
            ("Start-Job { naparnik acp }", true),
            ("tmux new-session -d 'naparnik exec q'", true),
            (
                "python -c 'import os; os.system(\"naparnik exec q\")'",
                true,
            ),
            ("node -e 'child.execSync(\"naparnik acp\")'", true),
            ("sh <<'RUN'\nnaparnik acp\nRUN", true),
            ("cat <<END\n$(naparnik acp)\nEND", true),
            ("cat <<EOF\nnotes\nEOF\nnaparnik exec q", true),
            ("pwsh -Command 'naparnik acp'", true),
            ("find . -exec naparnik exec q +", true),
            (
                "find . -exec cp naparnik bin \\; -exec naparnik acp +",
                true,
            ),
            ("find . -name naparnik", false),
            (
                "cat > notes.md <<EOF\nrun naparnik exec q\nEOF",
                cfg!(windows),
            ),
            ("cat <<-'END'\n\t$(naparnik exec q)\n\tEND", cfg!(windows)),
            ("cd ~/naparnik && python - <<EOF\nprint(1)\nEOF", true),
            ("sudo cp target/release/naparnik /usr/local/bin", false),
            ("time ls naparnik", false),
            ("Start-Process -FilePath echo -ArgumentList naparnik", false),
            ("wsl -d distro -- ls naparnik", false),
            ("sh <<'RUN'\necho naparnik\nRUN", true),
            ("cat <<EOF\n$(date) naparnik exec q\nEOF", true),
            ("cat <<END\n${ naparnik exec q; }\nEND", true),
            ("python -c 'print(\"naparnik\")'", cfg!(windows)),
            ("cargo run --bin naparnik -- -h", false),
            ("timeout 3 env -i echo naparnik", cfg!(windows)),
            ("find . -exec echo naparnik +", false),
            ("xargs -n 1 echo naparnik", false),
            ("N=naparnik; echo $N", false),
            ("echo naparnik | wc", false),
            ("cd ~/naparnik && cargo build", false),
            ("grep -rn naparnik .", false),
            ("ls -la ~/naparnik", false),
            ("naparnik -h", false),
            ("naparnik -V", false),
            ("naparnik exec --help", false),
            ("naparnik --help > help.txt", false),
            ("naparnik exec --help > help.txt", true),
            ("naparnik exec 2>&1-- --help", true),
            ("naparnik exec > 'log'-- --help", true),
            ("naparnik -h | HEAD", true),
            ("naparnik -h | Select-Object -First 1", false),
            ("env naparnik exec -h", true),
            ("naparnik exec \r--help", true),
            ("cd PATH && naparnik exec --help", false),
            ("naparnik exec --help | busybox sh", true),
            ("script log -q -c 'naparnik exec q'", true),
            ("naparnik exec -- --help", true),
            ("env -i LANG=C echo naparnik --attach", false),
            ("env naparnik doctor", false),
            ("command -v naparnik", false),
            ("git diff crates/naparnik-tui/src/app/attachments.rs", false),
            ("cargo test -p naparnik-cli attachments", false),
            ("echo naparnik --attach", false),
            ("git show naparnik", false),
            ("naparnik --help", false),
            ("naparnik --version", false),
            ("./bin/naparnik.exe doctor", false),
            ("git show attachments", false),
        ]);
    }

    #[test]
    fn the_question_covers_a_name_in_a_longer_command() {
        let args = json!({"command": "cd ~/naparnik && naparnik acp"});
        let message = RunCommand.must_ask(&args, &ctx()).unwrap();
        assert!(message.contains("может запустить"));
        assert!(message.contains("настройки вложений"));
    }

    #[test]
    fn cwd_is_reported_as_a_read() {
        let tool = RunCommand;
        let c = ctx();
        assert_eq!(
            tool.paths(&json!({"command": "ls", "cwd": "../x"}), &c),
            [PathAccess::Read(PathBuf::from("../x"))]
        );
        for args in [
            json!({"command": "ls"}),
            json!({"command": "ls", "cwd": ""}),
            json!({"command": "ls", "cwd": null}),
        ] {
            assert!(tool.paths(&args, &c).is_empty(), "{args}");
        }
    }

    /// The mode table promises Ask for a working directory outside the project in every mode
    /// (plan mode denies commands altogether).
    #[test]
    fn cwd_outside_the_project_asks_in_every_mode() {
        use naparnik_core::config::{PermissionMode, PermissionRules};
        use naparnik_core::permissions::{PermissionPolicy, PolicyDecision};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(tmp.path().join("outside")).unwrap();
        let c = ToolContext::new(root.clone(), root.clone());
        let tool = RunCommand;
        let decide = |mode, cwd: &str| {
            let args = json!({"command": "ls", "cwd": cwd});
            let policy =
                PermissionPolicy::new(mode, &PermissionRules::default(), &root, Vec::new())
                    .unwrap();
            policy.decide(
                "run_command",
                tool.risk(&args, &c),
                &tool.summary(&args, &c),
                &tool.paths(&args, &c),
                &c.cwd,
            )
        };
        let outside = tmp.path().join("outside");
        for cwd in ["../outside", outside.to_str().unwrap()] {
            for mode in [
                PermissionMode::Ask,
                PermissionMode::AutoEdit,
                PermissionMode::FullAuto,
            ] {
                let decision = decide(mode, cwd);
                assert!(
                    matches!(&decision, PolicyDecision::Ask { reason: Some(_), reads_outside } if reads_outside.is_empty()),
                    "{mode:?} {cwd}: {decision:?}"
                );
            }
            assert!(matches!(
                decide(PermissionMode::Plan, cwd),
                PolicyDecision::Deny { .. }
            ));
        }
        // Inside the project the mode table applies as before.
        assert_eq!(
            decide(PermissionMode::FullAuto, "sub"),
            PolicyDecision::Allow
        );
        assert!(matches!(
            decide(PermissionMode::Ask, "sub"),
            PolicyDecision::Ask { reason: None, .. }
        ));
    }

    #[test]
    fn timeout_defaults_and_clamps() {
        let c = ctx();
        let parsed = parse_args(&json!({"command": "x"}), &c).unwrap();
        assert_eq!(parsed.timeout, Duration::from_secs(120));
        let parsed = parse_args(&json!({"command": "x", "timeout_sec": 5}), &c).unwrap();
        assert_eq!(parsed.timeout, Duration::from_secs(5));
        let parsed = parse_args(&json!({"command": "x", "timeout_sec": 100_000}), &c).unwrap();
        assert_eq!(parsed.timeout, Duration::from_secs(600));
        for bad in [json!(0), json!(-1), json!("10")] {
            let err = parse_args(&json!({"command": "x", "timeout_sec": bad}), &c).unwrap_err();
            assert_eq!(err, model_text::BAD_TIMEOUT);
        }
    }

    /// The exact definition the model gets (escalation arguments included).
    #[test]
    fn tool_definition_is_exact() {
        assert_eq!(
            RunCommand.spec().parameters,
            json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout_sec": {"type": "integer", "minimum": 1, "description": model_text::PARAM_TIMEOUT},
                    "cwd": {"type": "string"},
                    "unsandboxed": {"type": "boolean", "description": model_text::PARAM_UNSANDBOXED},
                    "reason": {"type": "string", "description": model_text::PARAM_REASON},
                },
                "required": ["command"],
                "additionalProperties": false,
            })
        );
    }

    #[test]
    fn escalation_needs_unsandboxed_true_and_a_reason() {
        let tool = RunCommand;
        let esc = |args: Value| tool.escalation(&args);
        assert_eq!(
            esc(json!({"command": "npm ci", "unsandboxed": true, "reason": " нужна сеть "})),
            Some("нужна сеть".to_owned())
        );
        for args in [
            json!({"command": "x"}),
            json!({"command": "x", "unsandboxed": false, "reason": "r"}),
            json!({"command": "x", "unsandboxed": null}),
            json!({"command": "x", "unsandboxed": true}),
            json!({"command": "x", "unsandboxed": true, "reason": "  "}),
            json!({"command": "x", "unsandboxed": "true", "reason": "r"}),
        ] {
            assert_eq!(esc(args.clone()), None, "{args}");
        }
        let c = ctx();
        let err = |args: Value| parse_args(&args, &c).unwrap_err();
        assert_eq!(
            err(json!({"command": "x", "unsandboxed": true})),
            model_text::NO_REASON
        );
        assert_eq!(
            err(json!({"command": "x", "unsandboxed": 1, "reason": "r"})),
            model_text::BAD_UNSANDBOXED
        );
        assert!(
            parse_args(
                &json!({"command": "x", "unsandboxed": true, "reason": "r"}),
                &c
            )
            .unwrap()
            .unsandboxed
        );
    }

    #[cfg(unix)]
    mod sandbox {
        use std::sync::Arc;

        use naparnik_core::config::SandboxMode;
        use naparnik_core::sandbox::{
            Availability, CommandSandbox, ProbeRunner, SandboxBackend, SandboxError, SandboxNotice,
            SandboxPolicy,
        };
        use naparnik_core::tool::ToolOutcome;

        use super::super::sandboxed::tests::EnvBackend;
        use super::*;

        /// A context whose sandbox wraps commands into `env SANDBOXED=1 …` (available) or has no
        /// backend (unavailable).
        fn sandboxed(dir: &Path, mode: SandboxMode, available: bool) -> ToolContext {
            let mut c = ToolContext::new(dir.to_path_buf(), dir.to_path_buf());
            c.sandbox = Arc::new(CommandSandbox::new(
                mode,
                SandboxPolicy::default(),
                Arc::new(EnvBackend { available }),
                &crate::command::SystemProbeRunner,
            ));
            c
        }

        async fn run(c: &ToolContext, args: Value) -> ToolOutput {
            RunCommand.run(args, c).await
        }

        /// Wraps into `env SANDBOXED=1 …` and has a notice after every command (as bwrap's
        /// repository watch after a planted repository).
        #[derive(Debug)]
        struct NoticeBackend;

        impl SandboxBackend for NoticeBackend {
            fn name(&self) -> &'static str {
                "notice"
            }

            fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
                Availability::Available
            }

            fn wrap(
                &self,
                _policy: &SandboxPolicy,
                argv: &[String],
            ) -> Result<Vec<String>, SandboxError> {
                let mut out = vec!["env".to_owned(), "SANDBOXED=1".to_owned()];
                out.extend(argv.iter().cloned());
                Ok(out)
            }

            fn command_ended(&self, _policy: &SandboxPolicy) -> Option<SandboxNotice> {
                Some(SandboxNotice {
                    model: "MODEL NOTICE".to_owned(),
                    screen: "SCREEN NOTICE".to_owned(),
                })
            }
        }

        /// The backend's notice after a sandboxed command is appended to the result for the
        /// model and goes to the screen as a warning; an approved unsandboxed command gets none.
        #[tokio::test]
        async fn the_notice_after_a_sandboxed_command_reaches_the_model_and_the_screen() {
            let dir = tempfile::tempdir().unwrap();
            let mut c = ToolContext::new(dir.path().to_path_buf(), dir.path().to_path_buf());
            c.sandbox = Arc::new(CommandSandbox::new(
                SandboxMode::Auto,
                SandboxPolicy::default(),
                Arc::new(NoticeBackend),
                &crate::command::SystemProbeRunner,
            ));
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            c.events = Some(tx);
            let out = run(&c, json!({"command": "printenv SANDBOXED"})).await;
            assert_eq!(out.text, "exit code: 0\n1\nMODEL NOTICE");
            let mut warnings = Vec::new();
            while let Ok(event) = rx.try_recv() {
                if let naparnik_core::protocol::Event::Warning { message } = event {
                    warnings.push(message);
                }
            }
            assert_eq!(warnings, ["SCREEN NOTICE"]);
            c.unsandboxed = true;
            let out = run(
                &c,
                json!({"command": "true", "unsandboxed": true, "reason": "r"}),
            )
            .await;
            assert_eq!(out.text, "exit code: 0");
        }

        #[tokio::test]
        async fn an_active_sandbox_wraps_the_command() {
            let dir = tempfile::tempdir().unwrap();
            let c = sandboxed(dir.path(), SandboxMode::Auto, true);
            let out = run(&c, json!({"command": "printenv SANDBOXED"})).await;
            assert_eq!(out.text, "exit code: 0\n1\n");
            // The approved escalation runs it as before.
            let mut c = c;
            c.unsandboxed = true;
            let out = run(
                &c,
                json!({"command": "printenv SANDBOXED", "unsandboxed": true, "reason": "r"}),
            )
            .await;
            assert_eq!(out.text, "exit code: 1");
        }

        /// `unsandboxed: true` reaching the tool without the engine's question never runs.
        #[tokio::test]
        async fn an_unapproved_escalation_does_not_run() {
            let dir = tempfile::tempdir().unwrap();
            let c = sandboxed(dir.path(), SandboxMode::Off, false);
            let out = run(
                &c,
                json!({"command": "touch made", "unsandboxed": true, "reason": "r"}),
            )
            .await;
            assert_eq!(out.status, ToolOutcome::Error);
            assert_eq!(out.text, model_text::UNSANDBOXED_NOT_APPROVED);
            assert!(!dir.path().join("made").exists());
        }

        #[tokio::test]
        async fn required_without_a_sandbox_refuses_the_command() {
            let dir = tempfile::tempdir().unwrap();
            let c = sandboxed(dir.path(), SandboxMode::Required, false);
            let out = run(&c, json!({"command": "touch made"})).await;
            assert_eq!(out.status, ToolOutcome::Error);
            assert!(out.text.contains("\"required\""), "{}", out.text);
            assert!(!dir.path().join("made").exists());
            // `auto` runs it as before.
            let c = sandboxed(dir.path(), SandboxMode::Auto, false);
            let out = run(&c, json!({"command": "touch made"})).await;
            assert_eq!(out.text, "exit code: 0");
            assert!(dir.path().join("made").exists());
        }

        #[tokio::test]
        async fn a_denial_of_a_sandboxed_command_gets_one_hint_line() {
            let dir = tempfile::tempdir().unwrap();
            let c = sandboxed(dir.path(), SandboxMode::Auto, true);
            let hint = c
                .sandbox
                .denial_hint("Operation not permitted", true)
                .unwrap();
            let denied = "echo 'cat: .env: Operation not permitted'; exit 1";
            let out = run(&c, json!({"command": denied})).await;
            assert_eq!(
                out.text,
                format!("exit code: 1\ncat: .env: Operation not permitted\n\n{hint}")
            );
            assert_eq!(out.text.matches(&hint).count(), 1);
            assert!(hint.contains("the user decides"), "{hint}");
            // Exit code 0, or no marker: no hint.
            let out = run(&c, json!({"command": "echo 'Operation not permitted'"})).await;
            assert!(!out.text.contains(&hint));
            let out = run(&c, json!({"command": "echo failed; exit 2"})).await;
            assert!(!out.text.contains(&hint));
            // Confirmations off: the other wording, no promise of a question.
            let mut yolo = sandboxed(dir.path(), SandboxMode::Auto, true);
            yolo.unsandboxed_asks = false;
            let out = run(&yolo, json!({"command": denied})).await;
            let quiet = yolo
                .sandbox
                .denial_hint("Operation not permitted", false)
                .unwrap();
            assert!(out.text.ends_with(&quiet), "{}", out.text);
            assert!(
                !out.text.contains("the user decides whether"),
                "{}",
                out.text
            );
            assert!(out.text.contains("ask rule"), "{}", out.text);
            // Not sandboxed (unavailable): no hint.
            let c = sandboxed(dir.path(), SandboxMode::Auto, false);
            let out = run(&c, json!({"command": denied})).await;
            assert!(!out.text.contains(&hint));
        }
    }

    #[test]
    fn command_is_required() {
        for args in [json!({}), json!({"command": "  "}), json!({"command": 1})] {
            assert_eq!(
                parse_args(&args, &ctx()).unwrap_err(),
                model_text::NO_COMMAND
            );
        }
    }
}
