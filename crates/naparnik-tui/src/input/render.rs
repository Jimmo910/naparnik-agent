//! Drawing the field: the text wrapped into rows after a prompt, a dim placeholder when empty,
//! and where the terminal cursor goes. Only modifiers (bold, dim, reversed) are used, no colors,
//! so the field looks the same with `NO_COLOR` and on light and dark themes.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Widget;
use unicode_width::UnicodeWidthStr;

use super::complete::Popup;
use super::layout::{self, Row};
use super::{InputState, PROMPT_WIDTH};
use crate::app::relabel;
use crate::text;
use naparnik_core::display::sanitize;

/// Prompt before the first row (followed by a space: [`PROMPT_WIDTH`] columns).
const PROMPT: &str = "›";
/// Most rows the text takes on screen; longer text scrolls to keep the cursor row visible.
pub(super) const MAX_FIELD_ROWS: usize = 10;
/// Most rows of the completion popup; more items scroll with the selection.
pub(super) const MAX_POPUP_ROWS: usize = 8;

/// The text laid out for an area: its rows, the cursor and the first row shown.
struct View<'a> {
    rows: std::cell::Ref<'a, [Row]>,
    cursor_row: usize,
    cursor_col: usize,
    /// Index of the first row shown.
    scroll: usize,
    /// Rows shown.
    height: usize,
}

fn to_u16(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

impl InputState {
    /// Rows of the text at `width` columns (prompt included), at most [`MAX_FIELD_ROWS`].
    fn field_rows(&self, width: u16) -> usize {
        self.editor
            .rows(Self::text_width(width))
            .len()
            .min(MAX_FIELD_ROWS)
    }

    fn popup_rows(&self) -> usize {
        self.popup.as_ref().map_or(0, |p| {
            p.items.len().min(MAX_POPUP_ROWS) + usize::from(p.cut)
        })
    }

    /// Height the field wants in an area `width` columns wide: the text rows (wrapped, at most
    /// ten; longer text scrolls) and the completion popup below them (at most eight rows of
    /// items, and one that says the file list was cut). In a smaller area the text keeps its rows
    /// and the popup gets what is left.
    pub fn desired_height(&self, width: u16) -> u16 {
        to_u16(self.field_rows(width) + self.popup_rows() + usize::from(self.search.is_some()))
    }

    fn view(&self, area: Rect) -> View<'_> {
        let text = self.text();
        let rows = self.editor.rows(Self::text_width(area.width));
        let (cursor_row, cursor_col) = layout::locate(text, &rows, self.cursor());
        // The query of a history search takes the row under the text.
        let room = usize::from(area.height) - usize::from(self.search.is_some() && area.height > 1);
        let height = rows.len().min(MAX_FIELD_ROWS).min(room);
        let scroll = (cursor_row + 1).saturating_sub(height);
        View {
            rows,
            cursor_row,
            cursor_col,
            scroll,
            height,
        }
    }

    /// The rows of text drawn in `area`, each with whether it continues the row above (none for the
    /// hint of an empty field).
    pub(crate) fn shown_rows(&self, area: Rect) -> Vec<(&str, bool)> {
        if self.is_empty() || area.height == 0 || area.width <= PROMPT_WIDTH {
            return Vec::new();
        }
        let View {
            rows,
            scroll,
            height,
            ..
        } = self.view(area);
        (scroll..scroll + height)
            .map(|index| {
                let row = rows[index];
                let continues = index > 0 && rows[index - 1].end == row.start;
                (&self.text()[row.start..row.end], continues)
            })
            .collect()
    }

    /// Where the terminal cursor goes when the field is drawn in `area` (`None` if the area is
    /// too small to show the text).
    pub fn cursor_position(&self, area: Rect) -> Option<Position> {
        if area.height == 0 || area.width <= PROMPT_WIDTH {
            return None;
        }
        let view = self.view(area);
        if let Some(query) = self.search_row(area, view.height) {
            let x = (area.x + PROMPT_WIDTH)
                .saturating_add(to_u16(query.width()))
                .min(area.right() - 1);
            return Some(Position { x, y: query.y });
        }
        let x = (area.x + PROMPT_WIDTH)
            .saturating_add(to_u16(view.cursor_col))
            .min(area.right() - 1);
        let y = area.y + to_u16(view.cursor_row - view.scroll);
        Some(Position { x, y })
    }
}

/// The row of the history search: where it is and its text up to the cursor.
struct SearchRow {
    y: u16,
    typed: String,
}

impl SearchRow {
    fn width(&self) -> usize {
        self.typed.width()
    }
}

impl InputState {
    /// The row under the `rows` rows of text; `None` when not searching or without room.
    fn search_row(&self, area: Rect, rows: usize) -> Option<SearchRow> {
        let search = self.search.as_ref()?;
        let y = area.y.saturating_add(to_u16(rows));
        (y < area.bottom()).then(|| SearchRow {
            y,
            typed: format!("{} {}", text::SEARCH_LABEL, sanitize(&search.query)),
        })
    }

