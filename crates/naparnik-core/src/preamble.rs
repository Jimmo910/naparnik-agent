//! The environment preamble sent with the first user message of a conversation (and after a
//! compaction): facts about the machine and the session, the rules of work and the project
//! instruction files (`docs/ARCHITECTURE.md` §3.2 "Инструкции проекта").
//!
//! The text comes from `preamble.txt` (English, like every text sent to the model; see
//! `model_text.rs`) with `{placeholder}` substitution and is wrapped in
//! `<naparnik_env>` … `</naparnik_env>`; [`compose_user_message`] puts the user's text after it.
//! Front ends never show the preamble.

use std::collections::HashSet;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::{PermissionMode, ReplyLanguage};
use crate::display::sanitize;
use crate::model_text;
use crate::onec::{self, OnecRoot};
use crate::permissions::{Confirmations, skips_confirmations};
use crate::sandbox::PreambleSandbox;
use crate::text;
use crate::tool::request_names;
use crate::workmate::{self, Level, Locations, SourceGuard};

mod layout;

const TEMPLATE: &str = include_str!("preamble.txt");

/// The detector needs at least this many letters to tell a language.
pub const DETECT_MIN_LETTERS: usize = 4;
/// A message is Russian when Cyrillic letters are at least this share of its letters (code and
/// Latin names inside a Russian message do not turn it English).
pub const DETECT_RUSSIAN_SHARE: f64 = 0.3;

/// The cross-agent instruction file, read in every directory from the project root down to the cwd.
pub const AGENTS_FILE: &str = "AGENTS.md";
/// The program's former own instruction file: no longer read (in the config directory and in the
/// project directories); its presence gives one warning ([`collect_instruction_files`]).
pub const LEGACY_RULES_FILE: &str = "NAPARNIK.md";
/// Cap on the total text of all instruction files, in characters.
pub const INSTRUCTIONS_MAX_CHARS: usize = 32_000;
/// Bytes read from one instruction file at most (a guard against huge files).
const MAX_FILE_BYTES: u64 = 1024 * 1024;

pub const OPEN_TAG: &str = "<naparnik_env>";
pub const CLOSE_TAG: &str = "</naparnik_env>";

/// What an instruction file is, for `/status` and `doctor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstructionKind {
    /// `.workmate/WORKMATE.md` of a level (the project level also in directories below the root).
    Workmate(Level),
    /// `AGENTS.md` of a project directory.
    Agents,
    /// The user's own file for the project, outside it ([`crate::rules`], `/memory`).
    Memory,
}

/// One instruction file: its path and text (UTF-8, BOM removed, trailing whitespace trimmed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionFile {
    pub path: PathBuf,
    pub text: String,
    pub kind: InstructionKind,
}

/// Where [`find_instruction_files`] looks.
#[derive(Debug, Clone, Copy)]
pub struct InstructionSources<'a> {
    pub project_root: &'a Path,
    pub cwd: &'a Path,
    /// The program's own config directory, `<config>/naparnik` (only looked at for a leftover
    /// [`LEGACY_RULES_FILE`]).
    pub user_config_dir: &'a Path,
    /// The `.workmate` levels; `None`: `[workmate] enabled = false` (no `WORKMATE.md` is read).
    pub workmate: Option<&'a Locations>,
    /// What the session's path guard denies besides the secret file names (the program's own
    /// files, the home secrets): such a file is not read.
    pub protected: &'a [PathBuf],
}

/// Finds the instruction files, in the order they go into the preamble (a later file refines an
/// earlier one):
///
/// 1. `~/.workmate/WORKMATE.md` (the user's own);
/// 2. `<workspace>/.workmate/WORKMATE.md` when a workspace is given;
/// 3. for every directory from `project_root` down to `cwd`, both inclusive: `AGENTS.md`, then
///    `.workmate/WORKMATE.md`.
///
/// `NAPARNIK.md` ([`LEGACY_RULES_FILE`]) is no longer read, neither in `<config>/naparnik` nor in
/// these directories; if one exists there, one warning names them all (the file is not opened).
///
/// Nothing above the project root is read. If `cwd` is not inside `project_root` (also after
/// resolving links), only the root's files are used: the cwd may then be anywhere, and reading
/// instructions from an unrelated directory tree would be a surprise.
///
/// Missing, unreadable, non-regular and empty files are skipped; a file reached twice (the
/// home inside the project, links) is used once. A file whose real path is a secret or protected,
/// or (a file of the project) leads out of the project root, is skipped with a warning
/// ([`SourceGuard`]); see [`collect_instruction_files`].
pub fn find_instruction_files(sources: &InstructionSources<'_>) -> Vec<InstructionFile> {
    collect_instruction_files(sources).files
}

/// The instruction files and the warnings about the files that were refused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstructionFiles {
    pub files: Vec<InstructionFile>,
    pub warnings: Vec<String>,
    /// Files that are there but say nothing (empty, unreadable), for `/memory`: no warning.
    pub skipped: Vec<String>,
}

/// [`find_instruction_files`] with the warnings.
pub fn collect_instruction_files(sources: &InstructionSources<'_>) -> InstructionFiles {
    let guard = SourceGuard::new(sources.project_root, sources.protected);
    let mut found = InstructionFiles::default();
    let mut seen = HashSet::new();
    let mut push = |path: Option<PathBuf>, kind: InstructionKind| {
        if let Some(path) = path {
            push_file(&mut found, &mut seen, &guard, path, kind);
        }
    };
    let rules = |level: Level| {
        sources
            .workmate
            .and_then(|l| l.dir(level))
            .map(|dir| dir.join(workmate::RULES_FILE))
    };
    push(rules(Level::User), InstructionKind::Workmate(Level::User));
    push(
        rules(Level::Workspace),
        InstructionKind::Workmate(Level::Workspace),
    );
    let dirs = dirs_from_root(sources.project_root, sources.cwd);
    for dir in &dirs {
        push(Some(dir.join(AGENTS_FILE)), InstructionKind::Agents);
        let local = sources
            .workmate
            .map(|_| dir.join(workmate::DIR).join(workmate::RULES_FILE));
        push(local, InstructionKind::Workmate(Level::Project));
    }
    found
        .warnings
        .extend(legacy_warning(sources.user_config_dir, &dirs));
    found
}

