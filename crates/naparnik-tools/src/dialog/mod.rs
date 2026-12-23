//! `present_plan` and `ask_user`: the model asks the user ([`UserQuestion`]). Only for a session
//! with a user interface: they are registered apart from the other tools, so neither `exec` nor an
//! agent has them.
//!
//! What the model writes is cleaned here: characters that move the cursor or hide text are
//! removed, lengths are limited. A plan is never cut (the user must approve all of it): a longer
//! one is an error.

mod model_text;
mod text;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use naparnik_core::config::PermissionMode;
use naparnik_core::display::{paragraph, strip};
use naparnik_core::engine::ToolQuestion;
use naparnik_core::protocol::{Decision, Risk};
use naparnik_core::tool::{RegistryError, Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_core::user_question::{QuestionOption, UserQuestion};
use serde_json::{Value, json};

const PLAN_CHARS: usize = 20_000;
const QUESTION_CHARS: usize = 500;
const LABEL_CHARS: usize = 80;
const DESCRIPTION_CHARS: usize = 160;
const OPTIONS: std::ops::RangeInclusive<usize> = 2..=4;
/// Characters of a summary (the line of the call on the screen).
const SUMMARY_CHARS: usize = 80;

/// Registers `ask_user` and `present_plan`.
pub fn register_dialog_tools(registry: &mut ToolRegistry) -> Result<(), RegistryError> {
    registry.register(Arc::new(AskUser))?;
    registry.register(Arc::new(PresentPlan::default()))
}

/// The text of `value` without the characters a terminal must not get.
fn clean(value: Option<&Value>) -> String {
    let text = value.and_then(Value::as_str).unwrap_or_default();
    strip(text).trim().to_owned()
}

/// The `present_plan` tool: offered in the `plan` mode only.
#[derive(Debug, Default)]
pub struct PresentPlan {
    in_plan_mode: AtomicBool,
}

impl PresentPlan {
    pub const NAME: &'static str = "present_plan";
}

#[async_trait]
impl Tool for PresentPlan {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: Self::NAME.into(),
            description: model_text::PRESENT_PLAN.into(),
            parameters: json!({
                "type": "object",
                "properties": {"plan": {"type": "string"}},
                "required": ["plan"],
                "additionalProperties": false,
            }),
        }
    }

    fn offered(&self) -> bool {
        self.in_plan_mode.load(Ordering::Relaxed)
    }

    fn mode_changed(&self, mode: PermissionMode) {
        let plan = mode == PermissionMode::Plan;
        self.in_plan_mode.store(plan, Ordering::Relaxed);
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    /// The first line of the plan.
    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        let plan = clean(args.get("plan"));
        let first = plan.lines().next().unwrap_or_default();
        paragraph(first.trim_start_matches('#'), SUMMARY_CHARS)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if !self.offered() {
            return ToolOutput::error(model_text::NOT_IN_PLAN_MODE);
        }
        let plan = clean(args.get("plan"));
        if plan.is_empty() {
            return ToolOutput::error(model_text::EMPTY_PLAN);
        }
        if plan.chars().count() > PLAN_CHARS {
            return ToolOutput::error(model_text::plan_too_long(PLAN_CHARS));
        }
        let question = ToolQuestion::of_model(UserQuestion::Plan { plan });
        match ctx.ask_user(question).await {
            Decision::ApprovePlan { mode } => {
                ToolOutput::ok(model_text::approved(mode)).with_display(text::approved(mode))
            }
            Decision::Deny {
                comment: Some(comment),
            } => ToolOutput::ok(model_text::rework(&comment)).with_display(text::rework(&comment)),
            _ => ToolOutput::ok(model_text::NOT_APPROVED).with_display(text::NOT_APPROVED),
        }
    }
}

/// The `ask_user` tool.
#[derive(Debug, Clone, Copy, Default)]
pub struct AskUser;

impl AskUser {
    pub const NAME: &'static str = "ask_user";
}

/// The question of the call, or what is wrong with it.
fn parse_choice(args: &Value) -> Result<UserQuestion, String> {
    let question = paragraph(&clean(args.get("question")), QUESTION_CHARS);
    if question.is_empty() {
        return Err(model_text::EMPTY_QUESTION.to_owned());
    }
    let options: Vec<QuestionOption> = args
        .get("options")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|option| QuestionOption {
            label: paragraph(&clean(option.get("label")), LABEL_CHARS),
            description: paragraph(&clean(option.get("description")), DESCRIPTION_CHARS),
        })
        .collect();
    if !OPTIONS.contains(&options.len()) {
        return Err(model_text::OPTION_COUNT.to_owned());
    }
    let repeated = |(n, option): (usize, &QuestionOption)| {
        options[..n].iter().any(|other| other.label == option.label)
    };
    if options.iter().any(|o| o.label.is_empty()) || options.iter().enumerate().any(repeated) {
        return Err(model_text::OPTION_LABELS.to_owned());
    }
    Ok(UserQuestion::Choice { question, options })
}

