//! One running agent: a child [`Engine`] and the task that owns it. The task outlives the tool
//! call that started it: when the call is dropped (an interrupt), it still stops the child and
//! deletes the child's conversation.

mod commands;
mod keys;
mod stage;

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use naparnik_api::ErrorKind;
use naparnik_core::backend::Backend;
use naparnik_core::config::PermissionMode;
use naparnik_core::danger;
use naparnik_core::display::{paragraph, sanitize};
use naparnik_core::engine::{Engine, EngineConfig, EngineHandle, PreambleSource, ToolQuestion};
use naparnik_core::permissions::PermissionPolicy;
use naparnik_core::preamble::PreambleFacts;
use naparnik_core::protocol::{AgentQuestion, ApprovalKind, CallStatus, Decision, Event, Op, Risk};
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::tool::{RegistryError, ToolContext};
use tokio::sync::watch;
use tokio::time::timeout;

use super::host::AgentHost;
use super::job::Job;
use super::role::Role;
use super::workspace::{Work, Workspace};
use super::{model_text, text};
use commands::Commands;
use stage::{Conclusion, Stage};

/// The longest wait for each step of stopping a child.
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
/// The longest wait for the deletion of the child's conversation.
const DELETE_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest progress line, in characters.
const PROGRESS_CHARS: usize = 200;

/// How the agent ended, from the events of its engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Status {
    Done,
    /// The turn ended normally but supplied no final text.
    NoFinalAnswer {
        early: bool,
    },
    /// The user asked it to finish; its answer is what it had by then.
    Early,
    Failed(String),
    Stopped,
    /// A round, server tool or budget limit stopped the agent.
    Limit,
}

/// What the report can show when the concluding answer misses its deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Timeout {
    Previous,
    Cut,
    Empty,
}

#[derive(Debug)]
pub(super) struct Finished {
    pub(super) status: Status,
    pub(super) timeout: Option<Timeout>,
    /// The agent's last nonempty message.
    pub(super) text: String,
    /// The commands it called, with their exit codes.
    pub(super) commands: Vec<Ran>,
    /// What a code agent did in its copy of the project.
    pub(super) work: Option<Work>,
}

impl Finished {
    pub(super) fn failed(why: impl Into<String>) -> Self {
        Self {
            status: Status::Failed(why.into()),
            timeout: None,
            text: String::new(),
            commands: Vec::new(),
            work: None,
        }
    }
}

/// A command the agent called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ran {
    pub(super) command: String,
    /// `exit code: 0`; `None`: it did not run or has not ended.
    pub(super) exit: Option<String>,
}

/// Sends a progress line of the call `ctx` belongs to.
pub(super) fn progress(ctx: &ToolContext, line: &str) {
    if let Some(call_id) = &ctx.call_id {
        ctx.emit(Event::ToolOutputDelta {
            call_id: call_id.clone(),
            text: format!("{}\n", paragraph(&sanitize(line), PROGRESS_CHARS)),
        });
    }
}

/// Runs `job` to its end or until `ctx.cancel`, then cleans up. `policy`: the session's live
/// policy.
pub(super) async fn supervise(
    host: Arc<AgentHost>,
    job: Job,
    ctx: ToolContext,
    policy: watch::Receiver<PermissionPolicy>,
) -> naparnik_tools::worktree::Result<Finished> {
    let title = job.called();
    let workspace = match job.role {
        Role::Research | Role::Run => None,
        Role::Code => Some(Workspace::create(&host, &ctx.project_root).await?),
    };
    let mut finished = match Child::start(&host, job, ctx.clone(), policy, workspace.as_ref()) {
        Ok(child) => run(child, &host, &ctx).await,
        Err(e) => Finished::failed(e.to_string()),
    };
    if let Some(workspace) = workspace {
        let work = workspace.finish(&host.store, &title, &finished.status, &ctx);
        finished.work = Some(work.await);
    }
    Ok(finished)
}

async fn run(mut child: Child, host: &AgentHost, ctx: &ToolContext) -> Finished {
    let status = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => Status::Stopped,
        status = child.watch() => status,
    };
    child.close(host.backend.as_ref()).await;
    let status = if child.conclusion.ended_blank(child.answered) {
        Status::NoFinalAnswer { early: true }
    } else {
        status
    };
    Finished {
        status,
        timeout: child.conclusion.outcome(&mut child.text),
        text: child.text,
        commands: child.commands.ran,
        work: None,
    }
}

/// A question of the child the user is asked.
struct Asked {
    request_id: u64,
    /// A refusal ends the child's turn.
    ends_turn: bool,
}

