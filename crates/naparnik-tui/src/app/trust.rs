//! The trust question: its text and three choices. The first start shows it on a screen of its own
//! ([`crate::terminal::ask_trust`]), `/trust` inside the running one.

use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::WHEEL_ROWS;
use super::lines::{question_lines, truncate};
use crate::text;

/// The last choice: leave without an answer.
const LEAVE: usize = 2;
/// The three choices and the line with the keys.
const FIXED_ROWS: u16 = 4;

/// What a key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Open,
    /// Closed without an answer.
    Left,
    /// `true`: trust the project.
    Given(bool),
}

/// The window is measured while drawing, so it is kept in cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrustDialog {
    question: String,
    choices: [String; 3],
    selected: usize,
    scroll: Cell<usize>,
    /// The last value of `scroll` with something new on the screen.
    last: Cell<usize>,
    height: Cell<u16>,
}

impl TrustDialog {
    /// The question of the first start: "without trust" is chosen.
    pub(crate) fn first_start(question: &str) -> Self {
        Self::new(question, text::TRUST_CHOICES.map(str::to_owned), 1)
    }

    /// The question of `/trust`: "leave as it is" is chosen, `current` is the saved answer.
    pub(crate) fn in_session(question: &str, current: Option<bool>) -> Self {
        let mut choices = text::TRUST_SESSION_CHOICES.map(str::to_owned);
        if let Some(trusted) = current {
            choices[usize::from(!trusted)].push_str(text::TRUST_CURRENT);
        }
        Self::new(question, choices, LEAVE)
    }

    fn new(question: &str, choices: [String; 3], selected: usize) -> Self {
        Self {
            question: question.to_owned(),
            choices,
            selected,
            scroll: Cell::new(0),
            last: Cell::new(0),
            height: Cell::new(0),
        }
    }

    fn body(&self, width: u16) -> Vec<Line<'static>> {
        question_lines(&self.question, width)
    }

    /// Only the rows the question needs, at most `height`.
    pub(crate) fn fitted(&self, width: u16, height: u16) -> Vec<Line<'static>> {
        let wanted = self.body(width).len() + usize::from(FIXED_ROWS);
        self.rows(width, u16::try_from(wanted).unwrap_or(height).min(height))
    }

    /// Exactly `height` rows (at least the fixed ones): the text, the choices, the keys.
    pub(crate) fn rows(&self, width: u16, height: u16) -> Vec<Line<'static>> {
        let text = self.body(width);
        let room = usize::from(height.saturating_sub(FIXED_ROWS));
        self.height.set(height);
        self.last.set(text.len().saturating_sub(room));
        self.scroll.set(self.scroll.get().min(self.last.get()));
        let mut rows: Vec<_> = text
            .into_iter()
            .skip(self.scroll.get())
            .take(room)
            .collect();
        rows.resize(room, Line::default());
        for (i, choice) in self.choices.iter().enumerate() {
            let row = if self.selected == i {
                Line::styled(
                    format!("› {choice}"),
                    Style::new().add_modifier(Modifier::REVERSED),
                )
            } else {
                Line::from(format!("  {choice}"))
            };
            rows.push(truncate(row, width));
        }
        let keys = if self.last.get() > 0 {
            text::TRUST_SCROLL
        } else {
            text::TRUST_KEYS
        };
        rows.push(truncate(Line::from(keys), width));
        rows
    }

    /// Only the text moves, never the choice. `false`: all of it is in sight.
    pub(crate) fn wheel(&self, down: bool) -> bool {
        self.step(down, WHEEL_ROWS);
        self.last.get() > 0
    }

    fn step(&self, down: bool, rows: usize) {
        let at = self.scroll.get();
        self.scroll.set(if down {
            (at + rows).min(self.last.get())
        } else {
            at.saturating_sub(rows)
        });
    }

    /// Back to the choice that changes nothing.
    pub(crate) fn select_leave(&mut self) {
        self.selected = LEAVE;
    }

    pub(crate) fn key(&mut self, key: KeyEvent) -> Answer {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'd'))
        {
            return Answer::Left;
        }
        let height = self.height.get();
        let page = usize::from(height.saturating_sub(FIXED_ROWS + 1).max(1));
        match key.code {
            KeyCode::Up => self.selected = (self.selected + 2) % 3,
            KeyCode::Down => self.selected = (self.selected + 1) % 3,
            KeyCode::PageUp => self.step(false, page),
            KeyCode::PageDown => self.step(true, page),
            // Not when the choices do not fit the window.
            KeyCode::Enter if height > FIXED_ROWS => {
                return match self.selected {
                    LEAVE => Answer::Left,
                    chosen => Answer::Given(chosen == 0),
                };
            }
            KeyCode::Esc => return Answer::Left,
            _ => (),
        }
        Answer::Open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(d: &mut TrustDialog, code: KeyCode) -> Answer {
        d.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn the_question_wraps_between_words() {
        let d = TrustDialog::first_start("Доверять настройкам проекта?");
        assert_eq!(d.body(21)[0].to_string(), "Доверять настройкам");
    }

    #[test]
    fn narrow_dialog_keeps_choices_and_scrolls_the_details() {
        let mut d = TrustDialog::first_start(
            "Доверять настройкам?\nПроект с пробелом\nсерверы\nпроверки\nразрешения",
        );
        assert_eq!(d.rows(26, 7)[4].to_string(), "› Продолжить без доверия");
        assert_eq!(press(&mut d, KeyCode::Enter), Answer::Given(false));
        press(&mut d, KeyCode::PageDown);
        assert_eq!(d.rows(26, 7)[2].to_string(), "разрешения");
        press(&mut d, KeyCode::Up);
        assert_eq!(press(&mut d, KeyCode::Enter), Answer::Given(true));
        press(&mut d, KeyCode::Up);
        assert_eq!(press(&mut d, KeyCode::Enter), Answer::Left);
        d.rows(26, 4);
        assert_eq!(press(&mut d, KeyCode::Enter), Answer::Open);
    }

    #[test]
    fn the_wheel_scrolls_the_text_and_ctrl_c_leaves() {
        let mut d = TrustDialog::first_start("1\n2\n3\n4\n5\n6\n7");
        d.rows(26, 7);
        let wheel = |down| {
            assert!(d.wheel(down));
            let rows = d.rows(26, 7);
            assert_eq!(rows[4].to_string(), "› Продолжить без доверия");
            rows[0].to_string()
        };
        assert_eq!(wheel(false), "1");
        assert_eq!(wheel(true), "4");
        assert_eq!(wheel(true), "5");
        assert_eq!(wheel(false), "2");
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(d.key(ctrl_c), Answer::Left);
    }

    #[test]
    fn in_a_session_the_saved_answer_is_marked_and_enter_changes_nothing() {
        for (current, marked) in [(Some(true), Some(1)), (Some(false), Some(2)), (None, None)] {
            let mut d = TrustDialog::in_session("вопрос", current);
            let rows = d.fitted(40, 20);
            assert_eq!(rows.len(), 5);
            let found = rows
                .iter()
                .position(|r| r.to_string().contains(text::TRUST_CURRENT));
            assert_eq!(found, marked);
            assert_eq!(press(&mut d, KeyCode::Enter), Answer::Left);
        }
    }
}
