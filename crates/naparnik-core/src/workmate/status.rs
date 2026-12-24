//! The `.workmate` lines of `/status`, `doctor` and `/help` (Russian, terminal-safe: names and
//! texts from the user's files are sanitized).

use std::collections::BTreeMap;
use std::path::Path;

use super::{Catalog, Level, Shadowed, Skill, agent_skills, clip, clip_to, text};
use crate::display::sanitize;
use crate::preamble::{InstructionFile, InstructionKind};
use crate::server_offers::PromptCommand;

fn shown(path: &Path) -> String {
    sanitize(&path.display().to_string()).into_owned()
}

fn kind_label(kind: InstructionKind) -> String {
    match kind {
        InstructionKind::Workmate(level) => format!("{}, {}", text::KIND_WORKMATE, level.label()),
        InstructionKind::Agents => text::KIND_AGENTS.to_owned(),
        InstructionKind::Memory => crate::rules::text::KIND_MEMORY.to_owned(),
    }
}

/// Characters of the description of an open skill in `/help`: there may be many of them.
const HELP_ABOUT_CHARS: usize = 70;

/// What a [`StatusRow`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// A loaded rule file, or that there is none.
    Rules,
    /// `[workmate] enabled = false`.
    Disabled,
    /// The `.workmate` directory of a level.
    Level(Level),
    Commands,
    /// The skills of `.workmate`.
    Skills,
    /// Those of `.agents/skills` and `.claude/skills`.
    OpenSkills,
    Agents,
    /// A skill names tools naparnik lacks, or its header another name than its directory (a
    /// whole sentence).
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusRow {
    pub kind: RowKind,
    pub value: String,
}

/// A loaded rule file: path, kind, level, size.
pub(crate) fn rule_row(file: &InstructionFile) -> String {
    format!(
        "{} ({}, {} {})",
        shown(&file.path),
        kind_label(file.kind),
        file.text.chars().count(),
        text::CHARS
    )
}

/// The rule files that were loaded (kind, level, path, size), the state of each `.workmate`
/// level, the commands, skills and agents, and the skills that name tools naparnik lacks.
pub fn status_rows(catalog: &Catalog, files: &[InstructionFile]) -> Vec<StatusRow> {
    let mut out = Vec::new();
    let mut row = |kind, value| out.push(StatusRow { kind, value });
    if files.is_empty() {
        row(RowKind::Rules, text::RULES_NONE.to_owned());
    }
    for file in files {
        row(RowKind::Rules, rule_row(file));
    }
    if !catalog.enabled {
        row(RowKind::Disabled, text::DISABLED.to_owned());
        return out;
    }
    for state in &catalog.levels {
        let place = match &state.dir {
            None => text::NOT_GIVEN.to_owned(),
            Some(dir) if state.exists => shown(dir),
            Some(dir) => format!("{} - {}", shown(dir), text::ABSENT),
        };
        row(RowKind::Level(state.level), place);
    }
    let name = |name: &str, level: Level| format!("/{} ({})", sanitize(name), level.label());
    let commands: Vec<String> = catalog.commands().map(|c| name(&c.name, c.level)).collect();
    if !commands.is_empty() {
        row(RowKind::Commands, commands.join(", "));
    }
    let skills: Vec<String> = skills_of(catalog, false)
        .map(|s| format!("/{} ({})", sanitize(&s.id), place(s)))
        .collect();
    if !skills.is_empty() {
        row(RowKind::Skills, skills.join(", "));
    }
    if let Some(counts) = open_counts(catalog) {
        row(RowKind::OpenSkills, counts);
    }
    let agents: Vec<String> = catalog
        .agents()
        .map(|a| format!("{} ({}, {})", sanitize(&a.name), a.level.label(), a.role))
        .collect();
    if !agents.is_empty() {
        row(RowKind::Agents, agents.join(", "));
    }
    let notes = catalog.skills().filter_map(|s| catalog.tool_note(s));
    for note in notes.chain(catalog.skills().filter_map(agent_skills::name_note)) {
        row(RowKind::Note, note);
    }
    out
}

/// [`status_rows`] as the lines of `doctor`.
pub fn status_lines(catalog: &Catalog, files: &[InstructionFile]) -> Vec<String> {
    let rows = status_rows(catalog, files).into_iter();
    rows.map(|StatusRow { kind, value }| match kind {
        RowKind::Rules => format!("{}: {value}", text::RULES),
        RowKind::Disabled => format!(".workmate: {value}"),
        RowKind::Level(level) => format!(".workmate ({}): {value}", level.label()),
        RowKind::Commands => format!("{} {value}", text::COMMANDS),
        RowKind::Skills => format!("{} {value}", text::SKILLS),
        RowKind::OpenSkills => format!("{} {value}", text::OPEN_SKILLS),
        RowKind::Agents => format!("{} {value}", text::AGENTS_ROW),
        RowKind::Note => value,
    })
    .collect()
}

