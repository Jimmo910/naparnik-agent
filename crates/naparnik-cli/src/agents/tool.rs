//! The client tool `run_agent`: starts an agent, waits for it and reports.

use std::sync::Arc;

use async_trait::async_trait;
use naparnik_core::display::{paragraph, sanitize};
use naparnik_core::protocol::{AgentQuestion, Risk};
use naparnik_core::refusal::DenyReason;
use naparnik_core::tool::{Tool, ToolContext, ToolOutput, ToolSpec, truncate_middle};
use naparnik_core::workmate::{AgentFile, Catalog};
use naparnik_tools::git_settings::SettingsError;
use naparnik_tools::worktree;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use super::host::AgentHost;
use super::job::Job;
use super::references::{self, Checked};
use super::role::Role;
use super::runner::{Finished, Ran, Status, progress, supervise};
use super::workspace::Saved;
use super::{model_text, text, work};

pub(super) const NAME: &str = "run_agent";
/// Longest title, in characters.
const TITLE_CHARS: usize = 80;
/// References named as not verified, and the longest of them in characters.
const LISTED: usize = 20;
const LISTED_CHARS: usize = 160;
/// Longest reason of a failure, in characters.
const FAILURE_CHARS: usize = 500;
/// Kept free for the marker [`truncate_middle`] puts into a cut answer.
const MARKER_CHARS: usize = 80;

pub(super) struct RunAgent {
    host: Arc<AgentHost>,
    places: Arc<Semaphore>,
}

impl RunAgent {
    pub(super) fn new(host: AgentHost, places: Arc<Semaphore>) -> Self {
        Self {
            host: Arc::new(host),
            places,
        }
    }

    fn job(&self, args: &Value) -> Result<Job, Refused> {
        Job::parse(args, &self.host.workmate)
    }
}

/// The refusal of arguments, `(for the model, for the screen)`.
type Refused = (String, String);

fn bad_arguments() -> Refused {
    (
        model_text::BAD_ARGUMENTS.to_owned(),
        text::BAD_ARGUMENTS.to_owned(),
    )
}

impl Job {
    /// The role of an agent from a file is the one the file names, whatever the call says.
    fn parse(args: &Value, workmate: &Catalog) -> Result<Self, Refused> {
        let string = |key: &str| {
            let text = args.get(key).and_then(Value::as_str).unwrap_or_default();
            text.trim()
        };
        let title = paragraph(&sanitize(string("title")), TITLE_CHARS);
        let task = string("task").to_owned();
        let file = file(string("agent"), workmate)?;
        let role = file.as_ref().map_or(string("role"), |file| file.role);
        match Role::parse(role) {
            Some(role) if !title.is_empty() && !task.is_empty() => Ok(Self {
                title,
                task,
                role,
                file,
            }),
            _ => Err(bad_arguments()),
        }
    }

    fn label(&self) -> String {
        let role = self.role.name();
        match &self.file {
            Some(file) => format!("{} ({role}): {}", sanitize(&file.name), self.title),
            None => format!("{role}: {}", self.title),
        }
    }
}

/// The agent from a file a call names; none for an empty name.
fn file(name: &str, workmate: &Catalog) -> Result<Option<Arc<AgentFile>>, Refused> {
    if name.is_empty() {
        return Ok(None);
    }
    let Some(file) = workmate.agent(name) else {
        let known: Vec<String> = workmate.agents().map(|a| a.name.clone()).collect();
        let name = paragraph(&sanitize(name), TITLE_CHARS);
        return Err((
            model_text::unknown_agent(&name, &known),
            text::unknown_agent(&name),
        ));
    };
    Ok(Some(Arc::new(file.clone())))
}

/// The tool as offered; `obstacle`: why the role `code` cannot work here now.
fn spec(obstacle: Option<&worktree::Error>, workmate: &Catalog) -> ToolSpec {
    let code = obstacle.is_none();
    let (mut names, mut role) = (Vec::new(), Vec::new());
    for offered in Role::ALL {
        if code || offered != Role::Code {
            names.push(offered.name());
            role.push(offered.description());
        }
    }
    role.extend(obstacle.map(model_text::no_code_role));
    let agents = workmate.agents_section(|role| code || role != Role::Code.name());
    if agents.is_some() {
        role.push(model_text::ROLE_OF_AGENT);
    }
    let mut parameters = json!({
        "type": "object",
        "properties": {
            "title": {"type": "string", "description": model_text::TITLE},
            "task": {"type": "string", "description": model_text::TASK},
            "role": {"type": "string", "enum": names, "description": role.join("\n")},
        },
        "required": ["title", "task", "role"],
    });
    if let Some(agents) = agents {
        parameters["properties"]["agent"] = json!({"type": "string", "description": agents});
        parameters["required"] = json!(["title", "task"]);
    }
    ToolSpec {
        name: NAME.into(),
        description: model_text::RUN_AGENT_DESC.into(),
        parameters,
    }
}

