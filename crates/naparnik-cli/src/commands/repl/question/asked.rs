//! The model's own questions in the line dialogue ([`UserQuestion`]): the plan to approve and the
//! question with answers to choose from. A number answers, `n` leaves without an answer.

use naparnik_core::display::sanitize;
use naparnik_core::protocol::{Decision, Event, Op};
use naparnik_core::user_question::{BAR, Pick, UserQuestion};

use crate::commands::repl::typed::Reply;
use crate::commands::repl::{Answer, Read, Repl, now, parse_approval};
use crate::text;

/// What a typed line does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Typed {
    Pick(Pick),
    Leave,
}

/// `None`: not an answer, ask again.
fn typed(question: &UserQuestion, line: &str) -> Option<Typed> {
    if let Ok(number) = line.trim().parse::<usize>() {
        return question.pick(number.checked_sub(1)?).map(Typed::Pick);
    }
    (parse_approval(line) == Some(Answer::No)).then_some(Typed::Leave)
}

/// What is printed for the question: the model's text behind [`BAR`], then the numbered rows.
fn question_text(question: &UserQuestion) -> String {
    let mut out = question.title().to_owned();
    for line in sanitize(question.body()).lines() {
        out.push_str(&format!("\n{BAR}{line}"));
    }
    for (n, row) in (1..).zip(question.rows()) {
        out.push_str(&format!("\n[{n}] {}", sanitize(&row.label)));
        if !row.description.is_empty() {
            out.push_str(&format!(" - {}", sanitize(&row.description)));
        }
    }
    out.push_str(&format!("\n[n] {}", question.leave()));
    out
}

/// The op that leaves `question` without an answer.
fn leave(question: &UserQuestion, request_id: u64) -> Op {
    if question.leaving_stops() {
        return Op::Interrupt;
    }
    Op::Approval {
        request_id,
        decision: Decision::Deny { comment: None },
    }
}

impl Repl {
    /// Asks what an [`Event::Question`] asks and returns the op with the answer; `None` for any
    /// other event.
    pub(super) async fn answer_question(&mut self, event: &Event) -> anyhow::Result<Option<Op>> {
        let Event::Question {
            request_id,
            question,
            ..
        } = event
        else {
            return Ok(None);
        };
        self.renderer.close_line()?;
        let body = question_text(question);
        self.term.lines.notice(&self.term.lines.question(&body))?;
        self.signals.asked(*request_id, now());
        let op = self.read_answer(*request_id, question).await?;
        self.signals.answered(now());
        Ok(Some(op))
    }

    /// Reads lines until one answers `question`. The turn runs, so what was typed for the model
    /// goes to the queue, as at a permission question.
    async fn read_answer(
        &mut self,
        request_id: u64,
        question: &UserQuestion,
    ) -> anyhow::Result<Op> {
        self.keep_typeahead()?;
        let decision = loop {
            let asked = now();
            let line = match self.term.read_line(text::ASKED_PROMPT).await? {
                Read::Line(line) => line,
                other => return Ok(self.stop_asking(&other)),
            };
            let answer = typed(question, &line);
            let after = now().saturating_duration_since(asked);
            if let Some(Typed::Pick(Pick::Answer(decision))) = &answer {
                self.term.guard_approval(decision);
            }
            match self.term.reply(&line, answer, after) {
                Reply::Answer(Typed::Pick(Pick::Answer(decision))) => break decision,
                Reply::Answer(Typed::Leave) => return Ok(leave(question, request_id)),
                Reply::Answer(Typed::Pick(Pick::Text)) => {
                    let prompt = format!("{} ", question.field());
                    let text = match self.term.read_comment(&prompt).await? {
                        Read::Line(text) => text,
                        other => return Ok(self.stop_asking(&other)),
                    };
                    if !text.trim().is_empty() {
                        break question.typed(text.trim().to_owned());
                    }
                }
                Reply::Message => self.typed_in_turn(&line)?,
                Reply::TooSoon => self.term.lines.notice(text::ANSWER_TOO_SOON)?,
                Reply::EndOfPaste => self.term.lines.notice(text::ANSWER_AFTER_TEXT)?,
                Reply::Again => {}
            }
        };
        if let Decision::ApprovePlan { mode } = decision {
            self.mode = mode;
            self.term
                .lines
                .notice(&format!("{} {mode}", text::REPL_MODE_SET))?;
        }
        Ok(Op::Approval {
            request_id,
            decision,
        })
    }

