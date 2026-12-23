//! The limit of a `/review` turn ([`crate::prompts::only_reads`]): no call that edits files and
//! no MCP tool runs, whatever the mode and the rules allow. Commands, also those of agents, go by
//! the mode as in any turn.

use crate::engine::State;
use crate::permissions::PolicyDecision;
use crate::protocol::Risk;
use crate::refusal::DenyReason;
use crate::tool::{PathAccess, is_mcp_tool};

impl State {
    /// The policy's decision on a client call, narrowed in a turn that only reads.
    pub(super) fn decide_call(
        &self,
        tool: &str,
        risk: Risk,
        summary: &str,
        paths: &[PathAccess],
    ) -> PolicyDecision {
        let decision = self
            .policy
            .decide(tool, risk, summary, paths, &self.config.cwd);
        let refused = self.host.only_reads && may_change(tool, risk, paths);
        if refused && !matches!(decision, PolicyDecision::Deny { .. }) {
            return PolicyDecision::Deny {
                reason: DenyReason::ReviewReadOnly,
            };
        }
        decision
    }
}

fn may_change(tool: &str, risk: Risk, paths: &[PathAccess]) -> bool {
    is_mcp_tool(tool)
        || matches!(risk, Risk::Edit | Risk::Network)
        || paths.iter().any(|p| matches!(p, PathAccess::Write(_)))
}
