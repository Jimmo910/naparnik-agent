//! Application-owned transcript: retain logical text, render to the current screen width.

use std::collections::{BTreeMap, BTreeSet};

use naparnik_core::display::sanitize;
use naparnik_core::protocol::{Event, Op};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::lines::{truncate_keeping_end, wrap_all, wrap_hanging};
use super::startup::Startup;
use super::tools::history_indentation;
use super::{App, AppEffect};
use crate::markdown::{MarkdownStream, RenderOptions, render_markdown};

mod search;
mod select;
pub(super) use select::Mouse;

/// Logical line and the number of spaces each continuation should receive.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutHistoryLine {
    pub line: Line<'static>,
    pub continuation: u16,
    /// One row cut to the width, not wrapped: a call line, whose last span (its result mark)
    /// is kept.
    pub truncate: bool,
}

#[derive(Debug)]
enum Block {
    Plain(Line<'static>),
    Markdown(String),
    /// Only the first block: the startup header, see [`Startup`].
    Header(Startup),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Anchor {
    block: usize,
    offset: usize,
}

#[derive(Debug)]
struct Row {
    anchor: Anchor,
    line: Line<'static>,
}

#[derive(Debug, Default)]
pub(super) struct Transcript {
    active: bool,
    width: u16,
    blocks: Vec<Block>,
    hanging: BTreeMap<usize, u16>,
    truncated: BTreeSet<usize>,
    rows: Vec<Row>,
    committed_rows: usize,
    draft_committed_rows: usize,
    draft_fence_rows: usize,
    draft_dirty: bool,
    draft_reflow: bool,
    search: search::Search,
    // Kept with the rows: it moves with the text.
    selection: Option<select::Selection>,
    // None follows the tail; an explicit anchor stays on the same transcript
    // content when new blocks arrive.
    top: Option<Anchor>,
    // Pieces of text that came at the end since the view left it.
    unseen: usize,
}

impl Transcript {
    fn push_layout_line(&mut self, row: &LayoutHistoryLine, opts: RenderOptions) {
        let block = self.blocks.len();
        if row.truncate {
            self.truncated.insert(block);
        } else if row.continuation > 0 {
            self.hanging.insert(block, row.continuation);
        }
        self.push(Block::Plain(row.line.clone()), opts, false);
    }

    fn add_rows(&mut self, block: usize, opts: RenderOptions) {
        let rows = match &self.blocks[block] {
            Block::Plain(line) if self.truncated.contains(&block) => {
                vec![truncate_keeping_end(line.clone(), self.width)]
            }
            Block::Plain(line) => {
                let continuation = self.hanging.get(&block).copied().unwrap_or_default();
                wrap_hanging(line.clone(), self.width, continuation)
            }
            Block::Markdown(text) => render_markdown(text, self.width, opts),
            Block::Header(header) => header.lines(self.width, opts.no_color),
        };
        self.append_rows(block, rows);
    }

    fn append_rows(&mut self, block: usize, rows: Vec<Line<'static>>) {
        let hanging = self.hanging.contains_key(&block);
        let mut offset = self
            .rows
            .last()
            .filter(|row| row.anchor.block == block)
            .map_or(0, |row| {
                row.anchor.offset.saturating_add(Self::row_advance(
                    &row.line,
                    hanging && row.anchor.offset > 0,
                ))
            });
        for line in rows {
            let anchor = Anchor { block, offset };
            // Include a step for empty rows (paragraphs, code and tables).
            offset = offset.saturating_add(Self::row_advance(&line, hanging && offset > 0));
            self.rows.push(Row { anchor, line });
        }
    }

    fn row_advance(line: &Line<'_>, synthetic_prefix: bool) -> usize {
        line.spans
            .iter()
            .skip(usize::from(synthetic_prefix))
            .map(|span| span.content.len())
            .sum::<usize>()
            .max(1)
    }

    fn header(&self) -> Option<&Startup> {
        match self.blocks.first() {
            Some(Block::Header(header)) => Some(header),
            _ => None,
        }
    }

    pub(super) fn header_mut(&mut self) -> Option<&mut Startup> {
        match self.blocks.first_mut() {
            Some(Block::Header(header)) => Some(header),
            _ => None,
        }
    }

    /// The header comes before everything else, so there is one at most.
    pub(super) fn set_header(&mut self, header: Startup, opts: RenderOptions) {
        if self.active && self.blocks.is_empty() {
            self.push(Block::Header(header), opts, false);
        }
    }

    /// Another frame or other text in the same rows: the places in them stay.
    pub(super) fn redraw_header(&mut self, opts: RenderOptions) {
        if let Some(Block::Header(header)) = self.blocks.first() {
            let lines = header.lines(self.width, opts.no_color);
            for (row, line) in self.rows.iter_mut().zip(lines) {
                row.line = line;
            }
        }
    }

    /// Empty rows above a short dialogue in a view of `height` rows: none under a header, which
    /// stays at the top.
    pub(super) fn skipped(&self, height: usize) -> usize {
        if self.header().is_some() {
            0
        } else {
            height.saturating_sub(self.rows.len())
        }
    }

    fn resize(&mut self, width: u16, opts: RenderOptions) {
        if self.width != width {
            self.width = width;
            self.rows.clear();
            for block in 0..self.blocks.len() {
                self.add_rows(block, opts);
            }
            self.committed_rows = self.rows.len();
            self.draft_committed_rows = 0;
            self.draft_fence_rows = 0;
            self.draft_dirty = true;
            self.draft_reflow = true;
            if self.search.pinned {
                self.point_at_hit();
            }
        }
    }

    fn push(&mut self, block: Block, opts: RenderOptions, replaces_draft: bool) {
        if !replaces_draft {
            self.note_new();
        }
        let index = self.blocks.len();
        if !replaces_draft
            && let Some(top) = &mut self.top
            && top.block == index
        {
            top.block = top.block.saturating_add(1);
        }
        if !replaces_draft && let Some(selection) = &mut self.selection {
            selection.draft_moved(index);
        }
        let mut draft = self.rows.split_off(self.committed_rows);
        self.blocks.push(block);
        self.add_rows(index, opts);
        self.committed_rows = self.rows.len();
        if replaces_draft {
            self.draft_committed_rows = 0;
            self.draft_fence_rows = 0;
        } else {
            for row in &mut draft {
                row.anchor.block = self.blocks.len();
            }
            self.rows.append(&mut draft);
        }
    }

    fn refresh_draft(&mut self, stream: Option<&mut MarkdownStream>, opts: RenderOptions) {
        if !std::mem::take(&mut self.draft_dirty) {
            return;
        }
        let reflow = std::mem::take(&mut self.draft_reflow);
        let Some(stream) = stream else {
            self.rows.truncate(self.committed_rows);
            self.draft_committed_rows = 0;
            self.draft_fence_rows = 0;
            return;
        };
        if reflow {
            // Width changes alone invalidate the accumulated visual rows. Replay
            // the source into a fresh parser once, then continue incrementally.
            let mut resized = MarkdownStream::new(self.width, opts);
            resized.push_delta(stream.text());
            *stream = resized;
        }
        let block = self.blocks.len();
        let committed = stream.take_committed();
        let known_fence_rows = if committed.is_empty() {
            self.draft_fence_rows
        } else {
            0
        };
        let fence = stream.open_fence_preview(self.width, known_fence_rows);
        self.draft_fence_rows = if fence.is_some() { known_fence_rows } else { 0 };
        self.rows
            .truncate(self.committed_rows + self.draft_committed_rows + self.draft_fence_rows);
        self.draft_committed_rows += committed.len();
        self.append_rows(block, committed);
        if let Some(fence) = fence {
            self.draft_fence_rows += fence.stable.len();
            self.append_rows(block, fence.stable);
            self.append_rows(block, fence.tail);
        } else {
            self.append_rows(block, stream.live_lines(self.width));
        }
    }

    fn start(&self, height: usize) -> usize {
        let tail = self.rows.len().saturating_sub(height);
        self.top.map_or(tail, |anchor| {
            self.rows
                .partition_point(|row| row.anchor <= anchor)
                .saturating_sub(1)
                .min(tail)
        })
    }

    /// The first row shown, `None` for the end.
    fn set_top(&mut self, top: Option<Anchor>) {
        if self.top.is_none() {
            self.unseen = 0;
        }
        self.top = top;
    }

    /// Stops a view of `height` rows that follows the end (if `wanted`): the row it is held on.
    fn hold(&mut self, height: usize, wanted: bool) -> Option<Anchor> {
        if !wanted || self.top.is_some() {
            return None;
        }
        let first = self.rows.get(self.start(height))?.anchor;
        self.set_top(Some(first));
        self.top
    }

    /// Moves the view of `height` rows by `rows` (negative: up), at most to either end.
    pub(super) fn scroll(&mut self, height: usize, rows: isize) {
        if height == 0 {
            return;
        }
        self.search.pinned = false;
        let next = self.start(height).saturating_add_signed(rows);
        let top = (next < self.rows.len().saturating_sub(height)).then(|| self.rows[next].anchor);
        self.set_top(top);
    }

    /// Text came at the end; while the view is scrolled up it is out of sight.
    pub(super) fn note_new(&mut self) {
        self.unseen = self.unseen.saturating_add(1);
    }

    /// `None`: the end is in a view of `height` rows; else whether something new came below.
    pub(super) fn below(&self, height: usize) -> Option<bool> {
        let tail = self.rows.len().saturating_sub(height);
        (self.start(height) < tail).then_some(self.unseen > 0)
    }

    pub(super) fn visible(&self, height: usize) -> impl Iterator<Item = &Line<'static>> {
        self.rows
            .iter()
            .skip(self.start(height))
            .take(height)
            .map(|row| &row.line)
    }
}

impl App {
    /// Every engine event passes `reword` first: the host adds to an error what to do about it.
    pub fn set_event_wording(&mut self, reword: fn(Event, Option<&str>) -> Event) {
        self.reword = reword;
    }

