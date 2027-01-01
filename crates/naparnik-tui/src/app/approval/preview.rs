//! The part of the approval dialog above the choices.

use naparnik_core::display::sanitize;
use naparnik_core::protocol::{ApprovalKind, Risk};
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::{ApprovalPrompt, Scroll, diff};
use crate::app::lines::{truncate, wrap};
use crate::text;
use crate::theme::Theme;

/// A task row, the scroll marker, up to five rows of choices and the keys.
pub(super) const TASK_DIALOG_ROWS: u16 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviewKind {
    AgentTask,
    FileEdit,
    Other,
}

/// The task, plan or question belongs to one prompt. Only the layout and style change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PromptRows {
    width: u16,
    theme: Theme,
    lines: Vec<Line<'static>>,
}

impl PromptRows {
    pub(super) fn get(
        &mut self,
        width: u16,
        theme: Theme,
        build: impl FnOnce() -> Vec<Line<'static>>,
    ) -> &[Line<'static>] {
        if self.width != width || self.theme != theme || self.lines.is_empty() {
            self.lines = build();
            self.width = width;
            self.theme = theme;
        }
        &self.lines
    }
}

impl PreviewKind {
    pub(super) fn of(kind: ApprovalKind, risk: Option<Risk>, tool: Option<&str>) -> Self {
        // A running agent forwards the edit under its own call.
        if risk == Some(Risk::Edit) && tool != Some("apply_agent_patch") {
            Self::FileEdit
        } else if kind == ApprovalKind::Tool && tool == Some("run_agent") {
            Self::AgentTask
        } else {
            Self::Other
        }
    }
}

impl Scroll {
    /// `lines` in at most `room` rows: a window of them and `marker` (its first and last line, the
    /// total) when they do not fit.
    pub(in crate::app) fn scrolled(
        &self,
        lines: &[Line<'static>],
        room: usize,
        theme: Theme,
        marker: fn(usize, usize, usize) -> String,
    ) -> Vec<Line<'static>> {
        let total = lines.len();
        let range = self.page(total, room);
        let mut out = lines[range.clone()].to_vec();
        self.marker_row.set((total > room).then_some(out.len()));
        if total <= room {
            return out;
        }
        out.push(Line::from(Span::styled(
            marker(range.start + 1, range.end, total),
            theme.dim(),
        )));
        out
    }

    /// A resize can change the command layout before the next frame is drawn.
    pub(super) fn limit_command_scroll(&self, first: usize) -> usize {
        if self.command_width.get() == 0 {
            first
        } else {
            first.min(self.seen.get())
        }
    }
}

impl ApprovalPrompt {
    /// On short screens the input field makes room for the task.
    pub(in crate::app) fn dialog_room(&self, room: u16, height: u16) -> usize {
        let rows = if self.preview_kind == PreviewKind::AgentTask {
            room.max(height.saturating_sub(1).min(TASK_DIALOG_ROWS))
        } else {
            room
        };
        usize::from(rows)
    }

    pub(super) fn can_approve(&self) -> bool {
        self.preview_kind != PreviewKind::AgentTask || self.scroll.complete()
    }

    /// Refusal is available even on a short screen. A queued approval needs a complete page.
    pub(super) fn task_input(&self, whole: bool) -> bool {
        if !whole || self.scroll.window.get().1 == 0 {
            self.scroll.first.set(0);
            self.scroll.seen.set(0);
        }
        let approving = self.pending.as_ref().is_some_and(|(d, ..)| d.allows());
        !approving || self.can_approve()
    }

    fn set_command_width(&self, width: u16) {
        if self.scroll.command_width.replace(width) != width {
            self.scroll.first.set(0);
            self.scroll.seen.set(0);
            // A resize and a key can arrive together, before the next frame.
            self.on_screen.set(false);
            self.low_command.set(super::refused::LowCommand::Inactive);
        }
    }

