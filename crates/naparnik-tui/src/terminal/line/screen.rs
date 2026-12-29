//! Only the last line of the prompt and the draft belong to the editor.
//! Draw explicit rows so a terminal's delayed wrap at the right edge is immaterial.

use std::borrow::Cow;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU16, Ordering};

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

/// The prompt watch serializes a batch of echoed keys with each renderer write.
/// The reader records the cursor position while holding a shared watch guard.
#[derive(Default)]
pub struct Prompt {
    pub(super) text: String,
    rows_to_clear: AtomicU16,
}

impl From<&str> for Prompt {
    fn from(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            ..Self::default()
        }
    }
}

impl Prompt {
    pub(super) fn record(&self, screen: &Screen) {
        if self.text.is_empty() {
            self.rows_to_clear
                .store(screen.rows_to_clear, Ordering::Relaxed);
        }
    }

    /// Continue below the visible part of the draft when the cursor is inside it.
    pub fn write_output(&mut self, out: &mut impl Write, buf: &[u8]) -> io::Result<usize> {
        let rows = std::mem::take(self.rows_to_clear.get_mut());
        if rows > 1 {
            write!(out, "\x1b[{}B", rows - 1)?;
        }
        if rows > 0 {
            writeln!(out, "\r")?;
        }
        let written = out.write(buf)?;
        out.flush()?;
        Ok(written)
    }
}

#[derive(Default)]
pub(super) struct Screen {
    size: Option<(u16, u16)>,
    cursor_row: u16,
    rows_to_clear: u16,
    /// During a reply only the columns echoed since its last chunk are ours.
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
        self.rows_to_clear = 0;
        self.column = None;
        self.own_row = false;
    }

    /// The last column needs an explicit wrap even on terminals that delay it.
    pub(super) fn append(
        &mut self,
        out: &mut impl Write,
        prompt: &str,
        text: &str,
        c: char,
    ) -> io::Result<bool> {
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
        if self.dumb || width == 0 || self.column.unwrap_or_default() < width {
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
        if self.dumb || (prompt.is_empty() && !self.own_row) {
            writeln!(out, "\r")?;
            self.reset();
        }
        let (width, height) = self.size.unwrap_or((80, 24));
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
        self.own_row = true;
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
        self.rows_to_clear = 0;
        if !field.at_end() {
            self.rows_to_clear = visible.len() as u16 - self.cursor_row;
            up(out, self.rows_to_clear - 1)?;
            if column > 0 {
                write!(out, "\x1b[{column}C")?;
            }
        }
        Ok(())
    }
}

fn up(out: &mut impl Write, rows: u16) -> io::Result<()> {
    write!(out, "\r")?;
    if rows > 0 {
        write!(out, "\x1b[{rows}A")?;
    }
    Ok(())
}
