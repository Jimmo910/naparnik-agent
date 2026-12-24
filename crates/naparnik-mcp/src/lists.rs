//! The lists of a server's resources, templates and prompts, read once per connection, after its tools;
//! a server that does not declare the capability is not asked, and one that cannot list them keeps its
//! tools. Everything in the lists is the server's own text: it is limited in number and length here
//! and made one safe line where it is to be shown.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use naparnik_core::names;
use rmcp::model::{PaginatedRequestParams, ServerCapabilities};
use rmcp::service::{Peer, RoleClient, ServiceError};

use crate::offers::{Argument, Offered, Prompt, Resource};
use crate::server::{MAX_LIST_PAGES, Server};
use crate::text;

/// Resources taken from one server at most; the user and the model can still name another one.
pub const MAX_RESOURCES: usize = 1000;
/// The same for templates and for prompts.
pub const MAX_TEMPLATES: usize = 100;
pub const MAX_PROMPTS: usize = 100;
/// A prompt with more arguments is not offered: without some of them it would be another one.
pub const MAX_ARGUMENTS: usize = 20;
/// Longest address, in the lists and in a request: a longer one cannot be cut.
pub(crate) const MAX_ADDRESS_CHARS: usize = 2000;
/// Longest name, type or description, in characters.
const MAX_TEXT_CHARS: usize = 200;
/// Longest name of a prompt in its command, in characters.
const MAX_NAME_CHARS: usize = 80;
/// Longest name of an argument on the screen, in characters.
const MAX_ARGUMENT_CHARS: usize = 40;
/// How long each list may take. It comes on top of the start timeout: a server that does not answer
/// here has started all the same.
const LIST_LIMIT: Duration = Duration::from_secs(5);

/// How the reading of a list ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum End {
    Whole,
    /// The server has more than is taken.
    Cut,
    /// Why there is no next page.
    Failed(String),
}

/// What was read of a list, also when a later page failed.
#[derive(Debug)]
struct List<T> {
    items: Vec<T>,
    end: End,
}

impl<T> List<T> {
    /// Some of the server's items are missing here.
    fn is_part(&self) -> bool {
        self.end == End::Cut || (self.end != End::Whole && !self.items.is_empty())
    }
}

/// Adds the pages of a list to `items` up to `most`; `true`: that is all the server has. No page is
/// asked for once there are enough.
async fn fill<T, F>(
    items: &mut Vec<T>,
    most: usize,
    mut page: impl FnMut(Option<PaginatedRequestParams>) -> F,
) -> Result<bool, ServiceError>
where
    F: Future<Output = Result<(Vec<T>, Option<String>), ServiceError>>,
{
    let mut params = None;
    for _ in 0..MAX_LIST_PAGES {
        let (found, next) = page(params).await?;
        items.extend(found);
        let over = items.len() > most;
        items.truncate(most);
        if over || next.is_none() {
            return Ok(!over);
        }
        if items.len() == most {
            return Ok(false);
        }
        params = Some(PaginatedRequestParams::default().with_cursor(next));
    }
    Ok(false)
}

/// The first `most` items of a list that comes in pages, within [`LIST_LIMIT`].
async fn listed<T, F>(most: usize, page: impl FnMut(Option<PaginatedRequestParams>) -> F) -> List<T>
where
    F: Future<Output = Result<(Vec<T>, Option<String>), ServiceError>>,
{
    listed_within(LIST_LIMIT, most, page).await
}

async fn listed_within<T, F>(
    limit: Duration,
    most: usize,
    page: impl FnMut(Option<PaginatedRequestParams>) -> F,
) -> List<T>
where
    F: Future<Output = Result<(Vec<T>, Option<String>), ServiceError>>,
{
    let mut items = Vec::new();
    let read = tokio::time::timeout(limit, fill(&mut items, most, page)).await;
    let end = match read {
        Ok(Ok(true)) => End::Whole,
        Ok(Ok(false)) => End::Cut,
        Ok(Err(error)) => End::Failed(error.to_string()),
        Err(_) => End::Failed(text::no_list_in(limit.as_secs())),
    };
    List { items, end }
}

/// An address that can be shown and sent back.
pub(crate) fn is_address(address: &str) -> bool {
    let hidden = |c: char| c.is_control() || naparnik_core::display::is_unsafe(c);
    !address.trim().is_empty()
        && address.chars().take(MAX_ADDRESS_CHARS + 1).count() <= MAX_ADDRESS_CHARS
        && !address.contains(hidden)
}

