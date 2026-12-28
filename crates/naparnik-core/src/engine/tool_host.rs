//! What a running tool may get from the engine ([`crate::tool::ToolContext::host`]): an answer of
//! the user ([`crate::tool::ToolContext::ask_user`]) and the session's live permission policy.
//!
//! While calls run ([`State::race`]), a question becomes an ordinary
//! [`Event::ApprovalRequested`] with the `call_id` of its call, and the matching
//! [`Op::Approval`] goes back to the tool. One question is on the screen at a time, the others
//! wait in arrival order. A question nobody waits for any more (the tool gave it up or its call
//! ended) is dropped. An interrupt and a shutdown refuse all of them. The engine passes the answer
//! back to the tool. For [`Decision::AllowAlways`] it saves a client tool's rule or the consent
//! handled by [`super::agent_answers`]. The agent's own engine remembers a server tool.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use super::State;
use super::agent_answers::QuestionKey;
use crate::config::PermissionMode;
use crate::permissions::PermissionPolicy;
use crate::protocol::{AgentQuestion, ApprovalKind, Decision, Event, Op, Risk};
use crate::refusal::Note;
use crate::tool::{ToolContext, ToolRegistry};
use crate::user_question::{UserQuestion, is_plan_mode};

/// A question of a running tool; the fields of [`Event::ApprovalRequested`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolQuestion {
    pub kind: ApprovalKind,
    pub summary: String,
    pub risk: Option<Risk>,
    pub reason: Option<String>,
    pub preview: Option<String>,
    pub agent: Option<AgentQuestion>,
    pub reads_outside: Vec<PathBuf>,
    /// A client tool's project rule or the server tool name the asking engine can remember.
    /// With `None` only [`AgentQuestion::consent`] can offer "always".
    pub always: Option<String>,
    /// `None`: every such question is asked.
    pub key: Option<QuestionKey>,
    /// The model's own question, shown as an [`Event::Question`]; the fields above say nothing.
    pub user: Option<UserQuestion>,
}

impl ToolQuestion {
    pub fn new(kind: ApprovalKind, summary: String) -> Self {
        Self {
            kind,
            summary,
            risk: None,
            reason: None,
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
            key: None,
            user: None,
        }
    }

    /// A question of the model's own, which only the user can answer.
    pub fn of_model(question: UserQuestion) -> Self {
        Self {
            user: Some(question),
            ..Self::new(ApprovalKind::Tool, String::new())
        }
    }
}

/// The tool's side; cheap to clone.
#[derive(Debug, Clone)]
pub struct ToolHost {
    pub(super) decided: (PermissionMode, u64),
    /// `None`: nobody can answer ([`super::EngineConfig::non_interactive`]).
    questions: Option<mpsc::UnboundedSender<Asked>>,
    policy: watch::Receiver<PermissionPolicy>,
    only_reads: bool,
    finish: CancellationToken,
}

impl ToolHost {
    pub(crate) async fn finish_asked(&self) {
        self.finish.cancelled().await;
    }

    /// The session's policy as it is now: the mode, the rules with those the user allowed for
    /// the session, the confirmations switch.
    pub fn policy(&self) -> PermissionPolicy {
        self.policy.borrow().clone()
    }

    /// Whether the current turn is a `/review`.
    pub fn only_reads(&self) -> bool {
        self.only_reads
    }

    /// Reports every change of the policy (a new mode or rule); a change made shortly before the
    /// call started may be reported too.
    pub fn policy_changes(&self) -> watch::Receiver<PermissionPolicy> {
        self.policy.clone()
    }

    pub(crate) async fn ask(&self, call_id: &str, question: ToolQuestion) -> Decision {
        let Some(questions) = &self.questions else {
            return Note::NonInteractive.decision();
        };
        let (reply, answer) = oneshot::channel();
        let call_id = call_id.to_owned();
        // A failed send drops `reply`, so the answer below is a refusal at once.
        let _ = questions.send(Asked {
            call_id,
            question,
            reply,
        });
        answer
            .await
            .unwrap_or_else(|_| Note::Interrupted.decision())
    }
}

/// A question with its reply channel; dropping it refuses the question.
#[derive(Debug)]
pub(super) struct Asked {
    call_id: String,
    question: ToolQuestion,
    reply: oneshot::Sender<Decision>,
}

