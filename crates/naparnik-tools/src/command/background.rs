//! The tools of background commands ([`naparnik_core::background`]): `run_command` of an
//! interactive session, `command_output` and `command_stop`. The last two only read what the
//! command printed or end what the user agreed to start, so they never ask. `exec` and the agents
//! have the first two without background commands: for the outputs too long for one result.

use std::time::Duration;

use async_trait::async_trait;
use naparnik_core::background::{Background, Job, PartAt, StoppedBy};
use naparnik_core::protocol::Risk;
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use super::{RunCommand, execute, kept, model_text, wants_background};
use crate::text;

/// [`RunCommand`] that keeps an output too long for one result and can leave a command running:
/// with `background: true`, or when the user moves it there. Permissions, sandbox and environment
/// are the same.
#[derive(Debug, Clone)]
pub struct SessionCommand {
    background: Background,
    /// Commands may be left running.
    leaves: bool,
}

impl SessionCommand {
    pub fn new(background: Background) -> Self {
        Self {
            background,
            leaves: true,
        }
    }

    /// Only keeps the long outputs, in `outputs`; `background: true` is refused.
    pub fn foreground_only(outputs: Background) -> Self {
        Self {
            background: outputs,
            leaves: false,
        }
    }
}

#[async_trait]
impl Tool for SessionCommand {
    fn spec(&self) -> ToolSpec {
        let mut spec = RunCommand.spec();
        if self.leaves {
            spec.parameters["properties"]["background"] =
                json!({"type": "boolean", "description": model_text::PARAM_BACKGROUND});
        }
        spec
    }

    fn risk(&self, args: &Value, ctx: &ToolContext) -> Risk {
        RunCommand.risk(args, ctx)
    }

    fn paths(&self, args: &Value, ctx: &ToolContext) -> Vec<PathAccess> {
        RunCommand.paths(args, ctx)
    }

    fn summary(&self, args: &Value, ctx: &ToolContext) -> String {
        RunCommand.summary(args, ctx)
    }

    /// The question about a background command says that it is one.
    fn preview(&self, args: &Value, _ctx: &ToolContext) -> Option<String> {
        let leaves = self.leaves && wants_background(args) == Ok(true);
        leaves.then(|| text::RUNS_IN_BACKGROUND.to_owned())
    }

    fn escalation(&self, args: &Value) -> Option<String> {
        RunCommand.escalation(args)
    }

    fn must_ask(&self, args: &Value, ctx: &ToolContext) -> Option<String> {
        RunCommand.must_ask(args, ctx)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let background = self.leaves.then_some(&self.background);
        execute::execute(&args, ctx, background, Some(&self.background)).await
    }
}

/// The command `args.id` names, or the error for the model.
fn find(background: &Background, args: &Value) -> Result<Job, ToolOutput> {
    let id = args.get("id").and_then(Value::as_u64);
    let id = id.ok_or_else(|| ToolOutput::error(model_text::BAD_ID))?;
    let job = u32::try_from(id).ok().and_then(|id| background.get(id));
    job.ok_or_else(|| ToolOutput::error(model_text::unknown_id(id)))
}

/// The state of the command and what it printed since the last report.
fn report(job: &Job, background: &Background, ctx: &ToolContext) -> ToolOutput {
    let new = job.take_output();
    let state = new.end.as_deref().unwrap_or(model_text::STILL_RUNNING);
    let text = execute::new_text(&new, job, background, ctx);
    ToolOutput::ok(format!("{state}\n{text}"))
}

fn id_summary(args: &Value) -> String {
    args.get("id").map(Value::to_string).unwrap_or_default()
}

/// The `command_output` tool.
#[derive(Debug, Clone)]
pub struct CommandOutput {
    background: Background,
}

impl CommandOutput {
    pub const NAME: &str = "command_output";

    pub fn new(background: Background) -> Self {
        Self { background }
    }
}

#[async_trait]
impl Tool for CommandOutput {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: Self::NAME.into(),
            description: model_text::OUTPUT_DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": {"type": "integer"},
                    "wait_sec": {"type": "integer"},
                    "offset": {"type": "integer"},
                    "search": {"type": "string"},
                },
                "required": ["id"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        id_summary(args)
    }

    /// A part of a kept output comes at once; `offset` and `search` are for it alone.
    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let at = match kept::place(&args) {
            Ok(at) => at,
            Err(error) => return ToolOutput::error(error),
        };
        if let Some(part) = kept::part(&self.background, &args, at, ctx) {
            return ToolOutput::ok(part);
        }
        let job = match find(&self.background, &args) {
            Ok(job) => job,
            Err(error) => return error,
        };
        if at != PartAt::default() {
            return ToolOutput::error(model_text::ONLY_KEPT);
        }
        self.news(&job, &args, ctx).await
    }
}

impl CommandOutput {
    /// What `job` printed since the last report, waiting at most as long as a command may run
    /// ([`naparnik_core::tool::ToolLimits`]).
    async fn news(&self, job: &Job, args: &Value, ctx: &ToolContext) -> ToolOutput {
        let wait = match args.get("wait_sec") {
            None | Some(Value::Null) => Some(0),
            Some(secs) => secs.as_u64(),
        };
        let Some(wait) = wait else {
            return ToolOutput::error(model_text::BAD_WAIT);
        };
        let wait = Duration::from_secs(wait).min(ctx.limits.max_command_timeout);
        tokio::select! {
            biased;
            () = job.news() => {}
            () = ctx.cancel.cancelled() => {}
            () = tokio::time::sleep(wait) => {}
        }
        report(job, &self.background, ctx)
    }
}

/// The `command_stop` tool.
#[derive(Debug, Clone)]
pub struct CommandStop {
    background: Background,
}

impl CommandStop {
    pub const NAME: &str = "command_stop";

    pub fn new(background: Background) -> Self {
        Self { background }
    }
}

#[async_trait]
impl Tool for CommandStop {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: Self::NAME.into(),
            description: model_text::STOP_DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {"id": {"type": "integer"}},
                "required": ["id"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        id_summary(args)
    }

    /// Returns once the processes are gone, with the last output.
    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let job = match find(&self.background, &args) {
            Ok(job) => job,
            Err(error) => return error,
        };
        job.stop(StoppedBy::Model);
        tokio::select! {
            () = job.ended() => {}
            () = ctx.cancel.cancelled() => {}
        }
        report(&job, &self.background, ctx)
    }
}
