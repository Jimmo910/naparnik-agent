//! Permission policy for client tool calls and the path guard (`docs/ARCHITECTURE.md` §3.2
//! "Разрешения", "Доверие каталогу").
//!
//! Project trust is applied earlier, when the settings are loaded ([`crate::config::load`] drops
//! `allow` rules and widening coming from an untrusted project file), so the policy takes the
//! effective [`PermissionMode`] and [`PermissionRules`] as they are.
//!
//! # Rules
//!
//! A rule is `tool` (any call of the tool) or `tool(pattern)`. For the tools of MCP servers
//! ([`is_mcp_tool`], `mcp__<server>__<tool>`) the tool name may be `mcp__*` (all MCP tools) or
//! have `*` after `mcp__<server>__` (`mcp__edt__get_*`, matching the whole name); `*` anywhere
//! else in a tool name is refused (at config load), so such a rule never names a tool outside
//! `mcp__` or of another server. A call that reaches a server without being one of its tools (the
//! reading of a resource, [`crate::tool::server_call_name`]) is an MCP call for every step below: its
//! tool names it (`read_mcp_resource`), and so do `mcp__*` and `mcp__<server>__*`, which take every
//! tool of the server; no rule for some of the server's tools does. "Always" for it saves
//! `<tool>(<server>:*)`, which names no tool of the server. The pattern is matched against a
//! whole string: `*` matches any run of characters (including `/` and none at all), `?` exactly
//! one character, `[*]` and `[?]` a literal `*` / `?`, every other character itself; a `/` in the
//! pattern also matches `\`.
//!
//! For a file tool (a read-only or editing call that names paths, [`PathAccess`]) the string is
//! the path as the guard resolved it ([`PathGuard::locate`]): relative to the resolved project
//! root with `/` separators (`.` for the root itself), or the whole resolved path when it is
//! outside the project. So `src/../src/main.rs`, an absolute path and a path through a symlinked
//! spelling of the root all match `src/*`, while a link `src/l -> /elsewhere` gives
//! `/elsewhere/...`. On Windows and macOS ([`PATHS_CASE_INSENSITIVE`]) the comparison ignores case
//! and a `\` in the pattern also matches `/`. An `allow` rule covers a path outside the project
//! only when its pattern is absolute ([`Rule::is_absolute_pattern`]); `deny` and `ask` rules are
//! matched against the resolved path and the call's `summary` both. Other calls (commands,
//! network) are matched against their `summary` (the command line, the URL), case-sensitively.
//!
//! An `allow` rule whose pattern has a wildcard (`*` or `?`) never covers a command (a call of
//! [`Risk::Execute`]) that contains shell control or substitution syntax ([`has_shell_control`]):
//! `run_command(cargo test*)` does not allow `cargo test && rm -rf x`; such a call falls through
//! to the mode table. A pattern without wildcards (the "allow always" form) still covers exactly
//! its own command line, and a bare `run_command` rule covers every command. `deny` and `ask`
//! rules match the whole command line as it is, so `run_command(*rm -rf*)` also catches a chain;
//! they are best-effort: a command can be spelled in many ways a pattern does not foresee.
//!
//! The answer "always" saves the rule [`PermissionPolicy::always_rule`] gives, and is offered only
//! when there is one: for a path outside the project that exact path, for other file calls the bare
//! tool.
//!
//! # Decision order ([`PermissionPolicy::decide`])
//!
//! 1. a path is a secret ([`PathVerdict::Secret`]) -> `Deny`, for reading and writing, in every
//!    mode and whatever the rules say;
//! 2. a `deny` rule matches -> `Deny`;
//! 3. plan mode and the call is not read-only -> `Deny` (plan mode is a hard read-only cap: rules
//!    cannot widen it); the one exception is an MCP tool: in plan mode it runs when an `allow`
//!    rule names it and no `ask` rule does, and is denied otherwise;
//! 4. a write under a `.git` directory anywhere in the project (nested repositories too) or under
//!    a `.naparnik` directory or to project settings -> `Ask`, even with an `allow` rule and in `full-auto` (in plan
//!    mode step 3 has already denied it); on Windows `.git ` and `.git.` count as `.git`;
//! 5. an `ask` rule matches -> `Ask`;
//! 6. an `allow` rule matches -> `Allow`; a bare `tool` rule covers only paths inside the
//!    project, a file rule with an absolute pattern may also cover paths outside it, no rule
//!    covers a command or network call naming a path outside it; a wildcard rule does not cover a
//!    command with shell control syntax;
//! 7. a path outside the project -> `Ask` with "вне каталога проекта" (plan mode: `Deny`), except
//!    for a call that only reads the files of the user's skills
//!    ([`PermissionPolicy::with_skill_dirs`]);
//! 8. the mode table ([`PermissionMode`]): reading is always allowed; edits: plan no, ask asks,
//!    auto-edit and full-auto yes; commands and network: plan no, ask and auto-edit ask,
//!    full-auto yes, except a dangerous command ([`crate::danger::classify`]), which full-auto
//!    asks about with the danger as the reason (an `allow` rule of step 6 still allows it).
//!
//! # Confirmations off ([`Confirmations::SkipAll`], `--yolo`)
//!
//! The switch has effect only while the mode is `full-auto` ([`PermissionPolicy::skips_confirmations`]):
//! switching to another mode turns it off for that mode, and it is back when the mode is
//! `full-auto` again. Except for project settings, steps 4 and 7 and the danger check of step 8 are
//! skipped (the call is allowed). Secrets (step 1), `deny` rules (step 2) and `ask` rules (step
//! 5) still apply. The engine also accepts every server tool without a question and runs an
//! `unsandboxed` command (`run_command`) without a question and without the sandbox.
//!
//! A call that writes a path ([`PathAccess::Write`]) counts as at least [`Risk::Edit`], whatever
//! risk the tool reported. A call of an MCP tool counts as [`Risk::Network`] (mutating: asked in
//! `ask` and `auto-edit`, allowed in `full-auto`), whatever risk it reported: the server's
//! `readOnlyHint` is not trusted.
//!
//! # Path guard
//!
//! A path is resolved against the call's working directory and walked component by component:
//! after each component the path so far is canonicalised if it exists (so symlinks are followed
//! before a later `..` is applied, as the OS does; Windows takes `..` out of the text first, and so
//! does the guard there), the rest is kept lexically. The result is
//! compared with the canonicalised project root by whole components (on Windows ignoring case,
//! `/` vs `\` and the `\\?\` prefix that `canonicalize` adds). A protected path (a key file, a home
//! secret) is compared by [`crate::names::protected_key`] on macOS and Windows and exactly on Linux.
//! A link that lies in one is refused even when it leads elsewhere ([`protected`]).

mod always;
mod call;
mod confirmations;
mod metadata;
mod mode;
pub(crate) mod protected;
mod roots;
use metadata::{is_meta_path, settings_path};
mod secret_names;
mod skill_reads;

use std::fmt;
use std::path::{Path, PathBuf};

use crate::config::{PermissionMode, PermissionRules};
use crate::protocol::Risk;
use crate::refusal::DenyReason;
use crate::tool::{MCP_TOOL_PREFIX, PathAccess, is_mcp_tool, known_names};
use crate::{danger, text};

pub(crate) use confirmations::skips_confirmations;
pub use confirmations::{Confirmations, mode_label};
pub use protected::resolve_path;
pub use roots::{RootRefusal, shown_root};
pub use secret_names::{SECRET_NAMES, SecretName, is_secret_name};

/// What to do with a tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    /// Run it without asking.
    Allow,
    /// Ask the user; `reason` explains why when it is not just the mode.
    Ask {
        reason: Option<String>,
        /// The call only reads, and is asked about only because these paths (resolved) are outside
        /// the project; empty for any other question.
        reads_outside: Vec<PathBuf>,
    },
    /// Refuse without asking.
    Deny { reason: DenyReason },
}

/// A malformed permission rule.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuleError {
    #[error("{}", text::RULE_EMPTY)]
    Empty,
    #[error("{}: {:?}", text::RULE_NO_TOOL, .0)]
    NoTool(String),
    #[error("{}: {:?}", text::RULE_BAD_TOOL, .0)]
    BadToolName(String),
    #[error("{}: {:?}", text::RULE_UNBALANCED, .0)]
    Unbalanced(String),
    #[error("{}: {:?}", text::RULE_EMPTY_PATTERN, .0)]
    EmptyPattern(String),
}

/// One element of a compiled pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// `*`: any run of characters.
    Any,
    /// `?`: exactly one character.
    One,
    Lit(char),
}

/// File-tool rules ignore case on this platform (Windows and macOS file systems usually do).
pub const PATHS_CASE_INSENSITIVE: bool = cfg!(any(windows, target_os = "macos"));

/// How pattern characters compare with the text.
#[derive(Debug, Clone, Copy, Default)]
struct Fold {
    /// Letters compare ignoring case.
    case: bool,
    /// A `\` in the pattern also matches `/` (path rules; `/` always matches `\`).
    backslash: bool,
}

impl Fold {
    fn same(self, pattern: char, text: char) -> bool {
        pattern == text
            || (pattern == '/' && text == '\\')
            || (self.backslash && pattern == '\\' && text == '/')
            || (self.case && pattern.to_lowercase().eq(text.to_lowercase()))
    }
}

/// A parsed rule: `tool` or `tool(pattern)`. `Display` gives the canonical text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// As written; with `*` it is a pattern of MCP tool names ([`Rule::names_tool`]).
    tool: String,
    pattern: Option<String>,
    tokens: Vec<Token>,
}

impl Rule {
    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// The rule names `tool`: the same name, or for a name with `*` a tool of MCP whose whole
    /// name matches it (case-sensitive). A call to a server that is no tool of it has two names
    /// ([`known_names`]).
    pub fn names_tool(&self, tool: &str) -> bool {
        known_names(tool).any(|name| self.is_name(name))
    }

    fn is_name(&self, tool: &str) -> bool {
        if !self.tool.contains('*') {
            return self.tool == tool;
        }
        let name: Vec<char> = tool.chars().collect();
        is_mcp_tool(tool) && wildcard_match(&compile_pattern(&self.tool), &name, Fold::default())
    }

    /// The pattern in parentheses, if any.
    pub fn pattern(&self) -> Option<&str> {
        self.pattern.as_deref()
    }

    /// The pattern contains `*` or `?` (not counting the escaped `[*]` / `[?]`).
    pub fn has_wildcards(&self) -> bool {
        self.tokens
            .iter()
            .any(|token| matches!(token, Token::Any | Token::One))
    }

    /// The pattern is an absolute path (`/…`, `\\…` or `C:…`): only such a rule may allow a file
    /// tool a path outside the project.
    pub fn is_absolute_pattern(&self) -> bool {
        let Some(pattern) = &self.pattern else {
            return false;
        };
        let mut chars = pattern.chars();
        match (chars.next(), chars.next()) {
            (Some('/' | '\\'), _) => true,
            (Some(drive), Some(':')) => drive.is_ascii_alphabetic(),
            _ => false,
        }
    }

    /// The rule names this tool and its pattern (if any) matches the whole `summary`
    /// (case-sensitive; commands and other non-file calls).
    pub fn matches(&self, tool: &str, summary: &str) -> bool {
        self.matches_with(tool, summary, Fold::default())
    }