/// The answer the child waits for.
type Answer = Pin<Box<dyn Future<Output = (Asked, Decision)> + Send>>;

struct Child {
    engine: EngineHandle,
    job: Job,
    title: String,
    ctx: ToolContext,
    policy: watch::Receiver<PermissionPolicy>,
    mode: PermissionMode,
    /// Where the child's commands run; the session's sandbox if the role runs none.
    sandbox: Arc<CommandSandbox>,
    cwd: PathBuf,
    stage: Stage,
    /// The last assistant message ended the task, even if the engine is still busy.
    answered: bool,
    conclusion: Conclusion,
    /// The tool for each open call, including follow-up questions.
    tools: HashMap<String, String>,
    /// The conversation is being created on the server.
    creating: bool,
    conversation: Option<String>,
    /// The user did not let the child go on after a limit.
    limit: bool,
    text: String,
    commands: Commands,
}

impl Child {
    fn start(
        host: &AgentHost,
        job: Job,
        ctx: ToolContext,
        mut policy: watch::Receiver<PermissionPolicy>,
        workspace: Option<&Workspace>,
    ) -> Result<Self, RegistryError> {
        let role = job.role;
        let tools = job.tools(host)?;
        let mut own = role.policy(policy.borrow_and_update().clone());
        let (mut cwd, mut root) = (ctx.cwd.clone(), ctx.project_root.clone());
        if let Some(workspace) = workspace {
            root = workspace.project().to_owned();
            cwd = root.clone();
            own = own.for_copy(&root, workspace.copy());
        }
        let mode = own.mode();
        let mut facts = PreambleFacts::detect(&cwd, &root, mode, tools.names());
        let mut config = EngineConfig::new(cwd.clone(), root.clone());
        config.agent_parent = Some(policy.clone());
        config.rules = Some(Arc::new(host.rules.for_agent(&root)));
        if let Some(workspace) = workspace {
            facts.sandbox = workspace.sandbox.preamble();
            facts.checks = host.checks_run;
        } else if role == Role::Run {
            facts.sandbox = ctx.sandbox.preamble();
        }
        let sandbox = workspace.map_or(&ctx.sandbox, |workspace| &workspace.sandbox);
        let sandbox = Arc::clone(sandbox);
        // Also for a role without commands: the hooks run in it.
        config.sandbox = Arc::clone(&sandbox);
        config.hooks = Some(Arc::new(host.hooks.for_agent(role.name())));
        config.conversation = host.conversation.clone();
        config.server_tools = job.server_tools(host);
        if let Some(max) = host.max_rounds {
            config.max_rounds_per_turn = max;
        }
        facts.onec_roots = host.onec_roots.clone();
        facts.reply_language = host.reply_language.clone();
        // An agent has no `.workmate` skills: the section after the common rules is free.
        facts.workmate = Some(job.instruction());
        config.preamble = PreambleSource::Build {
            facts: Box::new(facts),
            files: Vec::new(),
        };
        config.limits = ctx.limits;
        // One question about an object for the session and its agents.
        config.support = Arc::clone(&ctx.support);
        config.compact = host.compact;
        config.budget = host.budget;
        // The only turn of the child must see the budget stop too.
        config.prefetch_budget = true;
        let engine = Engine::spawn(Arc::clone(&host.backend), tools, own, config);
        let _ = engine.ops.send(Op::UserInput {
            text: job.task.clone(),
        });
        Ok(Self {
            engine,
            title: job.called(),
            job,
            ctx,
            policy,
            mode,
            sandbox,
            cwd,
            stage: Stage::Silent,
            answered: false,
            conclusion: Conclusion::default(),
            tools: HashMap::new(),
            creating: false,
            conversation: None,
            limit: false,
            text: String::new(),
            commands: Commands::default(),
        })
    }

    /// Serves the child until its turn ends.
    async fn watch(&mut self) -> Status {
        let mut question: Option<Answer> = None;
        loop {
            tokio::select! {
                biased;
                () = self.stage.last_answer_timeout() => {
                    self.conclusion.expired = true;
                    return Status::Early;
                }
                Ok(()) = self.policy.changed() => self.follow_mode(),
                // A limit refusal may already be waiting when /finish arrives.
                (asked, decision) = answered(&mut question) => {
                    question = None;
                    if let Some(status) = self.decided(&asked, decision) {
                        return status;
                    }
                }
                () = self.ctx.finish_asked(), if !self.stage.finishing() => {
                    question = None;
                    if let Some(status) = self.finish_early() {
                        return status;
                    }
                }
                event = self.engine.events.recv() => {
                    let Some(event) = event else {
                        return Status::Failed(model_text::ENGINE_GONE.to_owned());
                    };
                    self.track(&event);
                    if let Event::ApprovalRequested { .. } = event {
                        question = self.ask(event);
                    } else if let Some(status) = self.on_event(event) {
                        return status;
                    }
                }
            }
        }
    }

