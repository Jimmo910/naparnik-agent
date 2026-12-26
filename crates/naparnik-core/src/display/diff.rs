//! Focus a unified diff on the same part of each changed line in the tool and the terminal.

use std::collections::VecDeque;

/// For each pair that needs shortening, the byte length of the unchanged prefix (no sign).
/// Pair deletions and insertions in order within one replacement. A missing final newline
/// can put a marker between them. All other lines start at the left edge.
pub fn diff_prefixes(lines: &[&str], too_long: impl Fn(&str) -> bool) -> Vec<usize> {
    let mut prefixes = vec![0; lines.len()];
    let Some(start) = lines.iter().position(|line| line.starts_with("@@ ")) else {
        return prefixes;
    };
    let mut removed = VecDeque::new();
    let mut adding = false;
    for (i, line) in lines.iter().enumerate().skip(start) {
        if let Some(old) = line.strip_prefix('-') {
            if adding {
                removed.clear();
            }
            adding = false;
            removed.push_back((i, old));
        } else if let Some(new) = line.strip_prefix('+') {
            adding = true;
            if let Some((j, old)) = removed.pop_front()
                && (too_long(old) || too_long(new))
            {
                let common = common_prefix(old, new);
                prefixes[i] = common;
                prefixes[j] = common;
            }
        } else if line.starts_with([' ', '@']) || line.is_empty() {
            removed.clear();
        }
    }
    prefixes
}

fn common_prefix(old: &str, new: &str) -> usize {
    old.chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lines_in_the_same_replacement_share_a_prefix() {
        let diff = "--- a/f\n+++ b/f\n@@ -1,4 +1,4 @@\n-a\n-б1\n-c\n+a!\n+б2\n c\n+c2";
        let lines: Vec<_> = diff.lines().collect();
        let lengths = diff_prefixes(&lines, |s| s.len() > 1);
        assert_eq!(lengths, [0, 0, 0, 1, 2, 0, 1, 2, 0, 0]);
    }
}
