//! `/context`: what the context of the current conversation consists of.
//!
//! The API gives no per-part numbers: only the `usage` of each answer (`prompt_tokens`,
//! `cached_tokens`, ...). So the breakdown is built here from what the program itself sends with
//! the first message of the current context (the preamble with its parts, the tool definitions),
//! measured in characters (exact) and in tokens estimated from the characters
//! ([`estimate_tokens`]), plus the server's own hidden part (a constant measured on 18.12.2026)
//! and the conversation history as the difference to the total of the last answer. The report is
//! a pure function of these facts ([`render`]); the front ends only print it.

#[cfg(test)]
mod tests;
mod text;

use std::path::PathBuf;
use std::sync::Arc;

use naparnik_api::ClientTool;

use crate::display::sanitize;
use crate::onec;
use crate::preamble::{self, InstructionFile, InstructionKind, PreambleFacts};
use crate::protocol::Event;
use crate::rules::Rules;
use crate::tool::{MCP_RESOURCE_TOOL, ToolRegistry, is_mcp_tool};
use crate::workmate::Level;

/// The Naparnik server's own hidden part of every request (its system prompt and its server
/// tools), in tokens: not returned by the API, cached by the server, cannot be switched off.
/// Measured on 18.12.2026: a bare "привет" without preamble and tools cost 5344 prompt tokens.
pub const SERVER_OVERHEAD_TOKENS: u64 = 5300;

/// The context window, when the answer did not name one (`max_context_length`).
pub const CONTEXT_WINDOW_TOKENS: u64 = 384_000;

/// `/context all` shows at most this many lines per list, then "… и ещё N".
pub const LIST_LIMIT: usize = 40;

/// Characters per token, times ten: ASCII text (English prose, code, JSON) ...
const ASCII_TENTHS: u64 = 39;
/// ... and any other character (Cyrillic letters above all).
const OTHER_TENTHS: u64 = 22;

/// Estimated tokens of `text`: ASCII characters at 3.9 per token, other characters (Cyrillic)
/// at 2.2 per token, rounded; at least 1 for a non-empty text. Calibrated on the measurements
/// of 18.12.2026: the English preamble, 1749 characters = 444 tokens; the definitions of eight
/// tools, 5135 characters of JSON = 1311 tokens; Russian prose costs about one token per 2 - 2.5
/// letters.
pub fn estimate_tokens(text: &str) -> u64 {
    let ascii = count(text.chars().filter(char::is_ascii));
    let other = count(text.chars()) - ascii;
    weigh(ascii, other)
}

/// [`estimate_tokens`] of compact JSON (as the program sends it): the calibration was made on
/// JSON written with `", "` and `": "`, so a separator outside a string counts as two
/// characters (the space costs characters, not tokens).
pub fn estimate_json_tokens(json: &str) -> u64 {
    let (mut ascii, mut other) = (0, 0);
    let (mut in_string, mut escaped) = (false, false);
    for c in json.chars() {
        if c.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
        } else if c == ',' || c == ':' {
            ascii += 1;
        }
    }
    weigh(ascii, other)
}

fn count(chars: impl Iterator<Item = char>) -> u64 {
    chars.fold(0, |n, _| n + 1)
}

/// `ascii / 3.9 + other / 2.2`, rounded to the nearest integer; at least 1 unless both are 0.
fn weigh(ascii: u64, other: u64) -> u64 {
    if ascii == 0 && other == 0 {
        return 0;
    }
    let den = ASCII_TENTHS * OTHER_TENTHS;
    let num = ascii * 10 * OTHER_TENTHS + other * 10 * ASCII_TENTHS;
    ((num + den / 2) / den).max(1)
}

/// The size of a text: characters (exact) and tokens (estimated).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Size {
    pub chars: usize,
    pub tokens: u64,
}

impl Size {
    pub fn of(text: &str) -> Self {
        Self {
            chars: text.chars().count(),
            tokens: estimate_tokens(text),
        }
    }

    fn json(json: &str) -> Self {
        Self {
            chars: json.chars().count(),
            tokens: estimate_json_tokens(json),
        }
    }

