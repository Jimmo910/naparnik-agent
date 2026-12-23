//! Skills in the open format Agent Skills (agentskills.io/specification): `<name>/SKILL.md` in
//! `.agents/skills` and `.claude/skills` of the project (only when it is trusted) and in
//! `~/.agents/skills`. `~/.claude` is closed for commands ([`crate::sandbox::policy`]), so the
//! scripts of its skills could not run: it is not read.
//!
//! They differ from the skills of `.workmate`: of the placeholders only `${CLAUDE_SKILL_DIR}`
//! and `$ARGUMENTS` are filled in, nothing in the text runs, and the model is told where the
//! skill's directory is. The header gives no rights (`allowed-tools` is not read);
//! `disable-model-invocation: true` keeps a skill from the model, not from the user.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::files::{self, SourceGuard};
use super::skills::{Meta, Part, Skill};
use super::{
    Catalog, Expansion, Level, Locations, OPEN_SKILLS_LIST_MAX_CHARS, SKILL_FILE, SKILLS_DIR,
    clip_to, commands, header, model_text, text,
};
use crate::display::{sanitize, strip};
use crate::names::nfc;

const DIR_VARIABLE: &str = "${CLAUDE_SKILL_DIR}";
const ARGUMENTS_VARIABLE: &str = "$ARGUMENTS";
/// A description cut shorter than this says nothing: the list gives the names alone.
const DESCRIPTION_MIN_CHARS: usize = 20;
const DESCRIPTION_KEY: &str = "description";
const USER_ONLY_KEY: &str = "disable-model-invocation";
/// The header name when it is not the name of the directory (no header key has a colon).
const OTHER_NAME_KEY: &str = "name:other";
/// The directories of a project, in the order they are read.
const SOURCES: [Source; 2] = [Source::Claude, Source::Agents];

/// Whose format a skill has and where it was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `.workmate/skills`.
    Workmate,
    /// `.agents/skills`.
    Agents,
    /// `.claude/skills`.
    Claude,
}

impl Source {
    /// The skill has the open format Agent Skills.
    pub fn is_open(self) -> bool {
        self != Self::Workmate
    }

    pub(super) fn dir(self) -> &'static str {
        match self {
            Self::Workmate => super::DIR,
            Self::Agents => ".agents",
            Self::Claude => ".claude",
        }
    }
}

/// The open skills of `level`, the ones that win at equal names last. A broken one, or one
/// `guard` refuses, is skipped with a warning.
pub(super) fn load(
    level: Level,
    locations: &Locations,
    guard: &SourceGuard,
    trusted: bool,
    warnings: &mut Vec<String>,
) -> Vec<Skill> {
    let base = match level {
        Level::User => locations.user.as_deref(),
        Level::Workspace => None,
        Level::Project => Some(locations.project.as_path()),
    };
    let Some(base) = base else {
        return Vec::new();
    };
    let project = level == Level::Project;
    let mut out = Vec::new();
    for source in SOURCES {
        let root = base.join(source.dir()).join(SKILLS_DIR);
        // `~/.claude/skills` is not read, not even to say so.
        if !root.is_dir() || (source == Source::Claude && !project) {
            continue;
        }
        if project && !trusted {
            warnings.push(text::open_skills_untrusted(&root));
        } else if let Some(why) = guard.problem(&root, project) {
            warnings.push(text::open_skill_problem(&root, why));
        } else {
            out.extend(load_root(&root, (level, source), guard, warnings));
        }
    }
    out
}

/// The skills of one `skills` directory, in the order of the directory names.
fn load_root(
    root: &Path,
    (level, source): (Level, Source),
    guard: &SourceGuard,
    warnings: &mut Vec<String>,
) -> Vec<Skill> {
    let mut out = Vec::new();
    for dir in files::entries(root, warnings) {
        let path = dir.join(SKILL_FILE);
        if !path.is_file() {
            continue;
        }
        match read(&dir, &path, guard, level == Level::Project) {
            Ok((id, meta, body)) => out.push(Skill {
                id,
                level,
                source,
                path,
                meta,
                body,
                tools: Default::default(),
            }),
            Err(why) => warnings.push(text::open_skill_problem(&path, &why)),
        }
    }
    out
}

/// The name, the description (as the only key) and the body of a skill.
fn read(
    dir: &Path,
    path: &Path,
    guard: &SourceGuard,
    project: bool,
) -> Result<(String, Meta, String), String> {
    let refused = guard
        .problem(dir, project)
        .or_else(|| guard.problem(path, project));
    if let Some(why) = refused {
        return Err(why.to_owned());
    }
    let raw = files::read_text(path).map_err(|p| p.describe())?;
    let (front, body) = header::read(&raw)?;
    let value = |wanted: &str| front.iter().find(|(key, _)| key == wanted).map(|(_, v)| v);
    let name = value("name").map(String::as_str);
    let dir_name = files::name_of(dir);
    let id = name
        .into_iter()
        .chain(dir_name)
        .find(|name| commands::valid_name(name))
        .ok_or(text::PROBLEM_BAD_NAME)?
        .to_owned();
    let description = value(DESCRIPTION_KEY)
        .map(String::as_str)
        .map(clean)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| text::PROBLEM_NO_SKILL_DESCRIPTION.to_owned())?;
    let mut meta = vec![(DESCRIPTION_KEY.to_owned(), description)];
    if let Some(user_only) = value(USER_ONLY_KEY) {
        meta.push((USER_ONLY_KEY.to_owned(), user_only.clone()));
    }
    if let Some(other) = name.filter(|name| Some(nfc(name)) != dir_name.map(nfc)) {
        meta.push((OTHER_NAME_KEY.to_owned(), other.to_owned()));
    }
    Ok((id, meta, body))
}

