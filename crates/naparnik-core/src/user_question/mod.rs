//! What the model asks the user with a tool of its own ([`UserQuestion`]): a finished plan to
//! approve, or a question with answers to choose from. Not a permission question: rules, "always"
//! and the confirmations switch never answer it, only the user does.
//!
//! The front ends draw it themselves; the titles, the rows and what each row answers are here, so
//! that they are the same everywhere. The model's words are data: a front end shows them marked
//! as the model's ([`BAR`]) under a title of the program.

pub(crate) mod text;

use serde::{Deserialize, Serialize};

use crate::config::PermissionMode;
use crate::protocol::Decision;

/// In front of every line of the model's text.
pub const BAR: &str = "│ ";
/// The modes a plan can be approved into, in the order of the rows. Never `full-auto`.
const PLAN_MODES: [PermissionMode; 2] = [PermissionMode::Ask, PermissionMode::AutoEdit];

/// A question of the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserQuestion {
    /// May the plan (Markdown) be carried out?
    Plan { plan: String },
    /// Which of the options, or what else?
    Choice {
        question: String,
        options: Vec<QuestionOption>,
    },
}

/// A row to choose: an answer the model offers, or one of the program's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    /// One line; empty: none.
    #[serde(default)]
    pub description: String,
}

/// What choosing a row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Answer(Decision),
    /// The row opens a text field; [`UserQuestion::typed`] makes the answer of its text.
    Text,
}

impl UserQuestion {
    /// The program's line above the model's text.
    pub fn title(&self) -> &'static str {
        match self {
            Self::Plan { .. } => text::PLAN_TITLE,
            Self::Choice { .. } => text::CHOICE_TITLE,
        }
    }

    /// The model's text.
    pub fn body(&self) -> &str {
        match self {
            Self::Plan { plan } => plan,
            Self::Choice { question, .. } => question,
        }
    }

    /// The rows to choose from; the last one is always the text field.
    pub fn rows(&self) -> Vec<QuestionOption> {
        let row = |label: &str| QuestionOption {
            label: label.to_owned(),
            description: String::new(),
        };
        match self {
            Self::Plan { .. } => text::PLAN_ROWS.into_iter().map(row).collect(),
            Self::Choice { options, .. } => {
                let own = std::iter::once(row(text::OWN_ANSWER));
                options.iter().cloned().chain(own).collect()
            }
        }
    }

    /// What the row with this index does; `None`: there is no such row.
    pub fn pick(&self, index: usize) -> Option<Pick> {
        let answers: Vec<Decision> = match self {
            Self::Plan { .. } => PLAN_MODES
                .map(|mode| Decision::ApprovePlan { mode })
                .to_vec(),
            Self::Choice { options, .. } => {
                let answer = |o: &QuestionOption| self.typed(o.label.clone());
                options.iter().map(answer).collect()
            }
        };
        if index == answers.len() {
            return Some(Pick::Text);
        }
        answers.into_iter().nth(index).map(Pick::Answer)
    }

    /// The answer typed into the text field: what to change in the plan, or an answer of the
    /// user's own.
    pub fn typed(&self, text: String) -> Decision {
        match self {
            Self::Plan { .. } => Decision::Deny {
                comment: Some(text),
            },
            Self::Choice { .. } => Decision::Answer { text },
        }
    }

    /// The label of the text field.
    pub fn field(&self) -> &'static str {
        match self {
            Self::Plan { .. } => text::PLAN_FIELD,
            Self::Choice { .. } => text::CHOICE_FIELD,
        }
    }

    /// What leaving the question without an answer means.
    pub fn leave(&self) -> &'static str {
        match self {
            Self::Plan { .. } => text::PLAN_LEAVE,
            Self::Choice { .. } => text::CHOICE_LEAVE,
        }
    }

    /// Leaving it stops the turn: nobody approved the plan, and there is nothing else to do.
    pub fn leaving_stops(&self) -> bool {
        matches!(self, Self::Plan { .. })
    }
}

/// `mode` is one a plan may be approved into.
pub(crate) fn is_plan_mode(mode: PermissionMode) -> bool {
    PLAN_MODES.contains(&mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_is_approved_into_a_mode_that_asks_or_sent_back() {
        let plan = UserQuestion::Plan {
            plan: "1. x".into(),
        };
        let approve = |mode| Some(Pick::Answer(Decision::ApprovePlan { mode }));
        assert_eq!(plan.rows().len(), 3);
        assert_eq!(plan.pick(0), approve(PermissionMode::Ask));
        assert_eq!(plan.pick(1), approve(PermissionMode::AutoEdit));
        assert_eq!(plan.pick(2), Some(Pick::Text));
        assert_eq!(plan.pick(3), None);
        let comment = Some("короче".to_owned());
        assert_eq!(plan.typed("короче".into()), Decision::Deny { comment });
        assert!(plan.leaving_stops());
        assert!(!is_plan_mode(PermissionMode::FullAuto) && !is_plan_mode(PermissionMode::Plan));
    }

    #[test]
    fn a_choice_answers_with_the_label_or_the_users_words() {
        let option = |label: &str| QuestionOption {
            label: label.into(),
            description: "d".into(),
        };
        let question = UserQuestion::Choice {
            question: "Which?".into(),
            options: vec![option("one"), option("two")],
        };
        let answer = |text: &str| Decision::Answer { text: text.into() };
        assert_eq!(question.rows().len(), 3);
        assert_eq!(question.pick(1), Some(Pick::Answer(answer("two"))));
        assert_eq!(question.pick(2), Some(Pick::Text));
        assert_eq!(question.pick(3), None);
        assert_eq!(question.typed("three".into()), answer("three"));
        assert!(!question.leaving_stops());
        let json = serde_json::to_string(&question).unwrap();
        assert!(
            json.starts_with(r#"{"type":"choice","question":"Which?""#),
            "{json}"
        );
        assert_eq!(
            serde_json::from_str::<UserQuestion>(&json).unwrap(),
            question
        );
    }
}