    fn sum<'a>(sizes: impl Iterator<Item = &'a Self>) -> Self {
        sizes.fold(Self::default(), |acc, s| Self {
            chars: acc.chars + s.chars,
            tokens: acc.tokens + s.tokens,
        })
    }
}

/// The parts of the preamble. `None`: the part is not in the preamble.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PreambleParts {
    /// The preamble without the parts below: facts and rules of work.
    pub base: Size,
    /// The 1C section (only in a 1C project).
    pub onec: Option<Size>,
    /// The instruction files with their headers, as sent (cut at the cap).
    pub instructions: Option<Size>,
    /// The `.workmate` skills list and the alias line.
    pub workmate: Option<Size>,
}

/// One instruction file as it goes into the preamble.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSize {
    pub path: PathBuf,
    pub level: Level,
    /// Of the text that is sent (after the cap).
    pub size: Size,
    /// The cap cut the file (or dropped it).
    pub cut: bool,
}

/// One tool definition as offered to the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSize {
    pub name: String,
    /// Of its JSON definition (name, description, parameters).
    pub size: Size,
}

/// The token numbers of the last answer of the current context, from the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastUsage {
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    /// The window the answer named; 0: not named.
    pub max_context: u64,
}

impl LastUsage {
    /// Keeps `slot` up to date with the engine's events: the numbers of each answer; forgotten
    /// when a new context begins (a session, a conversation, a compaction).
    pub fn track(slot: &mut Option<Self>, event: &Event) {
        match event {
            Event::Usage {
                prompt_tokens,
                cached_tokens,
                max_context,
                ..
            } => {
                *slot = Some(Self {
                    prompt_tokens: *prompt_tokens,
                    cached_tokens: *cached_tokens,
                    max_context: *max_context,
                });
            }
            Event::SessionStarted { .. }
            | Event::ConversationStarted { .. }
            | Event::ResumeFailed { .. }
            | Event::Compacted { .. } => *slot = None,
            _ => {}
        }
    }
}

impl Event {
    /// [`Event::Usage`] of an answer's `usage` (missing numbers are 0).
    pub(crate) fn usage(usage: &naparnik_api::Usage, max_context: Option<u64>) -> Self {
        Self::Usage {
            prompt_tokens: usage.prompt_tokens.unwrap_or(0),
            cached_tokens: usage.cached_tokens.unwrap_or(0),
            completion_tokens: usage.completion_tokens.unwrap_or(0),
            context_tokens: usage.total_tokens.unwrap_or(0),
            max_context: max_context.unwrap_or(0),
        }
    }
}

/// What a session sends besides the conversation: measured once at its start (the preamble is
/// built from the same facts and files), the tools at each report (as the next message would have them).
#[derive(Debug, Clone)]
pub struct ContextSources {
    pub preamble: PreambleParts,
    pub files: Vec<FileSize>,
    tools: ToolRegistry,
    /// The rule files as they are now; `None`: as measured at the start.
    rules: Option<Arc<Rules>>,
}

impl ContextSources {
    /// `tools`: the session's tools (a clone of the engine's registry).
    pub fn new(facts: &PreambleFacts, files: &[InstructionFile], tools: ToolRegistry) -> Self {
        Self {
            preamble: preamble_parts(facts, files),
            files: file_sizes(files),
            tools,
            rules: None,
        }
    }

    /// The same with the rule files of the running session: the changed ones and those of
    /// subdirectories count too.
    #[must_use]
    pub fn with_rules(mut self, rules: Arc<Rules>) -> Self {
        self.rules = Some(rules);
        self
    }

    /// The names of the tools the session has now: those of `known` that are no tools of MCP servers,
    /// and what the servers offer now.
    pub fn tool_names(&self, known: &[String]) -> Vec<String> {
        let mut names = self.tools.names();
        let of_servers = |name: &str| is_mcp_tool(name) || name == MCP_RESOURCE_TOOL;
        names.retain(|name| of_servers(name) || known.contains(name));
        names
    }

