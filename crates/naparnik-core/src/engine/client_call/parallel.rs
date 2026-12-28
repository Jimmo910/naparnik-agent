//! Parallel reads and agent starts. Reconsider a read that needs a fresh
//! decision after the batch, before the ordered calls.

use futures_util::StreamExt;

use super::{Planned, Run, State, Stop, ToolContext, TurnStats};
use crate::engine::MAX_PARALLEL_READS;

impl State {
    pub(in crate::engine) async fn run_parallel(
        &mut self,
        runs: Vec<Run>,
        ctx: &ToolContext,
        stats: &mut TurnStats,
    ) -> Result<Vec<Planned>, Stop> {
        let started = self.started.clone();
        let policy = self.host.policy_changes();
        let batch = futures_util::stream::iter(runs.into_iter().map(|run| {
            let (started, policy) = (&started, &policy);
            let mut ctx = ctx.for_call(&run.call_id);
            ctx.unsandboxed = run.unsandboxed;
            async move {
                if !run.checked.current(&policy.borrow()) {
                    return Err(run);
                }
                run.checked.prepare(&mut ctx);
                ctx.unsandboxed_asks = !policy.borrow().skips_confirmations();
                started.record(&run.call_id);
                let output = run.tool.run(run.args, &ctx).await;
                Ok((run.call_id, output))
            }
        }))
        .buffer_unordered(MAX_PARALLEL_READS);
        let mut batch = std::pin::pin!(batch);
        let mut remaining = Vec::new();
        while let Some(result) = self.race(batch.next()).await? {
            match result {
                Ok((id, output)) => self.finish_run(&id, output, stats),
                Err(run) => remaining.push(Planned::Allowed(run)),
            }
        }
        Ok(remaining)
    }
}
