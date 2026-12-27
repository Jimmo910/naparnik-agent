//! The `.workmate` directories, for compatibility with the files that users of the EDT Naparnik
//! plugin already have: rules (`WORKMATE.md`), slash commands (`commands/<name>.md`) and skills
//! (`skills/<id>/SKILL.md`);
//! naparnik's own addition: agents (`agents/<name>.md`, [`AgentFile`]). Beside them the catalog
//! holds the skills in the open format Agent Skills from other directories (`agent_skills.rs`) and
//! knows the prompts of the MCP servers (`server_prompts.rs`), which are commands too.
//!
//! Three levels, each optional, read once at session start: the user's (`~/.workmate`), the
//! workspace's (only when one is given) and the project's (`<project root>/.workmate`). For the
//! same command or skill name the more specific level wins, the whole file. The program never
//! creates or changes anything inside a `.workmate` directory; a missing directory, a missing
//! `commands` or `skills` subdirectory, an empty or broken file are never fatal: one warning per
//! broken item at most.
//!
//! Loading takes every directory as a parameter (no environment reads, no globals), so tests
//! run against temporary directories. The rules files go into the preamble through
//! [`crate::preamble::find_instruction_files`]; commands and skills are looked up by the shared
//! slash parser ([`crate::slash::parse_with`]) and expanded here ([`Catalog::expand`]).

mod agent_skills;
mod agents;
mod aliases;
mod commands;
mod files;
mod header;
mod model_text;
mod server_prompts;
mod skills;
mod status;
mod text;
mod tool;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_agent_skills;
#[cfg(test)]
mod tests_agents;
#[cfg(test)]
mod tests_edges;
#[cfg(test)]
mod tests_links;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::names::key;
use crate::server_offers::ServerOffers;

pub use agent_skills::{Source, project_open_skills};
pub use agents::{AGENT_MAX_CHARS, AgentFile, AgentRole};
pub use aliases::{ALIASES, Alias, alias_line, naparnik_tool};
pub use commands::expand_arguments;
pub use files::SourceGuard;
pub use skills::{Part, Skill, ToolRef, parse_params};
pub(crate) use status::rule_row;
pub use status::{RowKind, StatusRow, help_lines, status_lines, status_rows};
pub use tool::SkillTool;

/// The directory name.
pub const DIR: &str = ".workmate";
/// The rules file inside a `.workmate` directory.
pub const RULES_FILE: &str = "WORKMATE.md";
pub const COMMANDS_DIR: &str = "commands";
pub const SKILLS_DIR: &str = "skills";
pub const AGENTS_DIR: &str = "agents";
pub const SKILL_FILE: &str = "SKILL.md";
/// Characters of a list of skills or agents for the model at most; the rest is "and N more".
pub const SKILLS_LIST_MAX_CHARS: usize = 2000;
/// The same for the list of skills that holds open ones (of the format Agent Skills).
pub const OPEN_SKILLS_LIST_MAX_CHARS: usize = 8000;
/// Characters of one line from the user's files shown in a list at most (a skill's description
/// in the preamble and in `/help`, a command's first line in `/help`, the first line of an
/// expansion in the transcript); a longer line is cut and ends with "…".
pub const LINE_MAX_CHARS: usize = 200;

/// `line` cut to [`LINE_MAX_CHARS`] characters ("…" marks the cut).
pub fn clip(line: &str) -> String {
    clip_to(line, LINE_MAX_CHARS)
}

fn clip_to(line: &str, max: usize) -> String {
    match line.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    }
}

/// `lines` within `max` characters, each after a line break; `more` counts the rest.
fn within(lines: &[String], max: usize, more: fn(usize) -> String) -> String {
    let mut out = String::new();
    let mut used = 0;
    for (shown, line) in lines.iter().enumerate() {
        used += line.chars().count();
        out.push('\n');
        if used > max {
            out.push_str(&more(lines.len() - shown));
            break;
        }
        out.push_str(line);
    }
    out
}