/// Both the preliminary check and creation itself can refuse the copy.
pub(super) fn no_copy(error: &worktree::Error) -> ToolOutput {
    let screen = text::no_copy(error);
    let shown = match error {
        // Whole: a long directory must not cost the command after it, nor a long advice the file.
        worktree::Error::Untrusted(_)
        | worktree::Error::Roots { .. }
        | worktree::Error::Settings(
            SettingsError::Include(_)
            | SettingsError::Network(_)
            | SettingsError::UnknownDisk(_)
            | SettingsError::UnknownIncludeDisk { .. },
        ) => sanitize(&screen).into_owned(),
        _ => paragraph(&sanitize(&screen), FAILURE_CHARS),
    };
    ToolOutput::error(model_text::no_copy(error)).with_display(shown)
}

#[async_trait]
impl Tool for RunAgent {
    fn spec(&self) -> ToolSpec {
        spec(None, &self.host.workmate)
    }

    async fn current_spec(&self) -> ToolSpec {
        let obstacle = self.host.store.obstacle().await;
        spec(obstacle.as_ref(), &self.host.workmate)
    }

    async fn precheck(&self, args: &Value, ctx: &ToolContext) -> Option<ToolOutput> {
        let job = match self.job(args) {
            Ok(job) => job,
            Err((model, screen)) => return Some(ToolOutput::error(model).with_display(screen)),
        };
        if job.role != Role::Code {
            return None;
        }
        if ctx.host.as_ref().is_some_and(|host| host.only_reads()) {
            let reason = DenyReason::ReviewReadOnly;
            return Some(ToolOutput::error(reason.model()).with_display(reason.screen()));
        }
        let error = self.host.store.obstacle().await?;
        Some(no_copy(&error))
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::Execute
    }

    /// Never empty: "allow always" of an empty summary would allow every agent.
    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        self.job(args)
            .map_or_else(|_| NAME.to_owned(), |job| job.label())
    }

    fn preview(&self, args: &Value, _ctx: &ToolContext) -> Option<String> {
        self.job(args).ok().map(|job| job.task)
    }

    fn agent_question(&self, args: &Value, ctx: &ToolContext) -> Option<AgentQuestion> {
        self.job(args).ok().map(|_| AgentQuestion::Start {
            sandboxed: ctx.sandbox.is_isolating(),
        })
    }

    fn parallel(&self) -> bool {
        true
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let job = match self.job(&args) {
            Ok(job) => job,
            Err((model, screen)) => return ToolOutput::error(model).with_display(screen),
        };
        let Some(engine) = &ctx.host else {
            return ToolOutput::error(model_text::NO_ENGINE);
        };
        if self.places.available_permits() == 0 {
            progress(ctx, text::WAITING);
        }
        let place = tokio::select! {
            biased;
            () = ctx.finish_asked() => {
                return ToolOutput::error(model_text::NOT_STARTED).with_display(text::NOT_STARTED);
            }
            place = Arc::clone(&self.places).acquire_owned() => place,
        };
        let Ok(place) = place else {
            return ToolOutput::error(model_text::NO_ENGINE);
        };
        let (label, role) = (job.label(), job.role);
        let confirm = engine.check_agent_start(ctx, NAME, &args, &label, &job.task);
        tokio::select! {
            biased;
            () = ctx.finish_asked() => {
                return ToolOutput::error(model_text::NOT_STARTED).with_display(text::NOT_STARTED);
            }
            answer = confirm => {
                if let Some(refused) = answer {
                    return refused;
                }
            }
        }
        progress(ctx, text::STARTED);
        // Dropped with this call: that stops the agent.
        let mut own = ctx.clone();
        own.cancel = ctx.cancel.child_token();
        let _running = own.cancel.clone().drop_guard();
        let agent = supervise(Arc::clone(&self.host), job, own, engine.policy_changes());
        let result = tokio::spawn(async move {
            let finished = agent.await;
            drop(place);
            finished
        })
        .await;
        let finished = match result {
            Ok(Ok(finished)) => finished,
            Ok(Err(error)) => return no_copy(&error),
            Err(_) => Finished::failed(model_text::CRASHED),
        };
        let facts = match (role, &finished.work) {
            (Role::Research, _) => Facts::of_references(&finished.text, ctx).await,
            (Role::Run, _) => Facts::of_commands(&finished.commands),
            (Role::Code, Some(work)) => Facts {
                model: work.for_model(&finished.commands),
                outcome: work.outcome(),
                screen: format!("{}\n", work.for_screen(&finished.commands)),
            },
            (Role::Code, None) => Facts {
                model: model_text::NOTHING_DONE.to_owned(),
                ..Facts::default()
            },
        };
        report(&label, &finished, &facts, ctx)
    }
}

