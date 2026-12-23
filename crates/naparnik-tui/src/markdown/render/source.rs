//! Opt-in source navigation through the same Markdown layout used by the UI.

use std::ops::Range;

use naparnik_core::display::{sanitize, sanitized_offset};

use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use ratatui::style::Style;
use unicode_segmentation::UnicodeSegmentation as _;

use super::{TAB, Writer, blocks, fence_marker, inline_code_style, link_style, parser_options};
use crate::markdown::highlight;
use crate::markdown::wrap::{self, Piece};

mod inline_code;

type Mark = (Range<usize>, usize);

pub(super) struct Trace {
    target: Range<usize>,
    row: Option<(usize, usize)>,
    code: Vec<Mark>,
    links: Vec<Option<Mark>>,
}

impl Trace {
    pub(super) fn observe(&mut self, index: usize, line: &[Piece]) {
        if let Some(first) = line.iter().filter_map(|piece| piece.origin).min()
            && self.row.is_none_or(|(byte, _)| first < byte)
        {
            self.row = Some((first, index));
        }
    }

    pub(super) fn mark_code(&mut self, text: &str, lines: Vec<Vec<Piece>>) -> Vec<Vec<Piece>> {
        let mut offset = 0;
        let marks = std::mem::take(&mut self.code);
        text.split_inclusive('\n')
            .zip(lines)
            .map(|(raw, pieces)| {
                let line = raw.trim_end_matches('\n');
                let line_range = offset..offset + line.len();
                let start = marks.partition_point(|(range, _)| range.end <= offset);
                let projected = marks[start..]
                    .iter()
                    .take_while(|(range, _)| range.start < line_range.end)
                    .filter_map(|(range, origin)| {
                        let overlap = intersect(range, &line_range)?;
                        let low = line.get(..overlap.start - offset)?.replace('\t', TAB).len();
                        let high = line.get(..overlap.end - offset)?.replace('\t', TAB).len();
                        Some((low..high, origin + overlap.start - range.start))
                    });
                let rendered = mark_line(pieces, projected);
                offset += raw.len();
                rendered
            })
            .collect()
    }
}

/// Replays a complete block with one selected source byte range, without changing render text,
/// layout, or styles. Returns the row containing its first actually displayed source glyph.
pub(crate) fn source_row(text: &str, target: Range<usize>, width: u16) -> usize {
    let start = target.start;
    if let Some(row) = mapped_row(text, target, width) {
        return row;
    }
    // Syntax without a visible glyph (a delimiter or reference definition) is still a
    // raw literal match. Use the containing or nearest preceding displayed block.
    blocks(text)
        .into_iter()
        .rev()
        .filter(|block| block.start <= start)
        .find_map(|block| mapped_row(text, block.start..block.end, width))
        .unwrap_or_default()
}

fn mapped_row(text: &str, target: Range<usize>, width: u16) -> Option<usize> {
    let start = sanitized_offset(text, target.start)?;
    let end = sanitized_offset(text, target.end)?;
    let clean = sanitize(text);
    let mut writer = Writer::new(usize::from(width).max(1), false);
    writer.trace = Some(Trace {
        target: start..end,
        row: None,
        code: Vec::new(),
        links: Vec::new(),
    });
    for (event, range) in Parser::new_ext(&clean, parser_options()).into_offset_iter() {
        writer.traced_event(event, &clean, range);
    }
    writer.flush_line();
    writer.trace?.row.map(|(_, index)| index)
}

impl Writer {
    /// Code between dim fence lines, highlighted, hard-wrapped (copying keeps the text).
    pub(super) fn code_block(&mut self, lang: &str, body: &str) {
        let width = self.available();
        let mut lines = vec![fence_marker(format!("```{lang}"))];
        let highlighted = highlight::highlight(body, lang);
        let highlighted = match &mut self.trace {
            Some(trace) => trace.mark_code(body, highlighted),
            None => highlighted,
        };
        for line in highlighted {
            let wrapped = wrap::char_wrap(&line, width);
            self.note_joins(self.lines.len() + lines.len(), &line, &wrapped);
            lines.extend(wrapped);
        }
        lines.push(fence_marker("```".to_owned()));
        self.emit(lines);
    }

