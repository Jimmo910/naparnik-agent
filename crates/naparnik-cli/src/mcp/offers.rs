//! What the MCP servers offer, on the screen: the numbers of tools, resources and prompts and the hidden
//! prompts in `/mcp`, and the list of `/mcp resources`.

use std::fmt::Write as _;

use naparnik_core::display::sanitize;
use naparnik_core::workmate::Catalog;
use naparnik_mcp::{McpManager, McpServerState, McpServerStatus, Resource, ServerResources};

use super::text;

/// Resources shown of each server, and of the one the user names.
const SHOWN_OF_EACH: usize = 20;
const SHOWN_OF_ONE: usize = 200;

/// `; tools: K, resources: N, prompts: M`, the last two where there are some; a list that is still being
/// read is named, for it is not empty but unknown. Nothing about a server that
/// waits for a sign-in: what it has is not known, and none of it is offered.
pub(super) fn counts(server: &McpServerStatus) -> String {
    if matches!(server.state, McpServerState::NeedsSignIn(_)) {
        return String::new();
    }
    let mut out = format!("; {} {}", text::MCP_TOOLS, server.tool_count);
    if server.resource_count > 0 {
        let _ = write!(out, ", {} {}", text::MCP_RESOURCES, server.resource_count);
    }
    if server.more_resources {
        out.push_str(text::MCP_NOT_ALL);
    }
    if server.reading.resources {
        let _ = write!(out, ", {}", text::MCP_READING_RESOURCES);
    }
    if server.prompt_count > 0 {
        let _ = write!(out, ", {} {}", text::MCP_PROMPTS, server.prompt_count);
    }
    if server.more_prompts {
        out.push_str(text::MCP_NOT_ALL);
    }
    if server.reading.prompts {
        let _ = write!(out, ", {}", text::MCP_READING_PROMPTS);
    }
    out
}

/// What is wrong with the lists of `server`, a line each.
pub(super) fn notes(server: &McpServerStatus) -> String {
    let notes = server.notes.iter();
    notes.map(|note| format!("    {note}\n")).collect()
}

/// A line for each prompt that a command or a skill hides.
pub(super) fn hidden_text(commands: &Catalog) -> String {
    let hidden = commands.hidden_prompts().into_iter();
    hidden
        .map(|name| format!("{}\n", text::prompt_hidden(&name)))
        .collect()
}

/// `address - name (type)`.
fn row(resource: &Resource) -> String {
    let mut row = format!("  {}", sanitize(&resource.address));
    if !resource.name.is_empty() {
        let _ = write!(row, " - {}", resource.name);
    }
    let template = resource.template.then_some(text::MCP_TEMPLATE);
    let mime = Some(resource.mime.as_str()).filter(|mime| !mime.is_empty());
    let about: Vec<&str> = template.into_iter().chain(mime).collect();
    if !about.is_empty() {
        let _ = write!(row, " ({})", about.join(", "));
    }
    row
}

fn list(of: &ServerResources, most: usize) -> String {
    let mut out = format!("{}:\n", of.server);
    for resource in of.resources.iter().take(most) {
        out.push_str(&row(resource));
        out.push('\n');
    }
    let rest = of.resources.len().saturating_sub(most);
    if rest > 0 {
        let _ = writeln!(out, "  {}", text::more_resources(rest));
    }
    if of.reading {
        let _ = writeln!(out, "  {}", text::MCP_LIST_READING);
    } else if of.resources.is_empty() && of.unread {
        let _ = writeln!(out, "  {}", text::MCP_NOT_LISTED);
    } else if of.resources.is_empty() {
        let _ = writeln!(out, "  {}", text::MCP_NONE_LISTED);
    } else if of.cut {
        let _ = writeln!(out, "  {}", text::MCP_RESOURCES_CUT);
    }
    out
}

/// `/mcp resources [server]`; an error for a server without any.
pub fn resources_text(manager: &McpManager, server: Option<&str>) -> Result<String, String> {
    let found = manager.resources();
    let Some(server) = server else {
        if found.is_empty() {
            return Ok(text::MCP_NO_RESOURCES.to_owned());
        }
        let lists = found.iter().map(|of| list(of, SHOWN_OF_EACH));
        return Ok(lists.collect::<String>() + text::MCP_RESOURCES_HINT);
    };
    let of = found.iter().find(|of| of.server == server);
    of.map(|of| list(of, SHOWN_OF_ONE) + text::MCP_RESOURCES_HINT)
        .ok_or_else(|| text::no_resources_of(server))
}

#[cfg(test)]
pub(crate) mod stub {
    use async_trait::async_trait;
    use naparnik_core::server_offers::{
        Attached, PromptCommand, PromptText, ResourceHint, ServerOffers,
    };
    use naparnik_core::workmate::Invocation;

    /// Servers with one prompt of this name.
    #[derive(Debug)]
    pub(crate) struct OnePrompt(pub(crate) &'static str);

    #[async_trait]
    impl ServerOffers for OnePrompt {
        fn prompts(&self) -> Vec<PromptCommand> {
            vec![PromptCommand {
                name: self.0.to_owned(),
                args: "<file>".to_owned(),
                about: "About".to_owned(),
            }]
        }

        fn resources(&self) -> Vec<ResourceHint> {
            Vec::new()
        }

        async fn prompt(&self, _: &Invocation) -> Result<PromptText, String> {
            Err("no server".to_owned())
        }

        async fn attach(&self, _: &str, _: usize) -> Attached {
            Attached::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use naparnik_core::workmate::{LoadOptions, Locations};

    use super::*;

    /// A command of the user with the name of a prompt wins, and `/mcp` says so.
    #[test]
    fn a_hidden_prompt_is_named() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".workmate/commands");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mine.md"), "text").unwrap();
        let locations = Locations {
            project: tmp.path().to_owned(),
            ..Locations::default()
        };
        let options = LoadOptions {
            enabled: true,
            project_trusted: true,
            ..LoadOptions::default()
        };
        let catalog = Catalog::load(&locations, options);
        let hidden = |name| {
            let offers = Arc::new(stub::OnePrompt(name));
            hidden_text(&catalog.clone().with_offers(offers))
        };
        assert_eq!(hidden("mine"), text::prompt_hidden("mine") + "\n");
        assert_eq!(hidden("demo:mine"), "");
    }

    fn resource(address: &str, template: bool) -> Resource {
        Resource {
            address: address.to_owned(),
            name: "Заметка".to_owned(),
            mime: String::new(),
            template,
        }
    }

    #[test]
    fn a_list_is_short_and_says_what_is_left_out() {
        let mut of = ServerResources {
            server: "demo".to_owned(),
            resources: vec![resource("memo://a", false), resource("memo://{id}", true)],
            cut: false,
            unread: false,
            reading: false,
        };
        let whole = "demo:\n  memo://a - Заметка\n  memo://{id} - Заметка (шаблон адреса)\n";
        assert_eq!(list(&of, 5), whole);
        of.cut = true;
        let shown = list(&of, 1);
        assert!(shown.contains("ещё 1"), "{shown}");
        assert!(shown.ends_with(&format!("  {}\n", text::MCP_RESOURCES_CUT)));
        of.resources.clear();
        assert_eq!(
            list(&of, 1),
            format!("demo:\n  {}\n", text::MCP_NONE_LISTED)
        );
        of.unread = true;
        assert_eq!(list(&of, 1), format!("demo:\n  {}\n", text::MCP_NOT_LISTED));
        // Nobody knows yet what is in it.
        of.reading = true;
        assert_eq!(
            list(&of, 1),
            format!("demo:\n  {}\n", text::MCP_LIST_READING)
        );
    }
}
