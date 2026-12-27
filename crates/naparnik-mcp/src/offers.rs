//! What a server offers besides its tools: resources, their templates and prompts, as they were listed
//! when it was connected (`lists.rs`). Only the address of a resource and the names of a prompt and
//! its arguments are kept as the server gave them, to be sent back; they are made safe where shown.

use std::sync::Arc;

use naparnik_core::server_offers::{
    Attached, PromptCommand, PromptText, ResourceHint, ServerOffers,
};
use naparnik_core::workmate::Invocation;
use tokio::sync::watch;
use tokio::time::{Instant, sleep, timeout_at};

use crate::lists::LIST_LIMIT;
use crate::server::Server;
use crate::{McpManager, McpServerState};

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
    /// The end of the list did not come: without resources it is not empty but unknown.
    pub unread: bool,
    /// The list is still being read.
    pub reading: bool,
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

/// What was taken of a list of a server.
#[derive(Debug, Clone)]
pub(crate) struct Taken<T> {
    pub(crate) items: Vec<T>,
    /// There are more.
    pub(crate) cut: bool,
    /// The end of the list did not come. Without items it is not empty but unknown.
    pub(crate) unread: bool,
    /// The list is still being read. The items are those of the connection before, if there was one: that
    /// one of them is missing says nothing yet.
    pub(crate) reading: bool,
    /// What the user should know about the list.
    pub(crate) notes: Vec<String>,
}

impl<T> Default for Taken<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            cut: false,
            unread: false,
            reading: false,
            notes: Vec::new(),
        }
    }
}

impl<T> Taken<T> {
    /// That an item is not here does not say that the server has none.
    pub(crate) fn is_part(&self) -> bool {
        self.reading || self.cut || self.unread
    }

    /// A new connection: the list is read again, if the server says that it has one.
    fn begin(&mut self, declared: bool) {
        if declared {
            self.reading = true;
            self.notes.clear();
        } else {
            *self = Self::default();
        }
    }
}

/// What a server said it offers.
#[derive(Debug, Clone, Default)]
pub(crate) struct Offered {
    /// The connection whose lists these are, or will be.
    pub(crate) connection: Option<usize>,
    /// The server declares resources: it can be asked for one, whatever its list says.
    pub(crate) has_resources: bool,
    /// With the templates, which come last.
    pub(crate) resources: Taken<Resource>,
    pub(crate) prompts: Taken<Prompt>,
    /// Problems reading the list of tools.
    pub(crate) tool_notes: Vec<String>,
    /// Tools left out by `offer`, which returns these warnings itself at startup.
    pub(crate) tool_warnings: Vec<String>,
}

impl Offered {
    pub(crate) fn status_notes(&self) -> Vec<String> {
        let mut notes = self.notes();
        notes.extend_from_slice(&self.tool_warnings);
        notes
    }

    /// What the user should know about the lists.
    pub(crate) fn notes(&self) -> Vec<String> {
        [&self.tool_notes, &self.resources.notes, &self.prompts.notes]
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    }
}

impl Server {
    /// Nothing while it waits for a sign-in.
    pub(crate) fn offered(&self) -> Arc<Offered> {
        if self.wants_sign_in() {
            return Arc::default();
        }
        Arc::clone(&self.offered.borrow())
    }

    /// The connection `id` is there; its lists are read from now on.
    pub(crate) fn lists_begin(
        &self,
        id: usize,
        resources: bool,
        prompts: bool,
        tools: Vec<String>,
    ) {
        self.offered.send_modify(|now| {
            let now = Arc::make_mut(now);
            now.connection = Some(id);
            now.has_resources = resources;
            now.resources.begin(resources);
            now.prompts.begin(prompts);
            now.tool_notes = tools;
            now.tool_warnings.clear();
        });
        self.offers_changed();
    }

    /// A list of the connection `id` has been read. The lists of a later one are the ones that count.
    pub(crate) fn list_came(&self, id: usize, change: impl FnOnce(&mut Offered)) {
        let came = self.offered.send_if_modified(|now| {
            let counts = now.connection == Some(id);
            if counts {
                change(Arc::make_mut(now));
            }
            counts
        });
        if came {
            self.offers_changed();
        }
    }

    /// Waits until the lists are as far as `enough` wants them, at most until `over`; whether they are.
    pub(crate) async fn lists_until(
        &self,
        mut enough: impl FnMut(&Offered) -> bool + Send,
        over: Instant,
    ) -> bool {
        let mut offered = self.offered.subscribe();
        let come = offered.wait_for(|now| enough(now));
        matches!(timeout_at(over, come).await, Ok(Ok(_)))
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
            out.extend(offered.prompts.items.iter().map(|prompt| PromptCommand {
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
            let resources = offered.resources.items.iter();
            out.extend(resources.map(|r| hint(server.name(), r)));
        }
        out
    }

    fn may_have_prompt(&self, name: &str) -> bool {
        let Some((server, _)) = name.split_once(':') else {
            return false;
        };
        let server = self.server(&server.to_lowercase());
        server.is_some_and(|server| {
            server.state() != McpServerState::Running || server.offered().prompts.is_part()
        })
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

    /// Changes each time [`Self::offers`] may offer something else, as long as there are servers: a list has
    /// come, a server has been connected again or waits for a sign-in.
    pub fn offers_changes(&self) -> watch::Receiver<()> {
        self.changes.subscribe()
    }

    /// The resources of each server that declares some, in name order.
    pub fn resources(&self) -> Vec<ServerResources> {
        let of = |server: &Arc<Server>| {
            let offered = server.offered();
            offered.has_resources.then(|| ServerResources {
                server: server.name().to_owned(),
                resources: offered.resources.items.clone(),
                cut: offered.resources.cut,
                unread: offered.resources.unread,
                reading: offered.resources.reading,
            })
        };
        self.servers.iter().filter_map(of).collect()
    }

    /// Waits for the lists of resources and prompts that [`Self::start_servers`] has left to be read in the
    /// background: for a front end that shows them once. The time of a list bounds it.
    pub async fn lists_read(&self) {
        let over = sleep(LIST_LIMIT).deadline();
        for server in &self.servers {
            let read = |now: &Offered| !now.resources.reading && !now.prompts.reading;
            server.lists_until(read, over).await;
        }
    }
}