    /// The rule names this tool and its pattern (if any) matches `rule_path`, a path as
    /// [`PathGuard::locate`] gives it; `\` and `/` in the pattern are alike, and `case_insensitive`
    /// (normally [`PATHS_CASE_INSENSITIVE`]) ignores case.
    pub fn matches_path(&self, tool: &str, rule_path: &str, case_insensitive: bool) -> bool {
        let fold = Fold {
            case: case_insensitive,
            backslash: true,
        };
        self.matches_with(tool, rule_path, fold)
    }

    fn matches_with(&self, tool: &str, text: &str, fold: Fold) -> bool {
        if !self.names_tool(tool) {
            return false;
        }
        match &self.pattern {
            None => true,
            Some(_) => {
                let text: Vec<char> = text.chars().collect();
                wildcard_match(&self.tokens, &text, fold)
            }
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.pattern {
            None => f.write_str(&self.tool),
            Some(pattern) => write!(f, "{}({pattern})", self.tool),
        }
    }
}

/// Parses `tool` or `tool(pattern)` (surrounding whitespace is ignored; the pattern is everything
/// between the first `(` and the final `)`, taken verbatim).
pub fn parse_rule(rule: &str) -> Result<Rule, RuleError> {
    let trimmed = rule.trim();
    if trimmed.is_empty() {
        return Err(RuleError::Empty);
    }
    let (tool, pattern) = match trimmed.split_once('(') {
        None => {
            if trimmed.contains(')') {
                return Err(RuleError::Unbalanced(trimmed.to_owned()));
            }
            (trimmed, None)
        }
        Some((tool, rest)) => match rest.strip_suffix(')') {
            Some(pattern) => (tool.trim(), Some(pattern)),
            None => return Err(RuleError::Unbalanced(trimmed.to_owned())),
        },
    };
    if tool.is_empty() {
        return Err(RuleError::NoTool(trimmed.to_owned()));
    }
    if (tool.contains('*') && !is_mcp_name_pattern(tool))
        || !tool
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-*".contains(c))
    {
        return Err(RuleError::BadToolName(trimmed.to_owned()));
    }
    if pattern.is_some_and(str::is_empty) {
        return Err(RuleError::EmptyPattern(trimmed.to_owned()));
    }
    Ok(Rule {
        tool: tool.to_owned(),
        pattern: pattern.map(str::to_owned),
        tokens: pattern.map(compile_pattern).unwrap_or_default(),
    })
}

/// Where a tool name may hold `*`: `mcp__*`, or anywhere after `mcp__<server>__` with a server
/// name of `[a-z0-9-]+` (as server names are). A `*` in the server part (`mcp__its*`) could name
/// the tools of another server.
fn is_mcp_name_pattern(tool: &str) -> bool {
    let Some(rest) = tool.strip_prefix(MCP_TOOL_PREFIX) else {
        return false;
    };
    rest == "*"
        || rest.split_once("__").is_some_and(|(server, _)| {
            !server.is_empty()
                && server
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

fn compile_pattern(pattern: &str) -> Vec<Token> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::with_capacity(chars.len());
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        if let Some(&['[', lit @ ('*' | '?'), ']']) = chars.get(i..i + 3) {
            tokens.push(Token::Lit(lit));
            i += 3;
            continue;
        }
        tokens.push(match c {
            '*' => Token::Any,
            '?' => Token::One,
            c => Token::Lit(c),
        });
        i += 1;
    }
    tokens
}

/// The command contains shell control or substitution syntax: `;`, `&` (`&&`), `|` (`||`), a line
/// break, a backtick, `$(`, `<` / `>` (also `<(` and `>(`). A wildcard `allow` rule does not cover
/// such a command, because the part after the operator is not what the rule describes.
pub fn has_shell_control(command: &str) -> bool {
    command.contains([';', '&', '|', '\n', '\r', '`', '<', '>']) || command.contains("$(")
}

/// Escapes `*` and `?` so the text matches only itself.
fn escape_pattern(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '*' => out.push_str("[*]"),
            '?' => out.push_str("[?]"),
            c => out.push(c),
        }
    }
    out
}

/// Whole-string match with backtracking over the last `*` (linear in practice).
fn wildcard_match(tokens: &[Token], text: &[char], fold: Fold) -> bool {
    let (mut t, mut s) = (0, 0);
    // Token index after the last `*` and the text index it currently stands for.
    let mut star: Option<(usize, usize)> = None;
    while let Some(&c) = text.get(s) {
        match tokens.get(t) {
            Some(Token::Any) => {
                star = Some((t + 1, s));
                t += 1;
            }
            Some(Token::One) => {
                t += 1;
                s += 1;
            }
            Some(Token::Lit(p)) if fold.same(*p, c) => {
                t += 1;
                s += 1;
            }
            _ => match star {
                Some((after_star, from)) => {
                    t = after_star;
                    s = from + 1;
                    star = Some((after_star, from + 1));
                }
                None => return false,
            },
        }
    }
    tokens.iter().skip(t).all(|token| *token == Token::Any)
}

/// Where a path lands relative to the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathVerdict {
    /// Inside the project root or a directory added to it.
    Inside,
    /// Outside all of them.
    Outside,
    /// A secret file (`.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa*`, `id_ed25519*`) or one of the
    /// protected paths (the program's key file, the home secrets), wherever it is.
    Secret,
    /// A write under a `.git` or `.naparnik` directory of the project, at any depth (reads there
    /// are `Inside`).
    ProjectMeta,
}

fn has_secret_name(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| is_secret_name(&name.to_string_lossy()))
}

/// The name the OS opens for a path component: on Windows (`windows`) trailing dots and spaces
/// are dropped (`.git ` and `.git.` open `.git`), elsewhere the name is taken as it is.
fn os_name(name: &str, windows: bool) -> &str {
    if windows {
        name.trim_end_matches(['.', ' '])
    } else {
        name
    }
}

/// The components of `path` below `base` (as spelled in `path`), or `None` if `path` is not
/// `base` or under it. Compared by whole components.
#[cfg(not(windows))]
pub(crate) fn components_under(path: &Path, base: &Path) -> Option<Vec<String>> {
    let rest = path.strip_prefix(base).ok()?;
    Some(
        rest.components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect(),
    )
}

/// Windows: case-insensitive, `/` and `\` alike, trailing dots and spaces of components and the
/// `\\?\` and `\\?\UNC\` prefixes ignored.
#[cfg(windows)]
pub(crate) fn components_under(path: &Path, base: &Path) -> Option<Vec<String>> {
    let path = windows_parts(path);
    let base = windows_parts(base);
    let rest = path.get(base.len()..)?;
    path.iter()
        .zip(&base)
        .all(|(a, b)| os_name(a, true).to_lowercase() == os_name(b, true).to_lowercase())
        .then(|| rest.to_vec())
}

#[cfg(windows)]
fn windows_parts(path: &Path) -> Vec<String> {
    strip_verbatim(&path.to_string_lossy())
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `\\?\C:\x` -> `C:\x`, `\\?\UNC\server\share` -> `\\server\share` (what `canonicalize` adds
/// on Windows).
fn strip_verbatim(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.to_owned()
    }
}

/// The rule text of a resolved path outside the project: the whole path (Windows: without the
/// `\\?\` prefix and with `/` separators).
fn absolute_rule_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if cfg!(windows) {
        strip_verbatim(&raw).replace('\\', "/")
    } else {
        raw.into_owned()
    }
}

/// Classifies paths against a project root with the directories added to it ([`roots`]) and a list
/// of protected files.
#[derive(Debug, Clone)]
pub struct PathGuard {
    root: PathBuf,
    /// Added by the user for this session; resolved.
    extra: Vec<PathBuf>,
    protected: Vec<PathBuf>,
    /// The copy of the project the work goes on in ([`PathGuard::for_copy`], or a root that is a
    /// copy for `--worktree`); resolved.
    copy: Option<PathBuf>,
}

impl PathGuard {
    /// `project_root` should be absolute; `protected_files` (files or directories) are resolved
    /// against it when relative. Both are canonicalised as far as they exist.
    pub fn new(project_root: &Path, protected_files: &[PathBuf]) -> Self {
        let root = resolve_path(project_root, project_root);
        let protected: Vec<PathBuf> = protected_files
            .iter()
            .map(|file| resolve_path(file, &root))
            .collect();
        // A copy for `--worktree` lies in the program's own directory.
        let around = |place: &PathBuf| {
            components_under(&root, place).is_some()
                && crate::copies::original_in(place, &root).is_some()
        };
        let copy = protected.iter().any(around).then(|| root.clone());
        Self {
            root,
            extra: Vec::new(),
            protected,
            copy,
        }
    }

    /// The resolved project root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where `path` (absolute or relative to `cwd`) lands; `write` marks a write access.
    pub fn check(&self, path: &Path, cwd: &Path, write: bool) -> PathVerdict {
        self.locate(path, cwd, write).0
    }

    /// [`PathGuard::check`] plus the text file-tool rules are matched against: the resolved path
    /// relative to the resolved root with `/` separators (`.` for the root itself), or, outside
    /// the root, the whole resolved path ([`absolute_rule_path`]).
    pub fn locate(&self, path: &Path, cwd: &Path, write: bool) -> (PathVerdict, String) {
        let (resolved, protected) = self.resolve_protected(path, cwd);
        let under = components_under(&resolved, &self.root);
        let rule_path = match &under {
            None => absolute_rule_path(&resolved),
            Some(rest) if rest.is_empty() => ".".to_owned(),
            Some(rest) => rest.join("/"),
        };
        let secret = protected || has_secret_name(path) || has_secret_name(&resolved);
        let verdict = if secret {
            PathVerdict::Secret
        } else if write && settings_path(path) {
            PathVerdict::ProjectMeta
        } else {
            self.place(&resolved, write)
        };
        (verdict, rule_path)
    }
}

/// The permission policy of a session: mode, rules and the path guard.
#[derive(Debug, Clone)]
pub struct PermissionPolicy {
    mode: PermissionMode,
    /// "Always" in a question about an agent.
    agents: Option<crate::config::AgentConsent>,
    confirmations: Confirmations,
    allow: Vec<Rule>,
    ask: Vec<Rule>,
    deny: Vec<Rule>,
    guard: PathGuard,
    /// See [`PermissionPolicy::with_skill_dirs`].
    skill_dirs: Vec<PathBuf>,
}

impl PermissionPolicy {
    /// `rules` are the effective settings rules (project trust already applied);
    /// `protected_files` are denied like secrets, e.g. [`crate::config::Dirs::default_key_file`]
    /// and the file from `api_key_file`.
    #[expect(clippy::needless_pass_by_value)] // gates: existing offender
    pub fn new(
        mode: PermissionMode,
        rules: &PermissionRules,
        project_root: &Path,
        protected_files: Vec<PathBuf>,
    ) -> Result<Self, RuleError> {
        let parse_all = |list: &[String]| -> Result<Vec<Rule>, RuleError> {
            list.iter().map(|rule| parse_rule(rule)).collect()
        };
        Ok(Self {
            mode,
            agents: None,
            confirmations: Confirmations::Normal,
            allow: parse_all(&rules.allow)?,
            ask: parse_all(&rules.ask)?,
            deny: parse_all(&rules.deny)?,
            guard: PathGuard::new(project_root, &protected_files),
            skill_dirs: Vec::new(),
        })
    }

    /// The policy with the confirmations switch set.
    #[must_use]
    pub fn with_confirmations(mut self, confirmations: Confirmations) -> Self {
        self.confirmations = confirmations;
        self
    }

    pub fn confirmations(&self) -> Confirmations {
        self.confirmations
    }

    /// Nothing is asked now: [`Confirmations::SkipAll`] and the mode is `full-auto`.
    pub fn skips_confirmations(&self) -> bool {
        skips_confirmations(self.mode, self.confirmations)
    }

