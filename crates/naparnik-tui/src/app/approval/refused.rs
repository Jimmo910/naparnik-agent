//! Text pasted or typed in a burst while the question is open: only the comment field takes it.
//! Otherwise the Enter the user presses to send it must not answer. A letter of such text
//! may have moved the highlight (`j` is also `о`), so the highlight goes, and only the arrows
//! bring it back.
//!
//! While the end of a command is not on screen nothing is approved: text and approving keys get
//! the hint to scroll ([`ApprovalPrompt::clipped_key`]), and only a refusal is taken
//! ([`ApprovalPrompt::refusal_key`]).

use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::display::sanitize;
use naparnik_core::protocol::Decision;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use super::{ApprovalPrompt, Outcome};
use crate::app::field::line_break;
use crate::app::lines::truncate;
use crate::input::{Pace, clean};
use crate::text;
use crate::theme::Theme;

/// The comment takes one row regardless of its length. Keep the cursor and the most recent text.
pub(super) fn comment_line(label: &str, field: &str, width: u16, theme: Theme) -> Line<'static> {
    let label = Span::styled(format!("{label} "), theme.bold());
    let mut line = truncate(Line::from(label), width / 2);
    let room = usize::from(width).saturating_sub(line.width() + 1);
    if room > 0 {
        line.spans.push(Span::raw(comment_tail(field, room)));
    }
    line.spans.push(Span::styled("▏", theme.accent()));
    line
}