    /// The text of `/context` (`all`: `/context all`).
    pub async fn report(&self, usage: Option<LastUsage>, all: bool) -> String {
        let mut tools = tool_sizes(&self.tools.current_tools().await);
        for tool in &mut tools {
            tool.name = self.tools.real_name(&tool.name);
        }
        let Some(rules) = &self.rules else {
            return render(&self.preamble, &self.files, &tools, usage, all);
        };
        let files = rules.loaded().files;
        let preamble = PreambleParts {
            instructions: instructions_size(&files),
            ..self.preamble
        };
        render(&preamble, &file_sizes(&files), &tools, usage, all)
    }
}

fn preamble_parts(facts: &PreambleFacts, files: &[InstructionFile]) -> PreambleParts {
    let mut bare = facts.clone();
    bare.onec_roots = Vec::new();
    bare.workmate = None;
    // As the template puts a section: on its own line between empty lines.
    let section = |s: String| Size::of(&format!("\n{s}\n"));
    PreambleParts {
        base: Size::of(&preamble::build_preamble(&bare, &[])),
        onec: onec::preamble_section(&facts.onec_roots).map(section),
        instructions: instructions_size(files),
        workmate: facts.workmate.clone().map(section),
    }
}

/// The instruction files with their headers, as sent.
fn instructions_size(files: &[InstructionFile]) -> Option<Size> {
    let text = || preamble::render_instructions(files, preamble::INSTRUCTIONS_MAX_CHARS);
    (!files.is_empty()).then(|| Size::of(&text()))
}

/// Each file's text as the cap of the preamble leaves it (in file order).
fn file_sizes(files: &[InstructionFile]) -> Vec<FileSize> {
    let mut budget = preamble::INSTRUCTIONS_MAX_CHARS;
    files
        .iter()
        .map(|file| {
            let len = file.text.chars().count();
            let sent = len.min(budget);
            budget -= sent;
            let text: String = file.text.chars().take(sent).collect();
            FileSize {
                path: file.path.clone(),
                level: level(file.kind),
                size: Size::of(&text),
                cut: sent < len,
            }
        })
        .collect()
}

fn level(kind: InstructionKind) -> Level {
    match kind {
        InstructionKind::Workmate(level) => level,
        InstructionKind::Agents => Level::Project,
        InstructionKind::Memory => Level::User,
    }
}

/// The size of each tool's JSON definition, as it goes into the `tools` field of a message.
pub fn tool_sizes(tools: &[ClientTool]) -> Vec<ToolSize> {
    tools
        .iter()
        .map(|tool| ToolSize {
            name: tool.name.clone(),
            size: Size::json(&serde_json::to_string(tool).unwrap_or_default()),
        })
        .collect()
}

/// The text of `/context`: one line per part (estimated ones with "~"), the history (the
/// difference, never below 0), the total from the API with the cached part and the share of the
/// window, the legend; with `all` also the tools and the instruction files by size.
pub fn render(
    preamble: &PreambleParts,
    files: &[FileSize],
    tools: &[ToolSize],
    usage: Option<LastUsage>,
    all: bool,
) -> String {
    let mut out = format!("{}\n", text::TITLE);
    row(
        &mut out,
        text::SERVER,
        &format!(
            "~{SERVER_OVERHEAD_TOKENS} {} {}",
            text::TOKENS,
            text::SERVER_NOTE
        ),
    );
    let mut parts = vec![(text::PREAMBLE.to_owned(), preamble.base)];
    let mut push = |label: String, size: Option<Size>| parts.extend(size.map(|s| (label, s)));
    push(text::ONEC.to_owned(), preamble.onec);
    push(
        format!("{} {}", text::INSTRUCTIONS, files.len()),
        preamble.instructions,
    );
    push(text::WORKMATE.to_owned(), preamble.workmate);
    let tools_total = Size::sum(tools.iter().map(|t| &t.size));
    push(
        format!("{} {}", text::TOOLS, tools.len()),
        Some(tools_total),
    );
    for (label, size) in &parts {
        row(&mut out, label, &estimated(*size, false));
    }
    let ours = SERVER_OVERHEAD_TOKENS + parts.iter().map(|(_, s)| s.tokens).sum::<u64>();
    totals(&mut out, ours, usage);
    if all {
        tools_list(&mut out, tools);
        files_list(&mut out, files);
    }
    out.trim_end().to_owned()
}

