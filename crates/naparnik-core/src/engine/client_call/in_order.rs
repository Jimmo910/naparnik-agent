//! The calls of a message that run one after another. All calls are decided before any of them
//! runs, so what an edit would change is looked at again right before it does: a call that ran
//! since (a patch with a link in it, a new support file) or the user may have changed what its
//! paths mean. The decision holds for the files and the locks it was made about; otherwise the
//! call is decided again, with a question or a refusal.

use std::path::PathBuf;
use std::sync::Arc;

use naparnik_api::ToolCall;

use super::{Run, State, Stop, TurnStats, parse_arguments, written_files};
use crate::config::PermissionMode;
use crate::permissions::{PermissionPolicy, PolicyDecision};
use crate::protocol::Risk;
use crate::tool::{Tool, ToolContext, ToolOutcome};

/// A client call after the look at all calls of its message.
pub(in crate::engine) enum Planned {
    Allowed(Run),
    /// Decided when its turn comes ([`Tool::waits_for_earlier`]).
    Later(ToolCall, Arc<dyn Tool>),
}

type AgentApproval = (tokio::sync::watch::Receiver<PermissionPolicy>, u64);

/// The inputs to the permission decision.
pub(in crate::engine) struct CheckedCall {
    pub(super) call: ToolCall,
    /// Without the hooks.
    pub(super) tool: Arc<dyn Tool>,
    pub(super) mode: PermissionMode,
    pub(super) resets: u64,
    pub(super) parent: Option<AgentApproval>,
    pub(super) check_mode: bool,
    pub(super) has_paths: bool,
    pub(super) read_rule: Option<super::ReadRule>,
}

impl CheckedCall {
    pub(in crate::engine) fn current(&self, policy: &PermissionPolicy) -> bool {
        let check_mode =
            self.check_mode || (self.has_paths && policy.mode() == PermissionMode::Plan);
        (!check_mode || self.mode == policy.mode())
            && self
                .parent
                .as_ref()
                .is_none_or(|(parent, resets)| parent.borrow().agent_resets == *resets)
    }

    pub(in crate::engine) fn prepare(&self, ctx: &mut ToolContext) {
        if let Some(host) = &mut ctx.host {
            host.decided = (self.mode, self.resets);
        }
    }
}

pub(in crate::engine) struct Edit {
    /// The files to change with links followed.
    pub(super) targets: Vec<PathBuf>,
    pub(super) atomic: bool,
}

impl State {
    /// Track questions that the parent can answer on behalf of an agent.
    pub(super) fn agent_approval(
        &self,
        decision: &PolicyDecision,
        risk: Risk,
    ) -> Option<AgentApproval> {
        let parent = self.config.agent_parent.as_ref()?;
        let PolicyDecision::Ask {
            reason,
            reads_outside,
        } = decision
        else {
            return None;
        };
        let work = reason.is_none() && matches!(risk, Risk::Edit | Risk::Execute);
        (work || !reads_outside.is_empty()).then(|| (parent.clone(), parent.borrow().agent_resets))
    }

    /// Decides a call, or puts the decision off; `None`: it does not run.
    pub(in crate::engine) async fn plan_client(
        &mut self,
        call: &ToolCall,
        tool: Arc<dyn Tool>,
        ctx: &ToolContext,
        stats: &mut TurnStats,
    ) -> Result<Option<Planned>, Stop> {
        let args = parse_arguments(&call.arguments);
        if args.is_ok_and(|args| tool.waits_for_earlier(&args, ctx)) {
            return Ok(Some(Planned::Later(call.clone(), tool)));
        }
        let run = self.decide_client(call, tool, ctx, stats).await?;
        Ok(run.map(Planned::Allowed))
    }

    pub(in crate::engine) async fn run_in_order(
        &mut self,
        calls: Vec<Planned>,
        ctx: &ToolContext,
        stats: &mut TurnStats,
    ) -> Result<(), Stop> {
        for planned in calls {
            let mut next = match planned {
                Planned::Allowed(run) => Some(run),
                Planned::Later(call, tool) => self.decide_client(&call, tool, ctx, stats).await?,
            };
            while let Some(mut run) = next {
                if self.still_allowed(&run, ctx).await?
                    && self.try_run(&mut run, ctx, stats).await?
                {
                    break;
                }
                let CheckedCall {
                    call,
                    tool,
                    read_rule,
                    ..
                } = *run.checked;
                next = self
                    .decide_effect(&call, tool, run.args, ctx, stats, read_rule.as_ref())
                    .await?;
            }
        }
        Ok(())
    }

    /// Check the live mode on the first poll, after `race` has served any new ops.
    async fn try_run(
        &mut self,
        run: &mut Run,
        ctx: &ToolContext,
        stats: &mut TurnStats,
    ) -> Result<bool, Stop> {
        let before = self.keep_before(&run.changes).await;
        let mut ctx = ctx.for_call(&run.call_id);
        ctx.unsandboxed = run.unsandboxed;
        ctx.unsandboxed_asks = !self.policy.skips_confirmations();
        let started = self.started.clone();
        let policy = self.host.policy_changes();
        let mut running = false;
        let output = self
            .race(async {
                if !run.checked.current(&policy.borrow()) {
                    return None;
                }
                started.record(&run.call_id);
                running = true;
                Some(run.tool.run(std::mem::take(&mut run.args), &ctx).await)
            })
            .await;
        // The tool can have finished even if its after_tool hook was interrupted.
        let outcome = match &output {
            Ok(Some(done)) => done.status,
            Ok(None) => return Ok(false),
            Err(_) => started
                .outcome_in_hook(&run.call_id)
                .unwrap_or(ToolOutcome::Error),
        };
        if let Some(edit) = run.edit.as_ref().filter(|_| running) {
            self.config.support.written(&edit.targets);
            // A competing write can itself cause an atomic edit to fail. A patch,
            // on the other hand, may have changed files before a failure or interrupt.
            if outcome == ToolOutcome::Ok || !edit.atomic {
                self.note_after(&before, outcome).await;
            }
        }
        if let Some(output) = output? {
            self.finish_run(&run.call_id, output, stats);
        }
        Ok(true)
    }

    async fn still_allowed(&mut self, run: &Run, ctx: &ToolContext) -> Result<bool, Stop> {
        let checked = &run.checked;
        if let Some(edit) = &run.edit {
            let files = written_files(Risk::Edit, checked.tool.paths(&run.args, ctx));
            let Some(now) = self.look_at(files).await? else {
                return Ok(false);
            };
            if !now.locked.is_empty() || now.targets != edit.targets {
                return Ok(false);
            }
        }
        Ok(checked.current(&self.policy))
    }
}
