//! `agents/<name>.md`: an agent of the user's own for `run_agent`. A header between `---` lines
//! (`description`, `role`, `tools`; other keys are ignored), then the instructions. The file only
//! narrows its role: a tool the role lacks is refused with a warning. The front end says which
//! roles there are ([`super::LoadOptions::roles`]).

use std::path::{Path, PathBuf};

use globset::Glob;

use super::files::SourceGuard;
use super::{
    AGENTS_DIR, Catalog, Level, SKILLS_LIST_MAX_CHARS, commands, key, model_text, skills, text,
    within,
};
use crate::display::sanitize;

/// The role of a file that names none.
const DEFAULT_ROLE: &str = "research";
/// Words of `/agents <word>`: no agent may have such a name.
const RESERVED: [&str; 3] = ["ask", "run", "free"];
/// The longest instructions of an agent, in characters.
pub const AGENT_MAX_CHARS: usize = 32_000;

/// A role an agent may have and every client tool it can ever give.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRole {
    pub name: &'static str,
    pub tools: Vec<String>,
}

/// An agent from a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentFile {
    /// The file name without `.md`, as written.
    pub name: String,
    pub level: Level,
    pub path: PathBuf,
    /// One line.
    pub description: String,
    /// The name of an [`AgentRole`].
    pub role: &'static str,
    /// The only tools of the role it gets; `None`: all of them.
    pub tools: Option<Vec<String>>,
    pub instructions: String,
}

/// The agents of one `.workmate` directory, in name order. A broken file is skipped with a
/// warning; those of a project that is not trusted are not even read.
pub(super) fn load(
    level: Level,
    dir: &Path,
    guard: &SourceGuard,
    options: (&[AgentRole], bool),
    warnings: &mut Vec<String>,
) -> Vec<AgentFile> {
    let (roles, trusted) = options;
    let dir = dir.join(AGENTS_DIR);
    if level == Level::Project && !trusted {
        if dir.is_dir() {
            warnings.push(text::agents_untrusted(&dir));
        }
        return Vec::new();
    }
    let mut out = Vec::new();
    for file in commands::texts(level, &dir, guard, warnings) {
        match parse(&file.name, &file.text, roles) {
            Ok((agent, refused)) => {
                if !refused.is_empty() {
                    warnings.push(text::agent_tools_refused(&file.path, agent.role, &refused));
                }
                out.push(AgentFile {
                    name: file.name,
                    level,
                    path: file.path,
                    ..agent
                });
            }
            Err(why) => warnings.push(text::problem(&file.path, &why)),
        }
    }
    out
}

/// The agent (without its place) and the entries of `tools` its role lacks.
fn parse(name: &str, raw: &str, roles: &[AgentRole]) -> Result<(AgentFile, Vec<String>), String> {
    if RESERVED.contains(&key(name).as_str()) {
        return Err(text::PROBLEM_AGENT_RESERVED.to_owned());
    }
    let (meta, instructions) = skills::parse(raw)?;
    let value = |key: &str| {
        let found = meta.iter().find(|(k, _)| k == key);
        found.map(|(_, value)| value.as_str())
    };
    let description = value("description").unwrap_or_default().trim().to_owned();
    if description.is_empty() {
        return Err(text::PROBLEM_NO_DESCRIPTION.to_owned());
    }
    if instructions.is_empty() {
        return Err(text::PROBLEM_NO_INSTRUCTIONS.to_owned());
    }
    if instructions.chars().count() > AGENT_MAX_CHARS {
        return Err(text::agent_too_long(AGENT_MAX_CHARS));
    }
    let wanted = value("role").unwrap_or(DEFAULT_ROLE);
    let role = roles
        .iter()
        .find(|role| role.name == wanted)
        .ok_or_else(|| text::agent_role_unknown(wanted))?;
    let (tools, refused) = match value("tools") {
        None => (None, Vec::new()),
        Some(list) => {
            let (tools, refused) = narrow(role, list);
            if tools.is_empty() {
                return Err(text::agent_without_tools(role.name));
            }
            (Some(tools), refused)
        }
    };
    let agent = AgentFile {
        name: String::new(),
        level: Level::User,
        path: PathBuf::new(),
        description,
        role: role.name,
        tools,
        instructions,
    };
    Ok((agent, refused))
}

/// The tools of `role` that `list` (names or globs, `a, b` or `[a, b]`) names, and the entries
/// that name none of them.
fn narrow(role: &AgentRole, list: &str) -> (Vec<String>, Vec<String>) {
    let list = list.trim();
    let list = list
        .strip_prefix('[')
        .and_then(|l| l.strip_suffix(']'))
        .unwrap_or(list);
    let mut tools: Vec<String> = Vec::new();
    let mut refused = Vec::new();
    for entry in list.split(|c: char| c == ',' || c.is_whitespace()) {
        let entry = entry.trim_matches(['"', '\'']);
        if entry.is_empty() {
            continue;
        }
        let glob = Glob::new(entry).map(|glob| glob.compile_matcher());
        let named = |tool: &&String| glob.as_ref().is_ok_and(|glob| glob.is_match(tool));
        let found: Vec<&String> = role.tools.iter().filter(named).collect();
        if found.is_empty() {
            refused.push(entry.to_owned());
        }
        for tool in found {
            if !tools.contains(tool) {
                tools.push(tool.clone());
            }
        }
    }
    (tools, refused)
}

impl Catalog {
    /// The agents from files, sorted by name.
    pub fn agents(&self) -> impl Iterator<Item = &AgentFile> {
        self.agents.values()
    }

    /// The agent `name` (the case of letters does not matter).
    pub fn agent(&self, name: &str) -> Option<&AgentFile> {
        self.agents.get(&key(name))
    }

    /// The agents for the model (English), of the roles `offered` takes, at most
    /// [`super::SKILLS_LIST_MAX_CHARS`] characters; `None`: there is none.
    pub fn agents_section(&self, offered: impl Fn(&str) -> bool) -> Option<String> {
        let agents = self.agents().filter(|agent| offered(agent.role));
        let lines: Vec<String> = agents.map(model_text::agent_line).collect();
        (!lines.is_empty()).then(|| {
            let list = within(&lines, SKILLS_LIST_MAX_CHARS, model_text::more_skills);
            format!("{}{list}", model_text::AGENTS_HEADER)
        })
    }

    /// The agents for the user: how to start them, then name, level, role and description of
    /// each. Empty when there is none.
    pub fn agent_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for agent in self.agents() {
            if out.is_empty() {
                out.push(text::AGENTS.to_owned());
            }
            out.push(format!(
                "  {} ({}, {}) - {}",
                sanitize(&agent.name),
                agent.level.label(),
                agent.role,
                sanitize(&super::clip(&agent.description))
            ));
        }
        out
    }
}

impl AgentFile {
    /// The instructions for the preamble of the agent, marked as the words of the file: every
    /// line of them is quoted, so none can pass for a rule of the program.
    pub fn for_model(&self) -> String {
        model_text::agent_instructions(self)
    }
}