    fn traced_event(&mut self, event: Event<'_>, source: &str, range: Range<usize>) {
        let raw = source.get(range.clone()).unwrap_or_default();
        match event {
            Event::Text(ref text) | Event::InlineHtml(ref text) => {
                self.traced_text(text, raw, range.start);
            }
            Event::Code(code) => {
                let style = self.style().patch(inline_code_style());
                let selected = self.mark(range.start, raw.len()).and_then(|(target, _)| {
                    let (output, origin) = inline_code::mark(&code, raw, &target)?;
                    Some((output, range.start + origin))
                });
                self.push_traced_pieces(&code, style, selected);
            }
            Event::Html(html) => self.traced_html(&html, raw, range.start),
            Event::Start(Tag::Link { ref dest_url, .. } | Tag::Image { ref dest_url, .. }) => {
                let mark = inline_destination(raw, dest_url.as_ref())
                    .and_then(|byte| self.mark(range.start + byte, dest_url.len()));
                if let Some(trace) = &mut self.trace {
                    trace.links.push(mark);
                }
                self.event(event);
            }
            Event::End(TagEnd::Link | TagEnd::Image) => self.finish_traced_link(),
            Event::InlineMath(ref math) | Event::DisplayMath(ref math) => {
                self.traced_text(math, raw, range.start);
            }
            _ => self.event(event),
        }
    }

    fn traced_text(&mut self, text: &str, raw: &str, base: usize) {
        if let Some((_, body)) = &self.code {
            let offset = body.len();
            let mark = raw
                .find(text)
                .and_then(|index| self.mark(base + index, text.len()));
            if let (Some((range, origin)), Some(trace)) = (mark, &mut self.trace) {
                trace
                    .code
                    .push((offset + range.start..offset + range.end, origin));
            }
            self.text(text);
            return;
        }
        for (_, link_text) in &mut self.links {
            link_text.push_str(text);
        }
        self.traced_piece(text, raw, base, self.style());
    }

    fn traced_html(&mut self, text: &str, raw: &str, base: usize) {
        // HTML literal lines use separate layout rows; each line starts at its actual byte offset.
        let mut offset = raw.find(text).map_or(base, |index| base + index);
        for with_newline in text.split_inclusive('\n') {
            let line = with_newline.trim_end_matches(['\r', '\n']);
            self.traced_piece(line, line, offset, Style::default());
            self.flush_line();
            offset += with_newline.len();
        }
    }

    fn finish_traced_link(&mut self) {
        let mark = self
            .trace
            .as_mut()
            .and_then(|trace| trace.links.pop())
            .flatten();
        let Some((dest, title)) = self.links.pop() else {
            return;
        };
        if dest.is_empty() || dest == title || dest.strip_prefix("mailto:") == Some(title.as_str())
        {
            return;
        }
        let text = format!(" ({dest})");
        let mark = mark.map(|(range, origin)| (range.start + 2..range.end + 2, origin));
        self.push_traced_pieces(&text, link_style(), mark);
    }

    fn traced_piece(&mut self, text: &str, raw: &str, base: usize, style: Style) {
        let selected = raw
            .find(text)
            .and_then(|index| self.mark(base + index, text.len()));
        self.push_traced_pieces(text, style, selected);
    }

    fn push_traced_pieces(&mut self, text: &str, style: Style, selected: Option<Mark>) {
        let Some((range, origin)) = selected else {
            self.push_piece(Piece::new(text.replace('\t', TAB), style));
            return;
        };
        let range = grapheme_cover(text, range);
        if range.start > 0 {
            self.push_piece(Piece::new(text[..range.start].replace('\t', TAB), style));
        }
        let mut hit = Piece::new(text[range.clone()].replace('\t', TAB), style);
        hit.origin = Some(origin);
        self.push_piece(hit);
        if range.end < text.len() {
            self.push_piece(Piece::new(text[range.end..].replace('\t', TAB), style));
        }
    }

