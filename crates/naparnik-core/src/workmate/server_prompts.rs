//! The prompts of the MCP servers among the commands of a session ([`crate::server_offers`]). They come
//! and go with the servers, so the catalog asks for them each time. A command or skill of the user's
//! files with the same name wins, and the prompt is hidden.

use std::sync::Arc;

use super::{Catalog, key};
use crate::server_offers::{PromptCommand, ServerOffers};

impl Catalog {
    /// The catalog of a session with these servers.
    #[must_use]
    pub fn with_offers(mut self, offers: Arc<dyn ServerOffers>) -> Self {
        self.offers = Some(offers);
        self
    }

    /// What the servers offer; `None`: a catalog without servers.
    pub fn offers(&self) -> Option<&Arc<dyn ServerOffers>> {
        self.offers.as_ref()
    }

    fn all_prompts(&self) -> Vec<PromptCommand> {
        self.offers
            .as_ref()
            .map_or_else(Vec::new, |offers| offers.prompts())
    }

    /// The prompts that can be called.
    pub fn prompts(&self) -> Vec<PromptCommand> {
        let mut prompts = self.all_prompts();
        prompts.retain(|prompt| !self.knows(&prompt.name));
        prompts
    }

    /// The names of those that cannot: a command or a skill is called the same.
    pub fn hidden_prompts(&self) -> Vec<String> {
        let mut prompts = self.all_prompts();
        prompts.retain(|prompt| self.knows(&prompt.name));
        prompts.into_iter().map(|prompt| prompt.name).collect()
    }

    /// `/name` calls a prompt of a server, also one whose server is still sending the list of them: whether
    /// there is such a prompt turns out with the call.
    pub fn has_prompt(&self, name: &str) -> bool {
        // No server is asked for a name that cannot be one of a prompt.
        if !name.contains(':') || self.knows(name) {
            return false;
        }
        // In this order: the list may come between the two questions.
        let offers = self.offers.as_ref();
        offers.is_some_and(|offers| offers.may_have_prompt(name))
            || self
                .all_prompts()
                .iter()
                .any(|prompt| key(&prompt.name) == key(name))
    }
}
