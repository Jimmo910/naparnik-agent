//! Rendering of the live viewport from the app state.

use naparnik_core::config::{Keymap, PermissionMode, StatusPart};
use naparnik_core::display::sanitize;
use naparnik_core::permissions::mode_label;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _};

use super::lines::{CONTINUES, truncate, wrap_all};
use super::{App, keys::relabel, tools::spinner_frame};
use crate::{input::PROMPT_WIDTH, text, theme::Theme};

/// Where each part of the viewport goes; an empty part has height 0. Top to bottom: stream,
/// tools, plan, approval, queue, separator, input, status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Areas {
    pub stream: Rect,
    pub tools: Rect,
    pub plan: Rect,
    pub approval: Rect,
    pub queue: Rect,
    pub separator: Rect,
    pub input: Rect,
    pub status: Rect,
}

/// The parts' lines at the app's width.
struct Parts {
    stream: Vec<Line<'static>>,
    tools: Vec<Line<'static>>,
    plan: Vec<Line<'static>>,
    approval: Vec<Line<'static>>,
    queue: Vec<Line<'static>>,
}

fn parts(app: &App, area: Rect) -> Parts {
    let width = area.width;
    let theme = app.theme;
    let stream = if app.adaptive_screen() {
        Vec::new()
    } else {
        app.stream
            .as_ref()
            .map(|s| wrap_all(s.live_lines(width), width))
            .unwrap_or_default()
    };
    let tools = app.tools.live_lines(width, theme, app.spinner);
    let plan = app
        .plan
        .as_ref()
        .map(|p| p.lines(width, theme))
        .unwrap_or_default();
    Parts {
        stream,
        tools,
        plan,
        approval: dialog_lines(app, width, area.height),
        queue: app.file_and_queue_lines(width),
    }
}

/// The open dialog at the given viewport size. An approval comes before the trust question.
pub fn dialog_lines(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    let theme = app.theme;
    // Reserve the status line, the input field and its separator.
    let room = height.saturating_sub(app.input.desired_height(width).saturating_add(2));
    if let Some(approval) = &app.approval {
        let rows = approval.dialog_room(room, height);
        return approval.window(width, theme, rows, app.paste_guard.dialog_burst);
    }
    if app.files.asking() {
        return app.files.lines(width, height, app.last_tick);
    }
    if let Some(trust) = &app.trust {
        // On a low screen the input field makes room (only the status line stays).
        return trust.fitted(width, room.max(height.saturating_sub(1).min(8)));
    }
    // The order of the keys (`App::dialog_key`).
    if let Some(list) = &app.resume {
        return list.lines(width, theme, &app.removing);
    }
    if app.rewind.is_open() {
        let rows = usize::from(height.saturating_sub(1));
        return app.rewind.lines(width, theme, rows);
    }
    if let Some(view) = &app.diff {
        // The whole area but the status line.
        return view.lines(width, theme, usize::from(height.saturating_sub(1)));
    }
    if let Some(list) = app.themes {
        return list.lines(width, theme);
    }
    app.config
        .as_ref()
        .map(|list| list.lines(width, theme))
        .unwrap_or_default()
}