    fn mark(&self, start: usize, len: usize) -> Option<Mark> {
        let trace = self.trace.as_ref()?;
        let overlap = intersect(&(start..start + len), &trace.target)?;
        Some((overlap.start - start..overlap.end - start, overlap.start))
    }
}

/// Inline URLs have a source position; reference definitions and generated destinations do not.
fn inline_destination(raw: &str, destination: &str) -> Option<usize> {
    let start = raw.rfind("](").map(|index| index + 2)?;
    let remaining = raw.get(start..)?;
    let trimmed = remaining.trim_start();
    let leading = remaining.len() - trimmed.len();
    let bare = trimmed.strip_prefix('<').unwrap_or(trimmed);
    bare.starts_with(destination)
        .then_some(start + leading + usize::from(trimmed.starts_with('<')))
}

fn grapheme_cover(text: &str, range: Range<usize>) -> Range<usize> {
    let start = text
        .grapheme_indices(true)
        .map(|(index, _)| index)
        .take_while(|index| *index <= range.start)
        .last()
        .unwrap_or_default();
    let end = text
        .grapheme_indices(true)
        .map(|(index, _)| index)
        .find(|index| *index >= range.end)
        .unwrap_or(text.len());
    start..end
}

fn intersect(left: &Range<usize>, right: &Range<usize>) -> Option<Range<usize>> {
    let start = left.start.max(right.start);
    let end = left.end.min(right.end);
    (start < end).then_some(start..end)
}

fn mark_line(pieces: Vec<Piece>, marks: impl Iterator<Item = Mark>) -> Vec<Piece> {
    let marks: Vec<_> = marks.collect();
    if marks.is_empty() {
        return pieces;
    }
    let mut offset = 0;
    let mut out = Vec::new();
    for piece in pieces {
        push_marked_piece(&mut out, &piece, offset, &marks);
        offset += piece.text.len();
    }
    out
}

fn push_marked_piece(out: &mut Vec<Piece>, piece: &Piece, offset: usize, marks: &[Mark]) {
    let span = offset..offset + piece.text.len();
    let mut next = offset;
    for (range, origin) in marks {
        if let Some(hit) = intersect(&span, range) {
            out.push(Piece::new(
                &piece.text[next - offset..hit.start - offset],
                piece.style,
            ));
            let mut marked = Piece::new(
                &piece.text[hit.start - offset..hit.end - offset],
                piece.style,
            );
            marked.origin = Some(origin + hit.start - range.start);
            out.push(marked);
            next = hit.end;
        }
    }
    out.push(Piece::new(&piece.text[next - offset..], piece.style));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::{RenderOptions, render_markdown};

    #[test]
    fn tracks_repeated_inline_code_after_normalized_newlines() {
        let text = "prefix words `界 needle\nneedle` suffix";
        let first = text.find("needle").unwrap();
        let second = text.rfind("needle").unwrap();
        for width in [9, 11] {
            let left = source_row(text, first..first + "needle".len(), width);
            let right = source_row(text, second..second + "needle".len(), width);
            assert!(left < right);
            let rows = render_markdown(text, width, RenderOptions { no_color: true });
            for index in [left, right] {
                let visual: String = rows[index]
                    .spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect();
                assert!(visual.contains("needle"));
            }
        }
    }

    #[test]
    fn tracks_a_match_inside_wrapped_highlighted_code() {
        let text = "```rust\nabcdefneedle\n```";
        let start = text.find("needle").unwrap();
        let row = source_row(text, start..start + "needle".len(), 6);
        let rows = render_markdown(text, 6, RenderOptions { no_color: false });
        let visual: String = rows[row]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(visual, "needle");
    }

    #[test]
    fn tracks_the_start_of_a_literal_that_spans_visual_rows() {
        let text = "before\n\nabcdefghijkl";
        let start = text.find("abcdef").unwrap();
        let row = source_row(text, start..text.len(), 5);
        let rows = render_markdown(text, 5, RenderOptions { no_color: true });
        let visual: String = rows[row]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(visual, "abcde");
    }
}