/// What the program itself knows about the agent's work.
#[derive(Default)]
struct Facts {
    model: String,
    /// The end of the outcome line.
    outcome: String,
    /// Whole lines for the screen.
    screen: String,
}

impl Facts {
    fn of_commands(ran: &[Ran]) -> Self {
        if ran.is_empty() {
            return Self {
                model: model_text::NOTHING_RUN.to_owned(),
                outcome: text::NOTHING_RUN.to_owned(),
                screen: String::new(),
            };
        }
        Self {
            model: work::for_model(ran).join("\n"),
            outcome: text::commands(ran.len()),
            screen: format!("{}\n", work::for_screen(ran).join("\n")),
        }
    }

    async fn of_references(answer: &str, ctx: &ToolContext) -> Self {
        let Checked { verified, missing } = references::check(answer, ctx).await;
        let listed: Vec<String> = missing
            .iter()
            .take(LISTED)
            .map(|reference| paragraph(reference, LISTED_CHARS))
            .collect();
        let mut outcome = String::new();
        if verified + missing.len() > 0 {
            outcome = text::references(verified, missing.len(), &listed);
        }
        Self {
            model: model_text::references(verified, missing.len(), &listed),
            outcome,
            screen: String::new(),
        }
    }
}

/// Keep the failure details and removal command in the result, out of the shorter progress line.
fn final_progress(ctx: &ToolContext, finished: &Finished, line: &str) {
    let Some(Saved::Failed(..)) = finished.work.as_ref().map(|work| &work.patch) else {
        return progress(ctx, line);
    };
    let status = match finished.status {
        // The line interface prints only "ok" for these results.
        Status::Done | Status::NoFinalAnswer { .. } | Status::Early => return progress(ctx, line),
        Status::Failed(_) => text::FAILURE,
        Status::Stopped => text::STOPPED,
        Status::Limit => text::LIMIT,
    };
    progress(ctx, &format!("{status}, {}", text::PATCH_UNSAVED));
}

/// The result for the model and for the screen: the status and the checks first, then the answer
/// within the output limit.
fn report(label: &str, finished: &Finished, facts: &Facts, ctx: &ToolContext) -> ToolOutput {
    let (status, outcome) = match &finished.status {
        Status::Done => (model_text::DONE.to_owned(), text::DONE.to_owned()),
        Status::NoFinalAnswer { early } => (
            model_text::no_final_answer(*early, !finished.text.is_empty()),
            text::no_final_answer(*early, !finished.text.is_empty()),
        ),
        Status::Early => (
            model_text::early(finished.timeout),
            text::early(finished.timeout),
        ),
        Status::Stopped => (model_text::STOPPED.to_owned(), text::STOPPED.to_owned()),
        Status::Limit => (model_text::LIMIT.to_owned(), text::LIMIT.to_owned()),
        Status::Failed(why) => {
            let why = paragraph(why, FAILURE_CHARS);
            (model_text::failed(&why), text::failed(&why))
        }
    };
    let answer = if finished.text.trim().is_empty() {
        model_text::NO_ANSWER
    } else {
        finished.text.trim()
    };
    let head = format!(
        "{}\n{}\n{}\n",
        model_text::status(label, &status),
        facts.model,
        model_text::ANSWER,
    );
    let room = ctx
        .limits
        .max_output_chars
        .saturating_sub(head.chars().count() + MARKER_CHARS);
    let text = format!("{head}{}", truncate_middle(answer, room));
    let line = format!("{outcome}{}", facts.outcome);
    final_progress(ctx, finished, &line);
    let output = if matches!(
        finished.status,
        Status::Done | Status::NoFinalAnswer { .. } | Status::Early
    ) {
        ToolOutput::ok(text)
    } else {
        ToolOutput::error(text)
    };
    output.with_display(format!("{line}\n{}{}", facts.screen, finished.text.trim()))
}
