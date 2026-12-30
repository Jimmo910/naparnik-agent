//! `[budget]`, `[compact]` and `[loop]`: limits of the key's use, of the context and of the loops
//! of a session.

use serde::Deserialize;

use super::{
    CompactSettings, DEFAULT_BUDGET_STOP_PERCENT, DEFAULT_BUDGET_WARN_PERCENT,
    DEFAULT_COMPACT_THRESHOLD, Percent, Ratio,
};

impl Default for CompactSettings {
    fn default() -> Self {
        Self {
            auto: true,
            auto_threshold: Ratio(DEFAULT_COMPACT_THRESHOLD),
        }
    }
}

/// Default of `loop.max_loops`.
pub const DEFAULT_MAX_LOOPS: usize = 5;
/// Default of `loop.max_runs`.
pub const DEFAULT_MAX_LOOP_RUNS: u32 = 50;
/// Default of `loop.max_age_hours`.
pub const DEFAULT_MAX_LOOP_AGE_HOURS: u64 = 24;

/// `[budget]`: when to warn about and stop at the key's limits (5 hours, week).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetSettings {
    /// One warning per limit per session when its use reaches this.
    pub warn_percent: Percent,
    /// At or above this, the next turn needs a confirmation (`exec`: a refusal, exit code 3).
    pub stop_percent: Percent,
}

impl Default for BudgetSettings {
    fn default() -> Self {
        Self {
            warn_percent: Percent(DEFAULT_BUDGET_WARN_PERCENT),
            stop_percent: Percent(DEFAULT_BUDGET_STOP_PERCENT),
        }
    }
}

/// `[budget]` of one layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetLayer {
    pub warn_percent: Option<Percent>,
    pub stop_percent: Option<Percent>,
}

impl BudgetLayer {
    pub(super) fn apply(&self, settings: &mut BudgetSettings) {
        if let Some(v) = self.warn_percent {
            settings.warn_percent = v;
        }
        if let Some(v) = self.stop_percent {
            settings.stop_percent = v;
        }
    }
}

/// `[compact]` of one layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactLayer {
    pub auto: Option<bool>,
    pub auto_threshold: Option<Ratio>,
}

impl CompactLayer {
    pub(super) fn apply(&self, settings: &mut CompactSettings) {
        if let Some(v) = self.auto {
            settings.auto = v;
        }
        if let Some(v) = self.auto_threshold {
            settings.auto_threshold = v;
        }
    }
}

/// `[loop]`: the limits of `/loop` in a session (`crate::loops`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopSettings {
    /// Loops at once in a session.
    pub max_loops: usize,
    /// Runs of one loop.
    pub max_runs: u32,
    /// Hours a loop may live.
    pub max_age_hours: u64,
}

impl Default for LoopSettings {
    fn default() -> Self {
        Self {
            max_loops: DEFAULT_MAX_LOOPS,
            max_runs: DEFAULT_MAX_LOOP_RUNS,
            max_age_hours: DEFAULT_MAX_LOOP_AGE_HOURS,
        }
    }
}

/// `[loop]` of one layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoopLayer {
    pub max_loops: Option<usize>,
    pub max_runs: Option<u32>,
    pub max_age_hours: Option<u64>,
}

impl LoopLayer {
    pub(super) fn apply(&self, settings: &mut LoopSettings) {
        if let Some(v) = self.max_loops {
            settings.max_loops = v;
        }
        if let Some(v) = self.max_runs {
            settings.max_runs = v;
        }
        if let Some(v) = self.max_age_hours {
            settings.max_age_hours = v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::SettingsLayer;
    use super::*;

    #[test]
    fn the_loop_section_is_read_and_applied() {
        let layer: SettingsLayer =
            toml::from_str("[loop]\nmax_loops = 2\nmax_runs = 7\nmax_age_hours = 3\n").unwrap();
        let mut settings = LoopSettings::default();
        assert_eq!(
            (
                settings.max_loops,
                settings.max_runs,
                settings.max_age_hours
            ),
            (5, 50, 24)
        );
        layer.loops.unwrap().apply(&mut settings);
        assert_eq!(
            settings,
            LoopSettings {
                max_loops: 2,
                max_runs: 7,
                max_age_hours: 3
            }
        );
        assert!(toml::from_str::<SettingsLayer>("[loop]\nmax_loop = 2\n").is_err());
    }
}