/// One warning naming every [`LEGACY_RULES_FILE`] in the config directory and in `dirs` (each
/// once; the files are not read), or `None` when there is none.
fn legacy_warning(user_config_dir: &Path, dirs: &[PathBuf]) -> Option<String> {
    let mut seen = HashSet::new();
    let paths: Vec<String> = std::iter::once(user_config_dir)
        .chain(dirs.iter().map(PathBuf::as_path))
        .map(|dir| dir.join(LEGACY_RULES_FILE))
        .filter(|path| fs::metadata(path).is_ok_and(|m| m.is_file()))
        .filter(|path| seen.insert(fs::canonicalize(path).unwrap_or_else(|_| path.clone())))
        .map(|path| sanitize(&path.display().to_string()).into_owned())
        .collect();
    (!paths.is_empty()).then(|| format!("{}: {}", text::LEGACY_RULES_IGNORED, paths.join(", ")))
}

/// `project_root`, then each directory below it on the way to `cwd`.
pub(crate) fn dirs_from_root(project_root: &Path, cwd: &Path) -> Vec<PathBuf> {
    let below = relative_below(project_root, cwd).or_else(|| {
        let root = fs::canonicalize(project_root).ok()?;
        let cwd = fs::canonicalize(cwd).ok()?;
        relative_below(&root, &cwd)
    });
    let mut dirs = vec![project_root.to_path_buf()];
    let mut current = project_root.to_path_buf();
    for part in below.iter().flatten() {
        current.push(part);
        dirs.push(current.clone());
    }
    dirs
}

/// The plain names leading from `root` down to `path`, or `None` if `path` is not below `root`.
fn relative_below(root: &Path, path: &Path) -> Option<Vec<PathBuf>> {
    let rel = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(name) => parts.push(PathBuf::from(name)),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(parts)
}

pub(crate) fn push_file(
    found: &mut InstructionFiles,
    seen: &mut HashSet<PathBuf>,
    guard: &SourceGuard,
    path: PathBuf,
    kind: InstructionKind,
) {
    if !fs::metadata(&path).is_ok_and(|m| m.is_file()) {
        return;
    }
    let project = matches!(
        kind,
        InstructionKind::Agents | InstructionKind::Workmate(Level::Project)
    );
    if let Some(refused) = guard.refusal(&path, project) {
        found.warnings.push(refused);
        return;
    }
    let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    if seen.contains(&key) {
        return;
    }
    let Some(text) = read_text(&path).filter(|text| !text.is_empty()) else {
        found.skipped.push(crate::rules::text::no_text(&path));
        return;
    };
    seen.insert(key);
    found.files.push(InstructionFile { path, text, kind });
}

fn read_text(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_FILE_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    Some(text.trim_end().to_owned())
}

/// Facts about the machine and the session that go into the preamble.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreambleFacts {
    /// E.g. `Linux x86_64`, `Windows x86_64`.
    pub os: String,
    /// The shell `run_command` uses.
    pub shell: String,
    pub cwd: PathBuf,
    pub project_root: PathBuf,
    /// `YYYY-MM-DD`.
    pub date: String,
    pub mode: PermissionMode,
    /// Confirmations switched off (`--yolo`): with `full-auto` the mode text says nothing is
    /// asked at all.
    pub confirmations: Confirmations,
    /// Names of the client tools offered to the model (the text has them as the request does).
    pub tools: Vec<String>,
    /// The session has `present_plan`: the text of the `plan` mode names it.
    pub plan_tool: bool,
    /// 1C roots found in the project ([`crate::onec::detect`]); empty: no 1C section.
    pub onec_roots: Vec<OnecRoot>,
    /// The command sandbox, when it is active ([`crate::sandbox::CommandSandbox::preamble`]);
    /// `None`: no sandbox section.
    pub sandbox: Option<PreambleSandbox>,
    /// `[[checks]]` are configured: the preamble says edit results may end with the program's
    /// "проверка после правки" block.
    pub checks: bool,
    /// `[model] reply_language`: the reply-language line ([`reply_language_line`]).
    pub reply_language: ReplyLanguage,
    /// The `.workmate` section (skills, tool names; [`workmate::Catalog::preamble_section`]).
    pub workmate: Option<String>,
}

impl PreambleFacts {
    /// Facts with the OS, the shell and today's date taken from the running system.
    pub fn detect(
        cwd: &Path,
        project_root: &Path,
        mode: PermissionMode,
        tools: Vec<String>,
    ) -> Self {
        Self {
            os: os_name(),
            shell: shell_name().to_owned(),
            cwd: cwd.to_path_buf(),
            project_root: project_root.to_path_buf(),
            date: today(),
            mode,
            confirmations: Confirmations::Normal,
            tools,
            plan_tool: false,
            onec_roots: Vec::new(),
            sandbox: None,
            checks: false,
            reply_language: ReplyLanguage::default(),
            workmate: None,
        }
    }
}

/// The OS and the CPU architecture, e.g. `macOS aarch64`.
pub fn os_name() -> String {
    let os = match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        "freebsd" => "FreeBSD",
        other => other,
    };
    format!("{os} {}", std::env::consts::ARCH)
}

/// The shell of `run_command`: PowerShell on Windows, `sh` elsewhere.
fn shell_name() -> &'static str {
    if cfg!(windows) {
        model_text::PREAMBLE_SHELL_WINDOWS
    } else {
        model_text::PREAMBLE_SHELL_UNIX
    }
}

/// Today's date (UTC) from the system clock, `YYYY-MM-DD`. UTC, because the local offset needs
/// a time zone database; the difference is at most one day around midnight.
pub fn today() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format_date(secs)
}

/// `YYYY-MM-DD` (UTC) of a Unix time in seconds.
pub fn format_date(unix_secs: u64) -> String {
    let days = i64::try_from(unix_secs / 86_400).unwrap_or(i64::MAX / 2);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 -> (year, month, day) in the proleptic Gregorian calendar
/// (H. Hinnant's `civil_from_days`).
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097); // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = yoe + era * 400 + i64::from(month <= 2);
    // Both are in small ranges, see above.
    (
        year,
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

/// What the model reads about `mode`.
pub fn mode_description(mode: PermissionMode, confirmations: Confirmations) -> &'static str {
    if skips_confirmations(mode, confirmations) {
        return model_text::MODE_FULL_AUTO_NO_CONFIRMATIONS;
    }
    match mode {
        PermissionMode::Plan => model_text::MODE_PLAN,
        PermissionMode::Ask => model_text::MODE_ASK,
        PermissionMode::AutoEdit => model_text::MODE_AUTO_EDIT,
        PermissionMode::FullAuto => model_text::MODE_FULL_AUTO,
    }
}