fn rows(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

/// The viewport layout in `area` (bottom-anchored: status, input and separator first, then the
/// approval prompt, the plan, the tools and the stream as far as room is left).
pub fn layout(app: &App, area: Rect) -> Areas {
    let parts = parts(app, area);
    layout_parts(app, area, &parts)
}

fn layout_parts(app: &App, area: Rect, parts: &Parts) -> Areas {
    let mut bottom = area.y + area.height;
    let mut take = |want: u16| {
        let h = want.min(bottom.saturating_sub(area.y));
        bottom -= h;
        Rect::new(area.x, bottom, area.width, h)
    };
    // An open dialog has the keyboard; on a short viewport it goes before the input field (whose
    // text is kept, only not shown until the dialog closes).
    let approval_rows = rows(parts.approval.len());
    let input_rows = app.input.desired_height(area.width);
    let room = area.height.saturating_sub(1);
    let show_input =
        approval_rows == 0 || room >= approval_rows.saturating_add(input_rows).saturating_add(1);
    let status = take(1);
    let input = take(if show_input { input_rows } else { 0 });
    let separator = take(u16::from(show_input));
    let queue = take(rows(parts.queue.len()));
    let approval = take(approval_rows);
    let plan = take(rows(parts.plan.len()));
    let tools = take(rows(parts.tools.len()));
    let stream = take(rows(parts.stream.len()));
    Areas {
        stream,
        tools,
        plan,
        approval,
        queue,
        separator,
        input,
        status,
    }
}

/// The rows the live parts need at the app's width, at most `cap` and at least one: the height
/// the viewport is given ([`crate::terminal`]), so an idle viewport is only the separator, the
/// input field and the status line, and an open dialog, running tools, the plan or a streaming
/// answer make it grow (up to `cap`) while they are there.
pub fn wanted_rows(app: &App, cap: u16) -> u16 {
    let cap = cap.max(1);
    let areas = layout(app, Rect::new(0, 0, app.width, cap));
    [
        areas.stream,
        areas.tools,
        areas.plan,
        areas.approval,
        areas.queue,
        areas.separator,
        areas.input,
        areas.status,
    ]
    .iter()
    .fold(0u16, |rows, area| rows.saturating_add(area.height))
    .clamp(1, cap)
}

/// The last lines of `lines` that fit `area`.
fn render_tail(lines: &[Line<'static>], area: Rect, buf: &mut Buffer) {
    if area.height == 0 {
        return;
    }
    let skip = lines.len().saturating_sub(usize::from(area.height));
    Paragraph::new(lines[skip..].to_vec()).render(area, buf);
}

/// The first lines of `lines` that fit `area`.
fn render_head(lines: &[Line<'static>], area: Rect, buf: &mut Buffer) {
    if area.height == 0 {
        return;
    }
    let end = lines.len().min(usize::from(area.height));
    Paragraph::new(lines[..end].to_vec()).render(area, buf);
}

fn adaptive_live_area(app: &App, area: Rect) -> Rect {
    // The `/diff` view takes the whole screen.
    if !app.adaptive_screen() || app.diff.is_some() {
        return area;
    }
    let height = wanted_rows(app, app.live_cap(area.height)).min(area.height);
    Rect::new(
        area.x,
        area.bottom().saturating_sub(height),
        area.width,
        height,
    )
}

/// The parts of the whole screen, top to bottom: the dialogue, the live parts.
pub(super) struct Regions {
    pub(super) history: Rect,
    pub(super) live: Rect,
}

pub(super) fn regions(app: &App) -> Regions {
    regions_in(app, Rect::new(0, 0, app.width, app.height))
}

fn regions_in(app: &App, screen: Rect) -> Regions {
    let live = adaptive_live_area(app, screen);
    let above = live.y - screen.y;
    Regions {
        history: Rect::new(screen.x, screen.y, screen.width, above),
        live,
    }
}

pub(super) fn history_height(app: &App) -> usize {
    usize::from(regions(app).history.height)
}

fn render_transcript(app: &App, area: Rect, buf: &mut Buffer) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let lines: Vec<_> = app
        .transcript
        .visible(usize::from(area.height))
        .cloned()
        .collect();
    let h = u16::try_from(lines.len()).unwrap_or(area.height);
    let skipped = app.transcript.skipped(usize::from(area.height));
    let top = area.y + u16::try_from(skipped).unwrap_or(0);
    let content = Rect::new(area.x, top, area.width, h);
    Paragraph::new(lines).render(content, buf);
}

/// Draws the live viewport and, in adaptive mode, the app-managed transcript above.
pub fn draw(app: &App, frame: &mut Frame<'_>) {
    let screen = frame.area();
    let (areas, parts) = paint(app, screen, frame.buffer_mut());
    app.highlight(frame.buffer_mut());
    app.finish_screen(frame.buffer_mut());
    if let Some(approval) = &app.approval {
        approval.drawn(usize::from(areas.approval.height) >= parts.approval.len());
    }
    if let Some(position) = input_cursor(app, areas.input) {
        frame.set_cursor_position(position);
    }
}

fn paint(app: &App, screen: Rect, buf: &mut Buffer) -> (Areas, Parts) {
    let Regions { history, live } = regions_in(app, screen);
    let mut parts = parts(app, live);
    let areas = layout_parts(app, live, &parts);
    render_transcript(app, history, buf);
    render_tail(&parts.stream, areas.stream, buf);
    render_tail(&parts.tools, areas.tools, buf);
    render_tail(&parts.plan, areas.plan, buf);
    let mut status = status_line(app, areas.status.width);
    if let Some(approval) = &app.approval {
        approval.paint_hints(&mut parts.approval, areas.approval, &mut status, app.theme);
    }
    render_head(&parts.approval, areas.approval, buf);
    render_tail(&parts.queue, areas.queue, buf);
    if areas.separator.height > 0 {
        let below = app.transcript.below(usize::from(history.height));
        separator(below, areas.separator.width, app.theme, &app.keys).render(areas.separator, buf);
    }
    if areas.input.height > 0 {
        (&app.input).render(areas.input, buf);
    }
    if areas.status.height > 0 {
        status.render(areas.status, buf);
    }
    (areas, parts)
}

/// A row of the screen for copying.
pub(super) struct ScreenRow {
    pub(super) line: Line<'static>,
    /// It continues the row above.
    pub(super) continues: bool,
    /// Columns in front of the text (the prompt of the input field).
    pub(super) indent: usize,
}

/// The cells of row `y` as a line, without the empty ones at its end.
pub(super) fn buffer_line(buf: &Buffer, y: u16) -> Line<'static> {
    let mut text = String::new();
    let mut x = buf.area.x;
    while x < buf.area.right() {
        let symbol = buf[(x, y)].symbol();
        text.push_str(symbol);
        x += Span::raw(symbol).width().max(1) as u16;
    }
    Line::from(text.trim_end().to_owned())
}

/// The screen row by row: the wrapped parts as they were wrapped, the rest from its cells.
pub(super) fn screen_rows(app: &App) -> Vec<ScreenRow> {
    let screen = Rect::new(0, 0, app.width, app.height);
    let mut buf = Buffer::empty(screen);
    let (areas, parts) = paint(app, screen, &mut buf);
    let mut rows: Vec<ScreenRow> = (0..screen.height)
        .map(|y| ScreenRow {
            line: buffer_line(&buf, y),
            continues: false,
            indent: 0,
        })
        .collect();
    let tail = |lines: &[Line<'static>], area: Rect| {
        let skip = lines.len().saturating_sub(usize::from(area.height));
        lines[skip..].to_vec()
    };
    for (lines, area) in [
        (tail(&parts.tools, areas.tools), areas.tools),
        (tail(&parts.plan, areas.plan), areas.plan),
        (parts.approval, areas.approval),
    ] {
        let shown = rows.iter_mut().skip(usize::from(area.y));
        for (row, line) in shown.take(usize::from(area.height)).zip(lines) {
            row.continues = line.alignment == CONTINUES;
            row.line = line;
        }
    }
    let shown = rows.iter_mut().skip(usize::from(areas.input.y));
    for (row, (text, continues)) in shown.zip(app.input.shown_rows(areas.input)) {
        row.indent = usize::from(PROMPT_WIDTH);
        row.line = Line::from(format!("{}{text}", " ".repeat(row.indent)));
        row.continues = continues;
    }
    rows
}

/// The line above the input field; while the dialogue is scrolled up (`below`, see
/// [`super::history::Transcript::below`]) it says so and names the key back to the end.
fn separator(below: Option<bool>, width: u16, theme: Theme, keys: &Keymap) -> Line<'static> {
    let full = usize::from(width);
    let Some(new) = below else {
        return Line::from(Span::styled("─".repeat(full), theme.dim()));
    };
    let marker = if new {
        Span::styled(relabel(keys, text::SCROLLED_NEW), theme.accent())
    } else {
        Span::styled(relabel(keys, text::SCROLLED), theme.dim())
    };
    let rest = full.saturating_sub(marker.width() + 4);
    let line = Line::from(vec![
        Span::styled("── ", theme.dim()),
        marker,
        Span::styled(format!(" {}", "─".repeat(rest)), theme.dim()),
    ]);
    truncate(line, width)
}

