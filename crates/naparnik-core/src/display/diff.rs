//! Account for changes at both boundaries of a preview: tool limits and screen space.
//! Only file lines in a hunk have a sign. An annotation cannot be supplied by file text.

mod model_text;
mod text;

use std::cmp::Reverse;
use std::collections::HashMap;

pub use model_text::HIDDEN_IN_CUT;
pub use text::{HIDDEN, warning};

/// The tool writes this outside the hunk's file lines. Clients translate it for the user.
pub fn notice(count: usize) -> String {
    format!("{}{count}]", model_text::MORE)
}

pub fn notice_count(line: &str) -> Option<usize> {
    line.strip_prefix(model_text::MORE)?
        .strip_suffix(']')?
        .parse()
        .ok()
}

/// Offsets are UTF-8 boundaries in the body, without its diff sign.
#[derive(Clone, Debug)]
pub struct Row<'a> {
    pub line: &'a str,
    pub body: &'a str,
    pub prefix: usize,
    pub peer: Option<usize>,
    end: usize,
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
        self.signed || self.line == "[+ UTF-8 BOM]" || self.line.starts_with("\\ No newline")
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

/// The window starts in the common prefix. Its end is a byte offset in the body, or
/// None if the entire row was dropped. A replacement is counted once, not once per side.
pub fn omitted(rows: &[Row<'_>], ends: &[Option<usize>]) -> usize {
    let mut total = 0;
    for (i, row) in rows.iter().enumerate().filter(|(_, row)| row.changed()) {
        match row.peer {
            None => total += usize::from(ends[i].is_none_or(|end| end < row.end)),
            Some(j) if i < j => total += missed_pair(row, &rows[j], ends[i], ends[j]),
            Some(_) => {}
        }
    }
    total
}

fn missed_pair(a: &Row<'_>, b: &Row<'_>, old: Option<usize>, new: Option<usize>) -> usize {
    let missing = usize::from(old.is_none() || new.is_none());
    let (old, new) = (old.unwrap_or_default(), new.unwrap_or_default());
    if old >= a.end && new >= b.end {
        return missing;
    }
    // Ignore the unchanged suffix even after an insertion shifted it. Count separate
    // runs of differing characters in the part still outside either window.
    let mut x = a.body[a.prefix..a.end].char_indices();
    let mut y = b.body[b.prefix..b.end].char_indices();
    let mut count = 0;
    let mut inside = false;
    loop {
        let (l, r) = (x.next(), y.next());
        if l.is_none() && r.is_none() {
            break;
        }
        let hidden = l.is_some_and(|(at, _)| a.prefix + at >= old)
            || r.is_some_and(|(at, _)| b.prefix + at >= new);
        let different = hidden && l.map(|(_, c)| c) != r.map(|(_, c)| c);
        count += usize::from(different && !inside);
        inside = different;
    }
    count.max(missing)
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
        assert_eq!(omitted(&diff, &[None, Some(1), Some(7), Some(3)]), 0);
        assert_eq!(omitted(&diff, &[None, Some(1), None, Some(2)]), 2);
    }
}
