//! The confirmations switch (`--yolo`): whether the user is asked at all.

use crate::config::PermissionMode;
use crate::text;

/// Whether the user is asked at all (`--yolo`, `[permissions] skip_all_confirmations`,
/// `NAPARNIK_YOLO`). A switch of the policy, not a mode: `/mode` keeps its four modes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Confirmations {
    /// Questions as the mode and the rules say.
    #[default]
    Normal,
    /// In `full-auto` nothing is asked; see the module docs.
    SkipAll,
}

/// The mode for the status lines: `full-auto, без подтверждений` while confirmations are off
/// ([`super::PermissionPolicy::skips_confirmations`]), otherwise the mode's name.
pub fn mode_label(mode: PermissionMode, confirmations: Confirmations) -> String {
    if skips_confirmations(mode, confirmations) {
        format!("{mode}, {}", text::NO_CONFIRMATIONS)
    } else {
        mode.to_string()
    }
}

/// Confirmations are off: the switch is on and the mode is `full-auto`.
pub(crate) fn skips_confirmations(mode: PermissionMode, confirmations: Confirmations) -> bool {
    confirmations == Confirmations::SkipAll && mode == PermissionMode::FullAuto
}
