//! Policy and approval of one client tool call: from the model's call to a [`Run`] (or a
//! rejection). The question carries the tool's [`Tool::preview`] of the call.

mod in_order;
mod only_reads;
mod parallel;
mod vendor_lock;

use std::path::PathBuf;
use std::sync::Arc;

use naparnik_api::{ToolCall, ToolStatus};
use serde_json::Value;

use super::{QuestionKey, State, Stop, ToolQuestion, TurnStats};
use crate::config::PermissionMode;
use crate::onec::support::LockedObject;
use crate::permissions::PolicyDecision;
use crate::protocol::{AgentQuestion, ApprovalKind, Decision, Event, Risk, ToolKind};
use crate::refusal::Note;
use crate::tool::{PathAccess, Tool, ToolContext};
use crate::{danger, model_text, text};
pub(super) use in_order::Planned;
use in_order::{CheckedCall, Edit};
use vendor_lock::{Seen, refused_texts};

/// An allowed client call waiting to run.
pub(super) struct Run {
    call_id: String,
    tool: Arc<dyn Tool>,
    args: Value,
    checked: Box<CheckedCall>,
    pub(super) parallel: bool,
    /// The user approved running it without the sandbox ([`Tool::escalation`]).
    unsandboxed: bool,
    /// For the second look at an edit and its backup.
    edit: Option<Edit>,
}

/// The call being decided, with what the tool said about it.
struct Asked<'a> {
    call: &'a ToolCall,
    /// The name the policy knows it by ([`Tool::decided_as`]).
    name: &'a str,
    tool: &'a Arc<dyn Tool>,
    args: &'a Value,
    ctx: &'a ToolContext,
    summary: &'a str,
    risk: Risk,
    paths: &'a [PathAccess],
    /// What the call changes although the vendor locked it.
    locked: &'a [LockedObject],
    /// The tool wants a question about this very call ([`Tool::must_ask`]).
    must_ask: bool,
}

/// An explicit read rule can ask the same question in two modes for this call.
#[derive(PartialEq)]
struct ReadRule {
    reason: String,
    paths: Vec<PathAccess>,
}

impl Asked<'_> {
    fn read_rule(&self, decision: &PolicyDecision) -> Option<ReadRule> {
        let PolicyDecision::Ask {
            reason: Some(reason),
            reads_outside,
        } = decision
        else {
            return None;
        };
        let read = self.risk == Risk::ReadOnly && !self.paths.is_empty();
        (read && !self.must_ask && self.locked.is_empty() && reads_outside.is_empty()).then(|| {
            ReadRule {
                reason: reason.clone(),
                paths: self.paths.to_vec(),
            }
        })
    }
}

/// The decision of the policy with the tool's own question ([`Tool::must_ask`]) added.
fn with_own_question(decision: PolicyDecision, why: Option<String>) -> PolicyDecision {
    let Some(why) = why else {
        return decision;
    };
    match decision {
        PolicyDecision::Deny { .. } => decision,
        PolicyDecision::Ask {
            reason: Some(reason),
            ..
        } => PolicyDecision::ask(Some(format!("{why}; {reason}"))),
        PolicyDecision::Allow | PolicyDecision::Ask { reason: None, .. } => {
            PolicyDecision::ask(Some(why))
        }
    }
}

fn escalation_reason(why: &str, decision: &PolicyDecision) -> String {
    let reason = text::unsandboxed_reason(why);
    match decision {
        PolicyDecision::Ask {
            reason: Some(notice),
            ..
        } => format!("{notice}\n{reason}"),
        _ => reason,
    }
}

impl State {
    /// Policy and approval for a client call; `Some` if it may run.
    pub(super) async fn decide_client(
        &mut self,
        call: &ToolCall,
        tool: Arc<dyn Tool>,
        ctx: &ToolContext,
        stats: &mut TurnStats,
    ) -> Result<Option<Run>, Stop> {
        let Some(args) = self.client_arguments(call) else {
            return Ok(None);
        };
        let risk = tool.risk(&args, ctx);
        let summary = tool.summary(&args, ctx);
        let paths = tool.paths(&args, ctx);
        self.touch(&call.id, &paths);
        self.emit(Event::ToolCallStarted {
            call_id: call.id.clone(),
            name: call.name.clone(),
            summary: summary.clone(),
            kind: ToolKind::Client,
        });
        // Before the decision: the policy may change meanwhile.
        let failed = self.race(tool.precheck(&args, ctx)).await?;
        let decided_as = tool.decided_as(&args);
        let name = decided_as.unwrap_or_else(|| call.name.clone());
        let decision = self.decide_call(&name, risk, &summary, &paths);
        if let Some(output) = failed
            && !matches!(decision, PolicyDecision::Deny { .. })
        {
            let (text, shown) = (Some(output.text), (output.display, output.missing));
            self.finish(&call.id, ToolStatus::Error, text, shown);
            return Ok(None);
        }
        if let Some(refusal) = self.client_hook_refusal(&decision, &name, &args).await? {
            self.reject(&call.id, refusal, stats);
            return Ok(None);
        }
        self.decide_effect(call, tool, args, ctx, stats, None).await
    }