    pub fn set_network_hint(&mut self, hint: String) {
        self.network_hint = Some(hint);
    }

    pub(super) fn render_options(&self) -> RenderOptions {
        RenderOptions {
            no_color: self.theme.no_color,
        }
    }

    pub(super) fn flush_tools(&mut self, fx: &mut Vec<AppEffect>) {
        let lines = self.tools.take_finished(self.history_width(), self.theme);
        self.tool_history(lines, fx);
    }

    /// Select app-managed reflow for an adaptive terminal screen.
    pub fn set_adaptive_screen(&mut self, active: bool) {
        self.transcript.active = active;
        let opts = self.render_options();
        self.transcript.resize(self.width, opts);
    }

    pub fn adaptive_screen(&self) -> bool {
        self.transcript.active
    }

    /// Refresh the live draft once after a batch of engine events, before drawing.
    pub fn prepare_transcript(&mut self) {
        if self.adaptive_screen() {
            let opts = self.render_options();
            self.transcript.refresh_draft(self.stream.as_mut(), opts);
        }
    }

    /// Replay in the most recent layout, once on exit from the adaptive screen.
    /// Call `prepare_transcript` first so an interrupted draft is included once.
    /// The header is its text alone here, without the drawing.
    pub fn transcript(&self) -> impl Iterator<Item = &Line<'static>> {
        let header = self.transcript.header();
        let first = usize::from(header.is_some());
        let rows = self.transcript.rows.iter();
        header.into_iter().flat_map(Startup::replay).chain(
            rows.filter(move |row| row.anchor.block >= first)
                .map(|row| &row.line),
        )
    }

