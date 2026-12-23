//! The plan of `update_plan`: a checklist panel above the input while the turn runs; its last
//! state goes to the history when the turn ends.

use naparnik_core::display::sanitize;
use naparnik_core::protocol::{PlanItem, PlanStatus};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use super::history::LayoutHistoryLine;
use super::lines::wrap_all;
use crate::text;
use crate::theme::Theme;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) explanation: Option<String>,
    pub(crate) items: Vec<PlanItem>,
}

impl Plan {
    pub(super) fn history_lines(&self, theme: Theme) -> Vec<LayoutHistoryLine> {
        let explanation = self.explanation.as_ref().is_some_and(|e| !e.is_empty());
        self.lines(u16::MAX, theme)
            .into_iter()
            .enumerate()
            .map(|(row, line)| {
                let continuation = match row {
                    0 => 0,
                    1 if explanation => 2,
                    _ => 6,
                };
                LayoutHistoryLine {
                    line,
                    continuation,
                    truncate: false,
                }
            })
            .collect()
    }

    pub(crate) fn lines(&self, width: u16, theme: Theme) -> Vec<Line<'static>> {
        let mut out = vec![Line::from(Span::styled(text::PLAN, theme.bold()))];
        if let Some(explanation) = self.explanation.as_deref().filter(|e| !e.is_empty()) {
            out.push(Line::from(Span::styled(
                format!("  {}", sanitize(explanation)),
                theme.dim(),
            )));
        }
        for item in &self.items {
            let (mark, style) = match item.status {
                PlanStatus::Completed => ("[x]", theme.dim().add_modifier(Modifier::CROSSED_OUT)),
                PlanStatus::InProgress => ("[~]", theme.bold()),
                PlanStatus::Pending => ("[ ]", ratatui::style::Style::new()),
            };
            let mark_style = match item.status {
                PlanStatus::Completed => theme.ok(),
                PlanStatus::InProgress => theme.accent(),
                PlanStatus::Pending => ratatui::style::Style::new(),
            };
            out.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(mark, mark_style),
                Span::raw(" "),
                Span::styled(sanitize(&item.step).into_owned(), style),
            ]));
        }
        wrap_all(out, width)
    }
}
