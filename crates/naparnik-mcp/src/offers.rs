//! What a server offers besides its tools: resources, their templates and prompts. The lists are read
//! once per connection, after the tools; a server that does not declare the capability is not asked,
//! and one that cannot list them keeps its tools. Everything in them is the server's own text: it is
//! limited in number and length here and without control characters wherever it is shown. Only the
//! address of a resource and the name of a prompt are also kept as they are, to be sent back.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use naparnik_core::display::sanitize;
use naparnik_core::server_offers::{
    Attached, PromptCommand, PromptText, ResourceHint, ServerOffers,
};
use naparnik_core::workmate::Invocation;
use rmcp::model::{PaginatedRequestParams, ServerCapabilities};
use rmcp::service::{Peer, RoleClient, ServiceError};

use crate::server::{MAX_LIST_PAGES, Server};
use crate::{McpManager, text};

/// Resources taken from one server at most; the user and the model can still name another one.
pub const MAX_RESOURCES: usize = 1000;
/// The same for templates and for prompts.
pub const MAX_TEMPLATES: usize = 100;
pub const MAX_PROMPTS: usize = 100;
/// Arguments of one prompt that count.
const MAX_ARGUMENTS: usize = 20;
/// A longer address cannot be cut, so the resource is left out.
const MAX_ADDRESS_CHARS: usize = 2000;
/// Longest name, type or description, in characters.
const MAX_TEXT_CHARS: usize = 200;
/// Longest name of a prompt in its command, in characters.
const MAX_NAME_CHARS: usize = 80;
/// How long each list may take. It comes on top of the start timeout: a server that does not answer
/// here has started all the same.
const LIST_LIMIT: Duration = Duration::from_secs(5);

/// A resource, or a template of addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    /// As the server gave it.
    pub address: String,
    /// One safe line each; empty: the server says nothing.
    pub name: String,
    pub mime: String,
    pub template: bool,
}

/// The resources of one server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerResources {
    pub server: String,
    /// Templates last.
    pub resources: Vec<Resource>,
    /// The server has more than is taken from it.
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Argument {
    /// As the server gave it.
    pub(crate) name: String,
    pub(crate) required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Prompt {
    /// As the server gave it.
    pub(crate) name: String,
    /// What the user types after `server:`: no white space, nothing unprintable.
    pub(crate) typed: String,
    pub(crate) about: String,
    pub(crate) arguments: Vec<Argument>,
}

/// What a server said it offers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Offered {
    pub(crate) resources: Vec<Resource>,
    pub(crate) prompts: Vec<Prompt>,
    /// There are more resources or templates.
    pub(crate) cut: bool,
}

/// `text` of the server on one safe line, cut to `max` characters.
pub(crate) fn line(text: &str, max: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().take(max).collect();
    let joined = words.join(" ");
    let cut: String = joined.chars().take(max).collect();
    let more = if cut.len() < joined.len() { "…" } else { "" };
    format!("{}{more}", sanitize(&cut))
}

/// The first of the texts that says something.
fn first_line<'a>(texts: impl IntoIterator<Item = Option<&'a str>>) -> String {
    let mut lines = texts.into_iter().flatten().map(|t| line(t, MAX_TEXT_CHARS));
    lines.find(|line| !line.is_empty()).unwrap_or_default()
}

/// The first `most` items of a list that comes in pages, and whether there are more.
async fn listed<T, F>(
    most: usize,
    mut page: impl FnMut(Option<PaginatedRequestParams>) -> F,
) -> Result<(Vec<T>, bool), ServiceError>
where
    F: Future<Output = Result<(Vec<T>, Option<String>), ServiceError>>,
{
    let mut items = Vec::new();
    let mut params = None;
    for _ in 0..MAX_LIST_PAGES {
        let (found, next) = page(params).await?;
        items.extend(found);
        let more = items.len() > most;
        items.truncate(most);
        if more || next.is_none() {
            return Ok((items, more));
        }
        params = Some(PaginatedRequestParams::default().with_cursor(next));
    }
    Ok((items, true))
}

/// `list` within [`LIST_LIMIT`]; a list that cannot be read is empty, and `failed` gets why.
async fn in_time<T>(
    list: impl Future<Output = Result<(Vec<T>, bool), ServiceError>>,
    failed: &mut Option<String>,
) -> (Vec<T>, bool) {
    let why = match tokio::time::timeout(LIST_LIMIT, list).await {
        Ok(Ok(listed)) => return listed,
        Ok(Err(error)) => error.to_string(),
        Err(_) => text::no_list_in(LIST_LIMIT.as_secs()),
    };
    *failed = Some(why);
    (Vec::new(), false)
}

