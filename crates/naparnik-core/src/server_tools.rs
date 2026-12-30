//! Naparnik's own (server) tools as the user sees them: a Russian display name, a short summary
//! of the arguments and of the result, and the title a `RenameChat` result gives the session.
//! Used by the engine (call summaries, [`Event::ServerToolResult`](crate::protocol::Event)), the
//! TUI activity lines, the line REPL and the approval dialogs.
//!
//! Result shapes follow the service's answers (synthetic examples in
//! `crates/naparnik-api/tests/fixtures/server_tool/`); everything is parsed defensively: a shape that does not match falls back to the first line
//! of the text. Unknown tool names are shown as they are.

pub(crate) mod decision;
mod resource;
pub(crate) mod text;
pub(crate) use resource::{resource_tool, resource_uuid};

use serde_json::Value;

/// Syntax check of 1C code.
pub const SYNTAX_CHECK: &str = "mcp__syntax-checker__validate";
/// Search in ITS (its.1c.ru).
pub const ITS_SEARCH: &str = "mcp__knowledge-hub__Search_ITS";
/// One ITS document by id.
pub const ITS_FETCH: &str = "mcp__knowledge-hub__Fetch_ITS";
/// A web page fetched by the server (the URL is chosen by the model).
pub const WEB_FETCH: &str = "mcp__web__fetch";
/// Renames the conversation; the title becomes the session title.
pub const RENAME_CHAT: &str = "RenameChat";

/// Server tools that only read and that the built-in config accepts without asking (also in
/// `plan` mode). [`WEB_FETCH`] is not here: it sends a URL chosen by the model to the outside.
pub const READ_ONLY_AUTO_ACCEPT: [&str; 4] = [SYNTAX_CHECK, ITS_SEARCH, ITS_FETCH, RENAME_CHAT];

/// Characters of an argument or result piece kept in a summary.
const PIECE_CHARS: usize = 80;
/// Characters of the raw arguments of an unknown tool kept in its summary.
const RAW_ARGS_CHARS: usize = 200;
/// ITS search titles shown in a result summary.
const SEARCH_TITLES: usize = 3;
/// Characters of a `RenameChat` title kept as the session title.
const TITLE_CHARS: usize = 200;

/// The Russian name of a known server tool; `name` itself for any other.
pub fn display_name(name: &str) -> &str {
    match name {
        SYNTAX_CHECK => text::SERVER_SYNTAX_CHECK,
        ITS_SEARCH => text::SERVER_ITS_SEARCH,
        ITS_FETCH => text::SERVER_ITS_FETCH,
        WEB_FETCH => text::SERVER_WEB_FETCH,
        RENAME_CHAT => text::SERVER_RENAME_CHAT,
        other => other,
    }
}

/// Whether `name` is one of the tools of this table.
pub fn is_known(name: &str) -> bool {
    display_name(name) != name
}

