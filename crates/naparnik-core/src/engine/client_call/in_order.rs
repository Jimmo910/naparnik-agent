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
use crate::protocol::Risk;
use crate::tool::{Tool, ToolContext, ToolOutcome};

/// A client call after the look at all calls of its message.
pub(in crate::engine) enum Planned {
    Allowed(Run),
    /// Decided when its turn comes ([`Tool::waits_for_earlier`]).
    Later(ToolCall, Arc<dyn Tool>),
}

/// The inputs to the permission decision.
pub(in crate::engine) struct CheckedCall {
    pub(super) call: ToolCall,
    /// Without the hooks.
    pub(super) tool: Arc<dyn Tool>,
    pub(super) mode: PermissionMode,
    /// For edits, the files to change with links followed.
    pub(super) targets: Option<Vec<PathBuf>>,
}

impl State {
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
                let Some(CheckedCall { call, tool, .. }) = run.ordered else {
                    break;
                };
                next = self
                    .decide_effect(&call, tool, run.args, ctx, stats)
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
        let output = self
            .race(async {
                if let Some(call) = &run.ordered
                    && call.mode != policy.borrow().mode()
                {
                    return None;
                }
                started.record(&run.call_id);
                Some(run.tool.run(std::mem::take(&mut run.args), &ctx).await)
            })
            .await?;
        let Some(output) = output else {
            return Ok(false);
        };
        if let Some(edit) = &run.ordered
            && let Some(targets) = &edit.targets
        {
            self.config.support.written(targets);
            // A competing write can itself cause an atomic edit to fail. A patch,
            // on the other hand, may have changed some of its files before failing.
            let atomic = matches!(edit.call.name.as_str(), "edit_file" | "write_file");
            if output.status == ToolOutcome::Ok || !atomic {
                self.note_after(&before, output.status).await;
            }
        }
        self.finish_run(&run.call_id, output, stats);
        Ok(true)
    }

    async fn still_allowed(&mut self, run: &Run, ctx: &ToolContext) -> Result<bool, Stop> {
        let Some(checked) = &run.ordered else {
            return Ok(true);
        };
        if let Some(targets) = &checked.targets {
            let files = written_files(Risk::Edit, checked.tool.paths(&run.args, ctx));
            let now = self.look_at(files).await?;
            if !now.locked.is_empty() || now.targets != *targets {
                return Ok(false);
            }
        }
        Ok(self.policy.mode() == checked.mode)
    }
}
