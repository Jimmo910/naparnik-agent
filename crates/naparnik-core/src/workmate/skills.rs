//! `skills/<id>/SKILL.md`: a skill. Front matter between `---` lines (`key: value`; `name`,
//! `description` and `display_name` are read, other keys kept), then the Markdown body with
//! `${variable}` placeholders and `!tool('id')` calls of `skills/<id>/tools/<id>.json`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::files::{self, Problem, SourceGuard};
use super::{Expansion, Level, SKILL_FILE, SKILLS_DIR, Source, aliases, model_text, text};

/// The subdirectory of a skill with its tool calls.
const TOOLS_DIR: &str = "tools";

/// A skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// The directory name.
    pub id: String,
    pub level: Level,
    pub source: Source,
    /// Its `SKILL.md`.
    pub path: PathBuf,
    /// Front matter keys in file order (`name`, `description`, `display_name`, others).
    pub meta: Vec<(String, String)>,
    pub body: String,
    /// `tools/<id>.json` by tool id.
    pub tools: BTreeMap<String, ToolRef>,
}

impl Skill {
    pub(super) fn meta(&self, key: &str) -> Option<&str> {
        self.meta
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    }

    /// `description` of the front matter, or empty.
    pub fn description(&self) -> &str {
        self.meta("description").unwrap_or_default()
    }

    /// `display_name`, else `name`, else the id.
    pub fn title(&self) -> &str {
        self.meta("display_name")
            .or_else(|| self.meta("name"))
            .unwrap_or(&self.id)
    }

    /// What stands beside the name in the completions: the title, or the description of an open
    /// skill (its name is its title).
    pub fn hint(&self) -> &str {
        if self.source.is_open() {
            self.description()
        } else {
            self.title()
        }
    }
}

/// A tool call of a skill: `{"name": "<Workmate tool>", "arguments": {...}}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRef {
    /// The tool id (the file name without `.json`).
    pub id: String,
    /// The Workmate tool name (`Read`, `Glob`, ...).
    pub name: String,
    pub arguments: Value,
    /// The naparnik tool it runs as; set by [`split_tools`] for a call that may run.
    pub tool: String,
}

/// A piece of an expanded message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    /// Run this tool before sending; its result goes here.
    Tool(ToolRef),
}

/// The skills of one `.workmate` directory, in id order; a broken one, or one `guard` refuses
/// (its directory or its `SKILL.md`), is skipped with a warning.
pub(super) fn load(
    level: Level,
    dir: &Path,
    guard: &SourceGuard,
    warnings: &mut Vec<String>,
) -> Vec<Skill> {
    let project = level == Level::Project;
    let mut out = Vec::new();
    for skill_dir in files::entries(&dir.join(SKILLS_DIR), warnings) {
        if !skill_dir.is_dir() {
            continue;
        }
        let path = skill_dir.join(SKILL_FILE);
        if !path.is_file() {
            continue;
        }
        let Some(id) = files::name_of(&skill_dir).filter(|n| super::commands::valid_name(n)) else {
            warnings.push(text::problem(&path, text::PROBLEM_BAD_NAME));
            continue;
        };
        let refused = guard
            .refusal(&skill_dir, project)
            .or_else(|| guard.refusal(&path, project));
        if let Some(refused) = refused {
            warnings.push(refused);
            continue;
        }
        let parsed = files::read_text(&path)
            .map_err(|p| p.describe())
            .and_then(|raw| parse(&raw).map_err(str::to_owned));
        match parsed {
            Ok((meta, body)) => out.push(Skill {
                id: id.to_owned(),
                level,
                source: Source::Workmate,
                tools: load_tools(&skill_dir, guard, project, warnings),
                path,
                meta,
                body,
            }),
            Err(problem) => warnings.push(text::problem(&path, &problem)),
        }
    }
    out
}

/// Front matter keys and values, in file order.
pub(super) type Meta = Vec<(String, String)>;