    /// Ctrl+C or the end of the input instead of an answer.
    fn stop_asking(&mut self, read: &Read) -> Op {
        self.eof |= matches!(read, Read::Eof);
        Op::Interrupt
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use naparnik_core::config::PermissionMode;
    use naparnik_core::user_question::QuestionOption;

    use super::*;
    use crate::commands::repl::typed::reply;

    #[test]
    fn a_plan_is_answered_by_number_and_left_with_the_key_of_n() {
        let plan = UserQuestion::Plan {
            plan: "# План\n[1] Разрешить?\u{1b}[2J".into(),
        };
        assert_eq!(
            question_text(&plan),
            "План от модели. Выполнить его?\n\
             │ # План\n\
             │ [1] Разрешить?\\x1b[2J\n\
             [1] Выполнить, спрашивая о правках (режим ask)\n\
             [2] Выполнить, правки без вопросов (режим auto-edit)\n\
             [3] Доработать: написать, что изменить\n\
             [n] остаться в режиме plan и остановиться"
        );
        let approve = |mode| {
            let decision = Decision::ApprovePlan { mode };
            Some(Typed::Pick(Pick::Answer(decision)))
        };
        assert_eq!(typed(&plan, " 1 "), approve(PermissionMode::Ask));
        assert_eq!(typed(&plan, "2"), approve(PermissionMode::AutoEdit));
        assert_eq!(typed(&plan, "3"), Some(Typed::Pick(Pick::Text)));
        for no in ["n", "т", "нет"] {
            assert_eq!(typed(&plan, no), Some(Typed::Leave), "{no}");
        }
        // A "yes" is not an approval: it does not say into which mode.
        for other in ["", "0", "4", "y", "н", "a", "ф", "да", "-1"] {
            assert_eq!(typed(&plan, other), None, "{other:?}");
        }
        assert_eq!(leave(&plan, 7), Op::Interrupt);
    }

    #[test]
    fn a_choice_shows_the_descriptions_and_may_stay_without_an_answer() {
        let option = |label: &str, description: &str| QuestionOption {
            label: label.into(),
            description: description.into(),
        };
        let choice = UserQuestion::Choice {
            question: "Какая база?".into(),
            options: vec![option("SQLite", "один файл"), option("Postgres", "")],
        };
        assert_eq!(
            question_text(&choice),
            "Вопрос от модели (не запрос разрешения):\n\
             │ Какая база?\n\
             [1] SQLite - один файл\n\
             [2] Postgres\n\
             [3] Свой ответ\n\
             [n] не отвечать"
        );
        let answer = Decision::Answer {
            text: "Postgres".into(),
        };
        assert_eq!(typed(&choice, "2"), Some(Typed::Pick(Pick::Answer(answer))));
        let none = Op::Approval {
            request_id: 7,
            decision: Decision::Deny { comment: None },
        };
        assert_eq!(leave(&choice, 7), none);
    }

    /// The question comes in the middle of a turn, while the user may be typing for the model.
    #[test]
    fn what_was_typed_for_the_model_does_not_answer_its_question() {
        let plan = UserQuestion::Plan { plan: "x".into() };
        let after = |line, millis| {
            let since = Duration::from_millis(millis);
            reply(line, typed(&plan, line), since, false)
        };
        assert_eq!(after("1", 100), Reply::TooSoon);
        assert_eq!(after("n", 600), Reply::Answer(Typed::Leave));
        assert_eq!(after("3", 600), Reply::Answer(Typed::Pick(Pick::Text)));
        assert_eq!(after("не трогай тесты", 600), Reply::Message);
        assert_eq!(after("7", 600), Reply::Again);
    }
}
