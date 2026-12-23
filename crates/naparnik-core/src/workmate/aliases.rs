//! The Workmate tool names that skills and commands of users mention, and the naparnik tools they
//! map to: such files work here unchanged.

use super::model_text;

/// One row of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alias {
    /// The name in the files of users.
    pub workmate: &'static str,
    /// The naparnik tool; `None`: naparnik has none.
    pub naparnik: Option<&'static str>,
    /// `!tool(...)` may run it before sending (it only reads).
    pub read_only: bool,
}

const fn alias(workmate: &'static str, naparnik: Option<&'static str>, read_only: bool) -> Alias {
    Alias {
        workmate,
        naparnik,
        read_only,
    }
}

/// The alias table (README "`.workmate`"). `1C_Find` maps to `metadata_list`, which exists only
/// in a 1C project; `JGit` has no tool (the model may use `run_command git ...`).
pub const ALIASES: [Alias; 8] = [
    alias("Read", Some("read_file"), true),
    alias("Edit", Some("edit_file"), false),
    alias("Glob", Some("glob"), true),
    alias("SearchText", Some("grep"), true),
    alias("TodoWrite", Some("update_plan"), false),
    alias("1C_Find", Some("metadata_list"), true),
    alias("GetMarkers", None, false),
    alias("JGit", None, false),
];

/// The naparnik tool for a Workmate tool name, if the session has it.
pub fn naparnik_tool<'a>(workmate: &str, tools: &'a [String]) -> Option<&'a str> {
    let row = ALIASES.iter().find(|a| a.workmate == workmate)?;
    let name = row.naparnik?;
    tools.iter().find(|t| *t == name).map(String::as_str)
}

/// The naparnik tool a `!tool(...)` call may run: mapped, read-only and in the session.
pub(super) fn read_only_tool<'a>(workmate: &str, tools: &'a [String]) -> Option<&'a str> {
    let row = ALIASES.iter().find(|a| a.workmate == workmate)?;
    if row.read_only {
        naparnik_tool(workmate, tools)
    } else {
        None
    }
}

/// The Workmate tools `text` names (as whole words) that the session cannot run.
pub(super) fn unavailable_in(text: &str, tools: &[String]) -> Vec<&'static str> {
    ALIASES
        .iter()
        .filter(|a| naparnik_tool(a.workmate, tools).is_none())
        .filter(|a| mentions(text, a.workmate))
        .map(|a| a.workmate)
        .collect()
}

/// `word` occurs in `text` not as a part of a longer name.
fn mentions(text: &str, word: &str) -> bool {
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        !before.is_some_and(is_name) && !after.is_some_and(is_name)
    })
}

/// The line of the preamble that tells the model how to read the tool names in the texts.
pub fn alias_line(tools: &[String]) -> String {
    let mut mapped = Vec::new();
    let mut missing = Vec::new();
    for row in ALIASES {
        match naparnik_tool(row.workmate, tools) {
            Some(tool) => mapped.push(format!("{} = {tool}", row.workmate)),
            None => missing.push(row.workmate),
        }
    }
    model_text::alias_line(&mapped, &missing)
}