    /// Keep the live styling without driving loops or sending ops to the closing session.
    pub fn append_notice(&mut self, event: &Event) {
        if matches!(event, Event::Notice { .. } | Event::Warning { .. }) {
            let mut effects = Vec::new();
            self.on_event(event.clone(), &mut effects);
            self.record_transcript(&effects);
        }
    }

    /// Add a plain startup or resume recap using the same sanitization as live notes.
    pub fn append_transcript_text(&mut self, text: &str) {
        if self.adaptive_screen() {
            let opts = self.render_options();
            for line in sanitize(text.trim_end()).lines() {
                self.transcript
                    .push(Block::Plain(Line::from(line.to_owned())), opts, false);
            }
        }
    }

    pub(super) fn record_transcript(&mut self, effects: &[AppEffect]) {
        if !self.adaptive_screen() {
            return;
        }
        let opts = self.render_options();
        self.transcript.resize(self.width, opts);
        for effect in effects {
            match effect {
                AppEffect::InsertHistory(lines) => {
                    for line in lines {
                        self.transcript
                            .push(Block::Plain(line.clone()), opts, false);
                    }
                }
                AppEffect::InsertLayoutHistory(lines) => {
                    for row in lines {
                        self.transcript.push_layout_line(row, opts);
                    }
                }
                AppEffect::InsertMarkdown(text) => {
                    self.transcript
                        .push(Block::Markdown(text.clone()), opts, true);
                }
                _ => {}
            }
        }
    }