/// Where a `.workmate` directory is, from the most general to the most specific.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    User,
    Workspace,
    Project,
}

impl Level {
    pub const ALL: [Self; 3] = [Self::User, Self::Workspace, Self::Project];

    /// The level's name on screen.
    pub fn label(self) -> &'static str {
        match self {
            Self::User => text::LEVEL_USER,
            Self::Workspace => text::LEVEL_WORKSPACE,
            Self::Project => text::LEVEL_PROJECT,
        }
    }
}

/// The directories that CONTAIN the `.workmate` directories.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Locations {
    /// The home directory of the OS user; `None` when unknown.
    pub user: Option<PathBuf>,
    /// The workspace, when given.
    pub workspace: Option<PathBuf>,
    /// The project root.
    pub project: PathBuf,
}

impl Locations {
    /// The `.workmate` directory of `level`, if that level has a base directory.
    pub fn dir(&self, level: Level) -> Option<PathBuf> {
        let base = match level {
            Level::User => self.user.as_deref()?,
            Level::Workspace => self.workspace.as_deref()?,
            Level::Project => self.project.as_path(),
        };
        Some(base.join(DIR))
    }
}

/// The home directory of the OS user (`~`, `%USERPROFILE%`), where the user's `.workmate` is.
/// The front end passes it in; nothing in this module looks it up by itself.
pub fn home_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf())
}

/// What [`Catalog::load`] needs besides the directories.
#[derive(Debug, Clone, Default)]
pub struct LoadOptions {
    /// `[workmate] enabled`.
    pub enabled: bool,
    /// The project is trusted: `!tool(...)` of a project-level skill may run a tool, and the
    /// agents of the project count.
    pub project_trusted: bool,
    /// Names of the client tools of the session (the alias table maps only to these).
    pub tools: Vec<String>,
    /// `${working_directory}` of skills.
    pub cwd: PathBuf,
    /// The roles agents from files may have; a file with another role is skipped.
    pub roles: Vec<AgentRole>,
    /// What the session's path guard denies besides the secret file names: such a file is not
    /// read.
    pub protected: Vec<PathBuf>,
}

/// A slash command from a `commands/<name>.md` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandFile {
    /// The file name without `.md`, as written.
    pub name: String,
    pub level: Level,
    pub path: PathBuf,
    pub text: String,
}

/// An entry that cannot be invoked: a built-in command (or a workmate command, for a skill)
/// has its name, or a skill that comes before it when one of the two is an open one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadowed {
    /// `/name` as written in the file name or the skill directory.
    pub name: String,
    pub level: Level,
    pub path: PathBuf,
    /// A skill (otherwise a command file).
    pub skill: bool,
}

impl Shadowed {
    fn skill(skill: Skill) -> Self {
        Self {
            name: skill.id,
            level: skill.level,
            path: skill.path,
            skill: true,
        }
    }
}

/// The state of one level for `/status` and `doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelState {
    pub level: Level,
    /// `None`: the level has no base directory (the workspace was not given).
    pub dir: Option<PathBuf>,
    pub exists: bool,
}

/// Everything read from the `.workmate` directories of a session.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub enabled: bool,
    pub levels: Vec<LevelState>,
    /// The commands that can be invoked, by name (case-insensitive key).
    commands: BTreeMap<String, CommandFile>,
    /// The skills that can be invoked, by id (case-insensitive key).
    skills: BTreeMap<String, Skill>,
    /// The agents, by name (case-insensitive key).
    agents: BTreeMap<String, AgentFile>,
    pub shadowed: Vec<Shadowed>,
    /// One line per problem found while loading.
    pub warnings: Vec<String>,
    project_trusted: bool,
    tools: Vec<String>,
    cwd: PathBuf,
    project: PathBuf,
    /// The prompts of the MCP servers ([`Catalog::with_offers`]).
    offers: Option<Arc<dyn ServerOffers>>,
}

/// A workmate command or skill, or a prompt of an MCP server, invoked by `/name args`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    /// The name as typed (without the slash).
    pub name: String,
    /// The text after the name, trimmed.
    pub args: String,
}

