//! `[sessions]`: how long the session journals are kept.

use serde::Deserialize;

use super::DEFAULT_KEEP_DAYS;

/// `[sessions]`: the session journals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionsSettings {
    /// Journals older than this many days are removed on start (with their server conversations).
    pub keep_days: u32,
}

impl Default for SessionsSettings {
    fn default() -> Self {
        Self {
            keep_days: DEFAULT_KEEP_DAYS,
        }
    }
}

/// `[sessions]` of one layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionsLayer {
    pub keep_days: Option<u32>,
}