/// The question on the screen.
struct Shown {
    request_id: u64,
    call_id: String,
    agent: Option<AgentQuestion>,
    key: Option<QuestionKey>,
    always: Option<String>,
    /// A plan waits for approval.
    plan: bool,
    reply: oneshot::Sender<Decision>,
}

/// The engine's side.
pub(super) struct HostSide {
    policy: watch::Sender<PermissionPolicy>,
    asked_tx: mpsc::UnboundedSender<Asked>,
    asked: mpsc::UnboundedReceiver<Asked>,
    /// The questions waiting for the screen, in arrival order.
    waiting: VecDeque<Asked>,
    shown: Option<Shown>,
    /// The call whose plan waited for approval when the questions were refused last.
    left_plan: Option<String>,
    /// For the calls running now; replaced once used.
    finish: CancellationToken,
    /// The questions of this turn answered with a plain "yes".
    pub(super) agreed: Vec<QuestionKey>,
    /// This turn changes no files ([`crate::prompts::only_reads`]).
    pub(super) only_reads: bool,
    /// The language of the last message the user wrote in their own words.
    pub(super) language: Option<&'static str>,
}

impl HostSide {
    /// Also tells `tools` the mode the session starts in.
    pub(super) fn new(policy: &PermissionPolicy, tools: &ToolRegistry) -> Self {
        tools.mode_changed(policy.mode());
        let (asked_tx, asked) = mpsc::unbounded_channel();
        Self {
            policy: watch::Sender::new(policy.clone()),
            asked_tx,
            asked,
            waiting: VecDeque::new(),
            shown: None,
            left_plan: None,
            finish: CancellationToken::new(),
            agreed: Vec::new(),
            only_reads: false,
            language: None,
        }
    }

    pub(super) fn policy_changes(&self) -> watch::Receiver<PermissionPolicy> {
        self.policy.subscribe()
    }

    /// A plain "yes" holds within one turn; `input` is the message that starts it.
    pub(super) fn new_turn(&mut self, input: &str) {
        self.agreed.clear();
        self.only_reads = crate::prompts::only_reads(input);
        // A command's message says nothing about the language: its words are not all the user's.
        if crate::prompts::shown(input) == input {
            self.language = crate::preamble::detect_language(input).or(self.language);
        }
    }

    /// The next question: a new one at once (it may need no answer of the user), one that waits
    /// once the shown one is answered or given up. Cancel safe.
    pub(super) async fn next(&mut self) -> Asked {
        if let Some(shown) = &mut self.shown {
            tokio::select! {
                () = shown.reply.closed() => {}
                Some(asked) = self.asked.recv() => return asked,
            }
            self.shown = None;
        }
        if let Some(asked) = self.waiting.pop_front() {
            return asked;
        }
        match self.asked.recv().await {
            Some(asked) => asked,
            // Not reached: `asked_tx` is kept here.
            None => std::future::pending().await,
        }
    }

    /// Refuses every question asked so far and all later ones of the hosts given out so far.
    pub(super) fn reset(&mut self) {
        (self.asked_tx, self.asked) = mpsc::unbounded_channel();
        self.waiting.clear();
        let plan = self.shown.take().filter(|shown| shown.plan);
        self.left_plan = plan.map(|shown| shown.call_id);
    }

    /// Why the call `call_id` is closed when its turn is, for `note`: an interrupt at the question
    /// about a plan is the user's answer to it.
    pub(super) fn closing_note(&self, call_id: &str, note: Note) -> Note {
        if note == Note::Interrupted && self.left_plan.as_deref() == Some(call_id) {
            Note::PlanLeft
        } else {
            note
        }
    }

    /// The call ended: its question leaves the screen.
    pub(super) fn call_ended(&mut self, call_id: &str) {
        self.shown.take_if(|shown| shown.call_id == call_id);
    }
}

impl State {
    pub(super) fn tool_context(&self, cancel: CancellationToken) -> ToolContext {
        ToolContext {
            cwd: self.config.cwd.clone(),
            project_root: self.config.project_root.clone(),
            cancel,
            read_tracker: Arc::clone(&self.config.read_tracker),
            limits: self.config.limits,
            events: Some(self.tool_events_tx.clone()),
            path_guard: Arc::new(self.policy.guard().clone()),
            call_id: None,
            sandbox: Arc::clone(&self.config.sandbox),
            unsandboxed: false,
            unsandboxed_asks: !self.policy.skips_confirmations(),
            host: Some(self.tool_host()),
            support: Arc::clone(&self.config.support),
        }
    }

