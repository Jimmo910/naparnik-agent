//! The permission mode of client tools (`docs/ARCHITECTURE.md` §3.2 "Разрешения").

use serde::Deserialize;

/// What client tools may do without asking (`docs/ARCHITECTURE.md` §3.2 "Разрешения").
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, serde::Serialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    /// Read only.
    Plan,
    /// Read; ask for edits, commands and anything outside the project.
    #[default]
    Ask,
    /// Read and edit the project; ask for commands.
    AutoEdit,
    /// Read, edit, run commands; ask only outside the project.
    FullAuto,
}

impl PermissionMode {
    /// All modes, from the most to the least restrictive.
    pub const ALL: [Self; 4] = [Self::Plan, Self::Ask, Self::AutoEdit, Self::FullAuto];

    /// The name used in settings and on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Ask => "ask",
            Self::AutoEdit => "auto-edit",
            Self::FullAuto => "full-auto",
        }
    }

    /// Parses `plan`, `ask`, `auto-edit`, `full-auto`.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s.trim())
    }

    /// How much the mode allows without asking: plan < ask < auto-edit < full-auto. The one
    /// ordering every "may not widen" check uses (an untrusted project file, a resumed
    /// session's saved mode).
    pub fn width(self) -> u8 {
        match self {
            Self::Plan => 0,
            Self::Ask => 1,
            Self::AutoEdit => 2,
            Self::FullAuto => 3,
        }
    }

    /// `true` when `self` allows more than `other` ([`PermissionMode::width`]).
    pub fn is_wider_than(self, other: Self) -> bool {
        self.width() > other.width()
    }
}

impl std::fmt::Display for PermissionMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
