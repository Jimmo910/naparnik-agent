//! Permission mode and confirmations for a new or resumed session.

use naparnik_core::config::PermissionMode;
use naparnik_core::permissions::Confirmations;

use super::{Opened, Setup};
use crate::context::Context;
use crate::text;

/// Without an override, keep the saved mode up to the limit set by the configuration.
/// The second value is the warning to print when the saved mode was narrowed.
pub(super) fn effective_mode(
    explicit: Option<PermissionMode>,
    saved: Option<PermissionMode>,
    configured: PermissionMode,
) -> (PermissionMode, Option<String>) {
    match (explicit, saved) {
        (Some(mode), _) => (mode, None),
        (None, Some(saved)) if saved.is_wider_than(configured) => (
            configured,
            Some(format!(
                "{} {saved} {} {configured}",
                text::SESSION_MODE_WIDER,
                text::SESSION_MODE_WIDER_USED
            )),
        ),
        (None, Some(saved)) => (saved, None),
        (None, None) => (configured, None),
    }
}

/// The confirmations switch: off by `--yolo`, `[permissions] skip_all_confirmations` of the user
/// file or `NAPARNIK_YOLO` (never by the project file, see `naparnik_core::config`). The switch
/// has effect only while the mode is `full-auto`, including after a later `/mode full-auto`.
pub(crate) fn confirmations(yolo: bool, skip_all_setting: bool) -> Confirmations {
    if yolo || skip_all_setting {
        Confirmations::SkipAll
    } else {
        Confirmations::Normal
    }
}

/// A saved plan survives the skip setting. Only command-line flags can override it.
/// `NAPARNIK_MODE` is part of the configured limit in [`effective_mode`].
fn mode_override(ctx: &Context, setup: Setup, opened: &Opened) -> Option<PermissionMode> {
    let plan = opened.saved_mode == Some(PermissionMode::Plan);
    let full_auto = setup.yolo || (ctx.config.settings.skip_all_confirmations && !plan);
    setup.mode.or(full_auto.then_some(PermissionMode::FullAuto))
}

/// The starting mode, its confirmations switch and whether to show the saved plan hint.
pub(super) fn session_mode(
    ctx: &Context,
    setup: Setup,
    opened: &mut Opened,
) -> (PermissionMode, Confirmations, bool) {
    let settings = &ctx.config.settings;
    let confirmations = confirmations(setup.yolo, settings.skip_all_confirmations);
    let explicit = mode_override(ctx, setup, opened);
    let (mode, narrowed) = effective_mode(explicit, opened.saved_mode, settings.mode);
    opened.warnings.extend(narrowed);
    if confirmations == Confirmations::SkipAll && mode == PermissionMode::FullAuto {
        opened.warnings.insert(0, text::YOLO_WARNING.to_owned());
    }
    let resumed_plan = mode == PermissionMode::Plan && opened.saved_mode == Some(mode);
    (mode, confirmations, resumed_plan)
}