/// An address that can also be typed (between quotes).
fn usable(address: &str) -> bool {
    is_address(address) && !address.contains('"')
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

/// Leaves out the prompts without a name and those whose command another one has ([`names::key`], by
/// which commands are looked up); how many.
fn distinct(prompts: &mut Vec<Prompt>) -> usize {
    let before = prompts.len();
    let mut taken = std::collections::HashSet::new();
    prompts.retain(|p| !p.typed.is_empty() && taken.insert(names::key(&p.typed)));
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

/// What a server says about its resources and prompts, without its secrets. The names and addresses that
/// are sent back to it stay as they are.
impl Server {
    /// The first of the texts that says something.
    fn first_line<'a>(&self, texts: impl IntoIterator<Item = Option<&'a str>>) -> String {
        let texts = texts.into_iter().flatten();
        let mut lines = texts.map(|text| self.said_within(&text, MAX_TEXT_CHARS));
        lines.find(|line| !line.is_empty()).unwrap_or_default()
    }

    fn resource(&self, found: rmcp::model::Resource) -> Resource {
        Resource {
            name: self.first_line([found.title.as_deref(), Some(&found.name)]),
            mime: self.first_line([found.mime_type.as_deref()]),
            address: found.uri,
            template: false,
        }
    }

    fn template(&self, found: rmcp::model::ResourceTemplate) -> Resource {
        Resource {
            name: self.first_line([found.title.as_deref(), Some(&found.name)]),
            mime: self.first_line([found.mime_type.as_deref()]),
            address: found.uri_template,
            template: true,
        }
    }

    fn prompt(&self, found: rmcp::model::Prompt) -> Prompt {
        let arguments = found.arguments.unwrap_or_default().into_iter();
        let argument = |argument: rmcp::model::PromptArgument| Argument {
            required: argument.required == Some(true),
            shown: self.said_within(&argument.name, MAX_ARGUMENT_CHARS),
            name: argument.name,
        };
        Prompt {
            typed: typed_name(&self.redact(&found.name)),
            about: self.first_line([found.description.as_deref(), found.title.as_deref()]),
            // One more than counts tells that there are too many.
            arguments: arguments.take(MAX_ARGUMENTS + 1).map(argument).collect(),
            name: found.name,
        }
    }
}

impl Server {
    /// What a list lacks because it could not be read to its end; `none`: it could not be read at all.
    fn missing<T>(&self, list: &List<T>, none: &str, part: &str) -> Option<String> {
        let End::Failed(why) = &list.end else {
            return None;
        };
        let what = if list.items.is_empty() { none } else { part };
        Some(format!("{what}: {}", self.said(why)))
    }

    async fn read_resources(&self, peer: &Peer<RoleClient>, offered: &mut Offered) {
        let resources = listed(MAX_RESOURCES, |params| async move {
            let page = peer.list_resources(params).await?;
            Ok((page.resources, page.next_cursor))
        });
        let templates = listed(MAX_TEMPLATES, |params| async move {
            let page = peer.list_resource_templates(params).await?;
            Ok((page.resource_templates, page.next_cursor))
        });
        let (resources, templates) = tokio::join!(resources, templates);
        let notes = &mut offered.notes;
        notes.extend(self.missing(&resources, text::NO_RESOURCE_LIST, text::PART_OF_RESOURCES));
        // Many servers with resources know no templates: that is no problem to tell.
        let known = Some(&templates).filter(|list| !list.items.is_empty());
        notes.extend(known.and_then(|list| self.missing(list, "", text::PART_OF_TEMPLATES)));
        if [&resources.end, &templates.end].contains(&&End::Cut) {
            notes.push(text::resources_cut(MAX_RESOURCES, MAX_TEMPLATES));
        }
        offered.cut = resources.is_part() || templates.is_part();
        let found = resources.items.into_iter().map(|r| self.resource(r));
        offered.resources = found
            .chain(templates.items.into_iter().map(|t| self.template(t)))
            .collect();
        let before = offered.resources.len();
        offered.resources.retain(|r| usable(&r.address));
        if offered.resources.len() < before {
            notes.push(text::bad_addresses(before - offered.resources.len()));
        }
    }

    async fn read_prompts(&self, peer: &Peer<RoleClient>, offered: &mut Offered) {
        let prompts = listed(MAX_PROMPTS, |params| async move {
            let page = peer.list_prompts(params).await?;
            Ok((page.prompts, page.next_cursor))
        });
        let prompts = prompts.await;
        let notes = &mut offered.notes;
        notes.extend(self.missing(&prompts, text::NO_PROMPT_LIST, text::PART_OF_PROMPTS));
        if prompts.end == End::Cut {
            notes.push(text::prompts_cut(MAX_PROMPTS));
        }
        offered.more_prompts = prompts.is_part();
        let found = prompts.items.into_iter().map(|p| self.prompt(p));
        let (mut whole, too_long): (Vec<_>, Vec<_>) =
            found.partition(|prompt| prompt.arguments.len() <= MAX_ARGUMENTS);
        if !too_long.is_empty() {
            let names: Vec<&str> = too_long.iter().map(|p| p.typed.as_str()).collect();
            notes.push(text::too_many_arguments(
                &crate::names_list(&names),
                MAX_ARGUMENTS,
            ));
        }
        let left_out = distinct(&mut whole);
        if left_out > 0 {
            notes.push(text::same_prompts(left_out));
        }
        offered.prompts = whole;
    }

    /// Asks what the server offers now on its connection `id`; the warnings name the server.
    pub(crate) async fn read_offers(&self, peer: &Peer<RoleClient>, id: usize) -> Vec<String> {
        let declared = capabilities(peer);
        let mut offered = Offered {
            has_resources: declared.resources.is_some(),
            ..Offered::default()
        };
        if declared.resources.is_some() {
            self.read_resources(peer, &mut offered).await;
        }
        if declared.prompts.is_some() {
            self.read_prompts(peer, &mut offered).await;
        }
        if !self.is_last(id) {
            // The lists of the next connection are the ones that count.
            return Vec::new();
        }
        for note in &mut offered.notes {
            *note = self.clean(note);
        }
        let named = |note: &String| format!("{} {}: {note}", text::SERVER, self.name());
        let warnings = offered.notes.iter().map(named).collect();
        *self.offered.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(offered);
        warnings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_word() {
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

    /// Names that a lookup cannot tell apart are one name.
    #[test]
    fn prompts_are_told_apart_as_commands_are() {
        let named = |typed: &str| Prompt {
            name: typed.to_owned(),
            typed: typed.to_owned(),
            about: String::new(),
            arguments: Vec::new(),
        };
        let mut prompts = ["\u{439}", "\u{438}\u{306}", "\u{419}", "", "b"]
            .map(named)
            .to_vec();
        assert_eq!(distinct(&mut prompts), 3);
        let left: Vec<&str> = prompts.iter().map(|p| p.typed.as_str()).collect();
        assert_eq!(left, ["\u{439}", "b"]);
    }

    /// A server that never ends its list is left after the pages that count.
    #[tokio::test]
    async fn an_endless_list_ends() {
        let mut asked = 0;
        let endless = listed(1000, |_| {
            asked += 1;
            std::future::ready(Ok((vec![asked], Some("next".to_owned()))))
        });
        let list = endless.await;
        assert_eq!((list.items.len(), list.end), (MAX_LIST_PAGES, End::Cut));
        let big = listed(10, |_| std::future::ready(Ok((vec![0; 100_000], None))));
        let list = big.await;
        assert_eq!((list.items.len(), list.end), (10, End::Cut));
    }

    /// Enough items: no further page is asked for, which could only fail.
    #[tokio::test]
    async fn a_list_stops_at_its_limit() {
        for (next, end) in [(Some("next".to_owned()), End::Cut), (None, End::Whole)] {
            let mut asked = 0;
            let list = listed(10, |_| {
                asked += 1;
                std::future::ready(Ok((vec![0; 10], next.clone())))
            });
            let list = list.await;
            assert_eq!((list.items.len(), list.end, asked), (10, end, 1));
        }
    }

    /// The pages read before one fails or does not come are kept.
    #[tokio::test]
    async fn a_later_page_that_fails_leaves_the_ones_before_it() {
        for hangs in [false, true] {
            let mut asked = 0;
            let list = listed_within(Duration::from_millis(100), 10, |_| {
                asked += 1;
                let first = asked == 1;
                async move {
                    if first {
                        return Ok((vec![1, 2], Some("next".to_owned())));
                    }
                    if hangs {
                        std::future::pending::<()>().await;
                    }
                    Err(ServiceError::TransportClosed)
                }
            });
            let list = list.await;
            assert_eq!(list.items, [1, 2]);
            assert!(list.is_part(), "{:?}", list.end);
            let late = list.end == End::Failed(text::no_list_in(0));
            assert_eq!(late, hangs, "{:?}", list.end);
        }
    }
}