/// An address that can be shown, typed and sent back.
fn usable(address: &str) -> bool {
    let hidden = |c: char| c.is_control() || c == '"' || naparnik_core::display::is_unsafe(c);
    !address.trim().is_empty()
        && address.chars().take(MAX_ADDRESS_CHARS + 1).count() <= MAX_ADDRESS_CHARS
        && !address.contains(hidden)
}

fn resource(found: rmcp::model::Resource) -> Resource {
    Resource {
        name: first_line([found.title.as_deref(), Some(&found.name)]),
        mime: first_line([found.mime_type.as_deref()]),
        address: found.uri,
        template: false,
    }
}

fn template(found: rmcp::model::ResourceTemplate) -> Resource {
    Resource {
        name: first_line([found.title.as_deref(), Some(&found.name)]),
        mime: first_line([found.mime_type.as_deref()]),
        address: found.uri_template,
        template: true,
    }
}

fn prompt(found: rmcp::model::Prompt) -> Prompt {
    let arguments = found.arguments.unwrap_or_default().into_iter();
    let argument = |argument: rmcp::model::PromptArgument| Argument {
        required: argument.required == Some(true),
        name: argument.name,
    };
    Prompt {
        typed: typed_name(&found.name),
        about: first_line([found.description.as_deref(), found.title.as_deref()]),
        arguments: arguments.take(MAX_ARGUMENTS).map(argument).collect(),
        name: found.name,
    }
}

/// The name of a prompt as a word of a command line: what cannot be typed or seen becomes `_`.
fn typed_name(name: &str) -> String {
    let plain = |c: char| {
        let odd = c.is_whitespace() || c.is_control() || naparnik_core::display::is_unsafe(c);
        if odd { '_' } else { c }
    };
    name.trim()
        .chars()
        .take(MAX_NAME_CHARS)
        .map(plain)
        .collect()
}

/// Leaves out the prompts without a name and those whose command another one has; how many.
fn distinct(prompts: &mut Vec<Prompt>) -> usize {
    let before = prompts.len();
    let mut taken = std::collections::HashSet::new();
    prompts.retain(|p| !p.typed.is_empty() && taken.insert(p.typed.to_lowercase()));
    before - prompts.len()
}

fn capabilities(peer: &Peer<RoleClient>) -> ServerCapabilities {
    let info = peer.peer_info();
    info.map(|info| info.capabilities.clone())
        .unwrap_or_default()
}

/// The server declares tools. One that does not may have them all the same.
pub(crate) fn has_tools(peer: &Peer<RoleClient>) -> bool {
    capabilities(peer).tools.is_some()
}

/// What the server behind `peer` offers, and what the user should know about the lists (without the
/// name of the server).
async fn read(peer: &Peer<RoleClient>) -> (Offered, Vec<String>) {
    let declared = capabilities(peer);
    let (mut offered, mut warnings) = (Offered::default(), Vec::new());
    if declared.resources.is_some() {
        read_resources(peer, &mut offered, &mut warnings).await;
    }
    if declared.prompts.is_some() {
        read_prompts(peer, &mut offered, &mut warnings).await;
    }
    (offered, warnings)
}

async fn read_resources(
    peer: &Peer<RoleClient>,
    offered: &mut Offered,
    warnings: &mut Vec<String>,
) {
    // Many servers with resources know no templates: that is no problem to tell.
    let (mut failed, mut no_templates) = (None, None);
    let resources = listed(MAX_RESOURCES, |params| async move {
        let page = peer.list_resources(params).await?;
        Ok((page.resources, page.next_cursor))
    });
    let templates = listed(MAX_TEMPLATES, |params| async move {
        let page = peer.list_resource_templates(params).await?;
        Ok((page.resource_templates, page.next_cursor))
    });
    let ((resources, more), (templates, more_templates)) = tokio::join!(
        in_time(resources, &mut failed),
        in_time(templates, &mut no_templates)
    );
    if let Some(why) = failed {
        warnings.push(format!("{}: {why}", text::NO_RESOURCE_LIST));
    }
    offered.cut = more || more_templates;
    let found = resources.into_iter().map(resource);
    offered.resources = found.chain(templates.into_iter().map(template)).collect();
    let before = offered.resources.len();
    offered.resources.retain(|r| usable(&r.address));
    if offered.cut {
        warnings.push(text::resources_cut(MAX_RESOURCES, MAX_TEMPLATES));
    }
    if offered.resources.len() < before {
        warnings.push(text::bad_addresses(before - offered.resources.len()));
    }
}

async fn read_prompts(peer: &Peer<RoleClient>, offered: &mut Offered, warnings: &mut Vec<String>) {
    let mut failed = None;
    let prompts = listed(MAX_PROMPTS, |params| async move {
        let page = peer.list_prompts(params).await?;
        Ok((page.prompts, page.next_cursor))
    });
    let (prompts, more) = in_time(prompts, &mut failed).await;
    if let Some(why) = failed {
        warnings.push(format!("{}: {why}", text::NO_PROMPT_LIST));
    }
    offered.prompts = prompts.into_iter().map(prompt).collect();
    if more {
        warnings.push(text::prompts_cut(MAX_PROMPTS));
    }
    let left_out = distinct(&mut offered.prompts);
    if left_out > 0 {
        warnings.push(text::same_prompts(left_out));
    }
}