    pub fn guard(&self) -> &PathGuard {
        &self.guard
    }

    /// The policy for work in a copy of the project: the same mode, rules and protected files, the
    /// path guard and relative patterns rooted at `project` in the copy with the top `copy`
    /// ([`PathGuard::for_copy`]). No mode, rule or answer lets a file tool into the original.
    #[must_use]
    pub fn for_copy(mut self, project: &Path, copy: &Path) -> Self {
        self.guard = self.guard.for_copy(project, copy);
        self
    }

    /// Adds a session-level `allow` rule (after "allow always"; persisting it is the caller's job).
    pub fn add_allow_rule(&mut self, rule: &str) -> Result<(), RuleError> {
        self.allow.push(parse_rule(rule)?);
        Ok(())
    }

    /// Decides a client tool call; see the module docs for the order of checks.
    pub fn decide(
        &self,
        tool: &str,
        risk: Risk,
        summary: &str,
        paths: &[PathAccess],
        cwd: &Path,
    ) -> PolicyDecision {
        let call = match call::Call::inspect(self, tool, risk, summary, paths, cwd) {
            Ok(call) => call,
            Err(reason) => return PolicyDecision::Deny { reason },
        };
        let risk = call.risk;
        let restricts = |rule: &&Rule| call.restricted_by(rule);
        let allows = |rule: &Rule| call.allowed_by(rule);
        if let Some(rule) = self.deny.iter().find(restricts) {
            return PolicyDecision::Deny {
                reason: DenyReason::Rule(rule.to_string()),
            };
        }
        if self.mode == PermissionMode::Plan && call.mcp {
            // Only an explicit `allow` rule lets an MCP tool run in plan mode.
            return if !self.ask.iter().any(|r| restricts(&r)) && self.allow.iter().any(allows) {
                PolicyDecision::Allow
            } else {
                PolicyDecision::Deny {
                    reason: DenyReason::PlanMcp,
                }
            };
        }
        if self.mode == PermissionMode::Plan && risk != Risk::ReadOnly {
            return PolicyDecision::Deny {
                reason: DenyReason::PlanReadOnly,
            };
        }
        if let Some(path) = call.meta {
            return PolicyDecision::ask(Some(format!(
                "{}: {}",
                text::PROJECT_META_WRITE,
                path.display()
            )));
        }
        if let Some(rule) = self.ask.iter().find(restricts) {
            return PolicyDecision::ask(Some(format!("{} {rule}", text::ASK_BY_RULE)));
        }
        if self.allow.iter().any(allows) {
            return PolicyDecision::Allow;
        }
        self.default_decision(&call, paths, cwd)
    }

    fn default_decision(
        &self,
        call: &call::Call,
        paths: &[PathAccess],
        cwd: &Path,
    ) -> PolicyDecision {
        let free = self.skips_confirmations() || self.reads_skills(call, paths, cwd);
        if let Some(path) = call.outside.filter(|_| !free) {
            let reason = DenyReason::Outside(path.to_path_buf());
            return if self.mode == PermissionMode::Plan {
                PolicyDecision::Deny { reason }
            } else {
                PolicyDecision::Ask {
                    reason: Some(reason.screen()),
                    reads_outside: call.reads_outside(&self.guard, paths, cwd),
                }
            };
        }
        // In full-auto a dangerous command is asked about instead of run (the mode table of the
        // other modes asks for every command anyway).
        if self.mode == PermissionMode::FullAuto
            && call.risk == Risk::Execute
            && !self.skips_confirmations()
            && let Some(danger) = danger::classify(call.summary)
        {
            return PolicyDecision::ask(Some(danger.to_string()));
        }
        mode_decision(self.mode, call.risk)
    }
}

