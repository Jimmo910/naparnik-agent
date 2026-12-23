//! `update_plan`: the model's work plan, shown by the front end.
//!
//! Arguments: `{ explanation?: string, plan: [{ step: string, status: pending|in_progress|completed }] }`.
//! A valid call emits one `Event::PlanUpdated` and returns `ok`; invalid input returns an error
//! and emits nothing. Several steps `in_progress` at once are allowed.

use async_trait::async_trait;
use naparnik_core::protocol::{Event, PlanItem, PlanStatus, Risk};
use naparnik_core::tool::{Tool, ToolContext, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use crate::command::model_text;
use crate::text;

/// The `update_plan` tool.
#[derive(Debug, Clone, Copy, Default)]
pub struct UpdatePlan;

impl UpdatePlan {
    pub const NAME: &'static str = "update_plan";
}

fn parse_status(value: Option<&Value>) -> Option<PlanStatus> {
    match value?.as_str()? {
        "pending" => Some(PlanStatus::Pending),
        "in_progress" => Some(PlanStatus::InProgress),
        "completed" => Some(PlanStatus::Completed),
        _ => None,
    }
}

fn parse(args: &Value) -> Result<(Option<String>, Vec<PlanItem>), String> {
    let explanation = match args.get("explanation") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(model_text::PLAN_BAD_EXPLANATION.to_owned()),
    };
    let steps = args
        .get("plan")
        .and_then(Value::as_array)
        .ok_or(model_text::PLAN_NOT_ARRAY)?;
    let mut items = Vec::with_capacity(steps.len());
    for (index, entry) in steps.iter().enumerate() {
        let Some(entry) = entry.as_object() else {
            return Err(model_text::plan_item_not_object(index));
        };
        let step = entry
            .get("step")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| model_text::plan_empty_step(index))?;
        let status =
            parse_status(entry.get("status")).ok_or_else(|| model_text::plan_bad_status(index))?;
        items.push(PlanItem {
            step: step.to_owned(),
            status,
        });
    }
    Ok((explanation, items))
}

#[async_trait]
impl Tool for UpdatePlan {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: Self::NAME.into(),
            description: model_text::PLAN_DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "explanation": {"type": "string"},
                    "plan": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "step": {"type": "string"},
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "completed"],
                                },
                            },
                            "required": ["step", "status"],
                            "additionalProperties": false,
                        },
                    },
                },
                "required": ["plan"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        let steps = args
            .get("plan")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        text::plan_summary(steps)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        match parse(&args) {
            Ok((explanation, items)) => {
                ctx.emit(Event::PlanUpdated { explanation, items });
                ToolOutput::ok(model_text::PLAN_OK)
            }
            Err(message) => ToolOutput::error(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use naparnik_core::tool::ToolOutcome;
    use tokio::sync::mpsc;

    use super::*;

    fn ctx_with_events() -> (ToolContext, mpsc::UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut ctx = ToolContext::new(PathBuf::from("/p"), PathBuf::from("/p"));
        ctx.events = Some(tx);
        (ctx, rx)
    }

    #[tokio::test]
    async fn valid_plan_emits_exactly_one_event() {
        let (ctx, mut rx) = ctx_with_events();
        let out = UpdatePlan
            .run(
                json!({
                    "explanation": "нашёл причину",
                    "plan": [
                        {"step": "Найти ошибку", "status": "completed"},
                        {"step": " Исправить ", "status": "in_progress"},
                        {"step": "Проверить", "status": "in_progress"},
                        {"step": "Отчитаться", "status": "pending"},
                    ],
                }),
                &ctx,
            )
            .await;
        assert_eq!(out, ToolOutput::ok("ok"));
        let event = rx.try_recv().unwrap();
        assert_eq!(
            event,
            Event::PlanUpdated {
                explanation: Some("нашёл причину".into()),
                items: vec![
                    PlanItem {
                        step: "Найти ошибку".into(),
                        status: PlanStatus::Completed
                    },
                    PlanItem {
                        step: "Исправить".into(),
                        status: PlanStatus::InProgress
                    },
                    PlanItem {
                        step: "Проверить".into(),
                        status: PlanStatus::InProgress
                    },
                    PlanItem {
                        step: "Отчитаться".into(),
                        status: PlanStatus::Pending
                    },
                ],
            }
        );
        assert!(rx.try_recv().is_err(), "only one event");
    }

    #[tokio::test]
    async fn explanation_is_optional() {
        let (ctx, mut rx) = ctx_with_events();
        let out = UpdatePlan
            .run(json!({"plan": [{"step": "a", "status": "pending"}]}), &ctx)
            .await;
        assert_eq!(out.status, ToolOutcome::Ok);
        assert!(matches!(
            rx.try_recv().unwrap(),
            Event::PlanUpdated {
                explanation: None,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn invalid_input_is_an_error_without_event() {
        let cases = [
            (
                json!({"plan": [{"step": "a", "status": "done"}]}),
                "step 1: the status field",
            ),
            (
                json!({"plan": [{"step": "a", "status": "pending"}, {"step": "", "status": "pending"}]}),
                "step 2: the step field",
            ),
            (
                json!({"plan": [{"status": "pending"}]}),
                "step 1: the step field",
            ),
            (json!({"plan": ["a"]}), "step 1: an object"),
            (json!({"plan": "a"}), "the plan argument"),
            (json!({}), "the plan argument"),
            (
                json!({"explanation": 1, "plan": []}),
                "the explanation argument",
            ),
        ];
        for (args, expected) in cases {
            let (ctx, mut rx) = ctx_with_events();
            let out = UpdatePlan.run(args.clone(), &ctx).await;
            assert_eq!(out.status, ToolOutcome::Error, "{args}");
            assert!(out.text.starts_with(expected), "{args}: {}", out.text);
            assert!(rx.try_recv().is_err(), "no event for {args}");
        }
    }

    #[test]
    fn spec_and_risk() {
        let ctx = ToolContext::new(PathBuf::from("/p"), PathBuf::from("/p"));
        let spec = UpdatePlan.spec();
        assert_eq!(spec.name, "update_plan");
        assert_eq!(
            spec.parameters["properties"]["plan"]["items"]["properties"]["status"]["enum"],
            json!(["pending", "in_progress", "completed"])
        );
        let args = json!({"plan": [{"step": "a", "status": "pending"}]});
        assert_eq!(UpdatePlan.risk(&args, &ctx), Risk::ReadOnly);
        assert_eq!(UpdatePlan.summary(&args, &ctx), "план: шагов 1");
    }
}