fn skills_of(catalog: &Catalog, open: bool) -> impl Iterator<Item = &Skill> {
    catalog.skills().filter(move |s| s.source.is_open() == open)
}

/// How many open skills each directory gave; there are too many to name them in one row.
fn open_counts(catalog: &Catalog) -> Option<String> {
    let mut counts: BTreeMap<(Level, &str), usize> = BTreeMap::new();
    for skill in skills_of(catalog, true) {
        *counts.entry((skill.level, skill.source.dir())).or_default() += 1;
    }
    let rows: Vec<String> = counts
        .into_iter()
        .map(|((level, dir), found)| format!("{}, {dir}: {found}", level.label()))
        .collect();
    (!rows.is_empty()).then(|| rows.join("; "))
}

/// Whose skill it is; of an open one also the directory.
fn place(skill: &Skill) -> String {
    if skill.source.is_open() {
        format!("{}, {}", skill.level.label(), skill.source.dir())
    } else {
        skill.level.label().to_owned()
    }
}

/// `/name (place) about`, a line of `/help`.
fn help_line(name: &str, place: &str, about: &str) -> String {
    let usage = format!("/{}", sanitize(name));
    let line = format!("  {usage:<21} ({place}) {}", sanitize(about));
    line.trim_end().to_owned()
}

fn skill_lines(catalog: &Catalog, open: bool) -> Vec<String> {
    let mut out = Vec::new();
    for skill in skills_of(catalog, open) {
        let about = match skill.description().lines().next() {
            Some(first) if open => clip_to(first, HELP_ABOUT_CHARS),
            Some(first) => format!("{} - {}", clip(skill.title()), clip(first)),
            None => clip(skill.title()),
        };
        out.push(help_line(&skill.id, &place(skill), &about));
    }
    out
}

/// The prompts of the MCP servers after their title; nothing without any.
fn prompt_lines(catalog: &Catalog) -> Vec<String> {
    let line = |prompt: PromptCommand| {
        let usage = format!("/{} {}", prompt.name, prompt.args);
        let line = format!("  {:<21} {}", usage.trim_end(), clip(&prompt.about));
        line.trim_end().to_owned()
    };
    let mut lines: Vec<String> = catalog.prompts().into_iter().map(line).collect();
    if !lines.is_empty() {
        lines.insert(0, text::SERVER_PROMPTS.to_owned());
    }
    lines
}

/// Why `entry` cannot be invoked.
fn shadowed_by(catalog: &Catalog, entry: &Shadowed) -> String {
    if !entry.skill || crate::slash::is_builtin(&entry.name.to_lowercase()) {
        return text::SHADOWED_BY_BUILTIN.to_owned();
    }
    match catalog.skill(&entry.name) {
        Some(winner) => text::shadowed_by_skill(&winner.path),
        None => text::SHADOWED_BY_COMMAND.to_owned(),
    }
}

/// The `/help` part after the built-in commands: each command with its level and the first line
/// of its file, each skill with its title and description, the agents, the prompts of MCP servers,
/// then the entries that
/// cannot be invoked. Empty when there is nothing.
pub fn help_lines(catalog: &Catalog) -> Vec<String> {
    let mut out = Vec::new();
    if catalog.commands().next().is_some() {
        out.push(text::COMMANDS.to_owned());
        for command in catalog.commands() {
            let first = command.text.lines().map(str::trim).find(|l| !l.is_empty());
            out.push(help_line(
                &command.name,
                command.level.label(),
                &clip(first.unwrap_or_default()),
            ));
        }
    }
    for (title, usage, open) in [
        (text::SKILLS, text::SKILL_PARAMS, false),
        (text::OPEN_SKILLS, text::OPEN_SKILLS_USAGE, true),
    ] {
        let lines = skill_lines(catalog, open);
        if !lines.is_empty() {
            out.push(format!("{title} ({usage})"));
            out.extend(lines);
        }
    }
    out.extend(catalog.agent_lines());
    out.extend(prompt_lines(catalog));
    for entry in &catalog.shadowed {
        out.push(format!(
            "{} - {} ({})",
            help_line(&entry.name, entry.level.label(), ""),
            shadowed_by(catalog, entry),
            shown(&entry.path)
        ));
    }
    out
}