    /// Decides about what the call would do now, with the questions it needs; `Some` if it may run.
    async fn decide_effect(
        &mut self,
        call: &ToolCall,
        tool: Arc<dyn Tool>,
        args: Value,
        ctx: &ToolContext,
        stats: &mut TurnStats,
        approved: Option<&ReadRule>,
    ) -> Result<Option<Run>, Stop> {
        let risk = tool.risk(&args, ctx);
        let summary = tool.summary(&args, ctx);
        let paths = tool.paths(&args, ctx);
        let decided_as = tool.decided_as(&args);
        let name = decided_as.as_deref().unwrap_or(&call.name);
        let writes = paths.iter().any(|p| matches!(p, PathAccess::Write(_)));
        let changes = written_files(risk, paths.clone());
        let Some(Seen { targets, locked }) = self.look_at(changes).await? else {
            let reason = (
                model_text::EDIT_PATH_UNKNOWN.into(),
                text::EDIT_PATH_UNKNOWN.into(),
            );
            self.reject(&call.id, reason, stats);
            return Ok(None);
        };
        // After what was waited for: the mode may have changed meanwhile.
        let mode = self.policy.mode();
        let skips = self.policy.skips_confirmations();
        let resets = self.policy.agent_resets;
        let decision = self.decide_call(name, risk, &summary, &paths);
        let own_question = tool.must_ask(&args, ctx);
        let must_ask = own_question.is_some();
        let decision = with_own_question(decision, own_question);
        let decision = self.with_vendor_lock(decision, &locked);
        let escalation = tool
            .escalation(&args)
            .map(|why| escalation_reason(&why, &decision));
        let parent = self.agent_approval(&decision, risk);
        let unsandboxed = escalation.is_some();
        let asked = Asked {
            call,
            name,
            tool: &tool,
            args: &args,
            ctx,
            summary: &summary,
            risk,
            paths: &paths,
            locked: &locked,
            must_ask,
        };
        let read_rule = if writes || unsandboxed {
            None
        } else {
            asked.read_rule(&decision)
        };
        let same_rule = approved.is_some() && approved == read_rule.as_ref();
        let allowed = match (decision, escalation) {
            // A refusal of the policy stands; the mode and `allow` rules never cover a run
            // without the sandbox: it is asked about, without "allow always", unless
            // confirmations are off.
            (PolicyDecision::Deny { reason }, _) => {
                self.reject(&call.id, reason.texts(), stats);
                false
            }
            // Confirmations off (`--yolo` in full-auto; `exec --yolo` too): nobody is asked, the
            // command runs without the sandbox. An `ask` rule still asks (decision `Ask`).
            (PolicyDecision::Allow, Some(_)) if self.policy.skips_confirmations() => true,
            (_, Some(_)) if self.config.non_interactive => {
                self.reject(&call.id, Note::UnsandboxedNonInteractive.texts(), stats);
                false
            }
            (_, Some(reason)) => self.ask_unsandboxed(&asked, reason, stats).await?,
            (PolicyDecision::Allow, None) => true,
            (PolicyDecision::Ask { .. }, None) if mode == PermissionMode::Plan && same_rule => true,
            (PolicyDecision::Ask { .. }, None) if self.config.non_interactive => {
                self.reject(&call.id, Note::NonInteractive.texts(), stats);
                false
            }
            (
                PolicyDecision::Ask {
                    reason,
                    reads_outside,
                },
                None,
            ) => self.ask_tool(&asked, reason, reads_outside, stats).await?,
        };
        let concurrent = (risk == Risk::ReadOnly && !writes) || tool.parallel();
        Ok(allowed.then(|| Run {
            call_id: call.id.clone(),
            args,
            parallel: concurrent,
            checked: Box::new(CheckedCall {
                call: call.clone(),
                tool: Arc::clone(&tool),
                mode,
                resets,
                parent,
                check_mode: !concurrent || (skips && !paths.is_empty()),
                has_paths: !paths.is_empty(),
                read_rule,
            }),
            edit: (risk == Risk::Edit).then_some(Edit {
                targets,
                atomic: matches!(call.name.as_str(), "edit_file" | "write_file"),
            }),
            unsandboxed,
            tool: self.hooked(name, tool),
        }))
    }

    /// The arguments of `call`; `None`: they do not parse, and the call is closed with an error.
    fn client_arguments(&mut self, call: &ToolCall) -> Option<Value> {
        match parse_arguments(&call.arguments) {
            Ok(args) => Some(args),
            Err(error) => {
                self.emit(Event::ToolCallStarted {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    summary: call.name.clone(),
                    kind: ToolKind::Client,
                });
                self.finish(
                    &call.id,
                    ToolStatus::Error,
                    Some(model_text::bad_arguments(&error)),
                    (Some(text::bad_arguments(&error)), false),
                );
                None
            }
        }
    }