/// The language of a user message by its letters: `Some("Russian")` when Cyrillic letters are
/// at least [`DETECT_RUSSIAN_SHARE`] of them, otherwise `Some("English")`; `None` with fewer
/// than [`DETECT_MIN_LETTERS`] letters (digits, punctuation, an empty or very short message).
/// Text between backticks is skipped. Russian typed in the English keyboard layout is Russian too
/// (`layout.rs`).
pub fn detect_language(message: &str) -> Option<&'static str> {
    if layout::is_russian_in_english_layout(message) {
        return Some(model_text::LANGUAGE_RUSSIAN);
    }
    let (mut letters, mut cyrillic) = (0usize, 0usize);
    let mut in_code = false;
    for c in message.chars() {
        // Code between backticks (inline or fenced) is not the language of the message.
        if c == '`' {
            in_code = !in_code;
        }
        if in_code || !c.is_alphabetic() {
            continue;
        }
        letters += 1;
        if ('\u{400}'..='\u{4ff}').contains(&c) {
            cyrillic += 1;
        }
    }
    if letters < DETECT_MIN_LETTERS {
        return None;
    }
    // Both counts are far below 2^52: the conversion is exact.
    let share = cyrillic as f64 / letters as f64;
    Some(if share >= DETECT_RUSSIAN_SHARE {
        model_text::LANGUAGE_RUSSIAN
    } else {
        model_text::LANGUAGE_ENGLISH
    })
}

/// The reply-language line of the preamble for the setting and the user message it goes with.
pub fn reply_language_line(setting: &ReplyLanguage, message: &str) -> String {
    let message = crate::prompts::own_words(message);
    match setting {
        ReplyLanguage::Auto | ReplyLanguage::Off => model_text::REPLY_IN_USER_LANGUAGE.to_owned(),
        ReplyLanguage::Detect => detect_language(message).map_or_else(
            || model_text::REPLY_IN_USER_LANGUAGE.to_owned(),
            model_text::reply_in,
        ),
        ReplyLanguage::Named(language) => model_text::reply_in(language),
    }
}

/// The whole preamble: `<naparnik_env>\n…\n</naparnik_env>`, as sent without a known user
/// message (`reply_language = "detect"` then falls back to `auto`).
pub fn build_preamble(facts: &PreambleFacts, files: &[InstructionFile]) -> String {
    build_preamble_for(facts, files, "")
}

/// The whole preamble for the user message it is sent with (`message` only feeds the language
/// detection of `reply_language = "detect"`).
pub fn build_preamble_for(
    facts: &PreambleFacts,
    files: &[InstructionFile],
    message: &str,
) -> String {
    let tools = if facts.tools.is_empty() {
        model_text::PREAMBLE_NO_TOOLS.to_owned()
    } else {
        request_names(&facts.tools).join(", ")
    };
    let cwd = facts.cwd.display().to_string();
    let root = facts.project_root.display().to_string();
    let instructions = render_instructions(files, INSTRUCTIONS_MAX_CHARS);
    let reply = reply_language_line(&facts.reply_language, message);
    // On its own template line: empty without roots, otherwise the section between empty lines.
    let section = |text: Option<String>| {
        text.map(|section| format!("\n{section}\n"))
            .unwrap_or_default()
    };
    let onec = section(onec::preamble_section(&facts.onec_roots));
    let skips = skips_confirmations(facts.mode, facts.confirmations);
    let sandbox = section(
        facts
            .sandbox
            .map(|s| model_text::preamble_sandbox(s, !skips)),
    );
    let mode = if skips {
        format!(
            "{}, {}",
            facts.mode,
            model_text::MODE_LABEL_NO_CONFIRMATIONS
        )
    } else {
        facts.mode.to_string()
    };
    let description = if facts.plan_tool && facts.mode == PermissionMode::Plan {
        model_text::MODE_PLAN_PRESENT
    } else {
        mode_description(facts.mode, facts.confirmations)
    };
    let checks = section(facts.checks.then(|| model_text::PREAMBLE_CHECKS.to_owned()));
    let workmate = section(facts.workmate.clone());
    let body = fill(
        TEMPLATE,
        &[
            ("os", facts.os.as_str()),
            ("shell", facts.shell.as_str()),
            ("cwd", cwd.as_str()),
            ("project_root", root.as_str()),
            ("date", facts.date.as_str()),
            ("mode", mode.as_str()),
            ("mode_description", description),
            ("tools", tools.as_str()),
            ("instructions", instructions.as_str()),
            ("onec", onec.as_str()),
            ("sandbox", sandbox.as_str()),
            ("checks", checks.as_str()),
            ("workmate", workmate.as_str()),
            ("reply_language", reply.as_str()),
        ],
    );
    format!("{OPEN_TAG}\n{}\n{CLOSE_TAG}", body.trim())
}

/// The note put right after a user message so that the model answers in its language: for a
/// named language always; otherwise only for a message without a single Cyrillic letter that is not
/// Russian typed in the English keyboard layout either (the model answers in Russian by default,
/// so a Russian, a mixed or a very short message needs none; program blocks appended to the text, like the `/loop` instruction, are English and must
/// not turn a Russian message into a foreign one); never with `off`. A message in plain ASCII
/// letters is taken for English and the note names it.
pub fn reply_note(setting: &ReplyLanguage, message: &str) -> Option<String> {
    let message = crate::prompts::own_words(message);
    match setting {
        ReplyLanguage::Off => None,
        ReplyLanguage::Named(language) => Some(model_text::reply_note_in(language)),
        ReplyLanguage::Auto | ReplyLanguage::Detect => {
            let is_cyrillic = |c: char| ('\u{400}'..='\u{4ff}').contains(&c);
            let foreign = !message.chars().any(is_cyrillic)
                && detect_language(message).is_some_and(|l| l != model_text::LANGUAGE_RUSSIAN);
            // Naming the language is what the model obeys (live check 18.12: 12 of 12 against
            // 6 of 12 for "the language of this message"), and letters of plain ASCII are taken
            // for English; any other script gets the weaker general note.
            let ascii = message.chars().all(|c| !c.is_alphabetic() || c.is_ascii());
            foreign.then(|| {
                if ascii {
                    model_text::reply_note_in(model_text::LANGUAGE_ENGLISH)
                } else {
                    model_text::REPLY_NOTE_SAME_LANGUAGE.to_owned()
                }
            })
        }
    }
}

/// The setting for the message `input`. `/init`, `/review` and `/commit` carry no words of the
/// user, and their instruction is English: left to choose, the model takes it for "the user's
/// latest message". The program then names the language it knows (`known`).
pub(crate) fn language_setting(
    setting: &ReplyLanguage,
    input: &str,
    known: Option<&str>,
) -> ReplyLanguage {
    let chooses = matches!(setting, ReplyLanguage::Auto | ReplyLanguage::Detect);
    match known {
        Some(known) if chooses && crate::prompts::name(input).is_some() => {
            ReplyLanguage::Named(known.to_owned())
        }
        _ => setting.clone(),
    }
}