    /// A new mode of the session; the child keeps its own "always" rules.
    fn follow_mode(&mut self) {
        let mode = self.policy.borrow_and_update().mode();
        if mode != self.mode {
            self.mode = mode;
            let _ = self.engine.ops.send(Op::SetMode { mode });
        }
    }

    /// The user's answer to a question of the child.
    fn decided(&mut self, asked: &Asked, decision: Decision) -> Option<Status> {
        if decision == Decision::FinishAgent {
            return self.finish_early();
        }
        self.limit |= asked.ends_turn && !decision.allows();
        self.answer(asked.request_id, decision);
        None
    }

    /// What the consent to agents without questions covers: a command, or an edit in the agent's
    /// own copy, that is asked about only because of the mode (`reason` says anything else: a
    /// path outside, git or settings metadata, an `ask` rule) and is not dangerous.
    fn covered(
        &self,
        kind: ApprovalKind,
        risk: Option<Risk>,
        reason: Option<&str>,
        summary: &str,
    ) -> bool {
        let work = match risk {
            Some(Risk::Execute) => danger::classify(summary).is_none(),
            Some(Risk::Edit) => self.job.role == Role::Code,
            _ => false,
        };
        kind == ApprovalKind::Tool && reason.is_none() && work
    }

    /// The consent also covers a call that only reads and is asked about only because `paths` are
    /// outside the project: the commands it frees read them anyway. What the sandbox hides from
    /// commands it does not.
    fn reads_freely(&self, paths: &[PathBuf]) -> bool {
        paths.iter().all(|path| self.sandbox.commands_read(path))
    }

    fn answer(&self, request_id: u64, decision: Decision) {
        let _ = self.engine.ops.send(Op::Approval {
            request_id,
            decision,
        });
    }

    /// Passes a question of the child to the user. Kind, summary and risk stay as they are (the
    /// front ends judge the danger by them); the reason says which agent asks. Not asked: what
    /// the user allowed all agents, and anything once it was asked to finish.
    fn ask(&self, event: Event) -> Option<Answer> {
        let Event::ApprovalRequested {
            request_id,
            call_id,
            kind,
            summary,
            risk,
            reason,
            preview,
            reads_outside,
            always,
            ..
        } = event
        else {
            return None;
        };
        if self.stage.finishing() {
            self.answer(request_id, Decision::Deny { comment: None });
            return None;
        }
        let covered = if reads_outside.is_empty() {
            self.covered(kind, risk, reason.as_deref(), &summary)
        } else {
            self.reads_freely(&reads_outside)
        };
        let agent = if covered {
            AgentQuestion::Call {
                sandboxed: self.sandbox.is_isolating(),
            }
        } else {
            AgentQuestion::Other
        };
        let free = |consent| self.policy.borrow().agents_free(consent);
        if agent.consent().is_some_and(free) {
            self.answer(request_id, Decision::Allow);
            return None;
        }
        if let Some(comment) = self.job.refusal(kind) {
            self.answer(
                request_id,
                Decision::Deny {
                    comment: Some(comment.to_owned()),
                },
            );
            return None;
        }
        let tool = call_id.as_ref().and_then(|id| self.tools.get(id));
        let tool = tool.map(String::as_str);
        let cwd = call_id
            .as_deref()
            .and_then(|id| self.commands.directory(id, &summary, &self.cwd));
        let why = text::question_reason(&self.title, tool, cwd.as_deref(), reason.as_deref());
        let key = tool.and_then(|name| {
            if reads_outside.is_empty() {
                keys::command(name, kind, risk, reason.as_deref(), &summary, cwd?)
            } else {
                Some(keys::read(name, &reads_outside))
            }
        });
        let question = ToolQuestion {
            kind,
            summary,
            risk,
            reason: Some(why),
            preview,
            agent: Some(agent),
            reads_outside,
            always,
            key,
            user: None,
        };
        let ctx = self.ctx.clone();
        let asked = Asked {
            request_id,
            ends_turn: matches!(
                kind,
                ApprovalKind::ContinueTurn | ApprovalKind::ServerToolLimit
            ),
        };
        Some(Box::pin(async move {
            let decision = ctx.ask_user(question).await;
            (asked, at_finish(decision, ctx.finish_asked()))
        }))
    }