/// The history, the total and the legend.
fn totals(out: &mut String, ours: u64, usage: Option<LastUsage>) {
    let Some(usage) = usage else {
        row(out, text::HISTORY, text::HISTORY_NONE);
        row(
            out,
            text::TOTAL_ESTIMATE,
            &format!(
                "~{ours} {}; ~{} % {} {CONTEXT_WINDOW_TOKENS}",
                text::TOKENS,
                share(ours, CONTEXT_WINDOW_TOKENS),
                text::WINDOW
            ),
        );
        out.push_str(text::LEGEND);
        return;
    };
    let history = usage.prompt_tokens.saturating_sub(ours);
    row(out, text::HISTORY, &format!("~{history} {}", text::TOKENS));
    let window = if usage.max_context > 0 {
        usage.max_context
    } else {
        CONTEXT_WINDOW_TOKENS
    };
    row(
        out,
        text::TOTAL,
        &format!(
            "{} {}, {} {}; {} % {} {window}",
            usage.prompt_tokens,
            text::TOKENS,
            text::CACHED,
            usage.cached_tokens,
            share(usage.prompt_tokens, window),
            text::WINDOW
        ),
    );
    out.push_str(text::LEGEND);
    if ours > usage.prompt_tokens {
        out.push('\n');
        out.push_str(text::OVER);
    }
}

fn tools_list(out: &mut String, tools: &[ToolSize]) {
    let mut sorted: Vec<&ToolSize> = tools.iter().collect();
    sorted.sort_by(|a, b| b.size.chars.cmp(&a.size.chars).then(a.name.cmp(&b.name)));
    let rows = sorted
        .iter()
        .map(|t| (sanitize(&t.name).into_owned(), estimated(t.size, false)))
        .collect();
    list(out, text::TOOLS_LIST, rows);
}

fn files_list(out: &mut String, files: &[FileSize]) {
    let mut sorted: Vec<&FileSize> = files.iter().collect();
    sorted.sort_by(|a, b| b.size.chars.cmp(&a.size.chars).then(a.path.cmp(&b.path)));
    let rows = sorted
        .iter()
        .map(|f| {
            let path = sanitize(&f.path.display().to_string()).into_owned();
            (
                format!("{path} ({})", f.level.label()),
                estimated(f.size, f.cut),
            )
        })
        .collect();
    list(out, text::FILES_LIST, rows);
}

/// `title` and its rows (at most [`LIST_LIMIT`], then "… и ещё N"), or `title нет`.
fn list(out: &mut String, title: &str, rows: Vec<(String, String)>) {
    out.push_str("\n\n");
    out.push_str(title);
    if rows.is_empty() {
        out.push(' ');
        out.push_str(text::NONE);
        return;
    }
    out.push('\n');
    let more = rows.len().saturating_sub(LIST_LIMIT);
    for (label, value) in rows.into_iter().take(LIST_LIMIT) {
        row(out, &label, &value);
    }
    if more > 0 {
        out.push_str(&format!("  {} {more}\n", text::MORE));
    }
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
}

/// The column of the values.
const LABEL_WIDTH: usize = 34;

fn row(out: &mut String, label: &str, value: &str) {
    out.push_str(&format!("  {label:<LABEL_WIDTH$} {value}\n"));
}

/// `~444 ток. (1749 симв.)`, with `, обрезан` when `cut`.
fn estimated(size: Size, cut: bool) -> String {
    let mut out = format!(
        "~{} {} ({} {})",
        size.tokens,
        text::TOKENS,
        size.chars,
        text::CHARS
    );
    if cut {
        out.push_str(", ");
        out.push_str(text::CUT);
    }
    out
}

/// `part` of `window` in percent with one decimal, without a trailing `.0` (`0.3`, `12`).
fn share(part: u64, window: u64) -> String {
    let tenths = (part * 1000 + window / 2) / window.max(1);
    match tenths % 10 {
        0 => (tenths / 10).to_string(),
        d => format!("{}.{d}", tenths / 10),
    }
}
