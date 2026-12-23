//! One-shot rendering of (already sanitized) markdown into terminal lines at a given width, and
//! the top-level block structure the streaming renderer uses to decide what is final.
//!
//! Layout rules, chosen so that rendering a prefix of a document gives a prefix of the lines of
//! the whole document (the streaming renderer relies on it): soft line breaks keep the model's
//! line structure (each source line starts a new terminal line), blocks are separated by one
//! blank line placed before the next block, lists are always rendered tight.
//!
//! Rendering can also start at a top-level block boundary of a longer document ([`Context`]):
//! the lines are then exactly the ones the whole document has after that boundary, so the
//! streaming renderer never parses text before its last boundary again.

use std::collections::{BTreeMap, HashMap};

use pulldown_cmark::{
    BrokenLink, BrokenLinkCallback, CodeBlockKind, CowStr, Event, HeadingLevel, Options, Parser,
    Tag, TagEnd,
};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::RenderOptions;
use super::table::Table;
use super::wrap::{self, Piece};
use crate::theme;

mod joins;
mod source;
pub(crate) use joins::{Join, joins};
pub(crate) use source::source_row;

fn parser_options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

/// Spaces a tab in text becomes.
const TAB: &str = "    ";

fn heading_style(level: HeadingLevel) -> Style {
    let style = Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD);
    match level {
        HeadingLevel::H1 => style.add_modifier(Modifier::UNDERLINED),
        HeadingLevel::H2 => style,
        _ => style.add_modifier(Modifier::ITALIC),
    }
}

fn inline_code_style() -> Style {
    Style::new().fg(theme::CODE)
}

fn link_style() -> Style {
    Style::new()
        .fg(theme::LINK)
        .add_modifier(Modifier::UNDERLINED)
}

fn quote_style() -> Style {
    Style::new().fg(theme::QUOTE)
}

fn marker_style() -> Style {
    Style::new().fg(theme::ACCENT)
}

fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

/// Kind of a top-level block, as far as committing is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockKind {
    /// Cannot change once its last line is there: ATX heading, thematic break, closed fence.
    Final,
    /// A paragraph, list, quote or HTML block: later lines may still join it.
    Open,
}

/// A top-level block of a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Block {
    /// Byte offset of its first character.
    pub(crate) start: usize,
    /// Byte offset just past its source.
    pub(crate) end: usize,
    pub(crate) kind: BlockKind,
    /// Contains a table or a code block that is not closed yet: kept live as a whole.
    pub(crate) holds: bool,
}

/// The top-level blocks of `src`.
pub(crate) fn blocks(src: &str) -> Vec<Block> {
    super::count_work(src.len());
    let mut out: Vec<Block> = Vec::new();
    let mut depth = 0usize;
    for (event, range) in Parser::new_ext(src, parser_options()).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                let holds = match &tag {
                    Tag::Table(_) | Tag::CodeBlock(CodeBlockKind::Indented) => true,
                    Tag::CodeBlock(CodeBlockKind::Fenced(_)) => {
                        !fence_closed(src.get(range.clone()).unwrap_or(""))
                    }
                    _ => false,
                };
                if depth == 0 {
                    let kind = match &tag {
                        Tag::Heading { .. } | Tag::CodeBlock(CodeBlockKind::Fenced(_)) => {
                            BlockKind::Final
                        }
                        _ => BlockKind::Open,
                    };
                    out.push(Block {
                        start: range.start,
                        end: range.end,
                        kind,
                        holds: false,
                    });
                }
                if holds && let Some(last) = out.last_mut() {
                    last.holds = true;
                }
                depth += 1;
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::Rule if depth == 0 => out.push(Block {
                start: range.start,
                end: range.end,
                kind: BlockKind::Final,
                holds: false,
            }),
            _ => {}
        }
    }
    out
}

/// Whether the source of a fenced code block ends with its closing fence. Container markers
/// (`>`, indentation) in front of the fences are skipped.
fn fence_closed(block: &str) -> bool {
    let strip = |line: &str| line.trim_start_matches([' ', '\t', '>']).to_owned();
    let mut lines = block.lines();
    let Some(first) = lines.next().map(strip) else {
        return false;
    };
    let Some(fence_char) = first.chars().next().filter(|c| *c == '`' || *c == '~') else {
        return false;
    };
    let fence_len = first.chars().take_while(|c| *c == fence_char).count();
    let Some(last) = lines.rfind(|l| !l.trim().is_empty()).map(strip) else {
        return false;
    };
    let run = last.chars().take_while(|c| *c == fence_char).count();
    run >= fence_len && last.chars().skip(run).all(char::is_whitespace)
}

