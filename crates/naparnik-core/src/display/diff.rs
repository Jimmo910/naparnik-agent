//! Account for changes at both boundaries of a preview: tool limits and screen space.
//! Only file lines in a hunk have a sign. An annotation cannot be supplied by file text.

mod model_text;
mod text;

use std::cmp::Reverse;
use std::collections::HashMap;

pub use model_text::HIDDEN_IN_CUT;
pub use text::{HIDDEN, warning};

/// Only these tools emit the bounded, single-file preview with cut annotations.
pub fn file_edit(tool: &str) -> bool {
    matches!(tool, "edit_file" | "write_file")
}

/// One-based rows of the unified diff, before annotations. A second cut in the
/// terminal must not count a line already counted by the tool.
pub fn notice(count: usize, partial: &[usize]) -> String {
    let mut note = format!("{}{count}]", model_text::MORE);
    if !partial.is_empty() {
        note.push_str(model_text::PARTIAL);
        note.push_str(
            &partial
                .iter()
                .map(|i| (i + 1).to_string())
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    note
}

pub fn notice_count(line: &str) -> Option<usize> {
    line.strip_prefix(model_text::MORE)?
        .split_once(']')?
        .0
        .parse()
        .ok()
}

pub fn partial_rows(line: &str) -> impl Iterator<Item = usize> + '_ {
    line.split_once(model_text::PARTIAL)
        .into_iter()
        .flat_map(|(_, list)| list.split(','))
        .filter_map(|s| s.parse::<usize>().ok()?.checked_sub(1))
}

pub fn special_space(c: char) -> bool {
    !c.is_ascii() && c.is_whitespace()
}

pub fn hidden(text: &str, changed: bool) -> bool {
    super::hides(text) || (changed && text.contains(special_space))
}

/// Offsets are UTF-8 boundaries in the body, without its diff sign.
#[derive(Clone, Debug)]
pub struct Row<'a> {
    pub line: &'a str,
    pub body: &'a str,
    pub prefix: usize,
    pub peer: Option<usize>,
    pub end: usize,
    signed: bool,
}

impl<'a> Row<'a> {
    fn new(line: &'a str, signed: bool) -> Self {
        let body = if signed { &line[1..] } else { line };
        Self {
            line,
            body,
            prefix: 0,
            peer: None,
            end: body.len(),
            signed,
        }
    }

    pub fn changed(&self) -> bool {
        self.signed || matches!(self.line, "[+ UTF-8 BOM]" | "[new empty file]")
    }

    pub fn sign(&self) -> &'a str {
        &self.line[..self.line.len() - self.body.len()]
    }
}

/// Pair inside a replacement, never across context or a hunk boundary. Notices and a
/// missing-newline marker may intervene between the removed and the added lines.
pub fn rows<'a>(lines: &[&'a str]) -> Vec<Row<'a>> {
    let mut out = Vec::with_capacity(lines.len());
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let mut in_hunk = false;
    for (i, &line) in lines.iter().enumerate() {
        let header = line.starts_with("@@ ");
        let minus = in_hunk && line.starts_with('-');
        let plus = in_hunk && line.starts_with('+');
        if header || line.starts_with(' ') || line.is_empty() || (minus && !added.is_empty()) {
            pair(&mut out, &removed, &added);
            removed.clear();
            added.clear();
        }
        in_hunk |= header;
        out.push(Row::new(line, minus || plus));
        if minus {
            removed.push(i);
        } else if plus {
            added.push(i);
        }
    }
    pair(&mut out, &removed, &added);
    out
}