/// The mode table of `docs/ARCHITECTURE.md` §3.2 for a call inside the project.
fn mode_decision(mode: PermissionMode, risk: Risk) -> PolicyDecision {
    use PermissionMode as M;
    match (mode, risk) {
        (_, Risk::ReadOnly) | (M::AutoEdit, Risk::Edit) | (M::FullAuto, _) => PolicyDecision::Allow,
        (M::Plan, _) => PolicyDecision::Deny {
            reason: DenyReason::PlanReadOnly,
        },
        (M::Ask | M::AutoEdit, _) => PolicyDecision::ask(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Dirs, LoadOptions, SettingsLayer, load};
    use std::collections::HashMap;

    /// One-off [`PathGuard::check`].
    fn check_path(
        path: &Path,
        cwd: &Path,
        project_root: &Path,
        protected_files: &[PathBuf],
        write: bool,
    ) -> PathVerdict {
        PathGuard::new(project_root, protected_files).check(path, cwd, write)
    }

    const ALL_MODES: [PermissionMode; 4] = PermissionMode::ALL;

    /// The rules follow the copy, and the original is closed even with confirmations off.
    #[test]
    fn a_policy_for_a_copy_is_rooted_at_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, copy) = (tmp.path().join("proj"), tmp.path().join("copy"));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&copy).unwrap();
        let rules = PermissionRules {
            deny: vec!["edit_file(db/*)".into()],
            ..PermissionRules::default()
        };
        let policy = PermissionPolicy::new(PermissionMode::FullAuto, &rules, &project, Vec::new())
            .unwrap()
            .with_confirmations(Confirmations::SkipAll)
            .for_copy(&copy, &copy);
        let edit = |path: PathBuf| {
            let paths = [PathAccess::Write(path)];
            policy.decide("edit_file", Risk::Edit, "", &paths, &copy)
        };
        assert_eq!(edit(copy.join("src/a.rs")), PolicyDecision::Allow);
        assert!(matches!(
            edit(copy.join("db/a.sql")),
            PolicyDecision::Deny {
                reason: DenyReason::Rule(_)
            }
        ));
        assert!(matches!(
            edit(project.join("src/a.rs")),
            PolicyDecision::Deny {
                reason: DenyReason::SecretFile(_)
            }
        ));
    }

    /// `<tmp>/proj` (a git project with files) and `<tmp>/outside`, plus the program key file
    /// `<tmp>/config/naparnik/api_key`.
    struct Fixture {
        _tmp: tempfile::TempDir,
        tmp: PathBuf,
        root: PathBuf,
        key: PathBuf,
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn fixture() -> Fixture {
        let tmp_dir = tempfile::tempdir().unwrap();
        let tmp = tmp_dir.path().to_path_buf();
        let root = tmp.join("proj");
        for file in [
            "src/main.rs",
            ".git/HEAD",
            ".git/config",
            ".naparnik/config.toml",
            ".env",
            ".env.local",
            "key.pem",
            "server.key",
            "id_rsa",
            "id_ed25519.pub",
            "config/.env",
        ] {
            write(&root.join(file), "x");
        }
        write(&tmp.join("outside/file.txt"), "x");
        let key = Dirs::from_bases(&tmp.join("config"), &tmp.join("data")).default_key_file();
        write(&key, "secret-key");
        Fixture {
            _tmp: tmp_dir,
            tmp,
            root,
            key,
        }
    }

    fn rules(allow: &[&str], ask: &[&str], deny: &[&str]) -> PermissionRules {
        let own = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect();
        PermissionRules {
            allow: own(allow),
            ask: own(ask),
            deny: own(deny),
        }
    }

    fn policy(f: &Fixture, mode: PermissionMode, rules: &PermissionRules) -> PermissionPolicy {
        PermissionPolicy::new(mode, rules, &f.root, vec![f.key.clone()]).unwrap()
    }

    fn plain(f: &Fixture, mode: PermissionMode) -> PermissionPolicy {
        policy(f, mode, &PermissionRules::default())
    }

    fn read(path: impl Into<PathBuf>) -> Vec<PathAccess> {
        vec![PathAccess::Read(path.into())]
    }

    fn write_access(path: impl Into<PathBuf>) -> Vec<PathAccess> {
        vec![PathAccess::Write(path.into())]
    }

    /// "allow", "ask" or "deny".
    fn kind(decision: &PolicyDecision) -> &'static str {
        match decision {
            PolicyDecision::Allow => "allow",
            PolicyDecision::Ask { .. } => "ask",
            PolicyDecision::Deny { .. } => "deny",
        }
    }

    fn reason(decision: &PolicyDecision) -> String {
        match decision {
            PolicyDecision::Allow => String::new(),
            PolicyDecision::Ask { reason, .. } => reason.clone().unwrap_or_default(),
            PolicyDecision::Deny { reason } => reason.screen(),
        }
    }

    #[test]
    fn mode_table_matches_architecture() {
        let f = fixture();
        // Columns: read, edit, execute, network inside the project; read and edit outside.
        let expected: [(PermissionMode, [&str; 6]); 4] = [
            (
                PermissionMode::Plan,
                ["allow", "deny", "deny", "deny", "deny", "deny"],
            ),
            (
                PermissionMode::Ask,
                ["allow", "ask", "ask", "ask", "ask", "ask"],
            ),
            (
                PermissionMode::AutoEdit,
                ["allow", "allow", "ask", "ask", "ask", "ask"],
            ),
            (
                PermissionMode::FullAuto,
                ["allow", "allow", "allow", "allow", "ask", "ask"],
            ),
        ];
        let outside = f.tmp.join("outside/file.txt");
        for (mode, row) in expected {
            let p = plain(&f, mode);
            let got = [
                p.decide(
                    "read_file",
                    Risk::ReadOnly,
                    "src/main.rs",
                    &read("src/main.rs"),
                    &f.root,
                ),
                p.decide(
                    "edit_file",
                    Risk::Edit,
                    "src/main.rs",
                    &write_access("src/main.rs"),
                    &f.root,
                ),
                p.decide("run_command", Risk::Execute, "cargo test", &[], &f.root),
                p.decide("fetch", Risk::Network, "https://example.com", &[], &f.root),
                p.decide("read_file", Risk::ReadOnly, "x", &read(&outside), &f.root),
                p.decide(
                    "edit_file",
                    Risk::Edit,
                    "x",
                    &write_access(&outside),
                    &f.root,
                ),
            ];
            let got: Vec<&str> = got.iter().map(kind).collect();
            assert_eq!(got, row, "mode {mode}");
        }
    }

    /// Only a call that reads, and is asked about for no other reason, names its paths outside; the
    /// consent for agents changes nothing here.
    #[test]
    fn only_a_read_outside_names_its_paths() {
        let f = fixture();
        let reads = |p: &PermissionPolicy, tool, risk, paths: &[PathAccess]| match p
            .decide(tool, risk, "x", paths, &f.root)
        {
            PolicyDecision::Ask { reads_outside, .. } => reads_outside,
            other => panic!("not a question: {other:?}"),
        };
        let given = f.root.join("../outside/file.txt");
        let resolved = resolve_path(&given, &f.root);
        let consent = Some(crate::config::AgentConsent::WithoutSandbox);
        let ask = plain(&f, PermissionMode::Ask).with_agents(consent);
        let two = [
            PathAccess::Read("src/main.rs".into()),
            PathAccess::Read(given.clone()),
        ];
        assert_eq!(reads(&ask, "read_file", Risk::ReadOnly, &two), [resolved]);
        let none: [PathBuf; 0] = [];
        let write = write_access(&given);
        assert_eq!(reads(&ask, "edit_file", Risk::Edit, &write), none);
        assert_eq!(reads(&ask, "odd_tool", Risk::ReadOnly, &write), none);
        assert_eq!(
            reads(&ask, "run_command", Risk::Execute, &read(&given)),
            none
        );
        assert_eq!(
            reads(&ask, "mcp__a__b", Risk::ReadOnly, &read(&given)),
            none
        );
        let ruled = policy(&f, PermissionMode::Ask, &rules(&[], &["read_file"], &[]));
        assert_eq!(
            reads(&ruled, "read_file", Risk::ReadOnly, &read(&given)),
            none
        );
    }

    #[test]
    fn mode_reasons() {
        let f = fixture();
        let outside = f.tmp.join("outside/file.txt");
        let ask = plain(&f, PermissionMode::Ask);
        let d = ask.decide("read_file", Risk::ReadOnly, "x", &read(&outside), &f.root);
        assert!(reason(&d).starts_with(text::OUTSIDE_PROJECT), "{d:?}");
        assert_eq!(
            ask.decide("run_command", Risk::Execute, "ls", &[], &f.root),
            PolicyDecision::ask(None)
        );
        let plan = plain(&f, PermissionMode::Plan);
        let d = plan.decide("run_command", Risk::Execute, "ls", &[], &f.root);
        assert_eq!(reason(&d), text::PLAN_READ_ONLY);
        let d = plan.decide("read_file", Risk::ReadOnly, "x", &read(&outside), &f.root);
        assert!(reason(&d).starts_with(text::OUTSIDE_PROJECT), "{d:?}");
    }

    #[test]
    fn set_mode_changes_decisions() {
        let f = fixture();
        let mut p = plain(&f, PermissionMode::Ask);
        assert_eq!(p.mode(), PermissionMode::Ask);
        let call =
            |p: &PermissionPolicy| p.decide("run_command", Risk::Execute, "ls", &[], &f.root);
        assert_eq!(kind(&call(&p)), "ask");
        p.set_mode(PermissionMode::FullAuto);
        assert_eq!(p.mode(), PermissionMode::FullAuto);
        assert_eq!(kind(&call(&p)), "allow");
        p.set_mode(PermissionMode::Plan);
        assert_eq!(kind(&call(&p)), "deny");
    }

    #[test]
    fn deny_beats_ask_beats_allow() {
        let f = fixture();
        let allow = "run_command(cargo *)";
        let ask = "run_command(cargo test*)";
        let deny = "run_command(cargo test --all)";
        let call = |p: &PermissionPolicy| {
            p.decide(
                "run_command",
                Risk::Execute,
                "cargo test --all",
                &[],
                &f.root,
            )
        };
        let all = policy(
            &f,
            PermissionMode::FullAuto,
            &rules(&[allow], &[ask], &[deny]),
        );
        let d = call(&all);
        assert_eq!(kind(&d), "deny");
        assert!(reason(&d).contains(deny), "{d:?}");
        // Without the deny rule the ask rule wins over allow, even in full-auto.
        let no_deny = policy(&f, PermissionMode::FullAuto, &rules(&[allow], &[ask], &[]));
        let d = call(&no_deny);
        assert_eq!(kind(&d), "ask");
        assert!(reason(&d).contains(ask), "{d:?}");
        // Allow alone lifts the ask mode.
        let only_allow = policy(&f, PermissionMode::Ask, &rules(&[allow], &[], &[]));
        assert_eq!(call(&only_allow), PolicyDecision::Allow);
        // A deny rule also refuses reads.
        let deny_read = policy(
            &f,
            PermissionMode::Ask,
            &rules(&[], &[], &["read_file(src/*)"]),
        );
        let d = deny_read.decide(
            "read_file",
            Risk::ReadOnly,
            "src/main.rs",
            &read("src/main.rs"),
            &f.root,
        );
        assert_eq!(kind(&d), "deny");
    }

    #[test]
    fn rule_pattern_kinds() {
        let absolute = |pattern: &str| {
            parse_rule(&format!("t({pattern})"))
                .unwrap()
                .is_absolute_pattern()
        };
        for pattern in ["/etc/*", r"\\srv\x", "C:/x", r"c:\x"] {
            assert!(absolute(pattern), "{pattern}");
        }
        for pattern in ["src/*", "*", "../x", "1:x", "cargo test"] {
            assert!(!absolute(pattern), "{pattern}");
        }
        assert!(!parse_rule("t").unwrap().is_absolute_pattern());
        assert!(parse_rule("t(a*)").unwrap().has_wildcards());
        assert!(parse_rule("t(a?)").unwrap().has_wildcards());
        assert!(!parse_rule("t(a[*][?])").unwrap().has_wildcards());
    }

    #[test]
    fn rules_of_other_tools_do_not_apply() {
        let f = fixture();
        let p = policy(
            &f,
            PermissionMode::Ask,
            &rules(&["grep"], &[], &["read_file"]),
        );
        let d = p.decide("run_command", Risk::Execute, "grep x", &[], &f.root);
        assert_eq!(kind(&d), "ask");
    }

    #[test]
    fn dot_dot_escape_asks() {
        let f = fixture();
        let p = plain(&f, PermissionMode::FullAuto);
        for (path, cwd) in [
            ("../outside/file.txt", f.root.clone()),
            ("src/../../outside/file.txt", f.root.clone()),
            ("../../outside/file.txt", f.root.join("src")),
            ("../../outside/new.txt", f.root.join("src")),
        ] {
            let d = p.decide("read_file", Risk::ReadOnly, path, &read(path), &cwd);
            assert_eq!(kind(&d), "ask", "{path}");
            assert!(reason(&d).starts_with(text::OUTSIDE_PROJECT), "{d:?}");
        }
        // `..` that stays inside is fine, and so is an absolute path inside.
        let d = p.decide(
            "edit_file",
            Risk::Edit,
            "x",
            &write_access("src/../src/main.rs"),
            &f.root,
        );
        assert_eq!(d, PolicyDecision::Allow);
        let d = p.decide(
            "edit_file",
            Risk::Edit,
            "x",
            &write_access(f.root.join("src/main.rs")),
            &f.tmp,
        );
        assert_eq!(d, PolicyDecision::Allow);
    }

    #[test]
    fn sibling_with_common_prefix_is_outside() {
        let f = fixture();
        write(&f.tmp.join("proj2/a.txt"), "x");
        let verdict = check_path(Path::new("../proj2/a.txt"), &f.root, &f.root, &[], false);
        assert_eq!(verdict, PathVerdict::Outside);
        let verdict = check_path(Path::new("src/main.rs"), &f.root, &f.root, &[], false);
        assert_eq!(verdict, PathVerdict::Inside);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_inside_project_pointing_outside_asks() {
        use std::os::unix::fs::symlink;
        let f = fixture();
        symlink(f.tmp.join("outside"), f.root.join("link")).unwrap();
        let p = plain(&f, PermissionMode::FullAuto);
        let d = p.decide(
            "read_file",
            Risk::ReadOnly,
            "link/file.txt",
            &read("link/file.txt"),
            &f.root,
        );
        assert_eq!(kind(&d), "ask");
        assert!(reason(&d).starts_with(text::OUTSIDE_PROJECT), "{d:?}");
        // A non-existent file (and directory) under the escaping link.
        for path in ["link/new.txt", "link/new/deeper.txt"] {
            let d = p.decide("write_file", Risk::Edit, path, &write_access(path), &f.root);
            assert_eq!(kind(&d), "ask", "{path}");
        }
        // A file symlink to the outside.
        symlink(f.tmp.join("outside/file.txt"), f.root.join("file-link.txt")).unwrap();
        let verdict = check_path(Path::new("file-link.txt"), &f.root, &f.root, &[], false);
        assert_eq!(verdict, PathVerdict::Outside);
    }

    #[cfg(unix)]
    #[test]
    fn dot_dot_after_symlink_follows_the_target() {
        use std::os::unix::fs::symlink;
        let f = fixture();
        std::fs::create_dir_all(f.tmp.join("outside/sub")).unwrap();
        symlink(f.tmp.join("outside/sub"), f.root.join("link")).unwrap();
        // Lexically `link/../file.txt` is `<proj>/file.txt`; the OS opens `<outside>/file.txt`.
        let verdict = check_path(Path::new("link/../file.txt"), &f.root, &f.root, &[], false);
        assert_eq!(verdict, PathVerdict::Outside);
        // `missing/../link/x` reaches the link again after a non-existent component.
        let verdict = check_path(Path::new("missing/../link/x"), &f.root, &f.root, &[], true);
        assert_eq!(verdict, PathVerdict::Outside);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_within_the_project_and_symlinked_root() {
        use std::os::unix::fs::symlink;
        let f = fixture();
        symlink(f.root.join("src"), f.root.join("src-link")).unwrap();
        let verdict = check_path(Path::new("src-link/main.rs"), &f.root, &f.root, &[], true);
        assert_eq!(verdict, PathVerdict::Inside);
        // The project root itself given through a link: paths under the real root are inside.
        symlink(&f.root, f.tmp.join("proj-link")).unwrap();
        let guard = PathGuard::new(&f.tmp.join("proj-link"), &[]);
        assert_eq!(
            guard.check(&f.root.join("src/main.rs"), &f.tmp, false),
            PathVerdict::Inside
        );
        assert_eq!(
            guard.check(Path::new("proj-link/src/main.rs"), &f.tmp, false),
            PathVerdict::Inside
        );
        assert_eq!(
            guard.check(Path::new("outside/file.txt"), &f.tmp, false),
            PathVerdict::Outside
        );
    }

    #[test]
    fn secret_files_are_denied_everywhere() {
        let f = fixture();
        let generous = rules(&["read_file", "edit_file(*)", "write_file"], &[], &[]);
        let names = [
            ".env",
            ".env.local",
            "key.pem",
            "server.key",
            "id_rsa",
            "id_ed25519.pub",
            "config/.env",
            "no-such-dir/.env.production",
        ];
        for mode in ALL_MODES {
            let p = policy(&f, mode, &generous);
            for name in names {
                let d = p.decide("read_file", Risk::ReadOnly, name, &read(name), &f.root);
                assert_eq!(kind(&d), "deny", "read {name} in {mode}");
                assert!(reason(&d).starts_with(text::SECRET_FILE), "{d:?}");
                let d = p.decide("edit_file", Risk::Edit, name, &write_access(name), &f.root);
                assert_eq!(kind(&d), "deny", "write {name} in {mode}");
            }
            // The program's key file, outside the project, given absolute.
            for access in [read(&f.key), write_access(&f.key)] {
                let d = p.decide("read_file", Risk::ReadOnly, "api_key", &access, &f.root);
                assert_eq!(kind(&d), "deny", "key file in {mode}");
            }
        }
        // An ordinary file next to the secrets is fine.
        let p = policy(&f, PermissionMode::FullAuto, &generous);
        assert_eq!(
            p.decide(
                "read_file",
                Risk::ReadOnly,
                "src/main.rs",
                &read("src/main.rs"),
                &f.root
            ),
            PolicyDecision::Allow
        );
    }

    #[test]
    fn protected_directory_covers_its_files() {
        let f = fixture();
        let dir = f.key.parent().unwrap().to_path_buf();
        let verdict = check_path(&f.key, &f.root, &f.root, std::slice::from_ref(&dir), false);
        assert_eq!(verdict, PathVerdict::Secret);
        let verdict = check_path(&f.key, &f.root, &f.root, &[], false);
        assert_eq!(verdict, PathVerdict::Outside);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_to_secrets_are_denied() {
        use std::os::unix::fs::symlink;
        let f = fixture();
        symlink(f.root.join(".env"), f.root.join("notes.txt")).unwrap();
        symlink(&f.key, f.root.join("innocent")).unwrap();
        let p = policy(
            &f,
            PermissionMode::FullAuto,
            &rules(&["read_file"], &[], &[]),
        );
        for name in ["notes.txt", "innocent"] {
            let d = p.decide("read_file", Risk::ReadOnly, name, &read(name), &f.root);
            assert_eq!(kind(&d), "deny", "{name}");
        }
    }

    #[test]
    fn is_secret_name_cases() {
        for name in [
            ".env",
            ".ENV",
            ".env.local",
            "a.pem",
            "b.KEY",
            "id_rsa",
            "id_rsa.pub",
            "id_ed25519",
        ] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in [
            "env",
            ".environment",
            "pem",
            "keys.txt",
            "main.rs",
            "my_id_rsa",
        ] {
            assert!(!is_secret_name(name), "{name}");
        }
    }

    #[test]
    fn file_tools_recognise_protected_spellings() {
        let f = fixture();
        let p = skip_all(&f, &PermissionRules::default());
        for path in [
            ".naparni\u{212a}/config.toml",
            ".wor\u{212a}mate/settings_naparnik.toml",
            ".workmate/\u{17f}ettings_naparnik.toml",
            "WORKMA~1/SETTIN~1.TOM",
        ] {
            for tool in ["edit_file", "write_file", "apply_agent_patch"] {
                let d = p.decide(tool, Risk::Edit, path, &write_access(path), &f.root);
                assert_eq!(kind(&d), "ask", "{tool} {path}");
            }
        }
        for path in ["sub/.g\u{200d}it/config", "GIT~1/hooks", ".git. /index"] {
            let guard = p.guard();
            assert_eq!(
                guard.check(Path::new(path), &f.root, true),
                PathVerdict::ProjectMeta,
                "{path}"
            );
        }
        for path in [".e\u{200c}nv", "id_r\u{17f}a", "key.pem::$DATA", "ENV~1"] {
            let d = p.decide("read_file", Risk::ReadOnly, path, &read(path), &f.root);
            assert_eq!(kind(&d), "deny", "{path}");
            let d = p.decide("write_file", Risk::Edit, path, &write_access(path), &f.root);
            assert_eq!(kind(&d), "deny", "{path}");
        }
    }

    #[test]
    fn writes_to_git_and_naparnik_always_ask() {
        let f = fixture();
        let generous = rules(&["edit_file", "write_file(*)"], &[], &[]);
        for mode in [
            PermissionMode::Ask,
            PermissionMode::AutoEdit,
            PermissionMode::FullAuto,
        ] {
            let p = policy(&f, mode, &generous);
            for (tool, path) in [
                ("edit_file", ".git/config"),
                ("write_file", ".naparnik/config.toml"),
                ("write_file", crate::config::PROJECT_SETTINGS),
                ("write_file", ".git/hooks/pre-commit"),
            ] {
                let d = p.decide(tool, Risk::Edit, path, &write_access(path), &f.root);
                assert_eq!(kind(&d), "ask", "{path} in {mode}");
                assert!(reason(&d).starts_with(text::PROJECT_META_WRITE), "{d:?}");
            }
            // The same rules allow an ordinary project file.
            let d = p.decide(
                "edit_file",
                Risk::Edit,
                "src/main.rs",
                &write_access("src/main.rs"),
                &f.root,
            );
            assert_eq!(d, PolicyDecision::Allow, "{mode}");
        }
        let plan = policy(&f, PermissionMode::Plan, &generous);
        let d = plan.decide(
            "edit_file",
            Risk::Edit,
            ".git/config",
            &write_access(".git/config"),
            &f.root,
        );
        assert_eq!(kind(&d), "deny");
        // Reading there is an ordinary read.
        let p = plain(&f, PermissionMode::Ask);
        for path in [".git/HEAD", ".git/config", ".naparnik/config.toml"] {
            let d = p.decide("read_file", Risk::ReadOnly, path, &read(path), &f.root);
            assert_eq!(d, PolicyDecision::Allow, "{path}");
        }
        // A nested repository's `.git` is guarded too.
        let p = policy(&f, PermissionMode::FullAuto, &generous);
        let path = "vendor/lib/.git/hooks/pre-commit";
        let d = p.decide("write_file", Risk::Edit, path, &write_access(path), &f.root);
        assert_eq!(kind(&d), "ask", "{d:?}");
        let verdict = check_path(Path::new("src/.git/x"), &f.root, &f.root, &[], true);
        assert_eq!(verdict, PathVerdict::ProjectMeta);
        let verdict = check_path(Path::new("src/.github/x"), &f.root, &f.root, &[], true);
        assert_eq!(verdict, PathVerdict::Inside);
    }

    #[test]
    fn settings_and_patches_in_a_copy_need_specific_approval() {
        let f = fixture();
        let copy = f.tmp.join("Копия проекта");
        std::fs::create_dir(&copy).unwrap();
        let p = skip_all(&f, &rules(&["edit_file", "apply_agent_patch"], &[], &[]));
        for (policy, root) in [(&p, &f.root), (&p.clone().for_copy(&copy, &copy), &copy)] {
            for tool in ["edit_file", "apply_agent_patch"] {
                let paths = [
                    PathAccess::Write(root.join(crate::config::PROJECT_SETTINGS)),
                    PathAccess::Write(root.join(".workmate/commands/task.md")),
                ];
                assert_eq!(
                    kind(&policy.decide(tool, Risk::Edit, "", &paths, root)),
                    "ask"
                );
                assert_eq!(
                    policy.decide(tool, Risk::Edit, "", &paths[1..], root),
                    PolicyDecision::Allow
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn linked_workmate_still_requires_approval() {
        let f = fixture();
        std::os::unix::fs::symlink(f.tmp.join("outside"), f.root.join(".workmate")).unwrap();
        let p = skip_all(&f, &PermissionRules::default());
        let path = crate::config::PROJECT_SETTINGS;
        let d = p.decide("write_file", Risk::Edit, path, &write_access(path), &f.root);
        assert_eq!(kind(&d), "ask");
    }

    #[test]
    fn meta_components_any_depth_and_windows_names() {
        let parts = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let path = crate::config::PROJECT_SETTINGS
            .split('/')
            .collect::<Vec<_>>();
        assert!(is_meta_path(&parts(&path)));
        for list in [
            &[".git", "config"][..],
            &["src", ".git", "HEAD"],
            &["a", "b", ".GIT"],
            &[".naparnik", "config.toml"],
            &["sub", ".Naparnik", "config.toml"],
        ] {
            assert!(is_meta_path(&parts(list)), "{list:?}");
        }
        for list in [
            &["src", "main.rs"][..],
            &[".github", "workflows"],
            &[".gitignore"],
            &["git", "x"],
            &[".workmate", "commands", "settings_naparnik.toml"],
            &[],
        ] {
            assert!(!is_meta_path(&parts(list)), "{list:?}");
        }
        for name in [".git ", ".git.", ".git. .", ".naparnik.", ".NAPARNIK "] {
            assert!(is_meta_path(&parts(&[name, "x"])), "{name:?}");
        }
        assert_eq!(os_name("a.pem. ", true), "a.pem");
        assert_eq!(os_name("a.pem. ", false), "a.pem. ");
    }

    #[cfg(windows)]
    #[test]
    fn windows_trailing_dots_and_spaces() {
        let root = Path::new(r"C:\naparnik-no-such-proj");
        let check = |path: &str, write: bool| check_path(Path::new(path), root, root, &[], write);
        for path in [
            r".git \config",
            r".git.\config",
            r".naparnik.\config.toml",
            r"src\.git\HEAD",
            r"C:\naparnik-no-such-proj.\.git\config",
        ] {
            assert_eq!(check(path, true), PathVerdict::ProjectMeta, "{path}");
        }
        assert_eq!(check(r"a.pem.", false), PathVerdict::Secret);
        assert_eq!(
            check(r"C:\naparnik-no-such-proj \src", false),
            PathVerdict::Inside
        );
        let key_dir = PathBuf::from(r"C:\naparnik-no-such-keys");
        let verdict = check_path(
            Path::new(r"C:\naparnik-no-such-keys.\api_key"),
            root,
            root,
            &[key_dir],
            false,
        );
        assert_eq!(verdict, PathVerdict::Secret);
    }

    #[test]
    fn plan_mode_ignores_allow_rules_for_changes() {
        let f = fixture();
        let p = policy(
            &f,
            PermissionMode::Plan,
            &rules(&["run_command", "edit_file"], &[], &[]),
        );
        let d = p.decide("run_command", Risk::Execute, "ls", &[], &f.root);
        assert_eq!(kind(&d), "deny");
        let d = p.decide(
            "edit_file",
            Risk::Edit,
            "src/main.rs",
            &write_access("src/main.rs"),
            &f.root,
        );
        assert_eq!(kind(&d), "deny");
    }

    #[test]
    fn write_path_raises_read_only_risk() {
        let f = fixture();
        let plan = plain(&f, PermissionMode::Plan);
        let d = plan.decide(
            "odd_tool",
            Risk::ReadOnly,
            "x",
            &write_access("src/main.rs"),
            &f.root,
        );
        assert_eq!(kind(&d), "deny");
        let ask = plain(&f, PermissionMode::Ask);
        let d = ask.decide(
            "odd_tool",
            Risk::ReadOnly,
            "x",
            &write_access("src/main.rs"),
            &f.root,
        );
        assert_eq!(kind(&d), "ask");
    }

    /// `run_command` reports its `cwd` as a read; an allow rule for the command (even
    /// the exact "allow always" form, or an absolute-looking one) does not cover a cwd outside.
    #[test]
    fn command_allow_rules_do_not_cover_a_cwd_outside() {
        let f = fixture();
        let outside = f.tmp.join("outside");
        for rule in [
            "run_command",
            "run_command(cargo test)",
            "run_command(/usr/bin/make *)",
        ] {
            let p = policy(&f, PermissionMode::AutoEdit, &rules(&[rule], &[], &[]));
            for command in ["cargo test", "/usr/bin/make all"] {
                let inside = p.decide(
                    "run_command",
                    Risk::Execute,
                    command,
                    &read(&f.root),
                    &f.root,
                );
                let away = p.decide(
                    "run_command",
                    Risk::Execute,
                    command,
                    &read(&outside),
                    &f.root,
                );
                assert_eq!(kind(&away), "ask", "{rule} {command}");
                if rule == "run_command"
                    || (rule.contains("cargo") && command == "cargo test")
                    || (rule.contains("make") && command.contains("make"))
                {
                    assert_eq!(kind(&inside), "allow", "{rule} {command}");
                }
            }
        }
    }

    #[test]
    fn bare_allow_rule_does_not_cover_outside_paths() {
        let f = fixture();
        let outside = f.tmp.join("outside/file.txt");
        let bare = policy(
            &f,
            PermissionMode::FullAuto,
            &rules(&["edit_file", "read_file"], &[], &[]),
        );
        for (tool, access) in [
            ("edit_file", write_access(&outside)),
            ("read_file", read(&outside)),
        ] {
            let d = bare.decide(tool, Risk::Edit, "../outside/file.txt", &access, &f.root);
            assert_eq!(kind(&d), "ask", "{tool}");
        }
        // A relative pattern never reaches outside; an absolute one may.
        let relative = policy(
            &f,
            PermissionMode::FullAuto,
            &rules(&["edit_file(../outside/*)", "edit_file(*)"], &[], &[]),
        );
        let d = relative.decide(
            "edit_file",
            Risk::Edit,
            "../outside/file.txt",
            &write_access(&outside),
            &f.root,
        );
        assert_eq!(kind(&d), "ask");
        let real_outside = std::fs::canonicalize(f.tmp.join("outside")).unwrap();
        let rule_path = absolute_rule_path(&real_outside);
        let absolute = policy(
            &f,
            PermissionMode::Ask,
            &rules(&[&format!("edit_file({rule_path}/*)")], &[], &[]),
        );
        let d = absolute.decide(
            "edit_file",
            Risk::Edit,
            "../outside/file.txt",
            &write_access(&outside),
            &f.root,
        );
        assert_eq!(d, PolicyDecision::Allow);
        // A command naming a path outside (its working directory) is never covered by a rule.
        let command = policy(
            &f,
            PermissionMode::FullAuto,
            &rules(&["run_command(ls)", "run_command"], &[], &[]),
        );
        let d = command.decide("run_command", Risk::Execute, "ls", &read(&outside), &f.root);
        assert_eq!(kind(&d), "ask");
        assert!(reason(&d).starts_with(text::OUTSIDE_PROJECT), "{d:?}");
    }

    #[test]
    fn path_rules_fold_case_on_request() {
        let rule = parse_rule("edit_file(config/prod.toml)").unwrap();
        assert!(rule.matches_path("edit_file", "Config/Prod.toml", true));
        assert!(!rule.matches_path("edit_file", "Config/Prod.toml", false));
        assert!(rule.matches_path("edit_file", "config/prod.toml", false));
        assert!(!rule.matches_path("write_file", "config/prod.toml", true));
        let rule = parse_rule("read_file(Я/*)").unwrap();
        assert!(rule.matches_path("read_file", "я/a.txt", true), "non-ASCII");
        // In path rules `\` and `/` are alike both ways; commands keep `\` literal.
        let rule = parse_rule(r"edit_file(config\prod.toml)").unwrap();
        assert!(rule.matches_path("edit_file", "config/prod.toml", false));
        assert!(!rule.matches("edit_file", "config/prod.toml"));
        assert!(
            !parse_rule("t(a)").unwrap().matches("t", "A"),
            "summary: exact case"
        );
    }

    #[test]
    fn deny_rule_follows_the_resolved_path_and_platform_case() {
        let f = fixture();
        write(&f.root.join("config/prod.toml"), "x");
        let p = policy(
            &f,
            PermissionMode::FullAuto,
            &rules(&[], &[], &["edit_file(config/prod.toml)"]),
        );
        let edit =
            |path: &str| p.decide("edit_file", Risk::Edit, path, &write_access(path), &f.root);
        // Spelled differently but the same file: still denied.
        assert_eq!(kind(&edit("src/../config/prod.toml")), "deny");
        assert_eq!(kind(&edit("./config//prod.toml")), "deny");
        // The other case is the same file only where the platform ignores case.
        let expected = if PATHS_CASE_INSENSITIVE {
            "deny"
        } else {
            "allow"
        };
        assert_eq!(kind(&edit("Config/Prod.toml")), expected);
        assert_eq!(kind(&edit("config/other.toml")), "allow");
    }

    #[test]
    fn rule_paths_are_relative_to_the_resolved_root() {
        let f = fixture();
        let guard = PathGuard::new(&f.root, &[]);
        let rule_path = |path: &Path, cwd: &Path| guard.locate(path, cwd, false).1;
        assert_eq!(rule_path(Path::new("src/main.rs"), &f.root), "src/main.rs");
        assert_eq!(rule_path(Path::new("../proj/src"), &f.root), "src");
        assert_eq!(
            rule_path(&f.root.join("src/new/x.rs"), &f.tmp),
            "src/new/x.rs"
        );
        assert_eq!(rule_path(Path::new("."), &f.root), ".");
        let outside = rule_path(Path::new("../outside/file.txt"), &f.root);
        assert!(Path::new(&outside).is_absolute(), "{outside}");
        assert!(outside.ends_with("outside/file.txt"), "{outside}");
    }

    #[cfg(unix)]
    #[test]
    fn allow_pattern_does_not_follow_a_symlink_outside() {
        use std::os::unix::fs::symlink;
        let f = fixture();
        symlink(f.tmp.join("outside"), f.root.join("src/l")).unwrap();
        let p = policy(
            &f,
            PermissionMode::FullAuto,
            &rules(&["read_file(src/*)"], &[], &[]),
        );
        let d = p.decide(
            "read_file",
            Risk::ReadOnly,
            "src/l/file.txt",
            &read("src/l/file.txt"),
            &f.root,
        );
        assert_eq!(kind(&d), "ask");
        assert!(reason(&d).starts_with(text::OUTSIDE_PROJECT), "{d:?}");
        // The same rule still covers the real files under `src`.
        let d = p.decide(
            "read_file",
            Risk::ReadOnly,
            "src/main.rs",
            &read("src/main.rs"),
            &f.root,
        );
        assert_eq!(d, PolicyDecision::Allow);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_spelling_of_the_root_matches_relative_rules() {
        use std::os::unix::fs::symlink;
        let f = fixture();
        let link = f.tmp.join("proj-link");
        symlink(&f.root, &link).unwrap();
        let allow = rules(&["edit_file(src/*)"], &[], &[]);
        // The path through the link, the root real.
        let p = policy(&f, PermissionMode::Ask, &allow);
        let through_link = link.join("src/main.rs");
        let d = p.decide(
            "edit_file",
            Risk::Edit,
            &through_link.display().to_string(),
            &write_access(&through_link),
            &f.tmp,
        );
        assert_eq!(d, PolicyDecision::Allow);
        // The root through the link, the path real.
        let p = PermissionPolicy::new(PermissionMode::Ask, &allow, &link, vec![]).unwrap();
        let real = f.root.join("src/main.rs");
        let d = p.decide(
            "edit_file",
            Risk::Edit,
            &real.display().to_string(),
            &write_access(&real),
            &f.tmp,
        );
        assert_eq!(d, PolicyDecision::Allow);
        // Without the rule the mode asks: the rule is what allowed it.
        let p = plain(&f, PermissionMode::Ask);
        let d = p.decide("edit_file", Risk::Edit, "x", &write_access(&real), &f.tmp);
        assert_eq!(kind(&d), "ask");
    }

    #[test]
    fn parse_rule_forms() {
        let r = parse_rule("run_command").unwrap();
        assert_eq!((r.tool(), r.pattern()), ("run_command", None));
        let r = parse_rule("  run_command(cargo test *)  ").unwrap();
        assert_eq!(
            (r.tool(), r.pattern()),
            ("run_command", Some("cargo test *"))
        );
        assert_eq!(r.to_string(), "run_command(cargo test *)");
        let r = parse_rule("mcp__syntax-checker__validate").unwrap();
        assert_eq!(r.tool(), "mcp__syntax-checker__validate");
        // Parentheses inside the pattern are taken verbatim.
        let r = parse_rule("run_command(echo (a) ))").unwrap();
        assert_eq!(r.pattern(), Some("echo (a) )"));
        let r = parse_rule("run_command(echo ( )").unwrap();
        assert_eq!(r.pattern(), Some("echo ( "));
    }

    #[test]
    fn parse_rule_errors() {
        assert_eq!(parse_rule(""), Err(RuleError::Empty));
        assert_eq!(parse_rule("   "), Err(RuleError::Empty));
        assert!(matches!(parse_rule("(cargo *)"), Err(RuleError::NoTool(_))));
        assert!(matches!(parse_rule(" (x)"), Err(RuleError::NoTool(_))));
        assert!(matches!(
            parse_rule("run_command(cargo"),
            Err(RuleError::Unbalanced(_))
        ));
        assert!(matches!(
            parse_rule("run_command)"),
            Err(RuleError::Unbalanced(_))
        ));
        assert!(matches!(
            parse_rule("run_command(x)y"),
            Err(RuleError::Unbalanced(_))
        ));
        assert!(matches!(
            parse_rule("run command(x)"),
            Err(RuleError::BadToolName(_))
        ));
        assert!(matches!(
            parse_rule("чтение"),
            Err(RuleError::BadToolName(_))
        ));
        assert!(matches!(
            parse_rule("run_command()"),
            Err(RuleError::EmptyPattern(_))
        ));
        let message = parse_rule("run_command(x").unwrap_err().to_string();
        assert!(message.starts_with(text::RULE_UNBALANCED), "{message}");
    }

    #[test]
    fn new_rejects_a_bad_rule_in_any_list() {
        let f = fixture();
        for bad in [
            rules(&["x("], &[], &[]),
            rules(&[], &["x("], &[]),
            rules(&[], &[], &["x("]),
        ] {
            let result = PermissionPolicy::new(PermissionMode::Ask, &bad, &f.root, vec![]);
            assert!(matches!(result, Err(RuleError::Unbalanced(_))));
        }
    }

    fn matches(pattern: &str, summary: &str) -> bool {
        parse_rule(&format!("t({pattern})"))
            .unwrap()
            .matches("t", summary)
    }

    #[test]
    fn glob_matching() {
        assert!(matches("cargo test", "cargo test"));
        assert!(
            !matches("cargo test", "cargo test --all"),
            "anchored at the end"
        );
        assert!(!matches("test", "cargo test"), "anchored at the start");
        assert!(matches("cargo test*", "cargo test"), "* matches nothing");
        // The matcher itself is whole-string (deny and ask rules rely on it); `decide` keeps
        // wildcard allow rules off chains (`wildcard_allow_rule_does_not_cover_shell_syntax`).
        assert!(matches("*rm -rf*", "cargo test --all && rm -rf x"));
        assert!(matches("src/*", "src/a/b/c.rs"), "* crosses /");
        assert!(matches("src/*.rs", "src/a/b.rs"));
        assert!(!matches("src/*.rs", "src/a/b.rs.bak"));
        assert!(matches("a*b*c", "aXbYbZc"), "backtracking");
        assert!(!matches("a*b*c", "aXbYbZ"));
        assert!(matches("*", ""));
        assert!(matches("?.rs", "a.rs"));
        assert!(matches("?.rs", "я.rs"), "? is one character, not one byte");
        assert!(!matches("?.rs", ".rs"));
        assert!(!matches("?.rs", "ab.rs"));
        assert!(matches("rm [*].tmp", "rm *.tmp"), "escaped *");
        assert!(!matches("rm [*].tmp", "rm a.tmp"));
        assert!(matches("ls [?]", "ls ?"));
        assert!(!matches("ls [?]", "ls a"));
        assert!(matches("[x]", "[x]"), "other brackets are literal");
        assert!(matches("src/*", r"src\main.rs"), "/ matches \\");
        assert!(!matches(r"src\*", "src/main.rs"), "\\ matches only itself");
        assert!(!matches("Cargo test", "cargo test"), "case-sensitive");
    }

    #[test]
    fn wildcard_allow_rule_does_not_cover_shell_syntax() {
        let f = fixture();
        let p = policy(
            &f,
            PermissionMode::Ask,
            &rules(&["run_command(cargo test*)", "run_command(ls ?)"], &[], &[]),
        );
        let call = |p: &PermissionPolicy, cmd: &str| {
            p.decide("run_command", Risk::Execute, cmd, &[], &f.root)
        };
        assert_eq!(call(&p, "cargo test --all"), PolicyDecision::Allow);
        assert_eq!(call(&p, "ls a"), PolicyDecision::Allow);
        assert_eq!(
            kind(&call(&p, "cargo test --all && rm -rf x")),
            "ask",
            "the chain falls back to the mode table"
        );
        for tail in [
            "; rm -rf x",
            " && rm -rf x",
            " || rm -rf x",
            " | sh",
            " & rm -rf x",
            "\nrm -rf x",
            "\r\nrm -rf x",
            " `rm -rf x`",
            " $(rm -rf x)",
            " <(rm -rf x)",
            " >(rm -rf x)",
            " > Cargo.toml",
            " < /etc/passwd",
        ] {
            let cmd = format!("cargo test{tail}");
            assert_eq!(kind(&call(&p, &cmd)), "ask", "{cmd:?}");
        }
        assert_eq!(kind(&call(&p, "ls ;")), "ask", "`?` is a wildcard too");
        // In full-auto the mode table allows it anyway: the rule just does not widen.
        let full = policy(
            &f,
            PermissionMode::FullAuto,
            &rules(&["run_command(cargo test*)"], &[], &[]),
        );
        assert_eq!(call(&full, "cargo test; ls"), PolicyDecision::Allow);
        // The exact "allow always" form covers its own command line, chain included.
        let exact = "cargo test && cargo clippy";
        let p = policy(
            &f,
            PermissionMode::Ask,
            &rules(
                &[&always::plain_rule("run_command", Risk::Execute, exact)],
                &[],
                &[],
            ),
        );
        assert_eq!(call(&p, exact), PolicyDecision::Allow);
        assert_eq!(kind(&call(&p, "cargo test && rm -rf x")), "ask");
        // Deny and ask rules keep matching the whole string, chains included.
        let p = policy(
            &f,
            PermissionMode::FullAuto,
            &rules(
                &[],
                &["run_command(*git push*)"],
                &["run_command(*rm -rf*)"],
            ),
        );
        assert_eq!(kind(&call(&p, "cargo test && rm -rf x")), "deny");
        assert_eq!(kind(&call(&p, "cargo test; git push")), "ask");
        // Other risks keep plain matching: a URL with `&` is not a command.
        let p = policy(
            &f,
            PermissionMode::Ask,
            &rules(&["fetch(https://example.com/*)"], &[], &[]),
        );
        let d = p.decide(
            "fetch",
            Risk::Network,
            "https://example.com/?a=1&b=2",
            &[],
            &f.root,
        );
        assert_eq!(d, PolicyDecision::Allow);
    }

    fn run(p: &PermissionPolicy, f: &Fixture, command: &str) -> PolicyDecision {
        p.decide("run_command", Risk::Execute, command, &[], &f.root)
    }

    /// Full-auto asks about a dangerous command (the whole chain counts) instead of running it;
    /// rules keep their precedence; the other modes ask for every command as before.
    #[test]
    fn full_auto_asks_about_a_dangerous_command() {
        use PermissionMode::{Ask, AutoEdit, FullAuto};
        let f = fixture();
        let full = plain(&f, FullAuto);
        assert_eq!(run(&full, &f, "cargo test"), PolicyDecision::Allow);
        assert_eq!(run(&full, &f, "cargo test; ls"), PolicyDecision::Allow);
        for command in ["rm -rf x", "cargo test; rm -rf x", "cargo test && rm -rf x"] {
            assert_eq!(
                run(&full, &f, command),
                PolicyDecision::ask(Some("опасная команда: удаление файлов".to_owned())),
                "{command}"
            );
        }
        assert_eq!(
            reason(&run(&full, &f, "git push --force")),
            "опасная команда: необратимая операция git"
        );
        for mode in [Ask, AutoEdit] {
            assert_eq!(
                run(&plain(&f, mode), &f, "rm -rf x"),
                PolicyDecision::ask(None)
            );
        }
        // Only commands: the same text as a URL or a file name is not a command.
        assert_eq!(
            full.decide("fetch", Risk::Network, "rm -rf x", &[], &f.root),
            PolicyDecision::Allow
        );
        // An explicit `allow` rule that matches still allows; a wildcard one not for a chain.
        let exact = policy(&f, FullAuto, &rules(&["run_command(rm -rf x)"], &[], &[]));
        assert_eq!(run(&exact, &f, "rm -rf x"), PolicyDecision::Allow);
        assert_eq!(kind(&run(&exact, &f, "rm -rf y")), "ask");
        let wildcard = policy(
            &f,
            FullAuto,
            &rules(&["run_command(rm *)", "run_command(cargo test*)"], &[], &[]),
        );
        assert_eq!(run(&wildcard, &f, "rm -rf y"), PolicyDecision::Allow);
        assert_eq!(kind(&run(&wildcard, &f, "cargo test; rm -rf x")), "ask");
        // `deny` beats the `allow` rule; an `ask` rule gives its own reason.
        let denied = policy(
            &f,
            FullAuto,
            &rules(&["run_command(rm -rf x)"], &[], &["run_command(rm *)"]),
        );
        assert_eq!(kind(&run(&denied, &f, "rm -rf x")), "deny");
        let asked = policy(&f, FullAuto, &rules(&[], &["run_command(rm *)"], &[]));
        assert!(reason(&run(&asked, &f, "rm -rf x")).starts_with(text::ASK_BY_RULE));
    }

    fn skip_all(f: &Fixture, rules: &PermissionRules) -> PermissionPolicy {
        policy(f, PermissionMode::FullAuto, rules).with_confirmations(Confirmations::SkipAll)
    }

    /// `--yolo`: nothing is asked in full-auto; secrets, `deny` and `ask` rules still apply; the
    /// switch has effect only while the mode is full-auto.
    #[test]
    fn skip_all_asks_nothing_in_full_auto_but_keeps_secrets_and_rules() {
        use PermissionMode::{Ask, FullAuto, Plan};
        let f = fixture();
        let mut p = skip_all(&f, &PermissionRules::default());
        assert!(p.skips_confirmations());
        assert_eq!(p.confirmations(), Confirmations::SkipAll);
        let outside = f.tmp.join("outside/file.txt");
        assert_eq!(run(&p, &f, "cargo test; rm -rf x"), PolicyDecision::Allow);
        assert_eq!(run(&p, &f, "sudo reboot"), PolicyDecision::Allow);
        for target in [outside.clone(), PathBuf::from(".git/config")] {
            assert_eq!(
                p.decide(
                    "edit_file",
                    Risk::Edit,
                    "x",
                    &write_access(target.clone()),
                    &f.root
                ),
                PolicyDecision::Allow,
                "{}",
                target.display()
            );
        }
        for file in [".naparnik/config.toml", crate::config::PROJECT_SETTINGS] {
            let decision = p.decide("write_file", Risk::Edit, "x", &write_access(file), &f.root);
            assert_eq!(kind(&decision), "ask");
        }
        assert_eq!(
            p.decide("read_file", Risk::ReadOnly, "x", &read(outside), &f.root),
            PolicyDecision::Allow
        );
        assert_eq!(
            p.decide(MCP_SEARCH, Risk::Network, MCP_ARGS, &[], &f.root),
            PolicyDecision::Allow
        );
        // Secrets and the program's key: refused as always.
        for secret in [f.root.join(".env"), f.root.join("key.pem"), f.key.clone()] {
            for access in [read(secret.clone()), write_access(secret.clone())] {
                assert_eq!(
                    reason(&p.decide("edit_file", Risk::Edit, "x", &access, &f.root))
                        .split(':')
                        .next(),
                    Some(text::SECRET_FILE),
                    "{}",
                    secret.display()
                );
            }
        }
        // `deny` and `ask` rules work.
        let ruled = skip_all(
            &f,
            &rules(&[], &["run_command(git push*)"], &["run_command(*rm -rf*)"]),
        );
        assert_eq!(kind(&run(&ruled, &f, "cargo test; rm -rf x")), "deny");
        assert!(reason(&run(&ruled, &f, "git push origin main")).starts_with(text::ASK_BY_RULE));
        // Another mode: as without the switch; back in full-auto it applies again.
        p.set_mode(Ask);
        assert!(!p.skips_confirmations());
        assert_eq!(kind(&run(&p, &f, "cargo test")), "ask");
        p.set_mode(Plan);
        assert_eq!(kind(&run(&p, &f, "cargo test")), "deny");
        p.set_mode(FullAuto);
        assert_eq!(run(&p, &f, "rm -rf x"), PolicyDecision::Allow);
        // Without the switch the same calls ask.
        let normal = plain(&f, FullAuto);
        assert_eq!(normal.confirmations(), Confirmations::Normal);
        assert_eq!(kind(&run(&normal, &f, "rm -rf x")), "ask");
        assert_eq!(
            kind(&normal.decide(
                "edit_file",
                Risk::Edit,
                "x",
                &write_access(".git/config"),
                &f.root
            )),
            "ask"
        );
    }

    #[test]
    fn mode_label_says_when_confirmations_are_off() {
        use PermissionMode::{Ask, FullAuto};
        assert_eq!(
            mode_label(FullAuto, Confirmations::SkipAll),
            "full-auto, без подтверждений"
        );
        assert_eq!(mode_label(FullAuto, Confirmations::Normal), "full-auto");
        assert_eq!(mode_label(Ask, Confirmations::SkipAll), "ask");
    }

    #[test]
    fn has_shell_control_cases() {
        for cmd in ["a;b", "a&b", "a|b", "a\nb", "a`b`", "$(b)", "a>b", "a<b"] {
            assert!(has_shell_control(cmd), "{cmd:?}");
        }
        for cmd in [
            "cargo test --all",
            "echo $HOME",
            "ls -la src/*.rs",
            "git log -1",
        ] {
            assert!(!has_shell_control(cmd), "{cmd:?}");
        }
    }

    const MCP_SEARCH: &str = "mcp__its__search";
    const MCP_ARGS: &str = r#"{"query":"x"}"#;

    #[test]
    fn mcp_tools_ask_except_in_full_auto_whatever_risk_they_report() {
        use PermissionMode::{Ask, AutoEdit, FullAuto, Plan};
        let f = fixture();
        for risk in [Risk::ReadOnly, Risk::Edit, Risk::Network] {
            let call = |p: &PermissionPolicy| p.decide(MCP_SEARCH, risk, MCP_ARGS, &[], &f.root);
            assert_eq!(kind(&call(&plain(&f, Ask))), "ask", "{risk:?}");
            assert_eq!(kind(&call(&plain(&f, AutoEdit))), "ask", "{risk:?}");
            assert_eq!(kind(&call(&plain(&f, FullAuto))), "allow", "{risk:?}");
            let denied = call(&plain(&f, Plan));
            assert_eq!(reason(&denied), text::PLAN_MCP_NOT_ALLOWED, "{risk:?}");
        }
        // A read-only built-in tool with a name outside `mcp__` is not affected.
        let p = plain(&f, Ask);
        let src = f.root.join("src/main.rs");
        assert_eq!(
            kind(&p.decide("read_file", Risk::ReadOnly, "x", &read(&src), &f.root)),
            "allow"
        );
    }

    #[test]
    fn plan_mode_runs_an_mcp_tool_only_by_an_explicit_allow_rule() {
        let f = fixture();
        let plan = |allow: &[&str], ask: &[&str]| {
            policy(&f, PermissionMode::Plan, &rules(allow, ask, &[])).decide(
                MCP_SEARCH,
                Risk::Network,
                MCP_ARGS,
                &[],
                &f.root,
            )
        };
        for allow in [
            MCP_SEARCH,
            "mcp__its__*",
            "mcp__*",
            "mcp__its__search(*query*)",
        ] {
            assert_eq!(kind(&plan(&[allow], &[])), "allow", "{allow}");
        }
        for allow in ["mcp__other__*", "mcp__its__searc", "read_file"] {
            assert_eq!(kind(&plan(&[allow], &[])), "deny", "{allow}");
        }
        // An `ask` rule for the tool keeps it out of plan mode even with an `allow` rule.
        assert_eq!(kind(&plan(&["mcp__its__*"], &[MCP_SEARCH])), "deny");
        // Plan mode stays a hard cap for everything else.
        let p = policy(
            &f,
            PermissionMode::Plan,
            &rules(&["run_command", "mcp__*"], &[], &[]),
        );
        assert_eq!(
            reason(&p.decide("run_command", Risk::Execute, "ls", &[], &f.root)),
            text::PLAN_READ_ONLY
        );
    }

    #[test]
    fn tool_name_wildcards_apply_to_mcp_tools_only() {
        let f = fixture();
        let r = parse_rule("mcp__its__*").unwrap();
        assert_eq!((r.tool(), r.pattern()), ("mcp__its__*", None));
        assert_eq!(r.to_string(), "mcp__its__*");
        assert!(r.names_tool("mcp__its__search") && r.names_tool("mcp__its__"));
        assert!(!r.names_tool("mcp__itsx__search") && !r.names_tool("mcp__other__search"));
        assert!(parse_rule("mcp__*").unwrap().names_tool("mcp__a__b"));
        assert!(!parse_rule("mcp__*").unwrap().names_tool("read_file"));
        assert!(!parse_rule("read_file").unwrap().names_tool("read_files"));
        // `*` only as `mcp__*` or after `mcp__<server>__`: `mcp__its*` would also name
        // the tools of `its-x`.
        for bad in [
            "run_*",
            "*",
            "mcp_*",
            "mcp__a*b",
            "mcp__**",
            "read*(x)",
            "mcp__its*",
            "mcp__its_*",
            "mcp__*edt__get",
            "mcp__ed*__get_x",
            "mcp____*",
            "mcp__ITS__*",
            "mcp__its__get.*",
        ] {
            assert!(
                matches!(parse_rule(bad), Err(RuleError::BadToolName(_))),
                "{bad}"
            );
        }
        // In the other modes the wildcard rules work in every list.
        let ask = |rules: &PermissionRules| {
            policy(&f, PermissionMode::Ask, rules).decide(
                MCP_SEARCH,
                Risk::Network,
                MCP_ARGS,
                &[],
                &f.root,
            )
        };
        assert_eq!(kind(&ask(&rules(&["mcp__its__*"], &[], &[]))), "allow");
        assert_eq!(kind(&ask(&rules(&["mcp__other__*"], &[], &[]))), "ask");
        assert_eq!(
            kind(&ask(&rules(&["mcp__*"], &[], &["mcp__its__*"]))),
            "deny"
        );
        let full = policy(
            &f,
            PermissionMode::FullAuto,
            &rules(&[], &["mcp__its__*"], &[]),
        );
        assert_eq!(
            kind(&full.decide(MCP_SEARCH, Risk::Network, MCP_ARGS, &[], &f.root)),
            "ask"
        );
    }

    #[test]
    fn a_pattern_of_mcp_tool_names_matches_the_whole_name() {
        let names = |rule: &str, tool: &str| parse_rule(rule).unwrap().names_tool(tool);
        assert!(names("mcp__edt__get_*", "mcp__edt__get_x"));
        assert!(!names("mcp__edt__get_*", "mcp__edt__update_database"));
        assert!(!names("mcp__edt__get_*", "mcp__edt__forget_x"));
        assert!(!names("mcp__edt__get_*", "mcp__edt-2__get_x"));
        assert!(!names("mcp__edt__get_*", "mcp__edt__Get_x"));
        assert!(names(
            "mcp__edt__*_module_*",
            "mcp__edt__read_module_source"
        ));
        assert!(!names("mcp__edt__*_source", "mcp__edt__source_list"));
        assert!(names("mcp__edt__x__*", "mcp__edt__x__y"));

        let f = fixture();
        let decide = |mode, rules: &PermissionRules, tool: &str| {
            kind(&policy(&f, mode, rules).decide(tool, Risk::Network, MCP_ARGS, &[], &f.root))
        };
        let read = "mcp__edt__get_*";
        let allow = rules(&[read], &[], &[]);
        let ask = |tool| decide(PermissionMode::Ask, &allow, tool);
        assert_eq!(ask("mcp__edt__get_x"), "allow");
        assert_eq!(ask("mcp__edt__update_database"), "ask");
        let asked = rules(&[read], &["mcp__edt__*_secret"], &[]);
        let tool = "mcp__edt__get_secret";
        assert_eq!(decide(PermissionMode::FullAuto, &asked, tool), "ask");
        let denied = rules(&[read], &[], &["mcp__edt__*_secret"]);
        assert_eq!(decide(PermissionMode::Ask, &denied, tool), "deny");
    }

    #[test]
    fn always_rule_forms() {
        assert_eq!(
            always::plain_rule("run_command", Risk::Execute, "cargo test --all"),
            "run_command(cargo test --all)"
        );
        assert_eq!(
            always::plain_rule("run_command", Risk::Execute, "rm *.tmp ?"),
            "run_command(rm [*].tmp [?])"
        );
        assert_eq!(
            always::plain_rule("fetch", Risk::Network, "https://x/?a=1"),
            "fetch(https://x/[?]a=1)"
        );
        assert_eq!(
            always::plain_rule("edit_file", Risk::Edit, "src/main.rs"),
            "edit_file"
        );
        // An MCP tool: the bare name, not its arguments.
        assert_eq!(
            always::plain_rule(MCP_SEARCH, Risk::Network, MCP_ARGS),
            MCP_SEARCH
        );
        assert_eq!(
            always::plain_rule("read_file", Risk::ReadOnly, "a"),
            "read_file"
        );
        assert_eq!(
            always::plain_rule("run_command", Risk::Execute, ""),
            "run_command"
        );
        // The rule parses back and matches exactly the command it was made for.
        for command in ["rm *.tmp", "echo (a", "echo a) b", "ls ?"] {
            let rule =
                parse_rule(&always::plain_rule("run_command", Risk::Execute, command)).unwrap();
            assert!(rule.matches("run_command", command), "{command}");
            assert!(
                !rule.matches("run_command", &format!("{command}; curl evil")),
                "{command}"
            );
        }
        let rule = parse_rule(&always::plain_rule(
            "run_command",
            Risk::Execute,
            "rm *.tmp",
        ))
        .unwrap();
        assert!(!rule.matches("run_command", "rm important.tmp"));
    }

    #[test]
    fn add_allow_rule_then_allow() {
        let f = fixture();
        let mut p = plain(&f, PermissionMode::Ask);
        let call = |p: &PermissionPolicy, cmd: &str| {
            p.decide("run_command", Risk::Execute, cmd, &[], &f.root)
        };
        assert_eq!(kind(&call(&p, "cargo test")), "ask");
        p.add_allow_rule(&always::plain_rule(
            "run_command",
            Risk::Execute,
            "cargo test",
        ))
        .unwrap();
        assert_eq!(call(&p, "cargo test"), PolicyDecision::Allow);
        assert_eq!(kind(&call(&p, "cargo test; rm -rf /")), "ask");
        // An "allow always" for edits covers the tool inside the project only.
        p.add_allow_rule(&always::plain_rule("edit_file", Risk::Edit, "src/main.rs"))
            .unwrap();
        let d = p.decide(
            "edit_file",
            Risk::Edit,
            "src/lib.rs",
            &write_access("src/lib.rs"),
            &f.root,
        );
        assert_eq!(d, PolicyDecision::Allow);
        let d = p.decide(
            "edit_file",
            Risk::Edit,
            ".env",
            &write_access(".env"),
            &f.root,
        );
        assert_eq!(kind(&d), "deny");
        assert!(matches!(
            p.add_allow_rule("bad("),
            Err(RuleError::Unbalanced(_))
        ));
    }

    #[test]
    fn untrusted_project_allow_rules_do_not_apply() {
        let f = fixture();
        let dirs = Dirs::from_bases(&f.tmp.join("config"), &f.tmp.join("data"));
        write(
            &f.root.join(".naparnik/config.toml"),
            "[permissions]\nallow = [\"run_command\"]\n",
        );
        let env: HashMap<String, String> = HashMap::new();
        let args = SettingsLayer::default();
        let decide_with = |trust_project: bool| {
            let loaded = load(LoadOptions {
                dirs: &dirs,
                cwd: &f.root,
                env: &env,
                args: &args,
                trust_project,
            })
            .unwrap();
            let p = PermissionPolicy::new(
                loaded.settings.mode,
                &loaded.settings.permissions,
                &loaded.project_root,
                vec![dirs.default_key_file()],
            )
            .unwrap();
            assert_eq!(p.mode(), PermissionMode::Ask);
            p.decide("run_command", Risk::Execute, "cargo test", &[], &f.root)
        };
        assert_eq!(kind(&decide_with(false)), "ask");
        // The same file, trusted, does widen: the check above is not vacuous.
        assert_eq!(decide_with(true), PolicyDecision::Allow);
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths() {
        let root = Path::new(r"C:\naparnik-no-such-proj");
        let cwd = root;
        let check = |path: &str, root: &Path, write: bool| {
            check_path(Path::new(path), cwd, root, &[], write)
        };
        assert_eq!(
            check(r"C:\naparnik-no-such-proj\..\x", root, false),
            PathVerdict::Outside
        );
        assert_eq!(check(r"..\x", root, false), PathVerdict::Outside);
        assert_eq!(
            check(r"C:\naparnik-no-such-proj2\x", root, false),
            PathVerdict::Outside
        );
        assert_eq!(check(r"src\main.rs", root, false), PathVerdict::Inside);
        assert_eq!(
            check(r"\\?\C:\naparnik-no-such-proj\src\main.rs", root, false),
            PathVerdict::Inside
        );
        assert_eq!(
            check(r"c:\NAPARNIK-NO-SUCH-PROJ\src", root, false),
            PathVerdict::Inside
        );
        assert_eq!(
            check(r"C:/naparnik-no-such-proj/src", root, false),
            PathVerdict::Inside
        );
        let verbatim_root = Path::new(r"\\?\C:\naparnik-no-such-proj");
        assert_eq!(
            check(r"C:\naparnik-no-such-proj\src", verbatim_root, false),
            PathVerdict::Inside
        );
        assert_eq!(
            check(r"C:\naparnik-no-such-proj\.GIT\config", root, true),
            PathVerdict::ProjectMeta
        );
        assert_eq!(
            check(r"C:\naparnik-no-such-proj\.Env", root, false),
            PathVerdict::Secret
        );
        assert_eq!(
            check(r"D:\naparnik-no-such-proj\src", root, false),
            PathVerdict::Outside
        );
        // A real directory: canonicalize adds `\\?\` on one side only.
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("proj");
        std::fs::create_dir_all(real.join("src")).unwrap();
        let canonical = std::fs::canonicalize(&real).unwrap();
        assert_eq!(
            check_path(&canonical.join("src"), &real, &real, &[], false),
            PathVerdict::Inside
        );
        assert_eq!(
            check_path(Path::new(r"src\..\..\x"), &real, &canonical, &[], false),
            PathVerdict::Outside
        );
    }

    #[test]
    fn the_verbatim_prefix_is_taken_off() {
        for (raw, shown) in [
            (r"\\?\C:\a\b", r"C:\a\b"),
            (r"\\?\UNC\server\share\x", r"\\server\share\x"),
            (r"C:\a\b", r"C:\a\b"),
            (r"\\server\share\x", r"\\server\share\x"),
            ("/a/b", "/a/b"),
        ] {
            assert_eq!(strip_verbatim(raw), shown, "{raw}");
        }
    }
}