/// Link reference definitions by label (see [`ref_key`]): destination.
pub(crate) type RefMap = HashMap<String, String>;

/// What the document has before the text being rendered, when that text starts at a top-level
/// block boundary of a longer document.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Context<'a> {
    /// The earlier text rendered to at least one line: the first block gets a blank line.
    pub(crate) preceded: bool,
    /// Link reference definitions of the earlier text.
    pub(crate) refs: Option<&'a RefMap>,
}

/// Lines of a rendered text and the link reference definitions found in it.
pub(crate) struct Rendered {
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) defs: Vec<(String, String)>,
}

/// The key a link label is looked up by: whitespace runs collapsed, case folded.
fn ref_key(label: &str) -> String {
    label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Resolves references the text itself does not define from the definitions of earlier text.
struct EarlierRefs<'a>(Option<&'a RefMap>);

impl<'input> BrokenLinkCallback<'input> for EarlierRefs<'_> {
    fn handle_broken_link(
        &mut self,
        link: BrokenLink<'input>,
    ) -> Option<(CowStr<'input>, CowStr<'input>)> {
        let dest = self.0?.get(&ref_key(&link.reference))?;
        Some((dest.clone().into(), CowStr::from("")))
    }
}

/// Renders sanitized markdown to lines of at most `width` columns.
pub(crate) fn render(src: &str, width: u16, opts: RenderOptions) -> Vec<Line<'static>> {
    render_in(src, width, opts, Context::default()).lines
}

/// Renders `src`, which follows the text `ctx` describes, to the lines the whole document has
/// after it.
pub(crate) fn render_in(src: &str, width: u16, opts: RenderOptions, ctx: Context<'_>) -> Rendered {
    super::count_work(src.len());
    let mut writer = Writer::new(usize::from(width).max(1), ctx.preceded);
    let mut parser =
        Parser::new_with_broken_link_callback(src, parser_options(), Some(EarlierRefs(ctx.refs)));
    for event in parser.by_ref() {
        writer.event(event);
    }
    writer.flush_line();
    let defs = parser
        .reference_definitions()
        .iter()
        .map(|(label, def)| (ref_key(label), def.dest.to_string()))
        .collect();
    let lines = writer
        .lines
        .into_iter()
        .map(|line| finish_line(line, opts))
        .collect();
    Rendered { lines, defs }
}

fn finish_line(line: Line<'static>, opts: RenderOptions) -> Line<'static> {
    if opts.no_color {
        strip_colors(line)
    } else {
        line
    }
}

/// A line of a top-level block: what the writer emits for `pieces` outside any container.
pub(crate) fn top_level_line(mut pieces: Vec<Piece>, opts: RenderOptions) -> Line<'static> {
    trim_end(&mut pieces);
    finish_line(wrap::to_line(pieces), opts)
}

/// The fence line above or below code (`` ```bsl ``, `` ``` ``).
pub(crate) fn fence_marker(text: String) -> Vec<Piece> {
    vec![Piece::new(text, dim())]
}

/// The language of a fenced code block from its info string (`bsl`, `rust,ignore` -> `rust`).
fn fence_lang(info: &str) -> String {
    info.split(|c: char| c.is_whitespace() || c == ',' || c == '{')
        .next()
        .unwrap_or("")
        .to_owned()
}

/// The language of the fenced code block `opening` (its first line) starts; `None` if it does
/// not start one.
pub(crate) fn opening_fence_lang(opening: &str) -> Option<String> {
    super::count_work(opening.len());
    Parser::new_ext(opening, parser_options()).find_map(|event| match event {
        Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => Some(fence_lang(&info)),
        _ => None,
    })
}