/// Front matter and body. Errors: an unclosed `---` block or a line in it
/// without `:` (an empty file is refused by [`files::read_text`]).
pub(super) fn parse(raw: &str) -> Result<(Meta, String), &'static str> {
    let mut lines = raw.lines();
    let first = lines.next().unwrap_or_default();
    if first.trim_end() != "---" {
        return Ok((Vec::new(), raw.trim().to_owned()));
    }
    let mut meta = Vec::new();
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let (key, value) = line.split_once(':').ok_or(text::PROBLEM_NO_COLON)?;
        meta.push((key.trim().to_owned(), unquote(value.trim()).to_owned()));
    }
    if !closed {
        return Err(text::PROBLEM_UNCLOSED);
    }
    let body: Vec<&str> = lines.collect();
    Ok((meta, body.join("\n").trim().to_owned()))
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|v| v.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

/// `tools/*.json` of a skill directory; a broken file, or one `guard` refuses, is skipped with
/// a warning.
fn load_tools(
    skill_dir: &Path,
    guard: &SourceGuard,
    project: bool,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, ToolRef> {
    let mut tools = BTreeMap::new();
    for path in files::entries(&skill_dir.join(TOOLS_DIR), warnings) {
        let is_json = path.extension().and_then(|e| e.to_str()) == Some("json");
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !is_json || !path.is_file() {
            continue;
        }
        if let Some(refused) = guard.refusal(&path, project) {
            warnings.push(refused);
            continue;
        }
        match files::read_text(&path).and_then(|raw| tool_ref(id, &raw)) {
            Ok(tool) => {
                tools.insert(id.to_owned(), tool);
            }
            Err(problem) => warnings.push(text::problem(&path, &problem.describe())),
        }
    }
    tools
}

fn tool_ref(id: &str, raw: &str) -> Result<ToolRef, Problem> {
    let value: Value = serde_json::from_str(raw).map_err(|e| Problem::Io(format!("JSON: {e}")))?;
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| Problem::Io(text::PROBLEM_TOOL_NAME.to_owned()))?;
    Ok(ToolRef {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: value
            .get("arguments")
            .cloned()
            .unwrap_or(Value::Object(serde_json::Map::new())),
        tool: String::new(),
    })
}

/// The parameters of `/skill-id key=value;key=value -- rest`: the part before the first standalone `--`
/// is parameters, the part after it the rest of the message; a piece there that is not
/// `key=value` is the error (nothing is sent). Without `--` the arguments are parameters only
/// when every `;`-separated piece is `key=value`; otherwise all is the rest.
pub fn parse_params(args: &str) -> Result<(BTreeMap<String, String>, String), String> {
    let args = args.trim();
    let split = if args == "--" {
        Some(("", ""))
    } else if let Some(rest) = args.strip_prefix("-- ") {
        Some(("", rest))
    } else {
        args.split_once(" -- ")
            .or_else(|| args.strip_suffix(" --").map(|params| (params, "")))
    };
    if let Some((params, rest)) = split {
        return Ok((pairs(params)?, rest.trim().to_owned()));
    }
    Ok(match pairs(args) {
        Ok(params) if !params.is_empty() => (params, String::new()),
        _ => (BTreeMap::new(), args.to_owned()),
    })
}

/// `key=value;key=value`; the error is the first piece that is not `key=value` with a valid key.
pub(super) fn pairs(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for piece in text.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (key, value) = piece
            .split_once('=')
            .filter(|(key, _)| valid_var(key.trim()))
            .ok_or_else(|| piece.to_owned())?;
        out.insert(key.trim().to_owned(), value.trim().to_owned());
    }
    Ok(out)
}

/// `[a-zA-Z0-9._-]+`.
fn valid_var(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Fills `${name}` from `vars` in the text of a skill (never in the inserted values); the names
/// without a value (each once, in order) are collected.
struct Fill<'a> {
    vars: &'a BTreeMap<String, String>,
    missing: Vec<String>,
}

