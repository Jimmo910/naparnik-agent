//! Only the last line of the prompt and the draft belong to the editor.
//! Draw explicit rows so a terminal's delayed wrap at the right edge is immaterial.

use std::borrow::Cow;
use std::io::{self, Write};

use naparnik_core::user_question::BAR;
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use crate::input::{Editor, layout};

/// Reserve a column for the input cursor. Leave scripts and redirected output alone.
pub fn question(text: &str, terminal: bool) -> Cow<'_, str> {
    if terminal && let Some(width) = super::super::columns() {
        return Cow::Owned(wrapped(text, width.saturating_sub(1).max(1)));
    }
    Cow::Borrowed(text)
}

pub(super) fn wrapped(text: &str, width: u16) -> String {
    let mut rows = Vec::new();
    for line in text.split('\n') {
        if line.width() <= usize::from(width) {
            rows.push(line.to_owned());
            continue;
        }
        let (prefix, body) = line.strip_prefix(BAR).map_or(("", line), |s| (BAR, s));
        let inner = width.saturating_sub(prefix.width() as u16).max(1);
        for row in crate::app::lines::question_lines(body, inner) {
            rows.push(format!("{prefix}{row}"));
        }
    }
    rows.join("\r\n")
}

#[derive(Default)]
pub(super) struct Screen {
    size: Option<(u16, u16)>,
    cursor_row: u16,
    tail: Tail,
    column: Option<usize>,
    own_row: bool,
    pub(super) dumb: bool,
}

impl Screen {
    pub(super) fn refresh_size(&mut self) {
        if let Ok(size) = crossterm::terminal::size() {
            self.resize(size);
        }
    }

    pub(super) fn resize(&mut self, size: (u16, u16)) {
        if size.0 > 0 && size.1 > 0 {
            self.size = Some(size);
        }
    }

    pub(super) fn reset(&mut self) {
        self.cursor_row = 0;
        self.column = None;
        self.own_row = false;
    }

    pub(super) fn prompt(&mut self, label: &str) {
        self.own_row = !label.is_empty();
    }

    pub(super) fn erase(&mut self, out: &mut impl Write) -> io::Result<()> {
        if self.own_row {
            if self.dumb {
                writeln!(out, "\r")?;
            } else {
                up(out, self.cursor_row)?;
                out.write_all(b"\x1b[J")?;
            }
        }
        self.reset();
        Ok(())
    }

    /// Return true when the editor needs to repaint. The renderer closes
    /// an unfinished answer with a newline before a notice or a question.
    pub(super) fn output(&mut self, out: &mut impl Write, buf: &[u8]) -> io::Result<bool> {
        let split = buf.iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
        let (lines, rest) = buf.split_at(split);
        if !self.own_row && !self.dumb {
            self.tail.stream(out, lines, rest)?;
            return Ok(false);
        }
        if lines.is_empty() {
            self.tail.bytes.extend_from_slice(rest);
            return Ok(false);
        }
        let redraw = self.own_row;
        self.erase(out)?;
        out.write_all(&self.tail.bytes)?;
        out.write_all(lines)?;
        self.tail.bytes.clear();
        self.tail.bytes.extend_from_slice(rest);
        Ok(redraw)
    }

    /// The last column needs an explicit wrap even on terminals that delay it.
    pub(super) fn append(
        &mut self,
        out: &mut impl Write,
        prompt: &str,
        text: &str,
        c: char,
    ) -> io::Result<bool> {
        if prompt.is_empty() && !self.own_row {
            return Ok(false);
        }
        if c == '\n' {
            if self.dumb {
                writeln!(out, "\r")?;
            }
            return Ok(self.dumb);
        }
        let col = self
            .column
            .unwrap_or_else(|| prompt.rsplit('\n').next().unwrap_or_default().width());
        let end = match c {
            '\t' => col + 4,
            c if c.is_ascii() => col + 1,
            _ => {
                // A combining mark or a joiner can change the preceding glyph.
                let last = text.graphemes(true).next_back().unwrap_or_default();
                let before = last.strip_suffix(c).unwrap_or_default();
                let Some(start) = col.checked_sub(before.width()) else {
                    return Ok(false);
                };
                start + last.width()
            }
        };
        if end >= usize::from(self.size.unwrap_or((80, 24)).0) && !self.dumb {
            return Ok(false);
        }
        self.column = Some(end);
        if c == '\t' {
            out.write_all(b"    ")?;
        } else {
            write!(out, "{c}")?;
        }
        Ok(true)
    }