    /// Progress and the end of the turn.
    fn on_event(&mut self, event: Event) -> Option<Status> {
        match event {
            Event::ToolCallStarted {
                call_id,
                name,
                summary,
                ..
            } => {
                progress(&self.ctx, &format!("{name} {summary}"));
                self.tools.insert(call_id, name);
            }
            Event::ToolCallFinished {
                call_id, status, ..
            } => {
                self.tools.remove(&call_id);
                if status == CallStatus::Rejected {
                    progress(&self.ctx, text::REJECTED);
                }
            }
            Event::Warning { message } => {
                progress(&self.ctx, &format!("{}: {message}", text::WARNING));
            }
            Event::TurnCompleted {
                stopped_by_user, ..
            } => return self.completed(stopped_by_user),
            Event::TurnInterrupted => return self.interrupted(),
            Event::Error { kind, message, .. } => {
                return Some(if kind == ErrorKind::BudgetExceeded {
                    Status::Limit
                } else {
                    Status::Failed(message)
                });
            }
            _ => {}
        }
        None
    }

    /// Whether there is a conversation to delete, the last message, and the commands with their
    /// exit codes.
    fn track(&mut self, event: &Event) {
        self.commands.track(event);
        if matches!(self.stage, Stage::LastAnswer(_)) {
            self.conclusion.track(event);
        }
        match event {
            Event::AssistantMessage {
                text,
                tool_calls,
                perhaps_cut,
                ..
            } => self.track_answer(text, tool_calls.is_empty() && !*perhaps_cut),
            Event::UserMessage { .. } => self.creating = self.conversation.is_none(),
            Event::ConversationStarted { conversation_uuid } => {
                self.creating = false;
                self.conversation = Some(conversation_uuid.clone());
            }
            Event::Error { .. } | Event::TurnInterrupted | Event::TurnCompleted { .. } => {
                self.creating = false;
            }
            _ => {}
        }
    }

    fn track_queued(&mut self) {
        while let Ok(event) = self.engine.events.try_recv() {
            self.track(&event);
        }
    }

    /// Stops the engine and deletes its conversation; every step has a time limit.
    async fn close(&mut self, backend: &dyn Backend) {
        self.track_queued();
        // Wait for a conversation being created: without its id nobody could delete it. The task may
        // still go out right after it; the shutdown below drops that request.
        let _ = timeout(STOP_TIMEOUT, async {
            while self.creating
                && let Some(event) = self.engine.events.recv().await
            {
                self.track(&event);
            }
        })
        .await;
        if self.creating {
            self.ctx.emit(Event::Warning {
                message: text::creation_pending(&self.title),
            });
        }
        let _ = self.engine.ops.send(Op::Shutdown);
        if timeout(STOP_TIMEOUT, &mut self.engine.task).await.is_err() {
            self.engine.task.abort();
        }
        self.track_queued();
        let Some(conversation) = &self.conversation else {
            return;
        };
        let why = match timeout(DELETE_TIMEOUT, backend.delete_conversation(conversation)).await {
            Ok(Ok(())) => return,
            Ok(Err(e)) => e.to_string(),
            Err(_) => text::DELETE_TIMEOUT.to_owned(),
        };
        self.ctx.emit(Event::Warning {
            message: text::not_deleted(&self.title, &why),
        });
    }
}

/// Preserve a limit refusal when a request to finish is ready at the same time.
fn at_finish(decision: Decision, finish: impl Future<Output = ()>) -> Decision {
    use std::task::{Context, Waker};

    let mut cx = Context::from_waker(Waker::noop());
    if decision.allows() && std::pin::pin!(finish).poll(&mut cx).is_ready() {
        Decision::FinishAgent
    } else {
        decision
    }
}

/// The user's answer to the open question; pending while there is none. Cancel safe.
async fn answered(question: &mut Option<Answer>) -> (Asked, Decision) {
    match question {
        Some(answer) => answer.as_mut().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_takes_priority_over_an_approval_but_keeps_a_refusal() {
        let finish = std::future::ready(());
        for yes in [Decision::Allow, Decision::AllowAlways] {
            assert_eq!(at_finish(yes, finish.clone()), Decision::FinishAgent);
        }
        let no = Decision::Deny { comment: None };
        assert_eq!(at_finish(no.clone(), finish), no);
        assert_eq!(
            at_finish(Decision::Allow, std::future::pending()),
            Decision::Allow
        );
    }
}
