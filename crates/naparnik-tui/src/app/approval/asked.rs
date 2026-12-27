//! The model's own questions ([`UserQuestion`]) in the approval dialog: the plan to approve and the
//! question with answers to choose from. The window, its scrolling, the text field and the guard
//! on when keys count are those of the approval dialog; the rows and their keys are here.
//!
//! The model's text stands behind a bar ([`BAR`]) under a title of the program, so whatever it
//! says it does not read as the dialog's own words. Letters answer nothing here: a digit or Enter on
//! a highlighted row does. A plan taller than the window scrolls; it may be answered from
//! any place of it, unlike a command that runs without the sandbox.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::display::sanitize;
use naparnik_core::protocol::{ApprovalKind, Decision, Event, Op};
use naparnik_core::user_question::{BAR, Pick, QuestionOption, UserQuestion};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::preview::TASK_DIALOG_ROWS;
use super::{ApprovalPrompt, CHOICE_INDENT, Outcome, PreviewKind, local_only_comment};
use crate::app::lines::{truncate, wrap_all, wrap_words};
use crate::app::{App, AppEffect};
use crate::input::answer_key;
use crate::markdown::{RenderOptions, render_markdown};
use crate::terminal::viewport_rows;
use crate::text;
use crate::theme::Theme;

/// Rows of the model's text that stay in sight before the descriptions of the answers do.
const BODY_ROWS: usize = 3;

impl ApprovalPrompt {
    /// The dialog for a question of the model.
    pub fn asked(request_id: u64, question: UserQuestion) -> Self {
        let kind = ApprovalKind::Tool;
        Self {
            asked: Some(question),
            ..Self::new(request_id, kind, String::new(), None, None, None, None)
        }
    }

    /// The dialog's lines ([`Self::lines`]), whatever it asks.
    pub(super) fn dialog(&self, width: u16, theme: Theme, rows: usize) -> Vec<Line<'static>> {
        match &self.asked {
            Some(question) => self.asked_lines(question, width, theme, rows),
            None => self.lines(width, theme, rows),
        }
    }

    /// A key while the dialog is open ([`Self::handle_key`]), whatever it asks.
    pub(crate) fn key(&mut self, key: KeyEvent) -> Outcome {
        if self.ends_refused_text(key) {
            return Outcome::Open;
        }
        let Some(question) = self.asked.clone() else {
            return self.handle_key(key);
        };
        if self.comment.is_some() {
            self.field_key(key, &question)
        } else {
            self.row_key(key, &question)
        }
    }

    /// The op that carries `decision`: a plan left without an answer stops the turn.
    pub(crate) fn answer_op(&self, decision: Decision) -> Op {
        let stops = self.asked.as_ref().is_some_and(UserQuestion::leaving_stops);
        if stops && decision == (Decision::Deny { comment: None }) {
            return Op::Interrupt;
        }
        Op::Approval {
            request_id: self.request_id,
            decision,
        }
    }

    fn row_key(&mut self, key: KeyEvent, question: &UserQuestion) -> Outcome {
        let count = question.rows().len();
        let row = match answer_key(key).code {
            _ if !is_plain(key) => None,
            KeyCode::Esc => return Outcome::Decided(Decision::Deny { comment: None }),
            KeyCode::Up | KeyCode::Char('k') => {
                self.up(count);
                None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.down(count);
                None
            }
            KeyCode::Tab => count.checked_sub(1),
            KeyCode::Enter => self.selected,
            KeyCode::Char(c) => row_of_digit(c),
            _ => None,
        };
        match row.and_then(|row| question.pick(row)) {
            Some(Pick::Answer(decision)) => Outcome::Decided(decision),
            Some(Pick::Text) => {
                self.selected = count.checked_sub(1);
                self.comment = Some(String::new());
                Outcome::Open
            }
            None => Outcome::Open,
        }
    }

    /// The text field: Enter sends what is typed, Esc goes back to the rows.
    fn field_key(&mut self, key: KeyEvent, question: &UserQuestion) -> Outcome {
        let Some(field) = &mut self.comment else {
            return Outcome::Open;
        };
        match key.code {
            KeyCode::Enter if local_only_comment(field) => field.clear(),
            KeyCode::Enter => {
                let text = field.replace('\n', " ").trim().to_owned();
                if !text.is_empty() {
                    return Outcome::Decided(question.typed(text));
                }
            }
            KeyCode::Esc => self.comment = None,
            KeyCode::Backspace => {
                field.pop();
            }
            KeyCode::Char(c) if is_plain(key) => field.push(c),
            _ => {}
        }
        Outcome::Open
    }

    /// The title, the model's text as far as there is room (it scrolls), the rows, the keys. On a
    /// low screen the descriptions of the answers go first.
    fn asked_lines(
        &self,
        question: &UserQuestion,
        width: u16,
        theme: Theme,
        rows: usize,
    ) -> Vec<Line<'static>> {
        let title = Span::styled(question.title(), theme.accent().patch(theme.bold()));
        let mut out = wrap_all(vec![Line::from(title)], width);
        let body = body_lines(question, width, theme);
        let mut tail = self.tail(question, width, theme, true);
        if out.len() + body.len().min(BODY_ROWS) + tail.len() > rows {
            tail = self.tail(question, width, theme, false);
        }
        let room = rows.saturating_sub(out.len() + tail.len());
        let body = self
            .scroll
            .scrolled(body, room, theme, text::asked_scroll)
            .into_iter()
            .map(|line| truncate(line, width));
        out.extend(body);
        out.extend(tail);
        out
    }

    /// The rows to choose from, then the text field or the line of keys.
    fn tail(
        &self,
        question: &UserQuestion,
        width: u16,
        theme: Theme,
        described: bool,
    ) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        for (n, row) in question.rows().iter().enumerate() {
            out.extend(self.row_lines(n, row, width, theme));
            if described && !row.description.is_empty() {
                let indent = " ".repeat(usize::from(CHOICE_INDENT));
                let line = format!("{indent}{}", sanitize(&row.description));
                out.push(truncate(Line::from(Span::styled(line, theme.dim())), width));
            }
        }
        let keys = if let Some(field) = &self.comment {
            let label = Span::styled(format!("{} ", question.field()), theme.bold());
            let typed = sanitize(&field.replace('\n', " ")).into_owned();
            let cursor = Span::styled("▏", theme.accent());
            out.extend(wrap_all(
                vec![Line::from(vec![label, Span::raw(typed), cursor])],
                width,
            ));
            text::ASKED_FIELD_KEYS.to_owned()
        } else {
            text::asked_keys(question.leave())
        };
        out.extend(wrap_all(
            vec![Line::from(Span::styled(keys, theme.dim()))],
            width,
        ));
        out
    }

    fn row_lines(
        &self,
        n: usize,
        row: &QuestionOption,
        width: u16,
        theme: Theme,
    ) -> Vec<Line<'static>> {
        let highlighted = self.selected == Some(n);
        let (marker, style) = if highlighted {
            ("› ", theme.accent().patch(theme.bold()))
        } else {
            ("  ", Style::new())
        };
        let label = sanitize(&row.label);
        wrap_words(&label, width.saturating_sub(CHOICE_INDENT))
            .into_iter()
            .enumerate()
            .map(|(part, words)| {
                let lead = if part == 0 {
                    format!("{marker}{}. ", n + 1)
                } else {
                    " ".repeat(usize::from(CHOICE_INDENT))
                };
                let line = Line::from(Span::styled(format!("{lead}{words}"), style));
                truncate(line, width)
            })
            .collect()
    }
}