    /// The question about a run without the sandbox has no "always" choice.
    async fn ask_unsandboxed(
        &mut self,
        asked: &Asked<'_>,
        reason: String,
        stats: &mut TurnStats,
    ) -> Result<bool, Stop> {
        let preview = self
            .race(preview_of(asked.tool, asked.args, asked.ctx))
            .await?;
        let decision = self
            .ask(
                Some(asked.call.id.clone()),
                ToolQuestion {
                    risk: Some(asked.risk),
                    reason: Some(reason),
                    preview,
                    ..ToolQuestion::new(ApprovalKind::Unsandboxed, asked.summary.to_owned())
                },
            )
            .await?;
        if decision.allows() {
            return Ok(true);
        }
        self.reject(
            &asked.call.id,
            Note::user_comment(decision.into_comment()),
            stats,
        );
        Ok(false)
    }

    /// The policy's question about the call ([`PolicyDecision::Ask`]).
    async fn ask_tool(
        &mut self,
        asked: &Asked<'_>,
        reason: Option<String>,
        reads_outside: Vec<PathBuf>,
        stats: &mut TurnStats,
    ) -> Result<bool, Stop> {
        let (agent, key) = about_agent(asked, reason.as_deref());
        if self.answered_before(agent, key.as_ref()) {
            return Ok(true);
        }
        let (name, cwd) = (asked.name, &self.config.cwd);
        let always = self
            .policy
            .always_rule(name, asked.risk, asked.summary, asked.paths, cwd)
            .filter(|_| asked.locked.is_empty() && !asked.must_ask);
        // A slow preview (a big file) must not hold the interrupt back.
        let preview = self
            .race(preview_of(asked.tool, asked.args, asked.ctx))
            .await?;
        let decision = self
            .ask(
                Some(asked.call.id.clone()),
                ToolQuestion {
                    risk: Some(asked.risk),
                    reason,
                    preview,
                    agent,
                    reads_outside,
                    always: always.clone(),
                    ..ToolQuestion::new(ApprovalKind::Tool, asked.summary.to_owned())
                },
            )
            .await?;
        if decision.allows() {
            self.config.support.agree(asked.locked);
        }
        Ok(match self.remember_answer(decision, agent, key) {
            Decision::Allow => true,
            // Without a rule "always" was not offered; a front end that sends it gets a plain "yes".
            Decision::AllowAlways => {
                if let Some(rule) = always {
                    self.allow_always(&rule);
                }
                true
            }
            refused => {
                let texts = refused_texts(refused.into_comment(), asked.locked);
                self.reject(&asked.call.id, texts, stats);
                false
            }
        })
    }

    pub(super) fn allow_always(&mut self, rule: &str) {
        if let Err(e) = self.policy.add_allow_rule(rule) {
            self.warn(text::rule_not_saved(rule, &e.to_string()));
            return;
        }
        self.publish_policy();
        if let Some(persist) = &self.config.persist_rule {
            match persist(rule) {
                Ok(message) => self.emit(Event::Notice { message }),
                Err(e) => self.warn(text::rule_not_saved(rule, &e)),
            }
        }
    }
}

/// What the question about starting an agent offers and which questions are the same one. An `ask`
/// rule (`reason`) is not answered "always" for all agents; nor is a title that reads like a
/// dangerous command, which is no longer a question about an agent at all.
fn about_agent(
    asked: &Asked<'_>,
    reason: Option<&str>,
) -> (Option<AgentQuestion>, Option<QuestionKey>) {
    let safe = asked.risk != Risk::Execute || danger::classify(asked.summary).is_none();
    let agent = asked.tool.agent_question(asked.args, asked.ctx);
    let Some(agent) = agent.filter(|_| safe) else {
        return (None, None);
    };
    let key = QuestionKey {
        tool: asked.call.name.clone(),
        what: asked.args.to_string(),
        cwd: asked.ctx.cwd.clone(),
        reason: reason.map(str::to_owned),
    };
    (reason.is_none().then_some(agent), Some(key))
}

/// The files an edit writes; a command may name paths too, but what it changes is not known.
fn written_files(risk: Risk, paths: Vec<PathAccess>) -> Vec<PathBuf> {
    let written = paths.into_iter().filter_map(|path| match path {
        PathAccess::Write(path) if risk == Risk::Edit => Some(path),
        _ => None,
    });
    written.collect()
}

pub(super) fn parse_arguments(arguments: &str) -> Result<Value, String> {
    if arguments.trim().is_empty() {
        return Ok(Value::Object(serde_json::Map::new()));
    }
    serde_json::from_str(arguments).map_err(|e| e.to_string())
}

/// The tool's preview of a call, computed on a blocking thread (it may read files); `None` when
/// the tool has none or the thread failed.
async fn preview_of(tool: &Arc<dyn Tool>, args: &Value, ctx: &ToolContext) -> Option<String> {
    let (tool, args, ctx) = (Arc::clone(tool), args.clone(), ctx.clone());
    tokio::task::spawn_blocking(move || tool.preview(&args, &ctx))
        .await
        .ok()
        .flatten()
}
