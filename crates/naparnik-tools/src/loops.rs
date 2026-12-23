//! `loop_next` and `loop_stop`: the model paces a self-paced `/loop` (no interval) from inside
//! its turn. Both only record the decision in the session's [`LoopPace`]; the front end's
//! scheduler (`naparnik_core::loops`) takes it when the turn ends. They are offered to the
//! model only while a self-paced loop exists ([`Tool::offered`]) and answer with an error
//! outside a run of one. Read-only: they never ask. `goal_check` is the same for a turn of `/goal`:
//! the model's report whether the condition is met.

use std::sync::Arc;

use async_trait::async_trait;
use naparnik_core::loops::{LoopPace, PaceDecision, clamp_delay};
use naparnik_core::protocol::Risk;
use naparnik_core::tool::{RegistryError, Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use serde_json::{Value, json};

use crate::{model_text, text};

/// The `loop_next` tool.
#[derive(Debug, Clone)]
pub struct LoopNext {
    pace: LoopPace,
}

/// The `loop_stop` tool.
#[derive(Debug, Clone)]
pub struct LoopStop {
    pace: LoopPace,
}

impl LoopNext {
    pub const NAME: &'static str = "loop_next";

    pub fn new(pace: LoopPace) -> Self {
        Self { pace }
    }
}

impl LoopStop {
    pub const NAME: &'static str = "loop_stop";

    pub fn new(pace: LoopPace) -> Self {
        Self { pace }
    }
}

/// The `goal_check` tool.
#[derive(Debug, Clone)]
pub struct GoalCheck {
    pace: LoopPace,
}

impl GoalCheck {
    pub const NAME: &'static str = "goal_check";

    pub fn new(pace: LoopPace) -> Self {
        Self { pace }
    }
}

/// Registers `loop_next`, `loop_stop` and `goal_check` with the session's handle.
pub fn register_loop_tools(
    registry: &mut ToolRegistry,
    pace: &LoopPace,
) -> Result<(), RegistryError> {
    registry.register(Arc::new(LoopNext::new(pace.clone())))?;
    registry.register(Arc::new(LoopStop::new(pace.clone())))?;
    registry.register(Arc::new(GoalCheck::new(pace.clone())))
}

fn reason(args: &Value) -> String {
    args.get("reason")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// `delay_seconds` as asked: a non-negative whole number (a negative one counts as 0).
fn delay(args: &Value) -> Option<u64> {
    let value = args.get("delay_seconds")?;
    value
        .as_u64()
        .or_else(|| value.as_i64().map(|n| u64::try_from(n).unwrap_or(0)))
}

#[async_trait]
impl Tool for LoopNext {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: Self::NAME.into(),
            description: model_text::LOOP_NEXT_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "delay_seconds": {"type": "integer"},
                    "reason": {"type": "string"},
                },
                "required": ["delay_seconds", "reason"],
                "additionalProperties": false,
            }),
        }
    }

    fn offered(&self) -> bool {
        self.pace.offered()
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        text::loop_next_summary(delay(args).unwrap_or_default(), &reason(args))
    }

    async fn run(&self, args: Value, _ctx: &ToolContext) -> ToolOutput {
        let Some(asked) = delay(&args) else {
            return ToolOutput::error(model_text::LOOP_BAD_DELAY);
        };
        let used = clamp_delay(asked);
        if !self.pace.decide(PaceDecision::Next(used)) {
            return ToolOutput::error(model_text::LOOP_NOT_IN_RUN);
        }
        ToolOutput::ok(model_text::loop_next_ok(used.as_secs(), asked))
    }
}

#[async_trait]
impl Tool for LoopStop {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: Self::NAME.into(),
            description: model_text::LOOP_STOP_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "reason": {"type": "string"},
                },
                "required": ["reason"],
                "additionalProperties": false,
            }),
        }
    }

    fn offered(&self) -> bool {
        self.pace.offered()
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        reason(args)
    }

    async fn run(&self, args: Value, _ctx: &ToolContext) -> ToolOutput {
        if !self.pace.decide(PaceDecision::Stop(reason(&args))) {
            return ToolOutput::error(model_text::LOOP_NOT_IN_RUN);
        }
        ToolOutput::ok(model_text::LOOP_STOPPED)
    }
}

#[async_trait]
impl Tool for GoalCheck {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: Self::NAME.into(),
            description: model_text::GOAL_CHECK_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "met": {"type": "boolean"},
                    "reason": {"type": "string"},
                },
                "required": ["met", "reason"],
                "additionalProperties": false,
            }),
        }
    }

    fn offered(&self) -> bool {
        self.pace.goal_offered()
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        text::goal_check_summary(met(args), &reason(args))
    }

    async fn run(&self, args: Value, _ctx: &ToolContext) -> ToolOutput {
        let Some(met) = met(&args) else {
            return ToolOutput::error(model_text::GOAL_BAD_MET);
        };
        let reason = reason(&args);
        if !self.pace.decide(PaceDecision::Goal { met, reason }) {
            return ToolOutput::error(model_text::GOAL_NOT_IN_RUN);
        }
        ToolOutput::ok(if met {
            model_text::GOAL_MET
        } else {
            model_text::GOAL_NOT_MET
        })
    }
}

/// Only a real `true` or `false`: anything else is no report.
fn met(args: &Value) -> Option<bool> {
    args.get("met")?.as_bool()
}