    pub(super) fn tool_host(&self) -> ToolHost {
        ToolHost {
            decided: (self.policy.mode(), self.policy.agent_resets),
            questions: (!self.config.non_interactive).then(|| self.host.asked_tx.clone()),
            policy: self.host.policy_changes(),
            only_reads: self.host.only_reads,
            finish: self.host.finish.clone(),
        }
    }

    /// Shows the running tools the policy after a change of it.
    pub(super) fn publish_policy(&self) {
        self.host.policy.send_replace(self.policy.clone());
    }

    pub(super) fn change_mode(&mut self, mode: PermissionMode) {
        self.policy.set_mode(mode);
        self.tools.mode_changed(mode);
        self.publish_policy();
    }

    /// An approved plan changes the mode before its tool hears of it, so the rest of the turn runs
    /// in the new one. Only the answer to a plan does, and only into a mode a plan may go on in.
    fn approve_plan(&mut self, decision: Decision, plan: bool) -> Decision {
        let Decision::ApprovePlan { mode } = decision else {
            return decision;
        };
        if !plan || !is_plan_mode(mode) {
            return Decision::Deny { comment: None };
        }
        self.change_mode(mode);
        self.sync_state();
        decision
    }

    /// Puts a question on the screen or in the queue for it, unless its tool gave it up, its call
    /// has ended or the answer is known.
    pub(super) fn show_question(&mut self, asked: Asked) {
        if asked.reply.is_closed() || self.partial.contains_key(&asked.call_id) {
            return;
        }
        let Some(asked) = self.settle(asked) else {
            return;
        };
        if self.host.shown.is_some() {
            self.host.waiting.push_back(asked);
            return;
        }
        let Asked {
            call_id,
            question,
            reply,
        } = asked;
        let (agent, key) = (question.agent, question.key.clone());
        let always = question
            .always
            .as_ref()
            .filter(|_| question.kind == ApprovalKind::Tool)
            .cloned();
        let plan = matches!(question.user, Some(UserQuestion::Plan { .. }));
        let request_id = self.emit_question(Some(call_id.clone()), question);
        self.host.shown = Some(Shown {
            request_id,
            call_id,
            agent,
            key,
            always,
            plan,
            reply,
        });
    }

    /// Answers a question whose answer is known; gives any other back.
    fn settle(&self, asked: Asked) -> Option<Asked> {
        if !self.answered_before(asked.question.agent, asked.question.key.as_ref()) {
            return Some(asked);
        }
        let _ = asked.reply.send(Decision::Allow);
        None
    }

    /// Puts a question to the front end; returns its request id.
    pub(super) fn emit_question(&mut self, call_id: Option<String>, question: ToolQuestion) -> u64 {
        self.next_request_id += 1;
        let request_id = self.next_request_id;
        self.question_hooks(&question);
        if let Some(question) = question.user {
            self.emit(Event::Question {
                request_id,
                call_id,
                question,
            });
            return request_id;
        }
        self.emit(Event::ApprovalRequested {
            request_id,
            call_id,
            kind: question.kind,
            summary: question.summary,
            risk: question.risk,
            reason: question.reason,
            preview: question.preview,
            agent: question.agent,
            reads_outside: question.reads_outside,
            always: question.always,
        });
        request_id
    }

    /// Hands an op to the running tools it is for: an approval to the one whose question it
    /// answers, [`Op::FinishAgents`] to all of them, [`Op::AgentsAsk`] through the policy; any
    /// other op does nothing here.
    pub(super) fn answer_question(&mut self, op: &Op) {
        if *op == Op::FinishAgents {
            std::mem::take(&mut self.host.finish).cancel();
        }
        if *op == Op::AgentsAsk {
            self.agents_ask();
        }
        if let Op::Approval {
            request_id,
            decision,
        } = op
            && let Some(shown) = self.host.shown.take_if(|s| s.request_id == *request_id)
        {
            self.server.reset();
            let decision = self.approve_plan(decision.clone(), shown.plan);
            let decision = self.remember_answer(decision, shown.agent, shown.key);
            if let (Decision::AllowAlways, Some(rule)) = (&decision, shown.always) {
                self.allow_always(&rule);
            }
            let _ = shown.reply.send(decision);
            for asked in std::mem::take(&mut self.host.waiting) {
                let open = self.settle(asked);
                self.host.waiting.extend(open);
            }
        }
    }
}