fn comment_tail(field: &str, room: usize) -> String {
    // Bound the work before replacing line breaks and escaping control characters.
    let start = field
        .grapheme_indices(true)
        .rev()
        .nth(room)
        .map_or(0, |g| g.0);
    let tail = sanitize(&field[start..].replace('\n', " ")).into_owned();
    if start == 0 && tail.width() <= room {
        return tail;
    }
    let mut used = 1;
    let mut first = tail.len();
    for (at, grapheme) in tail.grapheme_indices(true).rev() {
        used += grapheme.width();
        if used > room {
            break;
        }
        first = at;
    }
    format!("…{}", &tail[first..])
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Hint {
    #[default]
    Typing,
    Wait,
    Retry,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct CommentPace {
    pace: Pace,
    hint: Hint,
}

impl CommentPace {
    pub(super) fn hint(&self, field: &str, usual: &'static str) -> &'static str {
        if field.is_empty() {
            return usual;
        }
        match self.hint {
            Hint::Typing => usual,
            Hint::Wait => text::COMMENT_WAIT,
            Hint::Retry => text::COMMENT_RETRY,
        }
    }

    /// A second separate Enter confirms only the same draft.
    fn review(&mut self, field: &str) -> bool {
        let first = self.hint != Hint::Retry && self.pace.needs_confirmation(field, true);
        self.hint = if first { Hint::Retry } else { Hint::Typing };
        first
    }

    fn edit(&mut self, field: &mut String, key: KeyEvent, at: Instant) {
        let previous = std::mem::take(&mut self.hint);
        if previous == Hint::Retry && (plain_character(key) || line_break(key)) {
            field.push('\n');
            self.pace.require_confirmation();
        }
        if plain_character(key) {
            self.pace.insert(at, false);
            return;
        }
        if line_break(key) {
            if self.pace.together(at) {
                self.pace.require_confirmation();
            }
            self.hint = Hint::Wait;
        } else if key.code == KeyCode::Backspace {
            self.pace.clear_tail();
        }
        self.pace.break_run();
    }
}

impl ApprovalPrompt {
    pub(in crate::app) fn continue_comment(&mut self) {
        if let Some(comment) = &mut self.comment {
            comment.push('\n');
            self.comment_pace.pace.require_confirmation();
        }
    }

    /// The same field holds a comment, a plan revision or a free-text answer.
    /// Return true when this key only shows the hint or adds a line break.
    pub(in crate::app) fn guard_comment(
        &mut self,
        key: KeyEvent,
        at: Instant,
        burst: bool,
    ) -> bool {
        let Some(field) = &mut self.comment else {
            self.comment_pace = CommentPace::default();
            return false;
        };
        if field.is_empty() {
            self.comment_pace = CommentPace::default();
        }
        if key.code == KeyCode::Enter && key.modifiers.is_empty() && !burst {
            return self.comment_pace.review(field);
        }
        self.comment_pace.edit(field, key, at);
        if line_break(key) {
            self.burst_key(key);
            return true;
        }
        false
    }

    /// A clipped dialog can only edit or close an open field, never answer. A key of a burst is
    /// text that no field takes: it is refused as a paste is, with the hint to scroll. A key that
    /// would approve only gets the hint to scroll the command to its end. Only the question of a
    /// command that runs without the sandbox scrolls, so only it says anything about the hint.
    pub(in crate::app) fn clipped_key(&mut self, key: KeyEvent, burst: bool) {
        self.pending = None;
        self.comment_pace.hint = Hint::Typing;
        if self.scrolls() {
            if burst {
                self.refuse_text();
            } else if self.approving_key(key) {
                self.approve_refused.set(true);
            }
        }
        // Only a command without the sandbox guards the draft from a paste; every other dialog
        // keeps the keys it had.
        let paste = self.scrolls() && burst;
        match key.code {
            // A separate Esc closes the field; the Esc of a paste must not throw the draft away.
            KeyCode::Esc if !paste => self.comment = None,
            // A Backspace of a paste is not a deliberate deletion either.
            KeyCode::Backspace if !paste => {
                if let Some(field) = &mut self.comment {
                    field.pop();
                }
            }
            _ => {}
        }
    }

    /// The key would refuse the question (a decision that allows nothing): an unread command may
    /// be refused, never approved, so such a key is taken while its end is not on screen.
    pub(in crate::app) fn refusal_key(&self, key: KeyEvent) -> bool {
        if !self.scrolls() || self.comment.is_some() {
            return false;
        }
        let mut probe = self.clone();
        matches!(probe.key(key), Outcome::Decided(Decision::Deny { .. }))
    }

    /// The key would approve the question, or open the comment field: while the end of the command
    /// is not on screen it gets the hint to scroll and approves nothing.
    fn approving_key(&self, key: KeyEvent) -> bool {
        if self.comment.is_some() {
            return false;
        }
        if crate::input::answer_key(key).code == KeyCode::Tab {
            return true;
        }
        let mut probe = self.clone();
        matches!(
            probe.key(key),
            Outcome::Decided(decision) if !matches!(decision, Decision::Deny { .. })
        )
    }

    /// A refusal of a command whose end is still to be scrolled to stands while the dialog is in
    /// sight: only an approval waits for the whole command. A frame that hid the dialog after the
    /// refusal was read cancels it: the refusal was meant for a dialog in sight.
    pub(in crate::app) fn refusal_stands(&self) -> bool {
        self.scrolls()
            && self.in_sight.get()
            && !self.hidden.get()
            && self
                .pending
                .as_ref()
                .is_some_and(|(decision, ..)| matches!(decision, Decision::Deny { comment: None }))
    }

    /// A key of a burst (a paste typed by the terminal): it answers nothing; in the comment field
    /// the text is typed; keep line boundaries until local-only commands have been filtered.
    pub(crate) fn burst_key(&mut self, key: KeyEvent) {
        let plain = plain_character(key);
        if let Some(comment) = &mut self.comment {
            match key.code {
                KeyCode::Char(c) if plain => comment.push(c),
                KeyCode::Enter => comment.push('\n'),
                KeyCode::Char('j' | 'J') if key.modifiers == KeyModifiers::CONTROL => {
                    comment.push('\n');
                }
                KeyCode::Backspace => {
                    comment.pop();
                }
                _ => {}
            }
        } else if plain || line_break(key) {
            self.refuse_text();
        }
    }

    /// A paste goes into the comment field, cleaned as in the input field; otherwise it is not taken.
    pub(crate) fn paste(&mut self, pasted: &str) {
        if let Some(comment) = &mut self.comment {
            if comment.is_empty() {
                self.comment_pace = CommentPace::default();
            }
            self.comment_pace.hint = Hint::Typing;
            let text = clean(pasted);
            self.comment_pace.pace.paste_comment(&text);
            comment.push_str(&text);
        } else {
            self.refuse_text();
        }
    }

    /// Text came that no field takes.
    fn refuse_text(&mut self) {
        self.text_refused = true;
        self.selected = None;
    }

    /// `true`: the key does nothing, it may be the end of the refused text. An arrow ends that.
    pub(super) fn ends_refused_text(&mut self, key: KeyEvent) -> bool {
        if !self.text_refused || self.comment.is_some() {
            return false;
        }
        match crate::input::answer_key(key).code {
            KeyCode::Up | KeyCode::Down => {
                self.text_refused = false;
                false
            }
            KeyCode::Char('j' | 'k') => true,
            _ => false,
        }
    }

    /// The dialog's lines ([`Self::dialog`]) and under them that the text was not taken. Without
    /// room for one more line it stands in place of the keys: a dialog that does not fit takes no
    /// answer. A command keeps the rows of its dialog either way, so the notice never hides a
    /// line of it.
    pub(crate) fn window(&self, width: u16, theme: Theme, rows: usize) -> Vec<Line<'static>> {
        if !self.text_refused || self.comment.is_some() {
            return self.dialog(width, theme, rows);
        }
        let mut out = if self.scrolls() {
            let mut out = self.dialog(width, theme, rows);
            out.pop();
            out
        } else {
            let room = rows.saturating_sub(1);
            let mut out = self.dialog(width, theme, room);
            if out.len() > room {
                out = self.dialog(width, theme, rows);
                out.pop();
            }
            out
        };
        let hint = if self.asked.is_some() {
            text::ANSWER_FIRST.to_owned()
        } else if self.slash_input {
            text::slash_refused(width)
        } else if self.show_task_hint() || self.scroll.window.get().1 == 0 {
            text::scroll_refused(width, self.preview_kind == super::PreviewKind::AgentTask)
        } else {
            let comment = self.choices().contains(&super::Choice::DenyWithComment);
            text::approval_refused(width, comment)
        };
        let notice = Line::from(Span::styled(hint, theme.warning()));
        out.push(truncate(notice, width));
        out
    }
}

fn plain_character(key: KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char(_))
        && !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}