/// The text sent as the user message: the preamble, an empty line, the user's text, and after
/// another empty line the reply-language note ([`reply_note`]) when there is one.
pub fn compose_user_message(preamble: Option<&str>, user_text: &str, note: Option<&str>) -> String {
    let mut out = match preamble {
        Some(preamble) => format!("{preamble}\n\n{user_text}"),
        None => user_text.to_owned(),
    };
    if let Some(note) = note {
        out.push_str("\n\n");
        out.push_str(note);
    }
    out
}

impl crate::engine::PreambleSource {
    /// The text sent for the user's `input`: the preamble when one is due, the input, and the
    /// reply-language note. Only a session with a built preamble has the `[model]
    /// reply_language` setting; the others (a fixed text or no preamble) get no note. `known`:
    /// the language the user writes in ([`language_setting`]).
    pub(crate) fn compose(
        &self,
        preamble: Option<&str>,
        input: &str,
        known: Option<&str>,
    ) -> String {
        let note = match self {
            Self::Build { facts, .. } => reply_note(
                &language_setting(&facts.reply_language, input, known),
                input,
            ),
            Self::None | Self::Text(_) => None,
        };
        compose_user_message(preamble, input, note.as_deref())
    }
}

/// Replaces `{name}` with its value in one pass: braces in the values (instruction files may
/// contain them) are never substituted, unknown `{…}` stay as they are.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() * 2);
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let found = after.find('}').and_then(|end| {
            let key = &after[..end];
            values
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v, end))
        });
        match found {
            Some((value, end)) => {
                out.push_str(value);
                rest = &after[end + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Each file under a header with its path; the texts together are cut at `max_chars`
/// characters (in file order) and the cut is marked with the number of dropped characters.
pub(crate) fn render_instructions(files: &[InstructionFile], max_chars: usize) -> String {
    if files.is_empty() {
        return model_text::PREAMBLE_NO_INSTRUCTIONS.to_owned();
    }
    let mut out = String::new();
    let mut budget = max_chars;
    for (i, file) in files.iter().enumerate() {
        let later: usize = files[i + 1..].iter().map(|f| f.text.chars().count()).sum();
        let len = file.text.chars().count();
        if budget == 0 {
            out.push_str(&model_text::instructions_cut(len + later));
            break;
        }
        out.push_str(model_text::PREAMBLE_INSTRUCTION_HEADER);
        out.push(' ');
        out.push_str(&file.path.display().to_string());
        if file.kind == InstructionKind::Memory {
            out.push_str(model_text::PREAMBLE_MEMORY);
        }
        out.push('\n');
        if len <= budget {
            out.push_str(&file.text);
            budget -= len;
            out.push_str("\n\n");
        } else {
            let cut = file
                .text
                .char_indices()
                .nth(budget)
                .map_or(file.text.len(), |(idx, _)| idx);
            out.push_str(&file.text[..cut]);
            out.push('\n');
            out.push_str(&model_text::instructions_cut(len - budget + later));
            break;
        }
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn file(path: &str, text: &str) -> InstructionFile {
        InstructionFile {
            path: PathBuf::from(path),
            text: text.to_owned(),
            kind: InstructionKind::Agents,
        }
    }

    /// The lookup without `.workmate` directories.
    fn find_instruction_files(root: &Path, cwd: &Path, user: &Path) -> Vec<InstructionFile> {
        super::find_instruction_files(&InstructionSources {
            project_root: root,
            cwd,
            user_config_dir: user,
            workmate: None,
            protected: &[],
        })
    }

    fn facts() -> PreambleFacts {
        PreambleFacts {
            os: "Linux x86_64".into(),
            shell: "sh (POSIX)".into(),
            cwd: PathBuf::from("/work/proj/src"),
            project_root: PathBuf::from("/work/proj"),
            date: "2026-12-18".into(),
            mode: PermissionMode::AutoEdit,
            confirmations: Confirmations::Normal,
            tools: vec!["read_file".into(), "edit_file".into(), "run_command".into()],
            plan_tool: false,
            onec_roots: Vec::new(),
            sandbox: None,
            checks: false,
            reply_language: ReplyLanguage::Auto,
            workmate: None,
        }
    }

    #[test]
    fn files_are_found_from_the_root_down_to_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let user = base.join("config/naparnik");
        let root = base.join("outer/proj");
        let cwd = root.join("sub/deeper");
        write(&base.join("outer/AGENTS.md"), "above the root");
        write(&root.join("AGENTS.md"), "\u{feff}root agents\n\n");
        write(&root.join("sub/AGENTS.md"), "  \n");
        write(&cwd.join("AGENTS.md"), "deeper agents");
        write(&root.join("other/AGENTS.md"), "sibling, not on the way");

        let found = find_instruction_files(&root, &cwd, &user);
        let got: Vec<(PathBuf, &str)> = found
            .iter()
            .map(|f| (f.path.clone(), f.text.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                (root.join("AGENTS.md"), "root agents"),
                (cwd.join("AGENTS.md"), "deeper agents"),
            ]
        );
    }

    /// `NAPARNIK.md` is read nowhere any more: neither in the config directory nor from the root
    /// down to the cwd; one warning names every such file (each once), none without them.
    #[test]
    fn naparnik_md_is_not_read_and_gives_one_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let user = base.join("config/naparnik");
        let root = base.join("proj");
        let cwd = root.join("sub");
        write(&root.join("AGENTS.md"), "root agents");
        let sources = InstructionSources {
            project_root: &root,
            cwd: &cwd,
            user_config_dir: &user,
            workmate: None,
            protected: &[],
        };
        let quiet = collect_instruction_files(&sources);
        assert!(quiet.warnings.is_empty(), "{:?}", quiet.warnings);

        write(&user.join("NAPARNIK.md"), "MARKER-USER");
        write(&root.join("NAPARNIK.md"), "MARKER-ROOT");
        write(&cwd.join("NAPARNIK.md"), "MARKER-SUB");
        write(&root.join("other/NAPARNIK.md"), "not on the way");
        let found = collect_instruction_files(&sources);
        assert_eq!(found.files, quiet.files);
        let preamble = build_preamble(&facts(), &found.files);
        assert!(!preamble.contains("MARKER"), "{preamble}");
        assert_eq!(
            found.warnings,
            [format!(
                "NAPARNIK.md больше не читается, перенесите правила в AGENTS.md или \
                 .workmate/WORKMATE.md: {}, {}, {}",
                user.join("NAPARNIK.md").display(),
                root.join("NAPARNIK.md").display(),
                cwd.join("NAPARNIK.md").display()
            )]
        );
        // The config directory inside the project: the same file is named once.
        let once = collect_instruction_files(&InstructionSources {
            user_config_dir: &root,
            ..sources
        });
        assert_eq!(once.warnings.len(), 1);
        assert_eq!(once.warnings[0].matches("NAPARNIK.md").count(), 3);
    }

    #[test]
    fn cwd_equal_to_root_and_cwd_outside_root() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let root = base.join("proj");
        let elsewhere = base.join("elsewhere");
        write(&root.join("AGENTS.md"), "root agents");
        write(&elsewhere.join("AGENTS.md"), "not part of the project");
        let no_user = base.join("no-config");

        let at_root = find_instruction_files(&root, &root, &no_user);
        assert_eq!(
            at_root,
            vec![file_at(&root.join("AGENTS.md"), "root agents")]
        );

        let outside = find_instruction_files(&root, &elsewhere, &no_user);
        assert_eq!(outside, at_root);

        let dotted = find_instruction_files(&root, &root.join("../elsewhere"), &no_user);
        assert_eq!(dotted, at_root, "`..` does not lead out of the root");
    }

    fn file_at(path: &Path, text: &str) -> InstructionFile {
        InstructionFile {
            path: path.to_path_buf(),
            text: text.to_owned(),
            kind: InstructionKind::Agents,
        }
    }

    #[test]
    fn instructions_are_cut_at_the_cap_on_a_char_boundary() {
        let files = [
            file("/AGENTS.md", "0123456789"),
            file("/a/AGENTS.md", "жжжжжжжжжж"),
            file("/a/b/AGENTS.md", "12345"),
        ];
        let out = render_instructions(&files, 14);
        assert_eq!(
            out,
            "### File /AGENTS.md\n0123456789\n\n### File /a/AGENTS.md\nжжжж\n\
             [… instructions cut: 11 characters …]"
        );
        // The cap falls exactly at the end of a file: the next files are only counted.
        let out = render_instructions(&files, 10);
        assert!(out.ends_with("0123456789\n\n[… instructions cut: 15 characters …]"));
        assert!(!out.contains("/a/AGENTS.md"), "{out}");
        // Under the cap nothing is marked.
        let out = render_instructions(&files, 25);
        assert!(out.ends_with("### File /a/b/AGENTS.md\n12345"), "{out}");
        assert!(!out.contains("instructions cut"));
    }

    #[test]
    fn preamble_caps_instructions_at_32000_chars() {
        let big = "ж".repeat(INSTRUCTIONS_MAX_CHARS + 1000);
        let preamble = build_preamble(&facts(), &[file("/work/proj/AGENTS.md", &big)]);
        let kept = format!(
            "### File /work/proj/AGENTS.md\n{}\n[… instructions cut: 1000 characters …]\n",
            "ж".repeat(INSTRUCTIONS_MAX_CHARS)
        );
        assert!(preamble.contains(&kept), "the cut is not where expected");
    }

    #[test]
    fn preamble_has_tags_facts_tools_rules_and_files() {
        let files = [
            file("/home/u/.workmate/WORKMATE.md", "Пиши кратко."),
            file(
                "/work/proj/AGENTS.md",
                "Сборка: cargo build. Шаблон {os} не подставляется.",
            ),
        ];
        let p = build_preamble(&facts(), &files);
        assert!(p.starts_with("<naparnik_env>\n"), "{p}");
        assert!(p.ends_with("\n</naparnik_env>"), "{p}");
        for needle in [
            "Linux x86_64",
            "sh (POSIX)",
            "/work/proj/src",
            "/work/proj",
            "2026-12-18",
            "auto-edit",
            model_text::MODE_AUTO_EDIT,
            "read_file, edit_file, run_command",
            "### File /home/u/.workmate/WORKMATE.md\nПиши кратко.",
            "### File /work/proj/AGENTS.md\nСборка: cargo build. Шаблон {os} не подставляется.",
            "Do not ask the user to send files",
            "- Reply in the language of the user's latest message.\n",
            "short summary",
            "check the result by running it",
        ] {
            assert!(p.contains(needle), "no {needle:?} in:\n{p}");
        }
        let before_files = &p[..p.find("### File").unwrap()];
        for placeholder in ["{os}", "{shell}", "{tools}", "{instructions}", "{mode"] {
            assert!(!before_files.contains(placeholder), "{placeholder} left");
        }
    }

    #[test]
    fn preamble_without_files_or_tools() {
        let mut f = facts();
        f.tools.clear();
        f.mode = PermissionMode::Plan;
        let p = build_preamble(&f, &[]);
        assert!(p.contains(&format!("Tools: {}", model_text::PREAMBLE_NO_TOOLS)));
        assert!(p.contains(model_text::PREAMBLE_NO_INSTRUCTIONS));
        assert!(p.contains(model_text::MODE_PLAN));
        assert!(!p.contains("### File") && !p.contains("present_plan"));
        // Only where the tool exists, and only in this mode.
        f.plan_tool = true;
        assert!(build_preamble(&f, &[]).contains(model_text::MODE_PLAN_PRESENT));
        f.mode = PermissionMode::Ask;
        assert!(!build_preamble(&f, &[]).contains("present_plan"));
    }

    /// The whole preamble without and with a 1C root: without one it is exactly the text from
    /// before the 1C section existed; with one, the section sits between the rules and the
    /// instructions, separated by empty lines.
    #[test]
    fn preamble_snapshot_with_and_without_a_1c_root() {
        let without = build_preamble(&facts(), &[]);
        assert_eq!(
            without,
            format!(
                "<naparnik_env>\n{}\n</naparnik_env>",
                TEMPLATE
                    .replace("{os}", "Linux x86_64")
                    .replace("{shell}", "sh (POSIX)")
                    .replace("{cwd}", "/work/proj/src")
                    .replace("{project_root}", "/work/proj")
                    .replace("{date}", "2026-12-18")
                    .replace("{mode}", "auto-edit")
                    .replace("{mode_description}", model_text::MODE_AUTO_EDIT)
                    .replace("{tools}", "read_file, edit_file, run_command")
                    .replace("{instructions}", model_text::PREAMBLE_NO_INSTRUCTIONS)
                    .replace("{reply_language}", model_text::REPLY_IN_USER_LANGUAGE)
                    .replace("\n{onec}{sandbox}{checks}{workmate}\n", "\n\n")
                    .trim()
            )
        );
        assert!(!without.contains("1C"), "{without}");
        assert!(
            without.contains("latest message.\n\nProject instructions"),
            "{without}"
        );

        let mut f = facts();
        f.onec_roots = vec![crate::onec::OnecRoot {
            kind: crate::onec::RootKind::Configuration,
            format: crate::onec::DumpFormat::Edt,
            path: PathBuf::from("DemoConfig"),
            descriptor: PathBuf::from("DemoConfig/src/Configuration/Configuration.mdo"),
            name: "Демо".into(),
            synonym: Some("Демо-конфигурация".into()),
            compatibility_mode: Some("8.3.24".into()),
            platform_version: None,
        }];
        let with = build_preamble(&f, &[]);
        let section = crate::onec::preamble_section(&f.onec_roots).unwrap();
        assert!(
            section.starts_with(
                "1C:Enterprise project. Found:\n- Configuration \"Демо\" (\"Демо-конфигурация\"), \
             EDT project, directory DemoConfig, compatibility 8.3.24\nRules for 1C:\n"
            ),
            "{section}"
        );
        assert_eq!(
            with,
            without.replace(
                "latest message.\n\nProject instructions",
                &format!("latest message.\n\n{section}\n\nProject instructions")
            )
        );
    }

    /// Confirmations off in full-auto: the mode line does not promise a question on dangerous
    /// commands, says that the user's ask rules still ask and does not name `--yolo` (the
    /// switch may come from the setting or the variable); the sandbox section says an
    /// unsandboxed call respects ask rules and attachment checks. In another mode the
    /// switch has no effect.
    #[test]
    fn preamble_mode_text_without_confirmations() {
        let build = |mode: PermissionMode, confirmations: Confirmations| {
            let mut f = facts();
            f.mode = mode;
            f.confirmations = confirmations;
            f.sandbox = Some(PreambleSandbox {
                network: false,
                home_protected: false,
                writes_only: false,
                reads: crate::sandbox::Reads::Everything,
            });
            build_preamble(&f, &[])
        };
        let normal = build(PermissionMode::FullAuto, Confirmations::Normal);
        assert!(
            normal.contains(&format!(
                "- Permission mode: full-auto ({})\n",
                model_text::MODE_FULL_AUTO
            )),
            "{normal}"
        );
        assert!(
            normal.contains("the user decides whether to run it without isolation"),
            "{normal}"
        );
        let yolo = build(PermissionMode::FullAuto, Confirmations::SkipAll);
        assert!(
            yolo.contains(&format!(
                "- Permission mode: full-auto, without confirmations ({})\n",
                model_text::MODE_FULL_AUTO_NO_CONFIRMATIONS
            )),
            "{yolo}"
        );
        let mode_text = model_text::MODE_FULL_AUTO_NO_CONFIRMATIONS;
        assert!(!mode_text.contains("--yolo"), "{mode_text}");
        assert!(!mode_text.contains("nobody is asked"), "{mode_text}");
        assert!(mode_text.contains("ask rules"), "{mode_text}");
        assert!(mode_text.contains("attachment commands"), "{mode_text}");
        assert!(!yolo.contains("need the user's confirmation"), "{yolo}");
        assert!(!yolo.contains("the user decides"), "{yolo}");
        assert!(
            yolo.contains(
                "confirmations are off, so it runs without isolation at once unless it matches \
                 an ask rule of the user"
            ),
            "{yolo}"
        );
        assert_eq!(
            build(PermissionMode::Ask, Confirmations::SkipAll),
            build(PermissionMode::Ask, Confirmations::Normal)
        );
    }

    /// The sandbox section names the .git rules of this OS (on Linux the whole .git is
    /// read-only, and git commands that write it need `unsandboxed: true`) and, when the project
    /// root is at or above the home directory, the read-only home entries.
    #[test]
    fn preamble_sandbox_names_the_git_and_home_rules() {
        let off_net = PreambleSandbox {
            network: false,
            home_protected: false,
            writes_only: false,
            reads: crate::sandbox::Reads::Everything,
        };
        let sandbox_off_net = model_text::preamble_sandbox(off_net, true);
        if cfg!(target_os = "macos") {
            // Every protected entry of a .git is named.
            for entry in crate::sandbox::git::GIT_WRITE_DENY {
                assert!(sandbox_off_net.contains(&format!(" {entry}")), "{entry}");
            }
            assert!(sandbox_off_net.contains("a .git cannot be created, moved or removed"));
            // HEAD is read-only, the commands that move it need unsandboxed.
            assert!(
                sandbox_off_net.contains(
                    "no file named HEAD can be written (.git/HEAD included), so git commands \
                     that move HEAD (git checkout or git switch to another branch, git rebase, \
                     git bisect) need unsandboxed: true"
                ),
                "{sandbox_off_net}"
            );
        } else {
            assert!(
                sandbox_off_net.contains(
                    "an existing .git is read-only as a whole and cannot be moved or removed, so \
                     git commands that write the repository, such as git add, git commit or git \
                     checkout, need unsandboxed: true"
                ),
                "{sandbox_off_net}"
            );
            assert!(
                !sandbox_off_net.contains("cannot be created"),
                "{sandbox_off_net}"
            );
        }
        assert!(!sandbox_off_net.contains(".git/hooks"), "{sandbox_off_net}");
        let narrow = PreambleSandbox {
            reads: crate::sandbox::Reads::Places,
            ..off_net
        };
        let seen = "any other path looks missing";
        assert!(!sandbox_off_net.contains(seen), "{sandbox_off_net}");
        assert!(model_text::preamble_sandbox(narrow, true).contains(seen));
        // The project root at or above the home directory: the read-only home entries, listed.
        let home = model_text::preamble_sandbox(
            PreambleSandbox {
                network: false,
                home_protected: true,
                writes_only: false,
                reads: crate::sandbox::Reads::Everything,
            },
            true,
        );
        assert_eq!(
            home,
            sandbox_off_net.replace(
                "; the network is denied",
                "; a writable directory contains part of the home directory, and there these stay \
                 read-only: ~/.zshrc, ~/.zprofile, ~/.zshenv, ~/.bashrc, ~/.bash_profile, \
                 ~/.profile, ~/.config/fish, ~/Library/LaunchAgents, ~/.config/autostart, \
                 ~/.config/systemd, ~/.gitconfig, ~/.config/git, ~/.ssh, ~/bin, ~/.local/bin, \
                 ~/.cargo/bin, ~/.bash_login, ~/.bash_logout, ~/.zlogin, ~/.zlogout, \
                 ~/.cargo/config.toml, ~/.cargo/config, ~/.gitconfig.local, ~/Library/Python, \
                 ~/.local/lib, ~/.vimrc, ~/.vim, ~/.config/nvim, ~/.emacs, ~/.emacs.el, \
                 ~/.emacs.d, ~/.config/emacs, ~/.tmux.conf, ~/.config/tmux; the network is denied"
            )
        );
    }

    fn assert_sandbox_snapshot_without_network(sandbox_off_net: &str) {
        let scope = if cfg!(target_os = "macos") {
            "anywhere except the system and software directories (/System, /usr, /bin, /sbin, \
             /Library, /Applications, /opt, /etc)"
        } else {
            "inside the project"
        };
        let dirs = if cfg!(target_os = "macos") {
            " The project directory, added directories and the writable directories that contain \
             them cannot be renamed, moved or removed. Commands cannot create .workmate in the \
             project root or in an added directory. Use write_file for project instructions in \
             .workmate/WORKMATE.md. It creates the directory if needed."
        } else {
            ""
        };
        let git = if cfg!(target_os = "macos") {
            "in every .git the files config, config.worktree, commondir and info/attributes and \
             the directories hooks/, modules/, worktrees/, rebase-merge/, rebase-apply/ and \
             sequencer/; a .git cannot be created, moved or removed; no file named HEAD can be \
             written (.git/HEAD included), so git commands that move HEAD (git checkout or git \
             switch to another branch, git rebase, git bisect) need unsandboxed: true, while git \
             status, add, commit, log, diff and stash work; git am needs it too; a directory \
             that holds a file named HEAD (a test repository) cannot be moved and gets the same \
             rules as a .git"
        } else {
            "an existing .git is read-only as a whole and cannot be moved or removed, so git \
             commands that write the repository, such as git add, git commit or git checkout, \
             need unsandboxed: true"
        };
        assert_eq!(
            sandbox_off_net,
            format!(
                "Command sandbox: run_command and the checks after edits run isolated by the OS. \
                 Hidden from them (contents cannot be read or written): files and directories \
                 named .env, .env.*, *.pem, *.key, id_rsa*, id_ed25519* (any letter case) \
                 {scope}; in the home directory ~/.ssh, ~/.aws, ~/.gnupg, ~/.config/gcloud, \
                 ~/.kube, ~/.docker/config.json, ~/.netrc, ~/.npmrc, ~/.cargo/credentials, \
                 ~/.cargo/credentials.toml, ~/.git-credentials, ~/.config/gh, ~/.pypirc, \
                 ~/.pgpass, ~/.vault-token, ~/.azure, ~/.terraform.d, ~/.m2/settings.xml, \
                 ~/.gradle/gradle.properties, ~/.codex, ~/.claude, ~/.config/naparnik, \
                 ~/.zsh_history, ~/.bash_history, ~/Library/Keychains, ~/.password-store, \
                 ~/.config/op, ~/Library/Application Support/Google/Chrome, \
                 ~/.config/google-chrome, ~/Library/Application Support/Microsoft Edge, \
                 ~/.config/microsoft-edge, ~/Library/Application Support/Firefox, \
                 ~/.mozilla/firefox, ~/.config/mozilla/firefox, ~/snap/firefox/common, \
                 ~/.var/app/org.mozilla.firefox; the settings, data and key files of naparnik. \
                 They may write only \
                 inside the project directory, the temp directory and the directories the user \
                 made writable, except project settings, .naparnik/ and git metadata: {git}; the network is \
                 denied.{dirs} If a command really needs more (downloading dependencies, writing \
                 outside the project), call run_command with unsandboxed: true and a short \
                 reason: the user decides whether to run it without isolation. Do not work \
                 around the restrictions in other ways."
            )
        );
    }

    /// The sandbox section only when the sandbox is active, the checks block only with
    /// `[[checks]]`; both between the rules (and the 1C section) and the instructions; without
    /// them the preamble is exactly the one before.
    #[test]
    fn preamble_snapshot_with_and_without_sandbox_and_checks() {
        let plain = build_preamble(&facts(), &[]);
        let around = "latest message.\n\nProject instructions";
        assert!(plain.contains(around), "{plain}");
        assert!(!plain.contains("sandbox"), "{plain}");
        assert!(!plain.contains("check after the edit"), "{plain}");
        let with = |sandbox: Option<PreambleSandbox>, checks: bool| {
            let mut f = facts();
            f.sandbox = sandbox;
            f.checks = checks;
            build_preamble(&f, &[])
        };
        let off_net = PreambleSandbox {
            network: false,
            home_protected: false,
            writes_only: false,
            reads: crate::sandbox::Reads::Everything,
        };
        let sandbox_off_net = model_text::preamble_sandbox(off_net, true);
        assert_sandbox_snapshot_without_network(&sandbox_off_net);
        assert_eq!(
            with(Some(off_net), false),
            plain.replace(
                around,
                &format!("latest message.\n\n{sandbox_off_net}\n\nProject instructions")
            )
        );
        let on_net = PreambleSandbox {
            network: true,
            ..off_net
        };
        let net = with(Some(on_net), false);
        assert!(net.contains("the network is allowed."), "{net}");
        assert!(!net.contains("the network is denied"), "{net}");
        assert_eq!(
            with(None, true),
            plain.replace(
                around,
                &format!(
                    "latest message.\n\n{}\n\nProject instructions",
                    model_text::PREAMBLE_CHECKS
                )
            )
        );
        assert!(model_text::PREAMBLE_CHECKS.contains("--- check after the edit: <command> ---"));
        assert_eq!(
            with(Some(off_net), true),
            plain.replace(
                around,
                &format!(
                    "latest message.\n\n{sandbox_off_net}\n\n{}\n\nProject instructions",
                    model_text::PREAMBLE_CHECKS
                )
            )
        );
    }

    /// An English-only project without instruction files: the preamble has no Cyrillic letter,
    /// in every mode and with the 1C section of an English-named root.
    #[test]
    fn preamble_of_an_english_project_has_no_cyrillic() {
        let cyrillic = |s: &str| s.chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c));
        for mode in PermissionMode::ALL {
            let mut f = facts();
            f.mode = mode;
            let p = build_preamble(&f, &[]);
            assert!(!cyrillic(&p), "{p}");
            f.onec_roots = vec![crate::onec::OnecRoot {
                kind: crate::onec::RootKind::Extension,
                format: crate::onec::DumpFormat::Configurator,
                path: PathBuf::from("ext"),
                descriptor: PathBuf::from("ext/Configuration.xml"),
                name: "Demo".into(),
                synonym: None,
                compatibility_mode: None,
                platform_version: Some("8.3.25".into()),
            }];
            let p = build_preamble(&f, &[]);
            assert!(p.contains("Write BSL code with Russian keywords"), "{p}");
            assert!(!cyrillic(&p), "{p}");
        }
    }

    #[test]
    fn language_detection_table() {
        for (message, expected) in [
            ("исправь ошибку в модуле", Some("Russian")),
            ("fix the bug in the module", Some("English")),
            (
                "почини `fn parse_arguments(raw: &str)` в engine.rs",
                Some("Russian"),
            ),
            (
                "the hook Процедура ПриЗаписи() in Catalogs/Items/ObjectModule.bsl fails on save of the document",
                Some("English"),
            ),
            (
                "```\nfn main() {}\n```\nпочему не собирается?",
                Some("Russian"),
            ),
            ("`ПриЗаписи` fails", Some("English")),
            ("`ПриЗаписи` ok", None),
            ("12345 6789 + 2 = ?", None),
            ("", None),
            ("ok", None),
            ("да", None),
            ("hey", None),
            ("ну да", Some("Russian")),
        ] {
            assert_eq!(detect_language(message), expected, "{message:?}");
        }
    }

    #[test]
    fn reply_language_line_by_setting() {
        let auto = "Reply in the language of the user's latest message.";
        assert_eq!(
            reply_language_line(&ReplyLanguage::Auto, "привет, мир"),
            auto
        );
        assert_eq!(
            reply_language_line(&ReplyLanguage::Detect, "привет, мир"),
            "Reply in Russian unless the user asks otherwise."
        );
        assert_eq!(
            reply_language_line(&ReplyLanguage::Detect, "hello world"),
            "Reply in English unless the user asks otherwise."
        );
        assert_eq!(
            reply_language_line(&ReplyLanguage::Detect, "rfr ltkf"),
            "Reply in Russian unless the user asks otherwise."
        );
        assert_eq!(reply_language_line(&ReplyLanguage::Auto, "rfr ltkf"), auto);
        assert_eq!(reply_language_line(&ReplyLanguage::Detect, "42"), auto);
        assert_eq!(
            reply_language_line(&ReplyLanguage::Named("Russian".into()), "hello"),
            "Reply in Russian unless the user asks otherwise."
        );
        let mut f = facts();
        f.reply_language = ReplyLanguage::Detect;
        let p = build_preamble_for(&f, &[], "добавь тест");
        assert!(
            p.contains("\n- Reply in Russian unless the user asks otherwise.\n"),
            "{p}"
        );
        assert!(!p.contains(auto), "{p}");
        assert!(build_preamble(&f, &[]).contains(auto));
    }

    #[test]
    fn compose_puts_the_preamble_before_the_text() {
        assert_eq!(compose_user_message(None, "исправь", None), "исправь");
        assert_eq!(
            compose_user_message(Some("<naparnik_env>\nx\n</naparnik_env>"), "исправь", None),
            "<naparnik_env>\nx\n</naparnik_env>\n\nисправь"
        );
        assert_eq!(
            compose_user_message(Some("<p>"), "fix it", Some("(note)")),
            "<p>\n\nfix it\n\n(note)"
        );
    }

    /// The note goes with a message that is not Russian, with every message for a named
    /// language, and never with `off`, a Russian message or one too short to tell.
    #[test]
    fn reply_note_by_setting_and_message() {
        let same = Some("(Reply in the language of this message.)".to_owned());
        for setting in [ReplyLanguage::Auto, ReplyLanguage::Detect] {
            assert_eq!(
                reply_note(&setting, "fix the typo in the readme"),
                Some("(Reply in English.)".to_owned())
            );
            assert_eq!(reply_note(&setting, "Erkläre, was ein Commit ist"), same);
            assert_eq!(reply_note(&setting, "исправь опечатку в README"), None);
            assert_eq!(
                reply_note(&setting, "почему падает `assert_eq!(left, right)`?"),
                None
            );
            assert_eq!(reply_note(&setting, "из stdin"), None);
            assert_eq!(
                reply_note(&setting, "fix it, пожалуйста, in the whole project tree"),
                None
            );
            assert_eq!(reply_note(&setting, "ok"), None);
            // Russian typed in the English layout is not English.
            assert_eq!(reply_note(&setting, "tot hfp gjdnjhztv 'rcgthtvtyn"), None);
            assert_eq!(reply_note(&setting, "42"), None);
        }
        assert_eq!(reply_note(&ReplyLanguage::Off, "fix the typo"), None);
        assert_eq!(reply_note(&ReplyLanguage::Off, "rfr ltkf"), None);
        let named = ReplyLanguage::Named("Russian".into());
        assert_eq!(
            reply_note(&ReplyLanguage::Named("English".into()), "rfr ltkf"),
            Some("(Reply in English.)".to_owned())
        );
        assert_eq!(
            reply_note(&named, "fix the typo"),
            Some("(Reply in Russian.)".to_owned())
        );
        assert_eq!(
            reply_note(&named, "исправь"),
            Some("(Reply in Russian.)".to_owned())
        );
    }

    #[test]
    fn fill_substitutes_once_and_keeps_unknown_braces() {
        assert_eq!(
            fill("{a}-{b}-{c}-{a", &[("a", "{b}"), ("b", "2")]),
            "{b}-2-{c}-{a"
        );
    }

    #[test]
    fn dates_from_unix_time() {
        assert_eq!(format_date(0), "1970-01-01");
        assert_eq!(format_date(951_782_400), "2000-02-29");
        assert_eq!(format_date(951_868_799), "2000-02-29");
        assert_eq!(format_date(1_797_634_800), "2026-12-18");
        assert_eq!(format_date(4_102_444_800), "2100-01-01");
    }

    #[test]
    fn detect_fills_system_facts() {
        let f = PreambleFacts::detect(
            Path::new("/p/src"),
            Path::new("/p"),
            PermissionMode::Ask,
            vec!["grep".into()],
        );
        assert!(f.os.contains(std::env::consts::ARCH), "{}", f.os);
        assert_eq!(f.shell, shell_name());
        let d = f.date.as_bytes();
        assert_eq!(d.len(), 10, "{}", f.date);
        assert!(d[4] == b'-' && d[7] == b'-' && f.date[..4].parse::<u32>().unwrap() >= 2026);
        assert_eq!(f.date, today());
        assert_eq!(
            (f.mode, f.tools.as_slice()),
            (PermissionMode::Ask, &["grep".to_owned()][..])
        );
    }
}