/// Keep the cursor hidden while only the model is updating the viewport.
/// A draft still gets its normal cursor, even during a turn.
fn input_cursor(app: &App, area: Rect) -> Option<Position> {
    if app.dialog_open() || (app.is_busy() && app.input.is_empty()) {
        return None;
    }
    app.input.cursor_position(area)
}

/// The last [`SHORT_ID`] characters of a session id: its random part (`20261218T154328Z-k3v9qa`
/// -> `k3v9qa`); the start is only the date.
fn short_id(id: &str) -> String {
    let skip = id.chars().count().saturating_sub(SHORT_ID);
    id.chars().skip(skip).collect()
}

/// Characters of the session id in the status line.
const SHORT_ID: usize = 6;

/// `12 с`, `2 мин 05 с`.
fn elapsed(d: std::time::Duration) -> String {
    let secs = d.as_secs();
    if secs < 60 {
        format!("{secs} {}", text::STATUS_SECONDS)
    } else {
        format!(
            "{} {} {:02} {}",
            secs / 60,
            text::STATUS_MINUTES,
            secs % 60,
            text::STATUS_SECONDS
        )
    }
}

/// After the first Esc on an empty idle field.
fn append_rewind_hint(app: &App, spans: &mut Vec<Span<'static>>) {
    if app.rewind_armed() {
        spans.push(Span::styled(text::STATUS_REWIND_HINT, app.theme.warning()));
        spans.push(Span::styled(" · ", app.theme.dim()));
    }
}