fn is_plain(key: KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

/// `1` is the first row.
fn row_of_digit(c: char) -> Option<usize> {
    let digit = usize::try_from(c.to_digit(10)?).ok()?;
    digit.checked_sub(1)
}

/// The model's text behind [`BAR`]: a plan as Markdown, like an answer.
fn body_lines(question: &UserQuestion, width: u16, theme: Theme) -> Vec<Line<'static>> {
    let bar = Span::styled(BAR, theme.dim());
    let inner = width.saturating_sub(u16::try_from(bar.width()).unwrap_or(0));
    let lines = match question {
        UserQuestion::Plan { plan } => {
            let no_color = theme.no_color;
            render_markdown(plan, inner, RenderOptions { no_color })
        }
        UserQuestion::Choice { question, .. } => {
            let text = sanitize(question);
            let lines = text.lines().map(|l| Line::from(l.to_owned())).collect();
            wrap_all(lines, inner)
        }
    };
    let behind_bar = |mut line: Line<'static>| {
        line.spans.insert(0, bar.clone());
        line
    };
    lines.into_iter().map(behind_bar).collect()
}

impl App {
    /// Opens the window of an [`Event::Question`]; any other event does nothing.
    pub(in crate::app) fn open_question(&mut self, event: Event) {
        if let Event::Question {
            request_id,
            question,
            ..
        } = event
        {
            self.approval = Some(ApprovalPrompt::asked(request_id, question));
        }
    }

    /// Model questions and agent tasks use up to four fifths of the screen. On a short
    /// screen keep space for the two-line "always" option and one row of history.
    pub(in crate::app) fn live_cap(&self, rows: u16) -> u16 {
        let usual = viewport_rows(rows);
        let expanded = usual.max(rows - rows / 5);
        match &self.approval {
            Some(a) if a.preview_kind == PreviewKind::AgentTask => {
                expanded.max(rows.saturating_sub(1).min(TASK_DIALOG_ROWS + 1))
            }
            Some(a) if a.asked.is_some() => expanded,
            _ => usual,
        }
    }

    /// Closes the dialog and sends its answer. An approved plan changes the mode, here as in the
    /// engine.
    pub(in crate::app) fn answer_dialog(&mut self, decision: Decision, fx: &mut Vec<AppEffect>) {
        let Some(op) = self.approval.as_ref().map(|a| a.answer_op(decision)) else {
            return;
        };
        if let Op::Approval {
            decision: Decision::ApprovePlan { mode },
            ..
        } = op
        {
            self.status.mode = mode;
        }
        self.close_dialog(fx);
        fx.push(AppEffect::SendOp(op));
    }

    /// Closes the dialog; the plan it showed goes to the history.
    pub(in crate::app) fn close_dialog(&mut self, fx: &mut Vec<AppEffect>) {
        let asked = self.approval.take().and_then(|approval| approval.asked);
        let Some(UserQuestion::Plan { plan }) = asked else {
            return;
        };
        self.history(vec![Line::default()], fx);
        if self.adaptive_screen() {
            fx.push(AppEffect::InsertMarkdown(plan));
        } else {
            let lines = render_markdown(&plan, self.width, self.render_options());
            self.history(lines, fx);
        }
    }
}

#[cfg(test)]
mod tests;
