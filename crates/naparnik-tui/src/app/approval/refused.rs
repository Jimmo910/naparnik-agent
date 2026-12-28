//! Text pasted or typed in a burst while the question is open: only the comment field takes it.
//! Otherwise the Enter the user presses to send it must not answer. A letter of such text
//! may have moved the highlight (`j` is also `о`), so the highlight goes, and only the arrows
//! bring it back.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::display::sanitize;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use super::ApprovalPrompt;
use crate::app::lines::truncate;
use crate::input::clean;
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

impl ApprovalPrompt {
    /// A clipped dialog can only edit or close an open field, never answer.
    pub(in crate::app) fn clipped_key(&mut self, key: KeyCode) {
        self.pending = None;
        match key {
            KeyCode::Esc => self.comment = None,
            KeyCode::Backspace => {
                if let Some(field) = &mut self.comment {
                    field.pop();
                }
            }
            _ => {}
        }
    }

    /// A key of a burst (a paste typed by the terminal): it answers nothing; in the comment field
    /// the text is typed; keep line boundaries until local-only commands have been filtered.
    pub(crate) fn burst_key(&mut self, key: KeyEvent) {
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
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
        } else if (plain && matches!(key.code, KeyCode::Char(_)))
            || key.code == KeyCode::Enter
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('j' | 'J')))
        {
            self.refuse_text();
        }
    }

    /// A paste goes into the comment field, cleaned as in the input field; otherwise it is not taken.
    pub(crate) fn paste(&mut self, pasted: &str) {
        if let Some(comment) = &mut self.comment {
            comment.push_str(&clean(pasted));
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
    /// answer.
    pub(crate) fn window(&self, width: u16, theme: Theme, rows: usize) -> Vec<Line<'static>> {
        if !self.text_refused || self.comment.is_some() {
            return self.dialog(width, theme, rows);
        }
        let room = rows.saturating_sub(1);
        let mut out = self.dialog(width, theme, room);
        if out.len() > room {
            out = self.dialog(width, theme, rows);
            out.pop();
        }
        let notice = Line::from(Span::styled(text::TEXT_REFUSED, theme.warning()));
        out.push(truncate(notice, width));
        out
    }
}