/// What an invocation becomes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expansion {
    /// The parts of the message: text and tool results to fill in ([`Part::Tool`]).
    pub parts: Vec<Part>,
    /// Problems to show to the user (a `!tool` that was not run).
    pub warnings: Vec<String>,
}

impl Expansion {
    /// The tools to run before sending, in order.
    pub fn tool_calls(&self) -> Vec<&ToolRef> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Tool(call) => Some(call),
                Part::Text(_) => None,
            })
            .collect()
    }

    /// The message with the tool results (`results[i]` for the i-th tool call) filled in; a
    /// missing result becomes the note that the tool was not run.
    pub fn render(&self, results: &[String]) -> String {
        let mut out = String::new();
        let mut next = results.iter();
        for part in &self.parts {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Tool(call) => match next.next() {
                    Some(result) => out.push_str(result),
                    None => out.push_str(&model_text::tool_not_run(&call.name)),
                },
            }
        }
        out
    }

    /// The message when no tool runs (every tool part becomes a note).
    pub fn text(&self) -> String {
        self.render(&[])
    }

    /// The first non-empty line of the expansion, for the transcript (a tool call shows as
    /// `[name]`).
    pub fn first_line(&self) -> String {
        let text: String = self
            .parts
            .iter()
            .map(|p| match p {
                Part::Text(text) => text.clone(),
                Part::Tool(call) => format!("[{}]", call.name),
            })
            .collect();
        clip(
            text.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or_default(),
        )
    }
}

/// Why an invocation cannot be sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExpandError {
    #[error("{}", text::unknown(.0))]
    Unknown(String),
    #[error("{}", text::missing_variables(.skill, .names))]
    MissingVariables { skill: String, names: Vec<String> },
    /// A piece before ` -- ` (or of `--params`) that is not `key=value`.
    #[error("{}", text::bad_params(.skill, .piece))]
    BadParams { skill: String, piece: String },
}

impl Catalog {
    /// Reads the `.workmate` directories of `locations`. Never fails: problems become
    /// [`Catalog::warnings`]. With `enabled == false` nothing is read.
    pub fn load(locations: &Locations, options: LoadOptions) -> Self {
        let mut catalog = Self {
            enabled: options.enabled,
            project_trusted: options.project_trusted,
            tools: options.tools,
            cwd: options.cwd,
            project: locations.project.clone(),
            ..Self::default()
        };
        if !catalog.enabled {
            return catalog;
        }
        let guard = SourceGuard::new(&locations.project, &options.protected);
        for level in Level::ALL {
            let dir = locations.dir(level);
            let exists = dir.as_deref().is_some_and(Path::is_dir);
            catalog.levels.push(LevelState {
                level,
                dir: dir.clone(),
                exists,
            });
            // Of one level the skills of `.workmate` come after the open ones and win.
            let trusted = options.project_trusted;
            for skill in
                agent_skills::load(level, locations, &guard, trusted, &mut catalog.warnings)
            {
                catalog.add_skill(skill);
            }
            if let Some(dir) = dir.filter(|_| exists) {
                catalog.add_level(level, &dir, &guard, &options.roles);
            }
        }
        catalog.shadow_skills();
        catalog.warn_taken_names();
        catalog
    }

    /// The commands, skills and agents of the `.workmate` directory `dir`.
    fn add_level(&mut self, level: Level, dir: &Path, guard: &SourceGuard, roles: &[AgentRole]) {
        // A project `.workmate` that is a link out of the project: one warning for it all.
        if level == Level::Project
            && let Some(refused) = guard.refusal(dir, true)
        {
            self.warnings.push(refused);
            return;
        }
        for file in commands::load(level, dir, guard, &mut self.warnings) {
            self.add_command(file);
        }
        for skill in skills::load(level, dir, guard, &mut self.warnings) {
            self.add_skill(skill);
        }
        let options = (roles, self.project_trusted);
        for agent in agents::load(level, dir, guard, options, &mut self.warnings) {
            self.agents.insert(key(&agent.name), agent);
        }
    }

