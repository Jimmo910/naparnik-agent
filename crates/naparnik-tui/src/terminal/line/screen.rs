//! Only the last line of the prompt and the draft belong to the editor.
//! Draw explicit rows so a terminal's delayed wrap at the right edge is immaterial.

use std::borrow::Cow;
use std::io::{self, Write};

use naparnik_core::user_question::BAR;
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
    pub(super) streaming: bool,
}

impl Screen {
    pub(super) fn resize(&mut self, size: (u16, u16)) {
        if size.0 > 0 && size.1 > 0 {
            self.size = Some(size);
        }
    }

    pub(super) fn reset(&mut self) {
        self.cursor_row = 0;
    }

    pub(super) fn draw(
        &mut self,
        out: &mut impl Write,
        prompt: &str,
        field: &Editor,
    ) -> io::Result<()> {
        // The renderer can print between keystrokes during a turn. Append ordinary
        // typing to the stream and start edits on a fresh row, never erase a reply.
        if self.streaming {
            writeln!(out, "\r")?;
            self.reset();
        }
        let (width, height) = self.size.unwrap_or((80, 24));
        let mut text = prompt.rsplit('\n').next().unwrap_or_default().to_owned();
        text.push_str(&field.text()[..field.cursor()].replace('\t', "    "));
        let cursor = text.len();
        text.push_str(&field.text()[field.cursor()..].replace('\t', "    "));
        let rows = layout::rows(&text, width.into());
        let (row, column) = layout::locate(&text, &rows, cursor);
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

fn up(out: &mut impl Write, rows: u16) -> io::Result<()> {
    write!(out, "\r")?;
    if rows > 0 {
        write!(out, "\x1b[{rows}A")?;
    }
    Ok(())
}
