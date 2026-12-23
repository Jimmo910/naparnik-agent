//! `[server_tools]` of one layer and after all the layers.

use serde::Deserialize;

/// `[server_tools]`: the policy for Naparnik's own tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerToolsSettings {
    /// Accepted without asking.
    pub auto_accept: Vec<String>,
    /// At most this many auto-accepts in a row; the next call is not auto-accepted. 0: no
    /// auto-accept at all (the ordinary question for every call).
    pub max_auto_accept_in_row: u32,
    /// Every other call is a question also with confirmations off. No setting: for an agent
    /// without server tools, whose questions are refused.
    pub always_ask: bool,
}

/// `[server_tools]` of one layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerToolsLayer {
    pub auto_accept: Option<Vec<String>>,
    pub max_auto_accept_in_row: Option<u32>,
}

impl ServerToolsLayer {
    pub(super) fn apply(&self, settings: &mut ServerToolsSettings) {
        if let Some(v) = &self.auto_accept {
            settings.auto_accept.clone_from(v);
        }
        if let Some(v) = self.max_auto_accept_in_row {
            settings.max_auto_accept_in_row = v;
        }
    }
}