    fn add_command(&mut self, file: CommandFile) {
        let key = key(&file.name);
        if crate::slash::is_builtin(&key) {
            self.shadowed.push(Shadowed {
                name: file.name,
                level: file.level,
                path: file.path,
                skill: false,
            });
            return;
        }
        // A later level is more specific: it replaces the whole file.
        self.commands.insert(key, file);
    }

    fn add_skill(&mut self, skill: Skill) {
        let key = key(&skill.id);
        if crate::slash::is_builtin(&key) {
            self.shadowed.push(Shadowed::skill(skill));
            return;
        }
        let (open, path) = (skill.source.is_open(), skill.path.clone());
        let Some(old) = self.skills.insert(key, skill) else {
            return;
        };
        // Between `.workmate` levels this is as usual; one file found twice (a link from
        // `.claude/skills` to `.agents/skills`) is not a loss either.
        if (open || old.source.is_open()) && !same_file(&old.path, &path) {
            self.shadowed.push(Shadowed::skill(old));
        }
    }

    /// A skill and a command with the same name: the command wins.
    fn shadow_skills(&mut self) {
        let names: Vec<String> = self
            .skills
            .keys()
            .filter(|k| self.commands.contains_key(*k))
            .cloned()
            .collect();
        for name in names {
            if let Some(skill) = self.skills.remove(&name) {
                self.shadowed.push(Shadowed::skill(skill));
            }
        }
    }

    /// The note for a skill that names a Workmate tool naparnik does not have, if it does.
    /// Not a loading problem: shown by `doctor`, `/status` and when the skill is invoked.
    pub fn tool_note(&self, skill: &Skill) -> Option<String> {
        let missing = self.missing_tools(skill);
        (!missing.is_empty())
            .then(|| text::skill_names_unavailable(&skill.id, &skill.path, &missing))
    }

