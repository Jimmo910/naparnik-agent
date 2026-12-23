//! The header of a skill in the open format Agent Skills (agentskills.io/specification): YAML
//! between `---` lines, of which only the simple top-level values matter here. A small tolerant
//! reader, not a YAML parser: `key: value`, quoted values, block scalars (`|`, `>`) and values
//! continued on indented lines become one line of text each; lists and nested maps are skipped,
//! and nothing in a header is an error but a missing end.

use super::skills::Meta;
use super::text;

/// The top-level text values in file order and the body.
pub(super) fn read(raw: &str) -> Result<(Meta, String), &'static str> {
    let mut lines = raw.lines();
    if lines.next().unwrap_or_default().trim_end() != "---" {
        return Ok((Vec::new(), raw.trim().to_owned()));
    }
    let mut header = Vec::new();
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        header.push(line);
    }
    if !closed {
        return Err(text::PROBLEM_UNCLOSED);
    }
    let body: Vec<&str> = lines.collect();
    Ok((values(&header), body.join("\n").trim().to_owned()))
}

fn values(header: &[&str]) -> Meta {
    let mut out = Vec::new();
    for (at, line) in header.iter().enumerate() {
        let Some((key, first)) = key_of(line) else {
            continue;
        };
        let more: Vec<&str> = header[at + 1..]
            .iter()
            .copied()
            .take_while(|l| l.trim().is_empty() || l.starts_with([' ', '\t']))
            .collect();
        if let Some(value) = value(first, &more) {
            out.push((key.to_owned(), value));
        }
    }
    out
}

/// `key: value` at the start of the line; an indented line, a list item and a comment are none.
fn key_of(line: &str) -> Option<(&str, &str)> {
    if line.starts_with([' ', '\t', '-', '#']) {
        return None;
    }
    let (key, rest) = line.split_once(':')?;
    let is_key = rest.is_empty() || rest.starts_with([' ', '\t']);
    is_key.then(|| (key.trim().trim_matches(['"', '\'']), rest.trim()))
}

/// The value that begins with `first` and goes on in the indented lines `more`; `None` for a
/// list, a map and an empty value.
fn value(first: &str, more: &[&str]) -> Option<String> {
    let block = first.starts_with(['|', '>']);
    let first = if block || first.starts_with('#') {
        ""
    } else {
        first
    };
    if first.is_empty() && !block && is_nested(more) {
        return None;
    }
    let mut text = one_line(first);
    for line in more {
        text.push(' ');
        text.push_str(line);
    }
    let text = one_line(&text);
    let value = match text.chars().next()? {
        _ if block => text,
        '"' => double_quoted(&text),
        '\'' => single_quoted(&text),
        '[' if text.ends_with(']') => return None,
        '{' if text.ends_with('}') => return None,
        _ => match text.split_once(" #") {
            Some((value, _comment)) => value.to_owned(),
            None => text,
        },
    };
    (!value.is_empty()).then_some(value)
}

/// The indented lines are a list or a map, not text.
fn is_nested(more: &[&str]) -> bool {
    more.iter()
        .map(|line| line.trim())
        .find(|line| !line.is_empty())
        .is_some_and(|line| line == "-" || line.starts_with("- ") || key_of(line).is_some())
}

/// The escapes of YAML's double quotes that matter are those of JSON; what follows the closing
/// quote (a comment) is not read.
fn double_quoted(text: &str) -> String {
    let mut found = serde_json::Deserializer::from_str(text).into_iter::<String>();
    match found.next() {
        Some(Ok(value)) => one_line(&value),
        _ => text.trim_matches('"').to_owned(),
    }
}

/// `''` is a quote, a single one the end.
fn single_quoted(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().skip(1).peekable();
    while let Some(c) = chars.next() {
        if c == '\'' && chars.next_if_eq(&'\'').is_none() {
            break;
        }
        out.push(c);
    }
    out
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