    /// Follow new output again without touching input, history, or the active draft.
    pub fn follow_transcript_tail(&mut self) {
        self.transcript.search.pinned = false;
        self.transcript.set_top(None);
    }

    pub(super) fn send_at_transcript_tail(&mut self, text: String, effects: &mut Vec<AppEffect>) {
        self.follow_transcript_tail();
        effects.push(AppEffect::SendOp(Op::UserInput { text }));
    }

    pub(super) fn tool_history(&self, lines: Vec<Line<'static>>, effects: &mut Vec<AppEffect>) {
        if self.adaptive_screen() && !lines.is_empty() {
            effects.push(AppEffect::InsertLayoutHistory(
                lines.into_iter().map(history_indentation).collect(),
            ));
        } else {
            self.history(lines, effects);
        }
    }

    pub(super) fn flush_plan(&mut self, effects: &mut Vec<AppEffect>) {
        if let Some(plan) = self.plan.take() {
            if self.adaptive_screen() {
                effects.push(AppEffect::InsertLayoutHistory(
                    plan.history_lines(self.theme),
                ));
            } else {
                self.history(plan.lines(self.width, self.theme), effects);
            }
        }
    }

    pub(super) fn history_width(&self) -> u16 {
        if self.adaptive_screen() {
            u16::MAX
        } else {
            self.width
        }
    }

    pub(super) fn echo(&mut self, message: &str, effects: &mut Vec<AppEffect>) {
        if matches!(self.parse(message), Some(super::Command::Find(_))) {
            return;
        }
        self.keep_startup();
        let mut lines = vec![Line::default()];
        for (index, part) in sanitize(message).lines().enumerate() {
            let lead = if index == 0 { "› " } else { "  " };
            lines.push(Line::from(vec![
                Span::styled(lead, self.theme.bold()),
                Span::styled(part.to_owned(), self.theme.bold()),
            ]));
        }
        self.history(lines, effects);
    }

    pub(super) fn note_text(&self, body: &str, effects: &mut Vec<AppEffect>) {
        let lines = sanitize(body.trim_end())
            .lines()
            .map(|line| Line::from(line.to_owned()))
            .collect();
        self.history(lines, effects);
    }

    pub(super) fn note(&self, body: &str, style: Style, effects: &mut Vec<AppEffect>) {
        // A line break inside a span is not drawn: the lines would run together.
        let lines = sanitize(body)
            .lines()
            .map(|line| Line::from(Span::styled(line.to_owned(), style)))
            .collect();
        self.history(lines, effects);
    }

    pub(super) fn history(&self, lines: Vec<Line<'static>>, effects: &mut Vec<AppEffect>) {
        if !lines.is_empty() {
            let lines = if self.adaptive_screen() {
                lines
            } else {
                self.theme.repaint_lines(wrap_all(lines, self.width))
            };
            effects.push(AppEffect::InsertHistory(lines));
        }
    }