/// What the running turn does: the model thinks, or the user's own command runs.
fn turn_word(app: &App) -> &'static str {
    if app.tools.shell_running() {
        text::STATUS_RUNNING
    } else {
        text::STATUS_THINKING
    }
}

fn append_turn_status(app: &App, spans: &mut Vec<Span<'static>>) {
    let theme = app.theme;
    let status = &app.status;
    if app.is_waiting() {
        // The dialog has the keyboard (Esc answers it), the model's timer stands.
        let mut waiting = text::STATUS_WAITING.to_owned();
        if status.turn_tokens > 0 {
            waiting.push_str(&format!(
                " · {} {}",
                status.turn_tokens,
                text::STATUS_TOKENS
            ));
        }
        spans.push(Span::styled(waiting, theme.warning()));
        spans.push(Span::styled(" · ", theme.dim()));
    } else if app.turn.is_some() {
        spans.push(Span::styled(
            format!("{} ", spinner_frame(app.spinner)),
            theme.accent(),
        ));
        let mut running = turn_word(app).to_owned();
        if let Some(d) = app.turn_elapsed() {
            running.push_str(&format!(" {}", elapsed(d)));
        }
        if status.turn_tokens > 0 {
            running.push_str(&format!(
                " · {} {}",
                status.turn_tokens,
                text::STATUS_TOKENS
            ));
        }
        spans.push(Span::styled(running, theme.accent()));
        spans.push(Span::styled(
            format!(" · {} · ", relabel(&app.keys, app.turn_keys())),
            theme.dim(),
        ));
    }
}

/// The notes of the moment, each ending with " · ": they are not parts to choose.
fn notes(app: &App) -> Vec<Span<'static>> {
    let theme = app.theme;
    let mut spans = Vec::new();
    if let Some(note) = app.copy_note() {
        spans.push(Span::styled(note.to_owned(), theme.accent()));
        spans.push(Span::styled(" · ", theme.dim()));
    }
    if let Some(search) = app.search_status() {
        spans.push(Span::styled(search, theme.accent()));
        spans.push(Span::styled(" · ", theme.dim()));
    }
    if let Some(hint) = app.field_hint() {
        spans.push(Span::styled(hint, theme.warning()));
        spans.push(Span::styled(" · ", theme.dim()));
    }
    append_rewind_hint(app, &mut spans);
    append_turn_status(app, &mut spans);
    spans
}

/// The parts after the notes, with " · " between them.
struct Fields {
    spans: Vec<Span<'static>>,
    any: bool,
    theme: Theme,
}

impl Fields {
    fn push(&mut self, value: String, style: Style) {
        if self.any {
            self.spans.push(Span::styled(" · ", self.theme.dim()));
        }
        self.any = true;
        self.spans.push(Span::styled(value, style));
    }
}

/// The mode: chosen, or any other than `ask`, which the user must see.
fn push_mode(app: &App, fields: &mut Fields) {
    let status = &app.status;
    if app.status_parts.has(StatusPart::Mode) || status.mode != PermissionMode::Ask {
        let label = mode_label(status.mode, status.confirmations);
        let style = app.theme.accent().patch(app.theme.bold());
        fields.push(format!("{}: {label}", text::STATUS_MODE), style);
    }
}

