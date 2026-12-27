//! What a question about an agent ([`AgentQuestion`]) adds to the dialog: its choices, their keys
//! and the line of keys.

use naparnik_core::protocol::{AgentQuestion, ApprovalKind};

use super::{ApprovalPrompt, Choice, PreviewKind};
use crate::text;

impl Choice {
    /// Its key, for the line of keys.
    fn key(self) -> &'static str {
        match self {
            Self::Allow => "y",
            Self::Always => "a",
            Self::Deny => "n",
            Self::DenyWithComment => "Tab",
            Self::FinishAgent => "o",
        }
    }
}

impl ApprovalPrompt {
    /// The same dialog with the choices of a question about an agent.
    #[must_use]
    pub fn about_agent(mut self, agent: Option<AgentQuestion>) -> Self {
        if matches!(agent, Some(AgentQuestion::Start { .. })) {
            self.preview_kind = PreviewKind::AgentTask;
        }
        self.agent = agent;
        self
    }

    /// How "всегда" reads when it means all agents of the project.
    pub(super) fn agents_always(&self) -> Option<&'static str> {
        self.agent.and_then(AgentQuestion::always_label)
    }

    /// The choice of the letter only questions about agents have.
    pub(super) fn agent_choice(&self, letter: char) -> Option<Choice> {
        let finish =
            letter.eq_ignore_ascii_case(&'o') && self.agent.is_some_and(AgentQuestion::can_finish);
        finish.then_some(Choice::FinishAgent)
    }

    /// The last line: the keys that answer, those of the choices offered.
    pub(super) fn keys(&self) -> String {
        if self.agent.is_none() && self.kind == ApprovalKind::ServerToolLimit {
            return text::APPROVAL_LIMIT_KEYS.to_owned();
        }
        let keys: Vec<_> = self.choices().into_iter().map(Choice::key).collect();
        text::approval_keys(&keys.join("/"))
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use naparnik_core::protocol::{Decision, Risk};

    use super::super::Outcome;
    use super::*;
    use crate::theme::Theme;

    fn prompt(kind: ApprovalKind, agent: AgentQuestion) -> ApprovalPrompt {
        let reason = Some("агент \"Проверка\", run_command".to_owned());
        let risk = Some(Risk::Execute);
        ApprovalPrompt::new(1, kind, "echo 1".into(), risk, reason, None, None)
            .about_agent(Some(agent))
    }

    fn press(prompt: &mut ApprovalPrompt, key: char) -> Outcome {
        prompt.handle_key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE))
    }

    /// The lines after the question and the reason at 40 columns.
    fn choices(prompt: &ApprovalPrompt) -> Vec<String> {
        let lines = prompt.lines(40, Theme::default(), 20);
        let text = |line: &ratatui::text::Line<'_>| -> String {
            line.spans.iter().map(|s| s.content.as_ref()).collect()
        };
        lines.iter().map(text).skip(2).collect()
    }

    #[test]
    fn the_choices_about_an_agent_fit_forty_columns() {
        let unsandboxed = [
            "  2. Да, всегда: агенты без вопросов и",
            "     без песочницы (a)",
        ];
        for (agent, always) in [
            (
                AgentQuestion::Call { sandboxed: true },
                &["  2. Да, всегда: агенты без вопросов (a)"][..],
            ),
            (AgentQuestion::Call { sandboxed: false }, &unsandboxed),
            (AgentQuestion::Start { sandboxed: false }, &unsandboxed),
        ] {
            let mut expected = vec!["  1. Да (y)"];
            expected.extend(always);
            expected.extend(["  3. Нет (n)", "  4. Нет, с пояснением (Tab)"]);
            if agent.can_finish() {
                expected.push("  5. Закончить и отдать найденное (o)");
                expected.push("↑↓ и Enter или y/a/n/Tab/o; Esc - нет");
            } else {
                expected.push("↑↓ и Enter или y/a/n/Tab; Esc - нет");
            }
            assert_eq!(choices(&prompt(ApprovalKind::Tool, agent)), expected);
        }
        let other = prompt(ApprovalKind::Tool, AgentQuestion::Other);
        assert_eq!(choices(&other)[1], "  2. Нет (n)");
        let ruled = other.always_for(Some("run_command(echo 1)".into()));
        assert_eq!(
            choices(&ruled)[1],
            "  2. Да, всегда для run_command(echo 1)…"
        );
    }

    #[test]
    fn the_keys_answer_only_where_they_are_offered() {
        let call = AgentQuestion::Call { sandboxed: true };
        for (keys, decision) in [
            (['a', 'ф', '2'], Decision::AllowAlways),
            (['n', 'т', '3'], Decision::Deny { comment: None }),
            (['o', 'щ', '5'], Decision::FinishAgent),
        ] {
            for key in keys {
                let answer = press(&mut prompt(ApprovalKind::Tool, call), key);
                assert_eq!(answer, Outcome::Decided(decision.clone()), "{key}");
            }
        }
        for key in ['g', 'п', '6'] {
            let answer = press(&mut prompt(ApprovalKind::Tool, call), key);
            assert_eq!(answer, Outcome::Open, "{key}");
        }
        for kind in [
            ApprovalKind::Unsandboxed,
            ApprovalKind::ContinueTurn,
            ApprovalKind::ServerToolLimit,
        ] {
            let mut other = prompt(kind, AgentQuestion::Other);
            assert_eq!(press(&mut other, 'a'), Outcome::Open, "{kind:?}");
            let finish = Outcome::Decided(Decision::FinishAgent);
            assert_eq!(press(&mut other, 'o'), finish, "{kind:?}");
        }
        let start = AgentQuestion::Start { sandboxed: true };
        let mut plain = prompt(ApprovalKind::Tool, start);
        assert_eq!(press(&mut plain, 'o'), Outcome::Open);
    }
}
