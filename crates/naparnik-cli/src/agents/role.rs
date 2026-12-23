//! What an agent of a role is given: its tools, its policy, its instruction.

use std::sync::Arc;

use naparnik_core::background::Background;
use naparnik_core::config::ServerToolsSettings;
use naparnik_core::onec::OnecRoot;
use naparnik_core::permissions::{Confirmations, PermissionPolicy};
use naparnik_core::protocol::ApprovalKind;
use naparnik_core::tool::{RegistryError, ToolRegistry};
use naparnik_tools::fs::{Glob, Grep, ListDir, ReadFile};
use naparnik_tools::{Checks, CommandOutput, SessionCommand};

use super::host::AgentHost;
use super::model_text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// Reads and searches the project, changes nothing.
    Research,
    /// Runs commands in the project itself and reports; no tools for editing.
    Run,
    /// Changes files and runs commands in a copy of the project; the result is a patch.
    Code,
}

impl Role {
    /// Every role, in the order of the schema of `run_agent`.
    pub(super) const ALL: [Self; 3] = [Self::Research, Self::Run, Self::Code];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Research => "research",
            Self::Run => "run",
            Self::Code => "code",
        }
    }

    /// What the role is for, in the schema of `run_agent`.
    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Research => model_text::RESEARCH_ROLE,
            Self::Run => model_text::RUN_ROLE,
            Self::Code => model_text::CODE_ROLE,
        }
    }

    pub(super) fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.name() == name)
    }

    /// The agent's tools; never `run_agent` (no agents of agents).
    pub(super) fn tools(self, host: &AgentHost) -> Result<ToolRegistry, RegistryError> {
        let onec = (!host.onec_roots.is_empty()).then(|| host.onec_roots.clone());
        self.registry(Some(Arc::clone(&host.checks)), onec)
    }

    /// `onec`: the 1C roots; `None`: without the 1C tools.
    pub(super) fn registry(
        self,
        checks: Option<Arc<Checks>>,
        onec: Option<Vec<OnecRoot>>,
    ) -> Result<ToolRegistry, RegistryError> {
        let mut tools = ToolRegistry::new();
        match self {
            Self::Research | Self::Run => {
                tools.register(Arc::new(ReadFile))?;
                tools.register(Arc::new(ListDir))?;
                tools.register(Arc::new(Glob))?;
                tools.register(Arc::new(Grep))?;
            }
            Self::Code => {
                naparnik_tools::register_file_tools_with_checks(&mut tools, checks)?;
            }
        }
        if self != Self::Research {
            // The agent's own, gone with its tools.
            let outputs = Background::default();
            let command = SessionCommand::foreground_only(outputs.clone());
            tools.register(Arc::new(command))?;
            tools.register(Arc::new(CommandOutput::new(outputs)))?;
        }
        if let Some(roots) = onec {
            naparnik_tools::register_onec_tools(&mut tools, roots)?;
        }
        Ok(tools)
    }

    /// The agent's policy, from a copy of the session's.
    pub(super) fn policy(self, session: PermissionPolicy) -> PermissionPolicy {
        match self {
            // With confirmations off the engine accepts server tools without asking, and these
            // must be refused. For the reading tools the switch only means a question about a
            // path outside the project.
            Self::Research => session.with_confirmations(Confirmations::Normal),
            Self::Run | Self::Code => session,
        }
    }

    /// Which server tools the engine accepts without a question.
    pub(super) fn server_tools(self, host: &AgentHost) -> ServerToolsSettings {
        match self {
            Self::Research => ServerToolsSettings {
                auto_accept: Vec::new(),
                max_auto_accept_in_row: 0,
                always_ask: false,
            },
            Self::Run | Self::Code => host.server_tools.clone(),
        }
    }

    /// The refusal of a question the user is not asked; `None`: ask.
    pub(super) fn refusal(self, kind: ApprovalKind) -> Option<&'static str> {
        match (self, kind) {
            (Self::Research, ApprovalKind::ServerTool | ApprovalKind::ServerToolLimit) => {
                Some(model_text::NO_SERVER_TOOLS)
            }
            _ => None,
        }
    }

    pub(super) fn instruction(self) -> String {
        let own = match self {
            Self::Research => model_text::RESEARCH_INSTRUCTION,
            Self::Run => model_text::RUN_INSTRUCTION,
            Self::Code => model_text::CODE_INSTRUCTION,
        };
        format!("{own}\n{}", model_text::MEASURE)
    }
}
