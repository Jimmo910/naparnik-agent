//! What a server offers besides its tools: resources, their templates and prompts, as they were listed
//! when it was connected (`lists.rs`). Only the address of a resource and the names of a prompt and
//! its arguments are kept as the server gave them, to be sent back; they are made safe where shown.

use std::sync::{Arc, PoisonError};

use naparnik_core::server_offers::{
    Attached, PromptCommand, PromptText, ResourceHint, ServerOffers,
};
use naparnik_core::workmate::Invocation;

use crate::McpManager;
use crate::server::Server;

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
    /// Templates last. Empty: the server lists none, but reads a resource by its address.
    pub resources: Vec<Resource>,
    /// The server has more than is taken from it, or not all of its list could be read.
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Argument {
    /// As the server gave it.
    pub(crate) name: String,
    /// The name for the screen: one safe line.
    pub(crate) shown: String,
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
    /// The server declares resources: it can be asked for one, whatever its list says.
    pub(crate) has_resources: bool,
    pub(crate) resources: Vec<Resource>,
    pub(crate) prompts: Vec<Prompt>,
    /// There are more resources or templates.
    pub(crate) cut: bool,
    /// There are more prompts.
    pub(crate) more_prompts: bool,
    /// What the user should know about the lists.
    pub(crate) notes: Vec<String>,
}

impl Server {
    /// Nothing while it waits for a sign-in.
    pub(crate) fn offered(&self) -> Arc<Offered> {
        if self.wants_sign_in() {
            return Arc::default();
        }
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

    /// The resources of each server that declares some, in name order.
    pub fn resources(&self) -> Vec<ServerResources> {
        let of = |server: &Arc<Server>| {
            let offered = server.offered();
            offered.has_resources.then(|| ServerResources {
                server: server.name().to_owned(),
                resources: offered.resources.clone(),
                cut: offered.cut,
            })
        };
        self.servers.iter().filter_map(of).collect()
    }
}
