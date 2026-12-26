//! The JSON value of the model's final answer: the whole text, or its one ```json block.

use std::collections::HashSet;
use std::fmt::Write as _;

use naparnik_core::display::is_unsafe;
use serde_json::Value;

use super::schema::Reason;

/// The value and its text on one line. `Err`: `answer` holds no such value, or one of its objects
/// has a key twice.
pub(super) fn read(answer: &str) -> Result<(Value, String), Reason> {
    let whole = answer.trim();
    let (value, json) = match serde_json::from_str::<Value>(whole) {
        Ok(value) => (value, whole.to_owned()),
        Err(_) => {
            let block = only_json_block(answer).ok_or(Reason::NotJson)?;
            let value = serde_json::from_str(&block).map_err(|_| Reason::NotJson)?;
            (value, block)
        }
    };
    match repeated_key(&json) {
        Some(key) => Err(Reason::RepeatedKey(key)),
        None => Ok((value, one_line(&json))),
    }
}

/// The first key that an object of `json` (valid) has twice, at any depth: the check sees the last
/// value of such a key only, while the printed text keeps both.
fn repeated_key(json: &str) -> Option<String> {
    // The keys met in each open object or array; an array has none.
    let mut open: Vec<HashSet<String>> = Vec::new();
    let mut string = "";
    let mut chars = json.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '{' | '[' => open.push(HashSet::new()),
            '}' | ']' => {
                open.pop();
            }
            '"' => {
                let mut escaped = false;
                let (end, _) = chars.by_ref().find(|&(_, c)| {
                    let closes = c == '"' && !escaped;
                    escaped = !escaped && c == '\\';
                    closes
                })?;
                string = &json[at..=end];
            }
            // Outside the strings a colon follows a key only.
            ':' => {
                // Decoded: `"a"` and `"\u0061"` are one key.
                let key: String = serde_json::from_str(string).ok()?;
                if let Some(key) = open.last_mut()?.replace(key) {
                    return Some(key);
                }
            }
            _ => {}
        }
    }
    None
}

/// The content of the ```json block of `text`; `None`: there is none, or more than one. A block
/// counts when its info string begins with `json` (`jsonc`, `json title`); others do not.
fn only_json_block(text: &str) -> Option<String> {
    let mut blocks = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some(language) = line.trim_start().strip_prefix("```") else {
            continue;
        };
        let body: Vec<&str> = lines
            .by_ref()
            .take_while(|line| line.trim() != "```")
            .collect();
        let start = language.trim_start().get(..4);
        if start.is_some_and(|s| s.eq_ignore_ascii_case("json")) {
            blocks.push(body.join("\n"));
        }
    }
    match blocks.as_mut_slice() {
        [block] => Some(std::mem::take(block)),
        _ => None,
    }
}

/// `json` (valid) on one line: the blanks outside the strings are dropped, so the order of the keys
/// and the numbers stay as the model wrote them. Characters that a terminal must not get raw
/// ([`is_unsafe`]) are written as `\u` escapes, which mean the same.
fn one_line(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let (mut quoted, mut escaped) = (false, false);
    for c in json.chars() {
        if !quoted {
            if !c.is_ascii_whitespace() {
                quoted = c == '"';
                out.push(c);
            }
            continue;
        }
        quoted = escaped || c != '"';
        escaped = !escaped && c == '\\';
        if is_unsafe(c) {
            // Each JSON escape holds one UTF-16 code unit. Writing to a `String` cannot fail.
            for unit in c.encode_utf16(&mut [0; 2]) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[cfg(test)]
    fn line(answer: &str) -> Option<String> {
        read(answer).ok().map(|(_, line)| line)
    }

    #[test]
    fn a_key_twice_in_one_object_is_refused_by_name() {
        for (answer, key) in [
            (r#"{"a": 1, "a": 2}"#, "a"),
            (r#"{"x": [0, {"b": "}", "\u0062": 2}]}"#, "b"),
            ("```json\n{\"a\": {\"c\": 1, \"c\": 1}}\n```", "c"),
        ] {
            let refused = Err(Reason::RepeatedKey(key.to_owned()));
            assert_eq!(read(answer), refused, "{answer}");
        }
        // The same name in two objects, or as a value, is not a repetition.
        let answer = r#"{"a":{"a":"a"},"b":[{"a":1},{"a":"\":"}]}"#;
        assert_eq!(line(answer), Some(answer.to_owned()));
    }

    #[test]
    fn every_block_that_begins_with_json_counts() {
        for second in ["jsonc", "JSON5", "json title"] {
            let answer = format!("```json\n{{}}\n```\n```{second}\n{{}}\n```");
            assert_eq!(line(&answer), None, "{answer}");
        }
        assert_eq!(line("```jsonc\n{}\n```"), Some("{}".to_owned()));
    }

    #[test]
    fn the_whole_text_as_the_model_wrote_it_on_one_line() {
        let answer = "\n {\n  \"b\": 12345678901234567890123,\n  \"a\": \"x \\\" y\\\\\",\n  \"c\": [ 1.50 ]\n }\n";
        let (value, line) = read(answer).unwrap();
        assert_eq!(
            line,
            "{\"b\":12345678901234567890123,\"a\":\"x \\\" y\\\\\",\"c\":[1.50]}"
        );
        assert_eq!(value["a"], json!("x \" y\\"));
    }

    #[test]
    fn characters_unsafe_for_a_terminal_are_escaped() {
        let (value, line) = read("{\"a\":\"\u{9b}2J\u{202e}\"}").unwrap();
        assert_eq!(line, "{\"a\":\"\\u009b2J\\u202e\"}");
        assert_eq!(value["a"], json!("\u{9b}2J\u{202e}"));
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), value);
    }

    #[test]
    fn escaped_characters_outside_the_bmp_keep_the_checked_value() -> Result<(), Reason> {
        let (value, line) = read("{\"\u{e0100}\":\"\u{1d173}\"}")?;
        assert_eq!(line, r#"{"\udb40\udd00":"\ud834\udd73"}"#);
        assert_eq!(serde_json::from_str::<Value>(&line).ok(), Some(value));
        Ok(())
    }

    #[test]
    fn the_only_json_block() {
        let answer = "Итог:\n```bsl\nА = 1;\n```\n\n  ```JSON\n  {\"a\": 1}\n  ```\nВсё.";
        assert_eq!(line(answer), Some("{\"a\":1}".to_owned()));
    }

    #[test]
    fn anything_else_is_not_an_answer() {
        for answer in [
            "",
            "Готово.",
            "Итог: {\"a\": 1}",
            "{\"a\": 1} и всё",
            "{\"a\": 1}{\"a\": 2}",
            "```json\n{}\n```\n```json\n{}\n```",
            "```\n{}\n```",
            "```json\n{\"a\":\n```",
        ] {
            assert_eq!(line(answer), None, "{answer}");
        }
    }
}