fn clean(text: &str) -> String {
    strip(text).trim().to_owned()
}

impl Skill {
    /// The model may see and call it.
    pub fn for_model(&self) -> bool {
        let kept = |value: &str| value.eq_ignore_ascii_case("true");
        !(self.source.is_open() && self.meta(USER_ONLY_KEY).is_some_and(kept))
    }
}

/// The line of `/status all` for a skill whose header and directory name differ.
pub(super) fn name_note(skill: &Skill) -> Option<String> {
    let header = skill.meta(OTHER_NAME_KEY)?;
    Some(if header == skill.id {
        text::name_from_header(&skill.path, &skill.id)
    } else {
        text::name_from_dir(&skill.path, &skill.id)
    })
}

/// The open skills of the project at `project` by directory, counted without reading them.
pub fn project_open_skills(project: &Path) -> Vec<(String, usize)> {
    let count = |source: Source| {
        let root = project.join(source.dir()).join(SKILLS_DIR);
        let dirs = files::entries(&root, &mut Vec::new());
        let found = dirs.iter().filter(|dir| dir.join(SKILL_FILE).is_file());
        (format!("{}/{SKILLS_DIR}", source.dir()), found.count())
    };
    SOURCES
        .into_iter()
        .map(count)
        .filter(|(_, found)| *found > 0)
        .collect()
}

impl Catalog {
    /// The directories of the user's loaded open skills: their files are read without a
    /// question ([`crate::permissions::PermissionPolicy::with_skill_dirs`]).
    pub fn user_skill_dirs(&self) -> Vec<PathBuf> {
        self.skills()
            .filter(|s| s.source.is_open() && s.level == Level::User)
            .filter_map(|s| s.path.parent().map(Path::to_path_buf))
            .collect()
    }

    /// One warning for the names of the user's skills that skills of the project took.
    pub(super) fn warn_taken_names(&mut self) {
        let taken = |name: &str| self.skill(name).is_some_and(|w| w.level == Level::Project);
        let names: BTreeSet<String> = self
            .shadowed
            .iter()
            .filter(|s| s.skill && s.level == Level::User && taken(&s.name))
            .map(|s| format!("/{}", sanitize(&s.name)))
            .collect();
        if !names.is_empty() {
            let names: Vec<String> = names.into_iter().collect();
            self.warnings.push(text::user_skills_taken(&names));
        }
    }
}

/// The message for a skill: its body with the placeholders filled in, where its directory is,
/// then `args` when the body has no place for them.
pub(super) fn expand(skill: &Skill, args: &str) -> Expansion {
    let dir = skill.path.parent().unwrap_or(&skill.path);
    let dir = dir.display().to_string();
    // The form `/id -- text` of the `.workmate` skills (also `exec --skill`).
    let args = args.trim();
    let args = args.strip_prefix("-- ").unwrap_or(args).trim();
    let args = if args == "--" { "" } else { args };
    let (mut text, used) = fill(&skill.body, &dir, args);
    text.push_str("\n\n");
    text.push_str(&model_text::skill_dir(&dir));
    if !used && !args.is_empty() {
        text.push_str("\n\n");
        text.push_str(args);
    }
    Expansion {
        parts: vec![Part::Text(text)],
        warnings: Vec::new(),
    }
}

/// `body` with its placeholders filled in (never those of an inserted value), and whether it
/// has one for the arguments. Every other `$` stays as it is.
pub(super) fn fill(body: &str, dir: &str, args: &str) -> (String, bool) {
    let mut out = String::with_capacity(body.len());
    let mut used = false;
    let mut rest = body;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix(DIR_VARIABLE) {
            out.push_str(dir);
            rest = after;
        } else if let Some(after) = after_arguments(rest) {
            out.push_str(args);
            used = true;
            rest = after;
        } else {
            out.push('$');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    (out, used)
}

/// What follows `$ARGUMENTS` at the start of `text`; `$ARGUMENTS_X` and `$ARGUMENTS[0]` are
/// something else.
fn after_arguments(text: &str) -> Option<&str> {
    text.strip_prefix(ARGUMENTS_VARIABLE)
        .filter(|after| !after.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '['))
}

/// The lines of the list for the model. When they do not fit into
/// [`OPEN_SKILLS_LIST_MAX_CHARS`], all descriptions are cut alike, or left out, so that no skill
/// is missing. An open skill is marked: it takes plain text.
pub(super) fn lines(skills: &[&Skill]) -> Vec<String> {
    let full = listed(skills, str::to_owned);
    if chars(&full) <= OPEN_SKILLS_LIST_MAX_CHARS {
        return full;
    }
    let names = listed(skills, |_| String::new());
    let room = OPEN_SKILLS_LIST_MAX_CHARS.saturating_sub(chars(&names)) / names.len().max(1);
    // The colon, the space and the mark of the cut.
    let room = room.saturating_sub(3);
    if room < DESCRIPTION_MIN_CHARS {
        return names;
    }
    listed(skills, |description| clip_to(description, room))
}

/// A line per skill with its description as `cut` leaves it.
fn listed(skills: &[&Skill], cut: impl Fn(&str) -> String) -> Vec<String> {
    let line = |skill: &&Skill| model_text::skill_line(&label(skill), &cut(skill.description()));
    skills.iter().map(line).collect()
}

fn label(skill: &Skill) -> String {
    if skill.source.is_open() {
        format!("{} {}", skill.id, model_text::PLAIN_TEXT_MARK)
    } else {
        skill.id.clone()
    }
}

fn chars(lines: &[String]) -> usize {
    lines.iter().map(|line| line.chars().count()).sum()
}
