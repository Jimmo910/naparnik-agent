//! An unprefixed annotation in the tool's unified diff, never file content.

pub(super) const MORE: &str = "… [changed lines not fully shown: ";
pub(super) const PARTIAL: &str = " partially shown at diff lines ";
pub const HIDDEN_IN_CUT: &str = "omitted text contains invisible or control characters";
