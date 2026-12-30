//! Keep a missing percentage distinct from zero for external consumers. Existing callers
//! of `budget` still get the same defaults as when deserializing a `Budget` directly.

use std::sync::Arc;

use reqwest::Method;
use serde::Deserialize;

use super::Client;
use crate::{ApiError, Budget, BudgetLimit, BudgetLimits};

pub(super) type Observer = Arc<dyn Fn(&Budget) + Send + Sync>;

impl Client {
    /// `GET /budget`.
    pub async fn budget(&self) -> Result<Budget, ApiError> {
        let limits = self.read_budget().await?;
        if let Some(observe) = &self.on_budget {
            observe(&limits.budget(None));
        }
        Ok(limits.budget(Some(0.0)))
    }

    /// Direct reading for a caller that publishes the measurement itself. Skips the observer
    /// and omits any limit whose percentage is missing.
    pub async fn measured_budget(&self) -> Result<Budget, ApiError> {
        Ok(self.read_budget().await?.budget(None))
    }

    async fn read_budget(&self) -> Result<Limits, ApiError> {
        let bytes = self
            .call(Method::GET, self.url(&["budget"], &[]), None)
            .await?;
        Ok(self.parse::<Reply>(&bytes)?.limits.unwrap_or_default())
    }
}

#[derive(Deserialize)]
struct Reply {
    limits: Option<Limits>,
}

#[derive(Default, Deserialize)]
struct Limits {
    sliding_5h: Option<Limit>,
    weekly: Option<Limit>,
}

#[derive(Deserialize)]
struct Limit {
    used_percent: Option<f64>,
    resets_at: Option<String>,
}

impl Limits {
    fn budget(&self, missing: Option<f64>) -> Budget {
        let limit = |raw: &Limit| {
            Some(BudgetLimit {
                used_percent: raw.used_percent.or(missing)?,
                resets_at: raw.resets_at.clone(),
            })
        };
        Budget {
            limits: BudgetLimits {
                sliding_5h: self.sliding_5h.as_ref().and_then(limit),
                weekly: self.weekly.as_ref().and_then(limit),
            },
        }
    }
}