impl Fill<'_> {
    /// Text that only looks like a placeholder (`${}`, `${a b}`) stays as it is.
    fn text(&mut self, body: &str) -> String {
        let mut out = String::with_capacity(body.len());
        let mut rest = body;
        while let Some(start) = rest.find("${") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let name = after
                .find('}')
                .map(|end| &after[..end])
                .filter(|n| valid_var(n));
            let Some(name) = name else {
                out.push_str("${");
                rest = after;
                continue;
            };
            match self.vars.get(name) {
                Some(value) => out.push_str(value),
                None if !self.missing.iter().any(|m| m == name) => {
                    self.missing.push(name.to_owned());
                }
                None => {}
            }
            rest = &after[name.len() + 1..];
        }
        out.push_str(rest);
        out
    }

    /// The placeholders in the strings of a tool file's arguments; a value goes in as data (a
    /// JSON string), never as JSON text.
    fn json(&mut self, value: &Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.text(text)),
            Value::Array(items) => Value::Array(items.iter().map(|v| self.json(v)).collect()),
            Value::Object(map) => {
                Value::Object(map.iter().map(|(k, v)| (k.clone(), self.json(v))).collect())
            }
            other => other.clone(),
        }
    }
}

/// Splits the skill's body at its `!tool('id')` calls, then fills the `${variables}` of the text
/// between them and of the calls' arguments from `vars` (the names without a value are the
/// error). A call becomes [`Part::Tool`] when `run_tools`, the skill may run tools (`trusted`),
/// the tool file exists and its Workmate tool maps to a read-only naparnik tool the session has;
/// otherwise a note, with a warning when `run_tools`. For the model (`run_tools == false`) a
/// mapped call becomes a hint to call the tool itself.
pub(super) fn split_tools(
    skill: &Skill,
    vars: &BTreeMap<String, String>,
    tools: &[String],
    trusted: bool,
    run_tools: bool,
) -> Result<Expansion, Vec<String>> {
    let mut expansion = Expansion {
        parts: Vec::new(),
        warnings: Vec::new(),
    };
    let mut fill = Fill {
        vars,
        missing: Vec::new(),
    };
    let mut text = String::new();
    let mut rest = skill.body.as_str();
    while let Some((before, id, after)) = next_call(rest) {
        text.push_str(&fill.text(before));
        rest = after;
        let call = skill.tools.get(id);
        let mapped = call.and_then(|c| aliases::read_only_tool(&c.name, tools));
        let label = call.map_or(id, |c| c.name.as_str());
        match (call, mapped) {
            (Some(call), Some(tool)) if run_tools && trusted => {
                expansion.parts.push(Part::Text(std::mem::take(&mut text)));
                expansion.parts.push(Part::Tool(ToolRef {
                    tool: tool.to_owned(),
                    arguments: fill.json(&call.arguments),
                    ..call.clone()
                }));
            }
            (Some(call), Some(tool)) if !run_tools => {
                text.push_str(&model_text::call_tool_hint(
                    tool,
                    &fill.json(&call.arguments),
                ));
            }
            _ => {
                text.push_str(&model_text::tool_not_available(label));
                if run_tools {
                    expansion.warnings.push(if trusted || call.is_none() {
                        text::tool_not_run(&skill.id, label)
                    } else {
                        text::tool_untrusted(&skill.id, label)
                    });
                }
            }
        }
    }
    text.push_str(&fill.text(rest));
    if !fill.missing.is_empty() {
        return Err(fill.missing);
    }
    expansion.parts.push(Part::Text(text));
    expansion
        .parts
        .retain(|p| !matches!(p, Part::Text(t) if t.is_empty()));
    Ok(expansion)
}

/// The next `!tool('id')` or `!tool("id")`: (text before, id, text after).
fn next_call(text: &str) -> Option<(&str, &str, &str)> {
    let mut from = 0;
    while let Some(found) = text[from..].find("!tool(") {
        let start = from + found;
        let args = &text[start + "!tool(".len()..];
        let quote = args.chars().next().filter(|c| *c == '\'' || *c == '"');
        if let Some(quote) = quote
            && let Some(end) = args[1..].find(quote)
            && args[1 + end + 1..].starts_with(')')
        {
            let id = &args[1..=end];
            let after = &args[end + 3..];
            return Some((&text[..start], id, after));
        }
        from = start + "!tool(".len();
    }
    None
}