/// A short summary of the arguments (JSON text as the model wrote it): the code size and its
/// first line for the syntax check, the query, the document id, the URL, the new title. Unknown
/// tools and arguments of an unexpected shape: the raw text, cut.
pub fn argument_summary(name: &str, arguments: &str) -> String {
    let args: Option<Value> = serde_json::from_str(arguments).ok();
    let field = |key: &str| {
        args.as_ref()
            .and_then(|a| a.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let known = match name {
        SYNTAX_CHECK => field("code").map(|code| {
            let lines = code.lines().count().max(1);
            let first = code.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            let size = text::server_code_lines(lines);
            if first.trim().is_empty() {
                size
            } else {
                format!("{size}: {}", cut(first.trim(), PIECE_CHARS))
            }
        }),
        ITS_SEARCH => field("query").map(|q| format!("\"{}\"", cut(&one_line(&q), PIECE_CHARS))),
        ITS_FETCH => field("id").map(|id| cut(&id, PIECE_CHARS)),
        WEB_FETCH => field("url").map(|url| cut(&url, PIECE_CHARS * 2)),
        RENAME_CHAT => field("title").map(|t| format!("\"{}\"", cut(&one_line(&t), PIECE_CHARS))),
        _ => None,
    };
    known.unwrap_or_else(|| cut(arguments.trim(), RAW_ARGS_CHARS))
}

/// What the activity line and the approval question show for a call: `<display name>: <args>`
/// for a known tool, `<name> <raw args>` for any other (the name alone without arguments).
pub fn call_summary(name: &str, arguments: &str) -> String {
    let args = argument_summary(name, arguments);
    match (is_known(name), args.is_empty()) {
        (_, true) => display_name(name).to_owned(),
        (true, false) => format!("{}: {args}", display_name(name)),
        (false, false) => format!("{name} {args}"),
    }
}

/// A one-line summary of a server tool's result (`content` of its `role: tool` message):
/// syntax check - "ошибок нет" or the count and the first error; ITS search - the number of
/// results and the first titles; ITS document - its name and the lines returned; web page - its
/// size and first line. Anything else, or a shape that does not match: the first line of the text.
pub fn result_summary(name: &str, content: Option<&str>) -> String {
    if resource_tool(name) {
        return String::new();
    }
    let Some(content) = content.filter(|c| !c.trim().is_empty()) else {
        return String::new();
    };
    let known = match name {
        SYNTAX_CHECK => syntax_summary(content),
        ITS_SEARCH => search_summary(&inner_text(content)),
        ITS_FETCH => fetch_summary(&inner_text(content)),
        WEB_FETCH => web_summary(&inner_text(content)),
        RENAME_CHAT => first_line(content),
        _ => None,
    };
    known.or_else(|| first_line(content)).unwrap_or_default()
}

/// The new title from a `RenameChat` result: `structured_content.title`, else the text after
/// "Диалог переименован:" in `content`, on one line and cut to [`TITLE_CHARS`] characters.
/// `None` for other tools or when neither is there.
pub fn renamed_title(
    name: &str,
    content: Option<&str>,
    structured: Option<&str>,
) -> Option<String> {
    if name != RENAME_CHAT {
        return None;
    }
    let from_structured = structured
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.get("title").and_then(Value::as_str).map(str::to_owned));
    let from_text = || {
        content
            .and_then(|c| c.trim().strip_prefix(text::SERVER_RENAMED_PREFIX))
            .map(|t| t.trim_start_matches(':').trim().to_owned())
    };
    from_structured
        .or_else(from_text)
        .map(|t| one_line(&t))
        .filter(|t| !t.is_empty())
        .map(|t| cut(&t, TITLE_CHARS))
}

/// `{"content": "<text>", ...}` -> the text; anything else as is.
fn inner_text(content: &str) -> String {
    serde_json::from_str::<Value>(content)
        .ok()
        .and_then(|v| v.get("content").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| content.to_owned())
}

/// The validation result of the syntax check: `{"content": [{"type": "text", "text": "<JSON>"}]}`
/// whose JSON has `validation_result.fileErrors[]` (also accepted without the wrapper).
fn syntax_summary(content: &str) -> Option<String> {
    let outer: Value = serde_json::from_str(content).ok()?;
    let result = match outer.get("validation_result") {
        Some(r) => r.clone(),
        None => {
            let text = outer
                .get("content")?
                .as_array()?
                .iter()
                .find_map(|part| part.get("text").and_then(Value::as_str))?;
            serde_json::from_str::<Value>(text)
                .ok()?
                .get("validation_result")?
                .clone()
        }
    };
    let items = result.get("fileErrors")?.as_array()?;
    // LSP severity: 1 error, 2 warning, 3 information, 4 hint; missing counts as an error.
    let is_error = |e: &&Value| {
        e.get("severity")
            .and_then(Value::as_u64)
            .is_none_or(|s| s <= 1)
    };
    let errors: Vec<&Value> = items.iter().filter(is_error).collect();
    let others = items.len() - errors.len();
    let Some(first) = errors.first() else {
        return Some(text::server_no_errors(others));
    };
    let line = first
        .pointer("/location/range/start/line")
        .and_then(Value::as_u64)
        .map(|l| l + 1);
    let message = first
        .get("message")
        .and_then(Value::as_str)
        .map(|m| cut(&one_line(m), PIECE_CHARS * 2))
        .unwrap_or_default();
    Some(text::server_errors(errors.len(), line, &message))
}

/// "Найдено N результатов:" and the snippet headers
/// `# Сниппет K (Ссылка на документ на портале ИТС: [База > Название](url))`.
fn search_summary(text: &str) -> Option<String> {
    let first = text.lines().find(|l| !l.trim().is_empty())?;
    let count: u64 = first
        .split(|c: char| !c.is_ascii_digit())
        .find(|part| !part.is_empty())?
        .parse()
        .ok()?;
    let titles: Vec<String> = text
        .lines()
        .filter(|l| l.starts_with(text::ITS_SNIPPET_HEADER))
        .filter_map(snippet_title)
        .take(SEARCH_TITLES)
        .collect();
    Some(text::server_found(count, &titles))
}

/// The last part of the `[...]` link text of a snippet header (after the last " > ").
fn snippet_title(line: &str) -> Option<String> {
    let start = line.find('[')? + 1;
    let end = start + line[start..].find("](")?;
    let full = &line[start..end];
    let title = full.rsplit(" > ").next().unwrap_or(full).trim();
    (!title.is_empty()).then(|| cut(title, PIECE_CHARS))
}

/// `id:<id> | строки A–B из N` and the name from "Расположение документа '<name>'".
fn fetch_summary(text: &str) -> Option<String> {
    let first = text.lines().find(|l| !l.trim().is_empty())?;
    let (_, range) = first.split_once(" | ")?;
    let name = text
        .find(text::ITS_DOCUMENT_PLACE)
        .map(|i| &text[i + text::ITS_DOCUMENT_PLACE.len()..])
        .and_then(|rest| rest.split_once('\'').map(|(name, _)| name.trim()))
        .filter(|n| !n.is_empty());
    Some(match name {
        Some(name) => format!("{}, {}", cut(name, PIECE_CHARS), range.trim()),
        None => one_line(first),
    })
}

/// The page text: its size and first line.
fn web_summary(text: &str) -> Option<String> {
    let first = first_line(text)?;
    Some(text::server_page(text.chars().count(), &first))
}

/// The first non-empty line, cut.
fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| cut(l, PIECE_CHARS * 2))
}

