//! Command operands of util-linux script.

use super::{Word, joined};

// -t takes an optional attached value. All other entries require a value.
const OPTIONS: &[(char, &str)] = &[
    ('B', "--log-io"),
    ('c', "--command"),
    ('E', "--echo"),
    ('I', "--log-in"),
    ('O', "--log-out"),
    ('o', "--output-limit"),
    ('m', "--logging-format"),
    ('T', "--log-timing"),
    ('t', "--timing"),
];

/// Return the option and any value attached to it, including in short clusters.
fn option(flag: &str) -> Option<(char, Option<&str>)> {
    if flag.starts_with("--") {
        let (name, value) = flag.split_once('=').unzip();
        let key = name.unwrap_or(flag);
        let &(short, _) = OPTIONS.iter().find(|(_, long)| *long == key)?;
        return Some((short, value));
    }
    let mut flags = flag.strip_prefix('-')?.chars();
    while let Some(c) = flags.next() {
        if OPTIONS.iter().any(|&(short, _)| short == c) {
            let tail = flags.as_str();
            return Some((c, (!tail.is_empty()).then_some(tail)));
        }
        if !"aefqVh".contains(c) {
            break;
        }
    }
    None
}

pub(super) fn linux(mut words: &[Word]) -> Option<String> {
    let mut output = false;
    while let Some((word, rest)) = words.split_first() {
        let flag = word.text.as_str();
        if flag == "--" {
            return Some(joined(rest));
        }
        if !flag.starts_with('-') {
            if output {
                return Some(super::super::spelling(words));
            }
            output = true;
        }
        words = rest;
        let Some((key, value)) = option(flag) else {
            continue;
        };
        if key == 't' {
            continue;
        }
        let value = match value {
            Some(value) => value,
            None => {
                let (arg, remaining) = rest.split_first()?;
                words = remaining;
                &arg.raw
            }
        };
        if key == 'c' {
            return Some(value.to_owned());
        }
        output |= key == 'O';
    }
    None
}