    /// The Workmate tools `skill` names and naparnik does not have.
    /// None for an open skill: it knows nothing of Workmate.
    pub fn missing_tools(&self, skill: &Skill) -> Vec<&'static str> {
        if skill.source.is_open() {
            return Vec::new();
        }
        aliases::unavailable_in(&skill.body, &self.tools)
    }

    /// The commands that can be invoked, sorted by name.
    pub fn commands(&self) -> impl Iterator<Item = &CommandFile> {
        self.commands.values()
    }

    /// The skills that can be invoked, sorted by id.
    pub fn skills(&self) -> impl Iterator<Item = &Skill> {
        self.skills.values()
    }

    /// The model has a skill to call.
    pub fn has_skills(&self) -> bool {
        self.skills().any(Skill::for_model)
    }

    /// Nothing to invoke and nothing to show.
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
            && self.skills.is_empty()
            && self.agents.is_empty()
            && self.shadowed.is_empty()
    }

    /// `/name` is a workmate command or skill (the case of letters does not matter).
    pub fn knows(&self, name: &str) -> bool {
        let key = key(name);
        self.commands.contains_key(&key) || self.skills.contains_key(&key)
    }

    pub fn skill(&self, id: &str) -> Option<&Skill> {
        self.skills.get(&key(id))
    }

    /// The message for `/name args`: a command's text with `{{ARGUMENTS}}` filled in, or a
    /// skill's body with its `${variables}` filled in, followed by the rest of the message (an
    /// open skill has its own rules, `agent_skills.rs`).
    pub fn expand(&self, call: &Invocation) -> Result<Expansion, ExpandError> {
        let key = key(&call.name);
        if let Some(file) = self.commands.get(&key) {
            return Ok(Expansion {
                parts: vec![Part::Text(expand_arguments(&file.text, &call.args))],
                warnings: Vec::new(),
            });
        }
        let skill = self
            .skills
            .get(&key)
            .ok_or_else(|| ExpandError::Unknown(call.name.clone()))?;
        if skill.source.is_open() {
            return Ok(agent_skills::expand(skill, &call.args));
        }
        self.expand_workmate_skill(skill, &call.args, None)
    }

    /// A user invocation of a Workmate skill. With explicit `--params`, `args` is the task
    /// alone and any ` -- ` in a value is literal. Slash commands supply a single argument line.
    pub fn expand_workmate_skill(
        &self,
        skill: &Skill,
        args: &str,
        params: Option<&str>,
    ) -> Result<Expansion, ExpandError> {
        let (params, rest) = match params {
            Some(text) => skills::pairs(text).map(|pairs| (pairs, args.to_owned())),
            None => parse_params(args),
        }
        .map_err(|piece| ExpandError::BadParams {
            skill: skill.id.clone(),
            piece,
        })?;
        let mut expansion = self.expand_skill(skill, &params, &rest, true)?;
        expansion.warnings.splice(0..0, self.tool_note(skill));
        Ok(expansion)
    }

    /// A skill with `params`; `rest` follows the body after an empty line. `run_tools`: `!tool`
    /// placeholders become [`Part::Tool`] where allowed (the user's invocation); otherwise
    /// (the model's `skill` tool) a hint to call the mapped tool.
    pub fn expand_skill(
        &self,
        skill: &Skill,
        params: &BTreeMap<String, String>,
        rest: &str,
        run_tools: bool,
    ) -> Result<Expansion, ExpandError> {
        let mut vars = self.builtin_vars();
        vars.extend(params.iter().map(|(k, v)| (k.clone(), v.clone())));
        let trusted = skill.level != Level::Project || self.project_trusted;
        // The body is split at its own `!tool` calls first and the values filled in after, so a
        // value never becomes a call.
        let mut expansion = skills::split_tools(skill, &vars, &self.tools, trusted, run_tools)
            .map_err(|names| ExpandError::MissingVariables {
                skill: skill.id.clone(),
                names,
            })?;
        if !rest.trim().is_empty() {
            expansion
                .parts
                .push(Part::Text(format!("\n\n{}", rest.trim())));
        }
        Ok(expansion)
    }

    /// `${working_directory}` and `${projectName}`.
    fn builtin_vars(&self) -> BTreeMap<String, String> {
        let project_name = self
            .project
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        BTreeMap::from([
            (
                "working_directory".to_owned(),
                self.cwd.display().to_string(),
            ),
            ("projectName".to_owned(), project_name),
        ])
    }

    /// The section of the preamble (English): the skills (id and description, at most
    /// [`SKILLS_LIST_MAX_CHARS`], with open ones [`OPEN_SKILLS_LIST_MAX_CHARS`]) and the tool
    /// name mapping; `None` without commands and skills for the model.
    pub fn preamble_section(&self) -> Option<String> {
        if self.commands.is_empty() && !self.has_skills() {
            return None;
        }
        let mut out = String::new();
        if self.has_skills() {
            let (header, lines, max) = self.skill_list();
            out.push_str(header);
            out.push_str(&within(&lines, max, model_text::more_skills));
            out.push('\n');
        }
        out.push_str(&alias_line(&self.tools));
        Some(out)
    }

    /// The header, the lines and the size of the list of skills in the preamble.
    fn skill_list(&self) -> (&'static str, Vec<String>, usize) {
        let skills: Vec<&Skill> = self.skills().filter(|s| s.for_model()).collect();
        if skills.iter().any(|s| s.source.is_open()) {
            return (
                model_text::ALL_SKILLS_HEADER,
                agent_skills::lines(&skills),
                OPEN_SKILLS_LIST_MAX_CHARS,
            );
        }
        let line = |skill: &&Skill| model_text::skill_line(&skill.id, skill.description());
        let lines = skills.iter().map(line).collect();
        (model_text::SKILLS_HEADER, lines, SKILLS_LIST_MAX_CHARS)
    }
}

/// The note for the model and the warning for the user when the permission policy would ask
/// about (or refuses) the tool of a `!tool(...)` call: it is not run.
pub fn tool_refused(tool: &str) -> (String, String) {
    (model_text::tool_refused(tool), text::tool_refused(tool))
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}