    pub(super) fn flush_stream(&mut self, effects: &mut Vec<AppEffect>) {
        let adaptive = self.adaptive_screen();
        let Some(stream) = &mut self.stream else {
            return;
        };
        if adaptive {
            // Refresh once per frame, not per token. The final block replaces
            // the draft so tables and code continue to reflow after the turn.
            self.transcript.draft_dirty = true;
            if !stream.is_finished() {
                self.transcript.note_new();
            }
            if stream.is_finished() && !stream.text().is_empty() {
                effects.push(AppEffect::InsertMarkdown(stream.text().to_owned()));
            }
        } else {
            let lines = stream.take_committed();
            self.history(lines, effects);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::Event;

    use super::*;
    use crate::app::draw::history_height;
    use crate::app::lines::plain;
    use crate::app::{AppInput, AppOptions};

    fn opts() -> RenderOptions {
        RenderOptions { no_color: true }
    }

    #[test]
    fn reflow_preserves_logical_content_and_styles() {
        let mut history = Transcript::default();
        history.resize(12, opts());
        let text = "ab界cdefgh";
        let style = Style::new().add_modifier(ratatui::style::Modifier::BOLD);
        history.push(
            Block::Plain(Line::from(Span::styled(text, style))),
            opts(),
            false,
        );
        let wide: Vec<_> = history.visible(12).cloned().collect();
        history.resize(3, opts());
        assert!(history.visible(12).all(|line| line.width() <= 3));
        let joined: String = history.visible(12).map(plain).collect::<Vec<_>>().concat();
        assert_eq!(joined, text);
        assert!(
            history
                .visible(12)
                .flat_map(|line| &line.spans)
                .all(|span| span.style == style)
        );
        history.resize(12, opts());
        assert_eq!(history.visible(12).cloned().collect::<Vec<_>>(), wide);
    }

    /// The end of an MCP server's stderr comes in a warning of several lines.
    #[test]
    fn the_lines_of_a_warning_keep_rows_of_their_own() {
        let mut app = App::new(AppOptions {
            width: 40,
            height: 8,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        let message = "why\n    first\n    second".to_owned();
        app.handle(AppInput::Engine(Event::Warning { message }));
        let rows: Vec<String> = app.transcript().map(plain).collect();
        assert!(rows[0].ends_with("why"), "{rows:?}");
        assert_eq!(rows[1..], ["    first", "    second"]);
    }

    #[test]
    fn page_keys_hold_history_and_follow_tail_again_without_losing_the_draft() {
        let mut app = App::new(AppOptions {
            width: 40,
            height: 8,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        app.input.set_text("draft");
        for index in 0..12 {
            app.handle(AppInput::Engine(Event::Notice {
                message: format!("item-{index}"),
            }));
        }
        let time = Instant::now();
        let height = history_height(&app);
        let tail = app.transcript.start(height);
        app.handle(AppInput::Key(
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            time,
        ));
        let older = app.transcript.start(height);
        assert!(older < tail);
        app.handle(AppInput::Engine(Event::Notice {
            message: "new".to_owned(),
        }));
        app.handle(AppInput::Resize(30, 8));
        assert_eq!(app.transcript.start(history_height(&app)), older);
        for count in 1..=3 {
            app.handle(AppInput::Key(
                KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
                time + Duration::from_millis(20 * count),
            ));
        }
        assert!(app.transcript.top.is_none());
        assert!(!app.input.is_empty());
    }

    #[test]
    fn paging_during_an_active_turn() {
        let mut app = App::new(AppOptions {
            width: 44,
            height: 14,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        app.append_transcript_text(&["parent history"; 24].join("\n"));

        let at = Instant::now();
        app.handle(AppInput::Engine(Event::TurnStarted));
        app.input.set_text("kept draft");
        app.handle(AppInput::Key(
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            at + Duration::from_millis(20),
        ));
        assert!(app.transcript.top.is_some());
        app.handle(AppInput::Key(
            KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
            at + Duration::from_millis(40),
        ));
        assert!(app.transcript.top.is_none());
        let effects = app.handle(AppInput::Key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            at + Duration::from_millis(60),
        ));
        assert!(effects.contains(&AppEffect::SendOp(Op::Interrupt)));
        assert_eq!(app.input.text(), "kept draft");
    }

    #[test]
    fn sending_returns_to_tail_but_session_follow_does_not_clear_typed_input() {
        let mut app = App::new(AppOptions {
            width: 30,
            height: 8,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        app.append_transcript_text(&["history"; 20].join("\n"));
        let at = Instant::now();
        app.handle(AppInput::Key(
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            at,
        ));
        assert!(app.transcript.top.is_some());
        let previous = app.transcript.blocks.len();
        app.input.set_text("new message");
        let effects = app.handle(AppInput::Key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            at + Duration::from_millis(20),
        ));
        assert!(effects.contains(&AppEffect::SendOp(Op::UserInput {
            text: "new message".to_owned(),
        })));
        assert!(app.transcript.top.is_none());
        assert!(app.transcript.blocks.len() > previous);

        app.handle(AppInput::Key(
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            at + Duration::from_millis(40),
        ));
        assert!(app.transcript.top.is_some());
        app.input.set_text("kept draft");
        let previous = app.transcript.blocks.len();
        app.follow_transcript_tail();
        assert!(app.transcript.top.is_none());
        assert_eq!(app.input.text(), "kept draft");
        assert_eq!(app.transcript.blocks.len(), previous);
    }

    #[test]
    fn tool_and_plan_history_keep_hanging_indentation_through_reflow() {
        let mut app = App::new(AppOptions {
            width: 20,
            height: 10,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        let tool = Line::from(vec![Span::raw("  ⎿ "), Span::raw("abcdefghij界")]);
        let mut effects = Vec::new();
        let header = Line::from("a long tool title");
        app.tool_history(vec![header, tool], &mut effects);
        app.plan = Some(super::super::Plan {
            explanation: None,
            items: vec![naparnik_core::protocol::PlanItem {
                step: "klmnopqrst界".to_owned(),
                status: naparnik_core::protocol::PlanStatus::Pending,
            }],
        });
        app.flush_plan(&mut effects);
        app.record_transcript(&effects);
        let wide = app.transcript().map(plain).collect::<Vec<_>>();
        app.handle(AppInput::Resize(10, 10));
        let narrow = app.transcript().map(plain).collect::<Vec<_>>();
        assert_eq!(narrow[0], "a long to…");
        assert_eq!(narrow[1], "  ⎿ abcdef");
        assert_eq!(narrow[2], "    ghij界");
        assert_eq!(narrow[4], "  [ ] klmn");
        assert_eq!(narrow[5], "      opqr");
        assert_eq!(narrow[6], "      st界");
        app.handle(AppInput::Resize(20, 10));
        assert_eq!(app.transcript().map(plain).collect::<Vec<_>>(), wide);
    }

    #[test]
    fn running_reply_is_pageable_and_the_final_text_replaces_the_draft() {
        let mut app = App::new(AppOptions {
            width: 30,
            height: 8,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        app.handle(AppInput::Engine(Event::TurnStarted));
        let draft = (0..15)
            .map(|i| format!("paragraph-{i} with a long draft"))
            .collect::<Vec<_>>()
            .join("\n\n");
        for text in [&draft[..10], &draft[10..]] {
            app.handle(AppInput::Engine(Event::TextDelta {
                text: text.to_owned(),
            }));
        }
        app.prepare_transcript();
        let height = history_height(&app);
        let old_tail = app.transcript.start(height);
        app.handle(AppInput::Key(
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            Instant::now(),
        ));
        assert!(app.transcript.start(height) < old_tail);
        assert!(
            app.transcript()
                .map(plain)
                .any(|line| line.contains("paragraph-0"))
        );
        app.handle(AppInput::Resize(20, 8));
        app.prepare_transcript();
        assert_eq!(
            app.transcript().skip(1).cloned().collect::<Vec<_>>(),
            render_markdown(&draft, 20, opts())
        );

        app.handle(AppInput::Engine(Event::AssistantMessage {
            uuid: "synthetic".to_owned(),
            text: "replacement".to_owned(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        }));
        app.handle(AppInput::Engine(Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls: 0,
            executed_calls: 0,
            stopped_by_user: false,
        }));
        app.prepare_transcript();
        assert_eq!(
            app.transcript().map(plain).collect::<Vec<_>>(),
            ["", "replacement"]
        );
    }

    #[test]
    fn streaming_more_text_keeps_existing_committed_row_storage() {
        let mut history = Transcript::default();
        history.resize(40, opts());
        let mut stream = MarkdownStream::new(40, opts());
        stream.push_delta("stable paragraph\n\nunfinished");
        history.refresh_draft(Some(&mut stream), opts());
        let stable = history.draft_committed_rows;
        assert!(stable > 0);
        let first = history.rows[0].line.spans[0].content.as_ptr();

        for _ in 0..100 {
            stream.push_delta(" *word*");
            history.draft_dirty = true;
            history.refresh_draft(Some(&mut stream), opts());
            assert_eq!(history.draft_committed_rows, stable);
            assert_eq!(history.rows[0].line.spans[0].content.as_ptr(), first);
        }

        history.push(Block::Plain(Line::from("tool note")), opts(), false);
        history.refresh_draft(Some(&mut stream), opts());
        assert_eq!(plain(&history.rows[0].line), "tool note");
        assert_eq!(history.rows[1].line.spans[0].content.as_ptr(), first);
    }

    #[test]
    fn open_fence_keeps_unicode_and_reflows_without_duplicate_rows() {
        let mut history = Transcript::default();
        history.resize(32, opts());
        let mut stream = MarkdownStream::new(32, opts());
        let source = "stable paragraph\n\n```text\nfirst 界界 long code line\npartial";
        stream.push_delta(source);
        history.refresh_draft(Some(&mut stream), opts());
        for (width, more) in [(15, "界"), (35, "\nsecond"), (35, "\n```\n")] {
            stream.push_delta(more);
            history.resize(width, opts());
            history.draft_dirty = true;
            history.refresh_draft(Some(&mut stream), opts());
            assert_eq!(
                history
                    .rows
                    .iter()
                    .map(|row| plain(&row.line))
                    .collect::<Vec<_>>(),
                render_markdown(stream.text(), width, opts())
                    .iter()
                    .map(plain)
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn long_open_fence_reuses_rows_then_starts_the_next_fence_cleanly() {
        let mut history = Transcript::default();
        history.resize(40, opts());
        let mut stream = MarkdownStream::new(40, opts());
        stream.push_delta("prefix\n\n```text\n");
        for index in 0..400 {
            stream.push_delta(&format!("complete row {index} 界\n"));
        }
        history.refresh_draft(Some(&mut stream), opts());
        let fence_rows = history.draft_fence_rows;
        assert!(fence_rows >= 400);
        let row = history.draft_committed_rows + 30;
        let first = history.rows[row].line.spans[0].content.as_ptr();
        for _ in 0..100 {
            stream.push_delta("x");
            history.draft_dirty = true;
            history.refresh_draft(Some(&mut stream), opts());
            assert_eq!(history.draft_fence_rows, fence_rows);
            assert_eq!(history.rows[row].line.spans[0].content.as_ptr(), first);
        }

        stream.push_delta("\n```\n\n```text\nnext fence only\n");
        history.draft_dirty = true;
        history.refresh_draft(Some(&mut stream), opts());
        assert!(history.draft_committed_rows > fence_rows);
        assert!(history.draft_fence_rows < 10);
        assert_eq!(
            history
                .rows
                .iter()
                .filter(|row| plain(&row.line).contains("next fence only"))
                .count(),
            1
        );
    }

    #[test]
    fn final_markdown_is_recorded_once_and_rendered_at_new_width() {
        let mut app = App::new(AppOptions {
            width: 40,
            height: 8,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        let text = "first **important** final\n\n| a | b |\n| - | - |\n| long entry | value |";
        app.handle(AppInput::Engine(Event::AssistantMessage {
            uuid: "synthetic".to_owned(),
            text: text.to_owned(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        }));
        app.handle(AppInput::Engine(Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls: 0,
            executed_calls: 0,
            stopped_by_user: false,
        }));
        for width in [40, 15, 40] {
            app.handle(AppInput::Resize(width, 8));
            let shown = app.transcript().cloned().collect::<Vec<_>>();
            let mut expected = vec![Line::default()];
            expected.extend(render_markdown(text, width, opts()));
            assert_eq!(shown, expected);
        }
    }
}