/// Keeps bold/italic/... and drops every color.
fn strip_colors(mut line: Line<'static>) -> Line<'static> {
    line.style = Style::default()
        .add_modifier(line.style.add_modifier)
        .remove_modifier(line.style.sub_modifier);
    for span in &mut line.spans {
        span.style = Style::default()
            .add_modifier(span.style.add_modifier)
            .remove_modifier(span.style.sub_modifier);
    }
    line
}

enum Container {
    Quote,
    Item { marker: String, first: bool },
}

struct Writer {
    width: usize,
    /// Lines come before the text (see [`Context::preceded`]).
    preceded: bool,
    lines: Vec<Line<'static>>,
    containers: Vec<Container>,
    /// Inline styles in effect (emphasis, heading, ...), applied in order.
    styles: Vec<Style>,
    /// The logical line being built.
    current: Vec<Piece>,
    /// A blank line goes before the next block.
    blank_pending: bool,
    /// Open lists: the next number of an ordered one.
    lists: Vec<Option<u64>>,
    /// Open links and images: destination and the text seen so far.
    links: Vec<(String, String)>,
    /// Inside a code block: its language and text.
    code: Option<(String, String)>,
    table: Option<Table>,
    trace: Option<source::Trace>,
    /// Noted only for copying ([`joins()`]).
    joins: Option<BTreeMap<usize, Join>>,
}

impl Writer {
    fn new(width: usize, preceded: bool) -> Self {
        Self {
            width,
            preceded,
            lines: Vec::new(),
            containers: Vec::new(),
            styles: Vec::new(),
            current: Vec::new(),
            blank_pending: preceded,
            lists: Vec::new(),
            links: Vec::new(),
            code: None,
            table: None,
            trace: None,
            joins: None,
        }
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.text(&text),
            Event::Code(code) => {
                let style = self.style().patch(inline_code_style());
                self.push_piece(Piece::new(code.replace('\t', TAB), style));
            }
            Event::Html(html) => {
                for line in html.lines() {
                    self.push_piece(Piece::new(line.replace('\t', TAB), Style::default()));
                    self.flush_line();
                }
            }
            Event::InlineHtml(html) => self.text(&html),
            Event::SoftBreak | Event::HardBreak => {
                if self.table.is_some() {
                    self.push_piece(Piece::new(" ", self.style()));
                } else {
                    self.flush_line();
                }
            }
            Event::Rule => {
                self.start_block();
                let rule = "─".repeat(self.available());
                self.emit(vec![vec![Piece::new(rule, dim())]]);
                self.end_block();
            }
            Event::TaskListMarker(done) => {
                let mark = if done { "[x] " } else { "[ ] " };
                self.push_piece(Piece::new(mark, marker_style()));
            }
            Event::FootnoteReference(name) => self.text(&format!("[^{name}]")),
            Event::InlineMath(math) | Event::DisplayMath(math) => self.text(&math),
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph | Tag::HtmlBlock => self.start_block(),
            Tag::Heading { level, .. } => {
                self.start_block();
                self.styles.push(heading_style(level));
            }
            Tag::BlockQuote(_) => {
                self.start_block();
                self.containers.push(Container::Quote);
            }
            Tag::CodeBlock(kind) => {
                self.start_block();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => fence_lang(&info),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(first) => {
                if self.lists.is_empty() {
                    self.start_block();
                } else {
                    self.flush_line();
                }
                self.lists.push(first);
            }
            Tag::Item => {
                self.flush_line();
                let depth = self.lists.len();
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let marker = format!("{n}. ");
                        *n += 1;
                        marker
                    }
                    _ => match depth {
                        0 | 1 => "• ",
                        2 => "◦ ",
                        _ => "▪ ",
                    }
                    .to_owned(),
                };
                self.containers.push(Container::Item {
                    marker,
                    first: true,
                });
            }
            Tag::Table(aligns) => {
                self.start_block();
                self.table = Some(Table::new(aligns));
            }
            Tag::TableHead => self.with_table(|t| t.start_row(true)),
            Tag::TableRow => self.with_table(|t| t.start_row(false)),
            Tag::TableCell => self.with_table(Table::start_cell),
            Tag::Emphasis => self
                .styles
                .push(Style::new().add_modifier(Modifier::ITALIC)),
            Tag::Strong => self.styles.push(Style::new().add_modifier(Modifier::BOLD)),
            Tag::Strikethrough => self
                .styles
                .push(Style::new().add_modifier(Modifier::CROSSED_OUT)),
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.links.push((dest_url.into_string(), String::new()));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::HtmlBlock => self.end_block(),
            TagEnd::Heading(_) => {
                self.flush_line();
                self.styles.pop();
                self.end_block();
            }
            TagEnd::BlockQuote(_) => {
                self.flush_line();
                self.containers.pop();
                self.end_block();
            }
            TagEnd::CodeBlock => {
                if let Some((lang, body)) = self.code.take() {
                    self.code_block(&lang, &body);
                }
                self.end_block();
            }
            TagEnd::List(_) => {
                self.flush_line();
                self.lists.pop();
                self.end_block();
            }
            TagEnd::Item => {
                self.flush_line();
                if let Some(Container::Item { first: true, .. }) = self.containers.last() {
                    // An empty item: just its marker.
                    self.emit(vec![Vec::new()]);
                }
                self.containers.pop();
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    let lines = table.layout(self.available(), dim());
                    self.emit(lines);
                }
                self.end_block();
            }
            TagEnd::TableHead | TagEnd::TableRow => self.with_table(Table::end_row),
            TagEnd::TableCell => self.with_table(Table::end_cell),
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link | TagEnd::Image => {
                if let Some((dest, text)) = self.links.pop() {
                    let same = dest == text || dest.strip_prefix("mailto:") == Some(text.as_str());
                    if !dest.is_empty() && !same {
                        self.push_piece(Piece::new(format!(" ({dest})"), link_style()));
                    }
                }
            }
            _ => {}
        }
    }

    fn with_table(&mut self, f: impl FnOnce(&mut Table)) {
        if let Some(table) = self.table.as_mut() {
            f(table);
        }
    }

    fn style(&self) -> Style {
        self.styles
            .iter()
            .fold(Style::default(), |acc, style| acc.patch(*style))
    }

    fn text(&mut self, text: &str) {
        if let Some((_, body)) = self.code.as_mut() {
            body.push_str(text);
            return;
        }
        for (_, link_text) in &mut self.links {
            link_text.push_str(text);
        }
        self.push_piece(Piece::new(text.replace('\t', TAB), self.style()));
    }

    fn push_piece(&mut self, piece: Piece) {
        match self.table.as_mut() {
            Some(table) => table.push(piece),
            None => self.current.push(piece),
        }
    }

    /// Container prefix of a line: quote bars, list markers on the first line of an item and
    /// their width in spaces after it.
    fn prefix(&self, first_line: bool) -> Vec<Piece> {
        self.containers
            .iter()
            .map(|c| match c {
                Container::Quote => Piece::new("│ ", quote_style()),
                Container::Item { marker, first } if first_line && *first => {
                    Piece::new(marker.clone(), marker_style())
                }
                Container::Item { marker, .. } => {
                    Piece::new(" ".repeat(wrap::width(marker)), Style::default())
                }
            })
            .collect()
    }

    /// Columns left for content after the prefix (at least one).
    fn available(&self) -> usize {
        self.width
            .saturating_sub(wrap::pieces_width(&self.prefix(false)))
            .max(1)
    }

    /// Adds content lines with their prefixes.
    fn emit(&mut self, lines: Vec<Vec<Piece>>) {
        for (i, content) in lines.into_iter().enumerate() {
            let mut line = self.prefix(i == 0);
            line.extend(content);
            trim_end(&mut line);
            if let Some(trace) = &mut self.trace {
                trace.observe(self.lines.len(), &line);
            }
            self.lines.push(wrap::to_line(line));
            if i == 0 {
                for c in &mut self.containers {
                    if let Container::Item { first, .. } = c {
                        *first = false;
                    }
                }
            }
        }
    }

    /// Ends the logical line being built: wraps and emits it.
    fn flush_line(&mut self) {
        if self.current.is_empty() {
            return;
        }
        let current = std::mem::take(&mut self.current);
        let wrapped = wrap::word_wrap(&current, self.available());
        self.note_joins(self.lines.len(), &current, &wrapped);
        self.emit(wrapped);
    }

    fn start_block(&mut self) {
        self.flush_line();
        if self.blank_pending && (self.preceded || !self.lines.is_empty()) {
            self.emit(vec![Vec::new()]);
        }
        self.blank_pending = false;
    }

    fn end_block(&mut self) {
        self.flush_line();
        if self.lists.is_empty() {
            self.blank_pending = true;
        }
    }
}

