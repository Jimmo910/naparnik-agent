//! Rows of a label and values, the values one under another from the same column.

use naparnik_core::display::sanitize;

/// Spaces between the longest label and the values.
const GAP: usize = 2;
/// Before the rows of a section with a title.
const INDENT: usize = 2;
/// With less room than this beside the labels, values go under them.
const NARROWEST: usize = 16;

/// Each value starts a line.
pub(super) struct Row {
    label: String,
    values: Vec<String>,
}

pub(super) struct Section {
    /// Empty: no title line and no indent.
    title: &'static str,
    rows: Vec<Row>,
}

impl Section {
    pub(super) fn new(title: &'static str) -> Self {
        Self {
            title,
            rows: Vec::new(),
        }
    }

    pub(super) fn row(&mut self, label: &str, value: impl Into<String>) {
        self.values(label, vec![value.into()]);
    }

    /// Nothing without values; under the last row when it has the same label.
    pub(super) fn values(&mut self, label: &str, mut values: Vec<String>) {
        if values.is_empty() {
            return;
        }
        match self.rows.last_mut() {
            Some(last) if last.label == label => last.values.append(&mut values),
            _ => self.rows.push(Row {
                label: label.to_owned(),
                values,
            }),
        }
    }

    fn lines(&self, width: usize) -> Vec<String> {
        let indent = if self.title.is_empty() { 0 } else { INDENT };
        let labels = self.rows.iter().map(|row| row.label.chars().count());
        let column = indent + labels.max().unwrap_or_default() + GAP;
        let below = width < column + NARROWEST;
        let start = if below { indent + GAP } else { column };
        let room = width.saturating_sub(start).max(1);
        let mut out = Vec::new();
        if !self.title.is_empty() {
            out.push(self.title.to_owned());
        }
        for row in &self.rows {
            let mut lead = format!("{:indent$}{}", "", row.label);
            if below {
                out.push(std::mem::take(&mut lead));
            }
            for line in row.values.iter().flat_map(|value| wrap(value, room)) {
                out.push(format!("{lead:<start$}{line}"));
                lead.clear();
            }
        }
        out
    }
}

/// The sections with an empty line between them; no line is longer than `width` characters.
pub(super) fn render(sections: &[Section], width: usize) -> String {
    let sections: Vec<String> = sections
        .iter()
        .map(|section| section.lines(width).join("\n"))
        .collect();
    sections.join("\n\n")
}

/// Breaks at spaces, but not before a percent sign; a longer word is cut.
fn wrap(value: &str, room: usize) -> Vec<String> {
    let clean = sanitize(value).replace(['\n', '\t'], " ");
    let mut rest = clean.trim();
    let mut out = Vec::new();
    while let Some((end, _)) = rest.char_indices().nth(room) {
        let at = rest
            .match_indices(' ')
            .map(|(at, _)| at)
            .take_while(|at| *at <= end)
            .filter(|at| !rest[at + 1..].starts_with('%'))
            .last()
            .unwrap_or(end);
        let (line, next) = rest.split_at(at);
        out.push(line.trim_end().to_owned());
        rest = next.trim_start();
    }
    out.push(rest.to_owned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_values_continue_under_their_column() {
        let mut section = Section::new("Раздел");
        section.row("Имя", "один два три 7 %");
        section.values(
            "Длинное",
            vec!["abcdefghijklmnopqrstuvwxyz".into(), "б\nв".into()],
        );
        assert_eq!(
            render(&[section], 27),
            "Раздел\n  Имя      один два три 7 %\n  Длинное  abcdefghijklmnop\n           qrstuvwxyz\n           б в"
        );
    }

    #[test]
    fn a_narrow_screen_puts_values_under_the_labels() {
        let mut section = Section::new("");
        section.row("Идентификатор", "один два три");
        assert_eq!(render(&[section], 10), "Идентификатор\n  один два\n  три");
    }

    #[test]
    fn a_number_keeps_its_percent_sign() {
        assert_eq!(wrap("за неделю 34 %", 12), ["за неделю", "34 %"]);
        assert_eq!(wrap("", 5), [""]);
    }
}