/// The chosen numbers and what runs on its own.
fn push_work(app: &App, fields: &mut Fields) {
    let status = &app.status;
    for (part, label, percent) in [
        (
            StatusPart::Context,
            text::STATUS_CONTEXT,
            status.context_percent,
        ),
        (
            StatusPart::FiveHours,
            text::STATUS_5H,
            status.sliding_5h_percent,
        ),
        (StatusPart::Week, text::STATUS_WEEK, status.weekly_percent),
    ] {
        if let Some(p) = percent.filter(|_| app.status_parts.has(part)) {
            let grown = status.grown(part);
            fields.push(format!("{label} {p:.0}%{grown}"), Style::new());
        }
    }
    for (part, running) in [
        (StatusPart::Loops, app.loop_status()),
        (StatusPart::Background, app.background.status()),
    ] {
        if let Some(running) = running.filter(|_| app.status_parts.has(part)) {
            fields.push(running, Style::new());
        }
    }
}

/// The trust mark: chosen, or the warning about an untrusted project.
fn push_trust(app: &App, fields: &mut Fields) {
    if !app.status.trusted {
        fields.push(text::STATUS_NOT_TRUSTED.to_owned(), app.theme.warning());
    } else if app.status_parts.has(StatusPart::Trust) {
        fields.push(text::STATUS_TRUSTED.to_owned(), app.theme.ok());
    }
}

/// Without a part after them the notes end with no " · ".
fn trim_separator(spans: &mut Vec<Span<'static>>) {
    let Some(last) = spans.last_mut() else {
        return;
    };
    let kept = last.content.trim_end_matches(" · ").len();
    if kept == 0 {
        spans.pop();
    } else {
        last.content.to_mut().truncate(kept);
    }
}

/// The status line: during a turn the spinner, "думает… 12 с" and the turn's tokens first (so a
/// narrow terminal keeps them; "ждёт ответа" instead while a dialog waits for the user); then
/// the chosen parts (`[tui] status`): mode, context, 5 h and weekly limits, loops and background
/// commands, the trust mark, the short session id. A mode other than `ask` and an untrusted
/// project are shown whatever is chosen. A first Ctrl+C on an empty field puts the quit hint in
/// front.
pub(crate) fn status_line(app: &App, width: u16) -> Line<'static> {
    let theme = app.theme;
    let status = &app.status;
    let mut fields = Fields {
        spans: notes(app),
        any: false,
        theme,
    };
    push_mode(app, &mut fields);
    push_work(app, &mut fields);
    push_trust(app, &mut fields);
    let id = status
        .session_id
        .as_ref()
        .filter(|_| app.status_parts.has(StatusPart::Session))
        .map(|id| sanitize(&short_id(id)).into_owned());
    let id = id.map(|id| if fields.any { format!(" · {id}") } else { id });
    if !fields.any && id.is_none() {
        trim_separator(&mut fields.spans);
    }
    let mut line = Line::from(fields.spans);
    if !status.trusted
        && line.width() + 9 + id.as_ref().map_or(0, |s| Line::from(s.as_str()).width())
            <= usize::from(width)
    {
        line.spans.push(Span::styled(" · /trust", theme.warning()));
    }
    if let Some(id) = id {
        line.spans.push(Span::styled(id, theme.dim()));
    }
    truncate(line, width)
}

#[cfg(test)]
mod tests {
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::Event;

    use super::*;
    use crate::app::{AppInput, AppOptions};

    #[test]
    fn cursor_hides_during_a_turn_without_a_draft() {
        let mut app = App::new(AppOptions {
            width: 80,
            height: 24,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        let area = Rect::new(0, 0, 80, 2);
        assert!(input_cursor(&app, area).is_some());

        app.handle(AppInput::Engine(Event::TurnStarted));
        assert_eq!(input_cursor(&app, area), None);
        app.input.set_text("next question");
        assert!(input_cursor(&app, area).is_some());
        app.input.clear();
        assert_eq!(input_cursor(&app, area), None);

        app.handle(AppInput::Engine(Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls: 0,
            executed_calls: 0,
            stopped_by_user: false,
        }));
        assert!(input_cursor(&app, area).is_some());
    }
}