    /// The query, whether it was found, and the keys.
    fn render_search(&self, area: Rect, rows: usize, buf: &mut Buffer) {
        let (Some(row), Some(search)) = (self.search_row(area, rows), &self.search) else {
            return;
        };
        let x = area.x + PROMPT_WIDTH;
        let room = usize::from(area.width - PROMPT_WIDTH);
        buf.set_stringn(x, row.y, &row.typed, room, Style::default());
        let hint = if search.failed {
            text::SEARCH_FAILED.to_owned()
        } else {
            relabel(&self.keys, text::SEARCH_KEYS)
        };
        let used = row.width() + 2;
        if used < room {
            let style = Style::default().add_modifier(Modifier::DIM);
            buf.set_stringn(x + to_u16(used), row.y, &hint, room - used, style);
        }
    }
}

impl Widget for &InputState {
    fn render(self, area: Rect, buf: &mut Buffer) {
        self.width.set(area.width);
        if area.height == 0 || area.width <= PROMPT_WIDTH {
            return;
        }
        let view = self.view(area);
        let text_x = area.x + PROMPT_WIDTH;
        let text_width = usize::from(area.width - PROMPT_WIDTH);
        let shown = view.rows.iter().enumerate().skip(view.scroll);
        for (y, (index, row)) in (area.y..).zip(shown.take(view.height)) {
            if index == 0 {
                let style = Style::default().add_modifier(Modifier::BOLD);
                buf.set_string(area.x, y, PROMPT, style);
            }
            if self.is_empty() {
                let style = Style::default().add_modifier(Modifier::DIM);
                buf.set_stringn(text_x, y, text::INPUT_HINT, text_width, style);
            } else {
                let part = &self.text()[row.start..row.end];
                buf.set_stringn(text_x, y, part, text_width, Style::default());
            }
        }
        self.render_search(area, view.height, buf);
        if let Some(popup) = &self.popup {
            let top = area.y + to_u16(view.height);
            let rows = self.popup_rows().min(usize::from(area.bottom() - top));
            render_popup(
                popup,
                Rect::new(text_x, top, area.width - PROMPT_WIDTH, to_u16(rows)),
                buf,
            );
        }
    }
}

/// The dim line under the items of a cut file list, when there is a row for it besides the
/// selected item; returns how many rows are left for the items.
fn render_cut_note(popup: &Popup, area: Rect, buf: &mut Buffer) -> usize {
    let rows = usize::from(area.height);
    if !popup.cut || (rows == 1 && !popup.items.is_empty()) {
        return rows;
    }
    let left = rows.saturating_sub(1);
    if rows > 0 {
        let y = area.y + to_u16(popup.items.len().min(left));
        let style = Style::default().add_modifier(Modifier::DIM);
        buf.set_stringn(area.x, y, text::FILES_CUT, usize::from(area.width), style);
    }
    left
}