#[async_trait]
impl Tool for AskUser {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: Self::NAME.into(),
            description: model_text::ASK_USER.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "question": {"type": "string"},
                    "options": {
                        "type": "array",
                        "minItems": OPTIONS.start(),
                        "maxItems": OPTIONS.end(),
                        "items": {
                            "type": "object",
                            "properties": {
                                "label": {"type": "string"},
                                "description": {"type": "string"},
                            },
                            "required": ["label"],
                            "additionalProperties": false,
                        },
                    },
                },
                "required": ["question", "options"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        paragraph(&clean(args.get("question")), SUMMARY_CHARS)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let question = match parse_choice(&args) {
            Ok(question) => question,
            Err(message) => return ToolOutput::error(message),
        };
        match ctx.ask_user(ToolQuestion::of_model(question)).await {
            Decision::Answer { text } => {
                ToolOutput::ok(model_text::answer(&text)).with_display(text::answer(&text))
            }
            _ => ToolOutput::ok(model_text::NO_ANSWER).with_display(text::NO_ANSWER),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use naparnik_core::tool::ToolOutcome;

    use super::*;

    fn ctx() -> ToolContext {
        ToolContext::new(PathBuf::from("/p"), PathBuf::from("/p"))
    }

    fn options(labels: &[&str]) -> Value {
        labels.iter().map(|l| json!({"label": l})).collect()
    }

    #[test]
    fn the_definitions_are_short_and_a_plan_is_presented_in_plan_mode_only() {
        let mut registry = ToolRegistry::new();
        register_dialog_tools(&mut registry).unwrap();
        for tool in ["ask_user", "present_plan"] {
            let tool = registry.get(tool).unwrap();
            let length = tool.spec().description.chars().count();
            assert!(length <= 260, "{}: {length}", tool.spec().name);
            assert_eq!(tool.risk(&json!({}), &ctx()), Risk::ReadOnly);
        }
        let plan = PresentPlan::default();
        assert!(!plan.offered());
        plan.mode_changed(PermissionMode::Plan);
        assert!(plan.offered());
        plan.mode_changed(PermissionMode::AutoEdit);
        assert!(!plan.offered());
    }

    #[test]
    fn what_the_model_writes_is_cleaned_and_cut() {
        let args = json!({
            "question": format!("Какую\u{1b}[2J базу\r\n\u{202e}взять? {}", "x".repeat(900)),
            "options": [
                {"label": "one\u{7}\ntwo", "description": "a\nb"},
                {"label": "y".repeat(200)},
            ],
        });
        let Ok(UserQuestion::Choice { question, options }) = parse_choice(&args) else {
            unreachable!("the call is right")
        };
        assert!(question.starts_with("Какую[2J базу взять? x"), "{question}");
        assert_eq!(question.chars().count(), QUESTION_CHARS);
        assert_eq!(options[0].label, "one two");
        assert_eq!(options[0].description, "a b");
        assert_eq!(options[1].label.chars().count(), LABEL_CHARS);
        let summary = PresentPlan::default().summary(&json!({"plan": "\n# План\n1. x"}), &ctx());
        assert_eq!(summary, "План");
    }

    #[tokio::test]
    async fn wrong_calls_are_errors_and_nobody_is_asked() {
        let labels = |n: usize| ["a", "b", "c", "d", "e"][..n].to_vec();
        for args in [
            json!({}),
            json!({"question": " ", "options": options(&labels(2))}),
            json!({"question": "q", "options": options(&labels(1))}),
            json!({"question": "q", "options": options(&labels(5))}),
            json!({"question": "q", "options": options(&["a", "a"])}),
            json!({"question": "q", "options": options(&["a", " "])}),
            json!({"question": "q", "options": "a, b"}),
        ] {
            let out = AskUser.run(args.clone(), &ctx()).await;
            assert_eq!(out.status, ToolOutcome::Error, "{args}");
        }
        let plan = PresentPlan::default();
        let out = plan.run(json!({"plan": "1. x"}), &ctx()).await;
        assert_eq!(out.text, model_text::NOT_IN_PLAN_MODE);
        plan.mode_changed(PermissionMode::Plan);
        for text in [String::new(), "x".repeat(PLAN_CHARS + 1)] {
            let out = plan.run(json!({"plan": text}), &ctx()).await;
            assert_eq!(out.status, ToolOutcome::Error);
        }
        // Without anybody to answer nothing is approved and no answer is made up.
        let out = plan.run(json!({"plan": "1. x"}), &ctx()).await;
        assert!(!out.text.contains("approved the plan"), "{}", out.text);
        let args = json!({"question": "q", "options": options(&["a", "b"])});
        assert_eq!(AskUser.run(args, &ctx()).await.text, model_text::NO_ANSWER);
    }
}
