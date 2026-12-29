//! Commands inside script blocks.

use super::{Bindings, Word, check, joined};

pub(super) fn in_words(args: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let mut start = None;
    for (i, word) in args.iter().enumerate() {
        if word.quoted {
            continue;
        }
        if word.raw.starts_with('{') && word.raw != "{}" {
            start = Some(i);
        }
        if let Some(first) = start
            && word.raw.ends_with('}')
        {
            let block = joined(&args[first..=i]);
            if check(
                block.trim_start_matches('{').trim_end_matches('}'),
                depth + 1,
                bindings,
            ) {
                return true;
            }
            start = None;
        }
    }
    false
}

/// Function declarations and parenthesized conditions have a separate header.
pub(super) fn in_line(line: &str, depth: usize, bindings: &Bindings<'_>) -> bool {
    let Some((before, rest)) = line.split_once('{') else {
        return false;
    };
    let Some((body, _)) = rest.rsplit_once('}') else {
        return false;
    };
    let (prefix, header) = before.rsplit_once([';', '\n']).unwrap_or(("", before));
    header.trim_end().ends_with(')') && check(&format!("{prefix}; {body}"), depth + 1, bindings)
}