/// Compare both ends. Bound the work of ranking candidates even for megabyte lines.
/// An unpaired row is all change, so even a poor match never exempts a cut from accounting.
fn pair(rows: &mut [Row<'_>], removed: &[usize], added: &[usize]) {
    if removed.is_empty() || added.is_empty() || removed.len() + added.len() > 200 {
        return;
    }
    let mut candidates = Vec::new();
    // A full preview can be redrawn on every frame. Spend at most a million bytes
    // per end on the ranking, then compare each winning pair in full just once.
    let probe = 1_000_000 / (removed.len() * added.len());
    for &i in removed {
        for &j in added {
            let (a, b) = (rows[i].body.as_bytes(), rows[j].body.as_bytes());
            let left = a
                .iter()
                .zip(b)
                .take(probe)
                .take_while(|(x, y)| x == y)
                .count();
            let right = a[left..]
                .iter()
                .rev()
                .zip(b[left..].iter().rev())
                .take(probe)
                .take_while(|(x, y)| x == y)
                .count();
            candidates.push((Reverse(left + right), i, j));
        }
    }
    candidates.sort_unstable();
    for (_, i, j) in candidates {
        if rows[i].peer.is_some() || rows[j].peer.is_some() {
            continue;
        }
        let (a, b) = (rows[i].body, rows[j].body);
        let prefix = common(a.chars(), b.chars());
        let suffix = common(a[prefix..].chars().rev(), b[prefix..].chars().rev());
        for (at, peer) in [(i, j), (j, i)] {
            rows[at].prefix = prefix;
            rows[at].peer = Some(peer);
            rows[at].end -= suffix;
        }
    }
}

fn common(a: impl Iterator<Item = char>, b: impl Iterator<Item = char>) -> usize {
    a.zip(b)
        .take_while(|(x, y)| x == y)
        .map(|(c, _)| c.len_utf8())
        .sum()
}

/// A clipped or escaped addition can look exactly like a deletion, even one from
/// another pair of the same replacement. Do not count such excerpts as visible.
pub fn ambiguous(rows: &[Row<'_>], bodies: &[&str]) -> Vec<bool> {
    let mut removed = HashMap::new();
    let mut hidden = vec![false; rows.len()];
    let mut adding = false;
    for (i, row) in rows.iter().enumerate() {
        if row.line.starts_with("@@ ") || row.line.starts_with(' ') || (adding && row.sign() == "-")
        {
            removed.clear();
            adding = false;
        }
        match row.sign() {
            "-" => {
                removed.insert(bodies[i], i);
            }
            "+" => {
                adding = true;
                if let Some(&j) = removed.get(bodies[i])
                    && row.body != rows[j].body
                {
                    hidden[i] = true;
                    hidden[j] = true;
                }
            }
            _ => {}
        }
    }
    hidden
}

/// Canonical row of each change not fully visible. Pair members share the
/// deletion's index. A missing final newline belongs to its line, not a new edit.
pub fn omitted(rows: &[Row<'_>], ends: &[Option<usize>]) -> Vec<usize> {
    let cut = |i: usize| ends[i].is_none_or(|end| end < rows[i].end);
    let marker = |i: usize| {
        rows.get(i + 1)
            .is_some_and(|r| r.line.starts_with("\\ No newline"))
    };
    let mut missing = Vec::new();
    for (i, row) in rows.iter().enumerate().filter(|(_, row)| row.changed()) {
        let j = row.peer.unwrap_or(i);
        if j < i {
            continue;
        }
        let newline = (i == j || marker(i) != marker(j))
            && ((marker(i) && cut(i + 1)) || (marker(j) && cut(j + 1)));
        if cut(i) || cut(j) || newline {
            missing.push(i);
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lines_in_the_same_replacement_share_a_prefix() {
        let diff = "--- a/f\n+++ b/f\n@@ -1,4 +1,4 @@\n-a\n-б1\n-c\n+a!\n+б2\n c\n+c2";
        let lines: Vec<_> = diff.lines().collect();
        let lengths: Vec<_> = rows(&lines).iter().map(|row| row.prefix).collect();
        assert_eq!(lengths, [0, 0, 0, 1, 2, 0, 1, 2, 0, 0]);
    }

    #[test]
    fn suffix_breaks_a_prefix_tie_and_insertions_do_not_change_the_tail() {
        let lines = ["@@ -1 +1,2 @@", "-abtail", "+axother", "+a12btail"];
        let diff = rows(&lines);
        assert_eq!(diff[1].peer, Some(3));
        assert!(omitted(&diff, &[None, Some(1), Some(7), Some(3)]).is_empty());
        assert_eq!(omitted(&diff, &[None, Some(1), None, Some(2)]), [1, 2]);
    }
}