    /// Paint hints after layout, keeping the full row count for `drawn`.
    pub(in crate::app) fn paint_hints(
        &self,
        lines: &mut [Line<'static>],
        area: Rect,
        status: &mut Line<'static>,
        theme: Theme,
    ) {
        self.paint_unread_hint(lines, area.width, theme);
        let visible = usize::from(area.height);
        let (_, _, total) = self.scroll.window.get();
        if self.kind != ApprovalKind::Unsandboxed || visible >= lines.len() {
            return;
        }
        // With no room left for the title, even a single row can have a marker.
        let row = match &mut lines[..visible] {
            [only] if total > 1 => only,
            rows => self
                .scroll
                .marker_row
                .get()
                .and_then(|index| rows.get_mut(index))
                .unwrap_or(status),
        };
        *row = Line::from(Span::styled(self.command_height_hint(), theme.warning()));
    }

    fn command_height_hint(&self) -> &'static str {
        if self.comment.is_none() && !self.slash_input {
            text::TASK_TOO_LOW
        } else {
            text::COMMAND_TOO_LOW
        }
    }

    pub(super) fn head(&self, width: u16, room: usize, theme: Theme) -> Vec<Line<'static>> {
        if self.preview_kind == PreviewKind::AgentTask {
            return self.task_page(width, room, theme);
        }
        let command = self.kind == ApprovalKind::Unsandboxed;
        if command {
            self.set_command_width(width);
        }
        let reason = self.reason_lines(width, theme);
        let mut head = self.scroll.within(
            command,
            self.title(width, theme),
            room.saturating_sub(reason.len()),
            theme,
        );
        head.extend(reason);
        if let Some(diff) = self.preview.as_deref() {
            let remaining = room.saturating_sub(head.len());
            let file = self.preview_kind == PreviewKind::FileEdit;
            head.extend(diff::preview(diff, file, theme, remaining, width));
        }
        head
    }

    fn task_page(&self, width: u16, room: usize, theme: Theme) -> Vec<Line<'static>> {
        let mut cache = self.body_rows.borrow_mut();
        if cache.width != width {
            self.scroll.first.set(0);
            self.scroll.seen.set(0);
        }
        let lines = cache.get(width, theme, || self.wrap_task(width, theme));
        let total = lines.len();
        if room < 2 {
            // A layout pass may be retried with room for both rows. Reset the
            // reading position only when the height notice is actually drawn.
            self.scroll.window.set((0, 0, total));
            let notice = Span::styled(text::TASK_TOO_LOW, theme.warning());
            return vec![Line::from(notice), Line::default()];
        }
        let range = self.scroll.page(total, room);
        let mut page = lines[range.clone()].to_vec();
        if range.len() < total {
            let marker = if self.text_refused && self.show_task_hint() {
                text::TASK_SCROLL_HINT.to_owned()
            } else {
                text::task_scroll(range.start + 1, range.end, total)
            };
            let line = Line::from(Span::styled(marker, theme.dim()));
            page.push(truncate(line, width));
        }
        page
    }

    fn wrap_task(&self, width: u16, theme: Theme) -> Vec<Line<'static>> {
        let mut question = self.title(width, theme);
        question.extend(self.reason_lines(width, theme));
        let task = self.preview.as_deref().unwrap_or_default();
        for line in task.lines() {
            let span = Span::styled(sanitize(line).replace('\t', "⇥"), theme.dim());
            question.extend(wrap(Line::from(span), width));
        }
        question
    }

    /// The frame being prepared counts towards the hint, but only a drawn frame
    /// counts towards approval.
    pub(super) fn show_task_hint(&self) -> bool {
        let (first, end, total) = self.scroll.window.get();
        let last_page = first <= self.scroll.seen.get() && end == total;
        end > 0 && !last_page && !self.scroll.complete() && self.comment.is_none()
    }

    pub(super) fn task_hint(&self, tail: &mut [Line<'static>], theme: Theme) {
        if !self.text_refused
            && self.show_task_hint()
            && let Some(keys) = tail.last_mut()
        {
            *keys = Line::from(Span::styled(text::TASK_APPROVAL_HINT, theme.warning()));
        }
    }
}
