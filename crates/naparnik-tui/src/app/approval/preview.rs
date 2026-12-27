//! The part of the approval dialog above the choices.

use naparnik_core::display::sanitize;
use naparnik_core::protocol::{ApprovalKind, Risk};
use ratatui::text::{Line, Span};

use super::{ApprovalPrompt, diff};
use crate::app::lines::wrap;
use crate::text;
use crate::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviewKind {
    AgentTask,
    FileEdit,
    Other,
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

impl ApprovalPrompt {
    pub(super) fn can_approve(&self) -> bool {
        self.preview_kind != PreviewKind::AgentTask || self.scroll.complete()
    }

    /// Refusal is available even on a short screen. A queued approval needs a complete page.
    pub(super) fn task_input(&self, whole: bool) -> bool {
        if !whole {
            self.scroll.first.set(0);
            self.scroll.seen.set(0);
        }
        let approving = self.pending.as_ref().is_some_and(|(d, _)| d.allows());
        !approving || self.can_approve()
    }

    pub(super) fn head(
        &self,
        mut question: Vec<Line<'static>>,
        width: u16,
        room: usize,
        theme: Theme,
    ) -> Vec<Line<'static>> {
        let reason = self.reason_lines(width, theme);
        if self.preview_kind == PreviewKind::AgentTask {
            question.extend(reason);
            return self.task_page(question, width, room, theme);
        }
        let mut head = self.scroll.within(
            self.kind == ApprovalKind::Unsandboxed,
            question,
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

    fn task_page(
        &self,
        mut question: Vec<Line<'static>>,
        width: u16,
        room: usize,
        theme: Theme,
    ) -> Vec<Line<'static>> {
        if self.scroll.task_width.replace(width) != width {
            self.scroll.first.set(0);
            self.scroll.seen.set(0);
        }
        let task = self.preview.as_deref().unwrap_or_default();
        for line in task.lines() {
            let span = Span::styled(sanitize(line).into_owned(), theme.dim());
            question.extend(wrap(Line::from(span), width));
        }
        self.scroll
            .scrolled(question, room, theme, text::asked_scroll)
    }
}