impl Server {
    /// Asks what the server offers now; the warnings name the server.
    pub(crate) async fn read_offers(&self, peer: &Peer<RoleClient>) -> Vec<String> {
        let (offered, warnings) = read(peer).await;
        *self.offered.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(offered);
        let named = |why: String| format!("{} {}: {}", text::SERVER, self.name(), self.clean(&why));
        warnings.into_iter().map(named).collect()
    }

    pub(crate) fn offered(&self) -> Arc<Offered> {
        Arc::clone(&self.offered.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// What the servers of a session offer, for the front ends and the engine.
pub(crate) struct Offers(pub(crate) Vec<Arc<Server>>);

impl std::fmt::Debug for Offers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names = self.0.iter().map(|server| server.name());
        f.debug_list().entries(names).finish()
    }
}

impl Offers {
    pub(crate) fn server(&self, name: &str) -> Option<&Arc<Server>> {
        self.0.iter().find(|server| server.name() == name)
    }
}

/// The hint of a resource. A template is offered up to its first variable.
fn hint(server: &str, resource: &Resource) -> ResourceHint {
    let address = &resource.address;
    let known = address.split('{').next().filter(|_| resource.template);
    ResourceHint {
        word: format!("{server}:{}", known.unwrap_or(address)),
        label: format!("{server}:{address}"),
        about: resource.name.clone(),
        unfinished: resource.template,
    }
}

#[async_trait::async_trait]
impl ServerOffers for Offers {
    fn prompts(&self) -> Vec<PromptCommand> {
        let mut out = Vec::new();
        for server in &self.0 {
            let offered = server.offered();
            out.extend(offered.prompts.iter().map(|prompt| PromptCommand {
                name: format!("{}:{}", server.name(), prompt.typed),
                args: prompt.usage(),
                about: prompt.about.clone(),
            }));
        }
        out
    }

    fn resources(&self) -> Vec<ResourceHint> {
        let mut out = Vec::new();
        for server in &self.0 {
            let offered = server.offered();
            out.extend(offered.resources.iter().map(|r| hint(server.name(), r)));
        }
        out
    }

    async fn prompt(&self, call: &Invocation) -> Result<PromptText, String> {
        self.call_prompt(call).await
    }

    async fn attach(&self, text: &str, max_chars: usize) -> Attached {
        self.attach_named(text, max_chars).await
    }
}

impl McpManager {
    /// The prompts and the resources of the servers, as they change.
    pub fn offers(&self) -> Arc<dyn ServerOffers> {
        Arc::new(Offers(self.servers.clone()))
    }

    /// The resources of each server that has some, in name order.
    pub fn resources(&self) -> Vec<ServerResources> {
        let of = |server: &Arc<Server>| {
            let offered = server.offered();
            (!offered.resources.is_empty()).then(|| ServerResources {
                server: server.name().to_owned(),
                resources: offered.resources.clone(),
                cut: offered.cut,
            })
        };
        self.servers.iter().filter_map(of).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_of_a_server_are_one_safe_line() {
        assert_eq!(line(" a\n b\x1b[2J ", 200), "a b\\x1b[2J");
        assert_eq!(line(&"x".repeat(300), 10), "xxxxxxxxxx…");
        assert_eq!(typed_name(" two words\x07 "), "two_words_");
        assert_eq!(typed_name(&"n".repeat(500)).len(), MAX_NAME_CHARS);
    }

    #[test]
    fn an_address_is_taken_whole_or_not_at_all() {
        assert!(usable("file:///p/a b.md"));
        let long = "a".repeat(MAX_ADDRESS_CHARS + 1);
        for bad in ["", "  ", "a\x1b[2J", "\u{202e}a", "a\"b", &long] {
            assert!(!usable(bad), "{bad:?}");
        }
    }

    /// A server that never ends its list is left after the pages that count.
    #[tokio::test]
    async fn an_endless_list_ends() {
        let mut asked = 0;
        let endless = listed(1000, |_| {
            asked += 1;
            std::future::ready(Ok((vec![asked], Some("next".to_owned()))))
        });
        let (items, more) = endless.await.unwrap();
        assert!(more);
        assert_eq!(items.len(), MAX_LIST_PAGES);
        let big = listed(10, |_| std::future::ready(Ok((vec![0; 100_000], None))));
        let (items, more) = big.await.unwrap();
        assert_eq!((items.len(), more), (10, true));
    }
}
