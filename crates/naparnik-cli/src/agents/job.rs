//! What one agent has to do, and as whom: a role, and maybe the file that describes the agent
//! ([`AgentFile`]). The file can take tools of its role away and never adds any.

use std::sync::Arc;

use naparnik_core::config::ServerToolsSettings;
use naparnik_core::display::sanitize;
use naparnik_core::protocol::ApprovalKind;
use naparnik_core::tool::{RegistryError, ToolRegistry};
use naparnik_core::workmate::{AgentFile, AgentRole};
use naparnik_tools::{CommandOutput, RunCommand};

use super::host::AgentHost;
use super::model_text;
use super::role::Role;

/// One assignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Job {
    /// One safe line.
    pub(super) title: String,
    pub(super) task: String,
    pub(super) role: Role,
    /// The file that describes the agent.
    pub(super) file: Option<Arc<AgentFile>>,
}

/// The roles a file may name, each with every client tool it can give: those for 1C too, so
/// that a file of the user is no problem in a project without 1C.
pub(crate) fn roles() -> Vec<AgentRole> {
    let tools = |role: Role| {
        let all = role.registry(None, Some(Vec::new()));
        all.map(|tools| tools.names()).unwrap_or_default()
    };
    Role::ALL
        .into_iter()
        .map(|role| AgentRole {
            name: role.name(),
            tools: tools(role),
        })
        .collect()
}

impl Job {
    /// The agent in its questions and warnings: its title, after its name if it has one.
    pub(super) fn called(&self) -> String {
        match &self.file {
            Some(file) => format!("{}: {}", sanitize(&file.name), self.title),
            None => self.title.clone(),
        }
    }

    /// The only tools the agent gets; `None`: those of its role.
    fn only(&self) -> Option<&[String]> {
        self.file.as_ref()?.tools.as_deref()
    }

    /// `command_output` goes with `run_command`, whatever a list says about it.
    pub(super) fn tools(&self, host: &AgentHost) -> Result<ToolRegistry, RegistryError> {
        let mut tools = self.role.tools(host)?;
        if let Some(only) = self.only() {
            tools.retain(|name| {
                let reads_output = name == CommandOutput::NAME;
                let listed = if reads_output { RunCommand::NAME } else { name };
                only.iter().any(|tool| tool == listed)
            });
        }
        Ok(tools)
    }

    /// A list of tools is the whole list: no server tools, also with confirmations off.
    pub(super) fn server_tools(&self, host: &AgentHost) -> ServerToolsSettings {
        if self.only().is_none() {
            return self.role.server_tools(host);
        }
        ServerToolsSettings {
            auto_accept: Vec::new(),
            max_auto_accept_in_row: 0,
            always_ask: true,
        }
    }

    /// The refusal of a question the user is not asked; `None`: ask.
    pub(super) fn refusal(&self, kind: ApprovalKind) -> Option<&'static str> {
        let server = matches!(
            kind,
            ApprovalKind::ServerTool | ApprovalKind::ServerToolLimit
        );
        if server && self.only().is_some() {
            return Some(model_text::NOT_LISTED);
        }
        self.role.refusal(kind)
    }

    /// The program's words about the role, then the quoted ones of the file.
    pub(super) fn instruction(&self) -> String {
        let role = self.role.instruction();
        match &self.file {
            Some(file) => format!("{role}\n\n{}", file.for_model()),
            None => role,
        }
    }
}