/// Line breaks and runs of spaces become one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// At most `max` characters, "…" when cut.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_tools_keep_their_name_and_raw_arguments() {
        assert_eq!(display_name("srv"), "srv");
        assert!(!is_known("srv"));
        assert_eq!(call_summary("srv", r#"{"q":3}"#), r#"srv {"q":3}"#);
        assert_eq!(call_summary("srv", ""), "srv");
        assert_eq!(result_summary("srv", Some("\n  первая\nвторая")), "первая");
        assert_eq!(result_summary("srv", None), "");
    }

    #[test]
    fn known_tool_with_unexpected_arguments_shows_them_raw() {
        assert_eq!(call_summary(ITS_SEARCH, "не json"), "Поиск по ИТС: не json");
        assert_eq!(call_summary(ITS_SEARCH, "{}"), "Поиск по ИТС: {}");
    }

    #[test]
    fn unexpected_result_shapes_fall_back_to_the_first_line() {
        assert_eq!(result_summary(SYNTAX_CHECK, Some("сбой\nдетали")), "сбой");
        assert_eq!(
            result_summary(ITS_SEARCH, Some(r#"{"content": "без числа\nещё"}"#)),
            "{\"content\": \"без числа\\nещё\"}"
        );
        assert_eq!(
            result_summary(ITS_FETCH, Some("нет разделителя")),
            "нет разделителя"
        );
    }

    #[test]
    fn syntax_check_counts_errors_not_warnings() {
        let r = |items: &str| format!(r#"{{"validation_result": {{"fileErrors": [{items}]}}}}"#);
        assert_eq!(result_summary(SYNTAX_CHECK, Some(&r(""))), "ошибок нет");
        assert_eq!(
            result_summary(SYNTAX_CHECK, Some(&r(r#"{"severity": 2, "message": "w"}"#))),
            "ошибок нет, предупреждений: 1"
        );
        assert_eq!(
            result_summary(
                SYNTAX_CHECK,
                Some(&r(
                    r#"{"message": "плохо"}, {"severity": 1, "message": "ещё"}"#
                ))
            ),
            "ошибок: 2, первая: плохо"
        );
    }

    #[test]
    fn rename_title_prefers_structured_content() {
        assert_eq!(
            renamed_title(
                RENAME_CHAT,
                Some("Диалог переименован: А"),
                Some(r#"{"title":"Б"}"#)
            ),
            Some("Б".into())
        );
        assert_eq!(
            renamed_title(RENAME_CHAT, Some("Диалог переименован: А\nБ"), None),
            Some("А Б".into())
        );
        assert_eq!(
            renamed_title(RENAME_CHAT, Some("иначе"), Some("null")),
            None
        );
        assert_eq!(
            renamed_title(ITS_SEARCH, Some("Диалог переименован: А"), None),
            None
        );
    }

    #[test]
    fn rename_title_is_cut_to_200_characters() {
        let long = "я".repeat(500);
        let title = renamed_title(RENAME_CHAT, None, Some(&format!(r#"{{"title":"{long}"}}"#)))
            .unwrap_or_default();
        assert_eq!(
            title.chars().count(),
            201,
            "200 characters and the ellipsis"
        );
        assert!(title.ends_with('…'));
        assert!(title.starts_with(&"я".repeat(200)));
        let exact = "ж".repeat(200);
        assert_eq!(
            renamed_title(
                RENAME_CHAT,
                Some(&format!("Диалог переименован: {exact}")),
                None
            ),
            Some(exact)
        );
    }
}
