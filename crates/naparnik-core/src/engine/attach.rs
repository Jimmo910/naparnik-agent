//! What goes behind the user's message: the resources of MCP servers it names with
//! `@server:address` ([`crate::server_offers`]) and what the hooks add. The message itself stays as it
//! was typed, in the journal and on the screen.

use std::sync::Arc;

use super::{State, Stop};
use crate::server_offers::Attached;

impl State {
    /// The resources that the user's own words `typed` of the message `input` name
    /// ([`crate::prompts::typed_words`]), then the texts of the hooks; empty: nothing.
    pub(super) async fn behind_message(
        &mut self,
        input: &str,
        typed: &str,
    ) -> Result<String, Stop> {
        let attached = self.read_attached(typed).await?;
        for event in attached.events {
            self.emit(event);
        }
        let hooks = self.message_hooks(input).await?;
        Ok(attached.text + &hooks)
    }

    /// The resources the user's words `typed` name. An interrupt gives the reading up.
    pub(super) async fn read_attached(&mut self, typed: &str) -> Result<Attached, Stop> {
        // The words of a concluding turn are the program's.
        let offers = self.config.offers.as_ref().filter(|_| !self.closing);
        let Some(offers) = offers.map(Arc::clone) else {
            return Ok(Attached::default());
        };
        let typed = typed.to_owned();
        let max = self.config.limits.max_output_chars;
        self.race(async move { offers.attach(&typed, max).await })
            .await
    }
}