/// The popup's items, the selected one reversed, scrolled so it is visible. Labels and
/// descriptions are escaped: file names may contain control characters.
fn render_popup(popup: &Popup, area: Rect, buf: &mut Buffer) {
    let visible = render_cut_note(popup, area, buf);
    if visible == 0 {
        return;
    }
    let first = (popup.selected + 1).saturating_sub(visible);
    let shown: Vec<_> = popup
        .items
        .iter()
        .enumerate()
        .skip(first)
        .take(visible)
        .collect();
    let labels: Vec<String> = shown
        .iter()
        .map(|(_, item)| sanitize(&item.label).into_owned())
        .collect();
    let label_width = labels.iter().map(|l| l.width()).max().unwrap_or(0);
    let width = usize::from(area.width);
    for ((y, (index, item)), label) in (area.y..).zip(shown).zip(labels) {
        buf.set_stringn(area.x, y, &label, width, Style::default());
        let detail_x = label_width + 2;
        if !item.detail.is_empty() && detail_x < width {
            let style = Style::default().add_modifier(Modifier::DIM);
            let x = area.x + to_u16(detail_x);
            buf.set_stringn(x, y, sanitize(&item.detail), width - detail_x, style);
        }
        if index == popup.selected {
            let row = Rect::new(area.x, y, area.width, 1);
            buf.set_style(row, Style::default().add_modifier(Modifier::REVERSED));
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::input::tests::{key, typed};
    use crossterm::event::KeyCode;

    /// Draws the field like the app does (`height` rows, the field's own wish when `None`) and
    /// returns the screen text, trailing spaces trimmed, and the cursor.
    pub(in crate::input) fn draw(
        state: &InputState,
        width: u16,
        height: Option<u16>,
    ) -> (Vec<String>, Position) {
        let height = height.unwrap_or_else(|| state.desired_height(width));
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                f.render_widget(state, area);
                if let Some(p) = state.cursor_position(area) {
                    f.set_cursor_position(p);
                }
            })
            .unwrap();
        let cursor = terminal.get_cursor_position().unwrap();
        let buf = terminal.backend().buffer();
        let mut lines = Vec::new();
        for y in 0..height {
            let mut line = String::new();
            let mut skip = 0;
            for x in 0..width {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let symbol = buf[(x, y)].symbol();
                skip = symbol.width().saturating_sub(1);
                line.push_str(symbol);
            }
            lines.push(line.trim_end().to_string());
        }
        (lines, cursor)
    }

    const LONG: &str = "Привет! Это длинное сообщение, которое не помещается в одну строку.\n\
                        Вторая строка: 中文字符 и ещё текст\n\
                        一二三四五六七八九十一二三四五六七八九十";

    #[test]
    fn empty_field_shows_the_prompt_and_a_dim_placeholder() {
        let s = InputState::new();
        for width in [40, 80] {
            let (lines, cursor) = draw(&s, width, None);
            assert_eq!(lines, ["› Сообщение (/ команды, @ файлы)"]);
            assert_eq!(cursor, Position { x: 2, y: 0 });
        }
        let mut terminal = Terminal::new(TestBackend::new(40, 1)).unwrap();
        terminal.draw(|f| f.render_widget(&s, f.area())).unwrap();
        let buf = terminal.backend().buffer();
        assert!(buf[(0, 0)].modifier.contains(Modifier::BOLD));
        assert!(buf[(2, 0)].modifier.contains(Modifier::DIM));
        assert_eq!(buf[(2, 0)].fg, ratatui::style::Color::Reset);
    }

    #[test]
    fn text_wraps_at_80_columns() {
        let mut s = InputState::new();
        s.set_text(LONG);
        assert_eq!(s.desired_height(80), 3);
        let (lines, cursor) = draw(&s, 80, None);
        assert_eq!(
            lines,
            [
                "› Привет! Это длинное сообщение, которое не помещается в одну строку.",
                "  Вторая строка: 中文字符 и ещё текст",
                "  一二三四五六七八九十一二三四五六七八九十",
            ]
        );
        assert_eq!(cursor, Position { x: 42, y: 2 });
    }

    #[test]
    fn text_wraps_at_40_columns_with_the_cursor_on_the_right_row() {
        let mut s = InputState::new();
        s.set_text(LONG);
        assert_eq!(s.desired_height(40), 5);
        let (lines, cursor) = draw(&s, 40, None);
        assert_eq!(
            lines,
            [
                "› Привет! Это длинное сообщение, которое",
                "   не помещается в одну строку.",
                "  Вторая строка: 中文字符 и ещё текст",
                "  一二三四五六七八九十一二三四五六七八九",
                "  十",
            ]
        );
        assert_eq!(cursor, Position { x: 4, y: 4 });
        // The cursor after the last character of a full row goes to the start of the next.
        s.set_text("Привет! Это длинное сообщение, которое не помещается");
        s.handle_key(key(KeyCode::Home));
        for _ in 0..38 {
            s.handle_key(key(KeyCode::Right));
        }
        let (lines, cursor) = draw(&s, 40, None);
        assert_eq!(lines[1], "   не помещается");
        assert_eq!(cursor, Position { x: 2, y: 1 });
        s.handle_key(key(KeyCode::Left));
        assert_eq!(draw(&s, 40, None).1, Position { x: 39, y: 0 });
    }

    #[test]
    fn long_text_scrolls_to_keep_the_cursor_visible() {
        let mut s = InputState::new();
        let text: Vec<String> = (1..=12).map(|i| format!("строка {i}")).collect();
        s.set_text(&text.join("\n"));
        assert_eq!(s.desired_height(40), 10);
        let (lines, cursor) = draw(&s, 40, None);
        assert_eq!(lines[0], "  строка 3");
        assert_eq!(lines[9], "  строка 12");
        assert_eq!(cursor, Position { x: 11, y: 9 });
        // At the top the prompt row is shown again.
        for _ in 0..11 {
            s.handle_key(key(KeyCode::Up));
        }
        let (lines, cursor) = draw(&s, 40, None);
        assert_eq!(lines[0], "› строка 1");
        assert_eq!(cursor.y, 0);
        // A smaller area than wished: still the cursor row.
        typed(&mut s, "!");
        let (lines, cursor) = draw(&s, 40, Some(2));
        assert_eq!(lines, ["› строка 1!", "  строка 2"]);
        assert_eq!(cursor, Position { x: 11, y: 0 });
    }

    #[test]
    fn too_narrow_area_draws_nothing_and_has_no_cursor() {
        let mut s = InputState::new();
        s.set_text("abc");
        let area = Rect::new(0, 0, PROMPT_WIDTH, 1);
        assert_eq!(s.cursor_position(area), None);
        let mut buf = Buffer::empty(area);
        (&s).render(area, &mut buf);
        assert_eq!(buf, Buffer::empty(area));
    }
}
