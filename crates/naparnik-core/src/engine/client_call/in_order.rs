//! The calls of a message that run one after another. All calls are decided before any of them
//! runs, so what an edit would change is looked at again right before it does: a call that ran
//! since (a patch with a link in it, a new support file) or the user may have changed what its
//! paths mean. The decision holds for the files and the locks it was made about; otherwise the
//! call is decided again, with a question or a refusal.

use std::path::PathBuf;
use std::sync::Arc;

use naparnik_api::ToolCall;

use super::{Run, State, Stop, TurnStats, parse_arguments, written_files};
use crate::protocol::Risk;
use crate::tool::{Tool, ToolContext, ToolOutcome};

/// A client call after the look at all calls of its message.
pub(in crate::engine) enum Planned {
    Allowed(Run),
    /// Decided when its turn comes ([`Tool::waits_for_earlier`]).
    Later(ToolCall, Arc<dyn Tool>),
}

/// An edit as it was decided.
pub(in crate::engine) struct Edit {
    pub(super) call: ToolCall,
    /// Without the hooks.
    pub(super) tool: Arc<dyn Tool>,
    /// The files it was to change, with the links followed.
    pub(super) targets: Vec<PathBuf>,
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
            let run = match planned {
                Planned::Allowed(run) => Some(run),
                Planned::Later(call, tool) => self.decide_client(&call, tool, ctx, stats).await?,
            };
            let Some(run) = run else {
                continue;
            };
            let Some(run) = self.still_allowed(run, ctx, stats).await? else {
                continue;
            };
            let before = self.keep_before(&run.changes).await;
            let mut ctx = ctx.for_call(&run.call_id);
            ctx.unsandboxed = run.unsandboxed;
            let started = self.started.clone();
            let output = self
                .race(async {
                    started.record(&run.call_id);
                    run.tool.run(run.args, &ctx).await
                })
                .await?;
            if let Some(edit) = &run.edit {
                self.config.support.written(&edit.targets);
                // A competing write can itself cause an atomic edit to fail. A patch,
                // on the other hand, may have changed some of its files before failing.
                let atomic = matches!(edit.call.name.as_str(), "edit_file" | "write_file");
                if output.status == ToolOutcome::Ok || !atomic {
                    self.note_after(&before, output.status).await;
                }
            }
            self.finish_run(&run.call_id, output, stats);
        }
        Ok(())
    }

    /// `run` once its decision is about what it would change now.
    async fn still_allowed(
        &mut self,
        mut run: Run,
        ctx: &ToolContext,
        stats: &mut TurnStats,
    ) -> Result<Option<Run>, Stop> {
        // The answer to a question may take long: after it, once more.
        while let Some(edit) = &run.edit {
            let files = written_files(Risk::Edit, edit.tool.paths(&run.args, ctx));
            let now = self.look_at(files).await?;
            if now.locked.is_empty() && now.targets == edit.targets {
                break;
            }
            let (call, tool) = (edit.call.clone(), Arc::clone(&edit.tool));
            let again = self.decide_effect(&call, tool, run.args, ctx, stats);
            match again.await? {
                Some(again) => run = again,
                None => return Ok(None),
            }
        }
        Ok(Some(run))
    }
}