/// Drops trailing spaces of a line (prefix of an empty line, padding of the last table column).
fn trim_end(line: &mut Vec<Piece>) {
    while let Some(last) = line.last_mut() {
        let trimmed = last.text.trim_end_matches(' ').len();
        if trimmed == 0 {
            line.pop();
        } else {
            last.text.truncate(trimmed);
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fences_are_recognised_as_closed_only_with_a_long_enough_closing_fence() {
        assert!(fence_closed("```bsl\nкод\n```\n"));
        assert!(fence_closed("````\nкод\n`````"));
        assert!(fence_closed("~~~\nкод\n~~~\n"));
        assert!(fence_closed("```\n  > ```\n"));
        assert!(!fence_closed("```bsl\nкод\n"));
        assert!(!fence_closed("````\nкод\n```\n"));
        assert!(!fence_closed("```\nкод\n``` текст\n"));
        assert!(!fence_closed("```bsl\n"));
    }

    #[test]
    fn blocks_mark_tables_and_open_fences() {
        let src = "# Заголовок\n\nтекст\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```\nкод\n";
        let found = blocks(src);
        let kinds: Vec<(BlockKind, bool)> = found.iter().map(|b| (b.kind, b.holds)).collect();
        assert_eq!(
            kinds,
            [
                (BlockKind::Final, false),
                (BlockKind::Open, false),
                (BlockKind::Open, true),
                (BlockKind::Final, true),
            ]
        );
        assert_eq!(found[1].start, src.find("текст").unwrap_or(0));
    }
}