    pub(super) fn erase_last(&mut self, out: &mut impl Write, text: &str) -> io::Result<bool> {
        if !self.own_row {
            return Ok(false);
        }
        let width = match text.graphemes(true).next_back() {
            Some("\t") => 4,
            Some("\n") | None => return Ok(false),
            Some(g) => g.width(),
        };
        // Emptying a row can move the cursor back into a gap before a wide glyph.
        if self.dumb || width == 0 || self.column.unwrap_or_default() <= width {
            return Ok(false);
        }
        self.column = self.column.map(|col| col - width);
        for _ in 0..width {
            out.write_all(b"\x08 \x08")?;
        }
        Ok(true)
    }

    pub(super) fn draw(
        &mut self,
        out: &mut impl Write,
        prompt: &str,
        field: &Editor,
    ) -> io::Result<()> {
        if prompt.is_empty() && field.is_empty() && !self.dumb {
            self.erase(out)?;
            return self.tail.stream(out, &[], &[]);
        }
        let (width, height) = self.size.unwrap_or((80, 24));
        self.tail.cover(width);
        if self.dumb {
            writeln!(out, "\r")?;
            self.reset();
        }
        self.own_row = !prompt.is_empty() || !field.is_empty();
        let mut text = prompt.rsplit('\n').next().unwrap_or_default().to_owned();
        text.push_str(&field.text()[..field.cursor()].replace('\t', "    "));
        let cursor = text.len();
        text.push_str(&field.text()[field.cursor()..].replace('\t', "    "));
        if self.dumb {
            return out.write_all(text.replace('\n', "\r\n").as_bytes());
        }
        let rows = layout::rows(&text, width.into());
        let (row, column) = layout::locate(&text, &rows, cursor);
        self.column = Some(column);
        // A paste can exceed the height of the entire terminal.
        let first = rows.len().saturating_sub(height.into()).min(row);
        let visible = &rows[first..rows.len().min(first + usize::from(height))];
        up(out, self.cursor_row)?;
        write!(out, "\x1b[J")?;
        for (index, part) in visible.iter().enumerate() {
            if index != 0 {
                write!(out, "\r\n")?;
            }
            out.write_all(&text.as_bytes()[part.start..part.end])?;
        }
        self.cursor_row = (row - first) as u16;
        if !field.at_end() {
            up(out, (visible.len() - 1) as u16 - self.cursor_row)?;
            if column > 0 {
                write!(out, "\x1b[{column}C")?;
            }
        }
        Ok(())
    }
}

/// Without a draft, stream immediately. If typing starts mid-line, the
/// draft takes the current physical row. Replay just that part of the
/// answer when the newline arrives, leaving earlier wrapped rows alone.
#[derive(Default)]
struct Tail {
    bytes: Vec<u8>,
    visible: bool,
}

impl Tail {
    fn stream(&mut self, out: &mut impl Write, lines: &[u8], rest: &[u8]) -> io::Result<()> {
        if !self.visible {
            out.write_all(&self.bytes)?;
        }
        out.write_all(lines)?;
        out.write_all(rest)?;
        if !lines.is_empty() {
            self.bytes.clear();
        }
        self.bytes.extend_from_slice(rest);
        self.visible = !self.bytes.is_empty();
        Ok(())
    }

    fn cover(&mut self, width: u16) {
        if !std::mem::take(&mut self.visible) {
            return;
        }
        let Ok(line) = std::str::from_utf8(&self.bytes) else {
            return;
        };
        let width = usize::from(width);
        let (mut start, mut col) = (0, 0);
        for (i, glyph) in line.grapheme_indices(true) {
            let cells = if glyph == "\t" {
                (8 - col % 8).min(width.saturating_sub(col + 1))
            } else {
                glyph.width()
            };
            if col > 0 && col + cells > width {
                start = i;
                col = 0;
            }
            col += cells;
        }
        self.bytes.drain(..start);
    }
}

fn up(out: &mut impl Write, rows: u16) -> io::Result<()> {
    write!(out, "\r")?;
    if rows > 0 {
        write!(out, "\x1b[{rows}A")?;
    }
    Ok(())
}
