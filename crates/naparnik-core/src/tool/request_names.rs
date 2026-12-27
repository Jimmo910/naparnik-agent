//! Tool names as a request has them. The API refuses the whole request for one name longer than
//! [`MAX_REQUEST_NAME_CHARS`] (`docs/NAPARNIK_API.md` §3), so a longer name goes to the model
//! shortened: its start, `_` and a hash of the whole name. The answer of the model gets the real
//! names back as it arrives ([`ToolRegistry::with_real_names`]); nothing after that knows the short
//! ones.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use naparnik_api::{ClientTool, StreamEvent};
use sha2::{Digest as _, Sha256};

use super::{Tool, ToolRegistry};

/// Longest tool name the API takes, in characters.
pub const MAX_REQUEST_NAME_CHARS: usize = 64;

/// The short name of each of `names` that is too long. The same for the same names, whatever
/// their order.
pub fn shortened_names(names: &[String]) -> BTreeMap<String, String> {
    shortened_by(names, hash)
}

/// `names` as a request has them.
pub fn request_names(names: &[String]) -> Vec<String> {
    let short = shortened_names(names);
    names
        .iter()
        .map(|name| short.get(name).unwrap_or(name).clone())
        .collect()
}

/// The first 8 hex digits of the SHA-256 of `name`.
fn hash(name: &str) -> String {
    let digest = Sha256::digest(name.as_bytes());
    let start = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    format!("{start:08x}")
}

fn shortened_by(names: &[String], hash: impl Fn(&str) -> String) -> BTreeMap<String, String> {
    let (long, fitting): (BTreeSet<&String>, BTreeSet<&String>) = names
        .iter()
        .partition(|name| name.chars().count() > MAX_REQUEST_NAME_CHARS);
    let mut taken: BTreeSet<String> = fitting.into_iter().cloned().collect();
    let mut short_names = BTreeMap::new();
    // In the order of the alphabet, so a collision ends the same way in every run.
    for name in long {
        let short = free_name(name, &hash(name), &taken);
        taken.insert(short.clone());
        short_names.insert(name.clone(), short);
    }
    short_names
}

/// The short name of `name`; with a number behind the hash when it is `taken`.
fn free_name(name: &str, hash: &str, taken: &BTreeSet<String>) -> String {
    let mut end = format!("_{hash}");
    let mut number = 1;
    loop {
        let start = MAX_REQUEST_NAME_CHARS.saturating_sub(end.chars().count());
        let short: String = name.chars().take(start).chain(end.chars()).collect();
        if !taken.contains(&short) {
            return short;
        }
        number += 1;
        end = format!("_{hash}_{number}");
    }
}

/// The names sent in one user message and the client tools they identify, for all its rounds.
#[derive(Default)]
pub(crate) struct OfferedTools {
    real_names: BTreeMap<String, String>,
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl OfferedTools {
    pub(crate) fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }
}

impl ToolRegistry {
    /// Take the list once: a server can publish new tools while a specification is being read.
    pub(crate) async fn for_message(&self) -> (Vec<ClientTool>, OfferedTools) {
        let mut names = Vec::new();
        let mut offered = OfferedTools::default();
        let mut definitions = Vec::<ClientTool>::new();
        for tool in self.all() {
            if !tool.offered() {
                names.push(tool.spec().name);
                continue;
            }
            let spec = tool.current_spec().await;
            names.push(spec.name.clone());
            offered.tools.insert(spec.name.clone(), tool);
            definitions.push(spec.into());
        }
        let short = shortened_names(&names);
        for spec in &mut definitions {
            let real = spec.name.clone();
            if let Some(name) = short.get(&real) {
                spec.name.clone_from(name);
            }
            offered.real_names.insert(spec.name.clone(), real);
        }
        (definitions, offered)
    }

    /// Include registered tools even when their mode keeps them out of the request.
    fn shortened(&self) -> BTreeMap<String, String> {
        shortened_names(&self.names())
    }

    /// Static definitions with their names as the API takes them.
    pub(super) fn with_request_names(&self, mut tools: Vec<ClientTool>) -> Vec<ClientTool> {
        let short = self.shortened();
        for tool in &mut tools {
            if let Some(name) = short.get(&tool.name) {
                tool.name.clone_from(name);
            }
        }
        tools
    }

    /// The real name of the tool the model knows as `name`; any other name as it is.
    pub fn real_name(&self, name: &str) -> String {
        self.shortened()
            .into_iter()
            .find_map(|(real, short)| (short == name).then_some(real))
            .unwrap_or_else(|| name.to_owned())
    }

    /// `event` with the real names of the tools the model calls.
    pub(crate) fn with_real_names(
        &self,
        mut event: StreamEvent,
        offered: &OfferedTools,
    ) -> StreamEvent {
        if let StreamEvent::AssistantMessage(message) = &mut event {
            for call in &mut message.tool_calls {
                // A later list can give the same short name to another tool.
                call.name = offered
                    .real_names
                    .get(&call.name)
                    .cloned()
                    .unwrap_or_else(|| self.real_name(&call.name));
            }
        }
        event
    }
}

#[cfg(test)]
mod tests {
    use super::super::is_valid_tool_name;
    use super::*;

    const START: &str = "mcp__demo__a_name_with_a_common_start_of_more_than_sixty_characters";

    fn names(ends: &[&str]) -> Vec<String> {
        ends.iter().map(|end| format!("{START}{end}")).collect()
    }

    #[test]
    fn only_a_name_that_does_not_fit_is_shortened() {
        let fits = "n".repeat(MAX_REQUEST_NAME_CHARS);
        let long = "n".repeat(MAX_REQUEST_NAME_CHARS + 1);
        let sent = request_names(&["read_file".to_owned(), fits.clone(), long.clone()]);
        assert_eq!(sent[..2], ["read_file".to_owned(), fits]);
        assert_eq!(sent[2], format!("{}_{}", "n".repeat(55), hash(&long)));
        assert_eq!(sent[2].len(), MAX_REQUEST_NAME_CHARS);
        assert!(is_valid_tool_name(&sent[2]));
    }

    #[test]
    fn a_common_start_gives_different_names_the_same_in_any_order() {
        let given = names(&["_one", "_two"]);
        let short = shortened_names(&given);
        assert_ne!(short[&given[0]], short[&given[1]]);
        let turned: Vec<String> = given.iter().rev().cloned().collect();
        assert_eq!(shortened_names(&turned), short);
    }

    #[test]
    fn a_collision_is_numbered_in_the_order_of_the_names() {
        let same = |_: &str| "0000abcd".to_owned();
        let given = names(&["_c", "_a", "_b"]);
        let short = shortened_by(&given, same);
        for (end, expected) in [
            ("_a", "_0000abcd"),
            ("_b", "_0000abcd_2"),
            ("_c", "_0000abcd_3"),
        ] {
            let name = &short[&format!("{START}{end}")];
            assert_eq!(name.len(), MAX_REQUEST_NAME_CHARS);
            assert!(name.ends_with(expected), "{name}");
        }

        // A tool that really has the short name keeps it.
        let mut with_taken = names(&["_a"]);
        let taken = shortened_by(&with_taken, same)[&with_taken[0]].clone();
        with_taken.push(taken);
        let short = shortened_by(&with_taken, same);
        assert_eq!(short.len(), 1);
        assert!(short[&with_taken[0]].ends_with("_0000abcd_2"));
    }
}
