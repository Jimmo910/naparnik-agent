//! The lists of a server, read once per connection: its tools, then its resources, templates and prompts,
//! all three at once.
//! A server that does not declare resources or prompts is not asked for them, and one that cannot list
//! them keeps its tools. Everything in the lists is the server's own text: it is limited in number and
//! length here and made one safe line where it is to be shown.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::names;
use rmcp::model::{PaginatedRequestParams, ServerCapabilities, Tool};
use rmcp::service::{Peer, RoleClient, ServiceError};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::launch::Problem;
use crate::offers::{Argument, Prompt, Resource, Taken};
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
/// How long one page of a list may take, and how long a whole list. Both come on top of the start
/// timeout: a server that does not answer here has started all the same.
const PAGE_LIMIT: Duration = Duration::from_secs(5);
pub(crate) const LIST_LIMIT: Duration = Duration::from_secs(60);

/// How the reading of a list ended.
#[derive(Debug)]
enum End {
    Whole,
    /// The server has more than is taken.
    Cut,
    /// There was still a next page after [`MAX_LIST_PAGES`].
    Endless,
    /// The time was over, in words.
    Late(String),
    /// Why there is no next page.
    Failed(ServiceError),
}

/// What was read of a list, also when a later page failed.
#[derive(Debug)]
pub(crate) struct List<T> {
    pub(crate) items: Vec<T>,
    end: End,
}

impl<T> List<T> {
    /// Some of the server's items are missing here.
    fn is_part(&self) -> bool {
        match self.end {
            End::Whole => false,
            End::Cut => true,
            End::Endless | End::Late(_) | End::Failed(_) => !self.items.is_empty(),
        }
    }
}

/// Adds the pages of a list to `items` up to `most`, each within `limit`; of the items with one `key`
/// only the first. No page is asked for once there are enough.
async fn fill<T, F>(
    items: &mut Vec<T>,
    limit: Duration,
    most: usize,
    key: fn(&T) -> &str,
    mut page: impl FnMut(Option<PaginatedRequestParams>) -> F,
) -> End
where
    F: Future<Output = Result<(Vec<T>, Option<String>), ServiceError>>,
{
    let mut known = HashSet::new();
    let mut params = None;
    for _ in 0..MAX_LIST_PAGES {
        let (found, next) = match timeout(limit, page(params)).await {
            Ok(Ok(read)) => read,
            Ok(Err(error)) => return End::Failed(error),
            Err(_) => return End::Late(text::no_list_in(limit.as_secs())),
        };
        for item in found {
            if !known.insert(key(&item).to_owned()) {
                continue;
            }
            if items.len() == most {
                return End::Cut;
            }
            items.push(item);
        }
        if next.is_none() {
            return End::Whole;
        }
        if items.len() == most {
            return End::Cut;
        }
        params = Some(PaginatedRequestParams::default().with_cursor(next));
    }
    End::Endless
}

/// The first `most` items of a list that comes in pages ([`fill`]), read until `over`.
async fn listed<T, F>(
    over: impl Future<Output = ()>,
    limit: Duration,
    most: usize,
    key: fn(&T) -> &str,
    page: impl FnMut(Option<PaginatedRequestParams>) -> F,
) -> List<T>
where
    F: Future<Output = Result<(Vec<T>, Option<String>), ServiceError>>,
{
    let mut items = Vec::new();
    let end = tokio::select! {
        biased;
        end = fill(&mut items, limit, most, key, page) => end,
        () = over => End::Late(text::LIST_NOT_IN_TIME.to_owned()),
    };
    List { items, end }
}

/// [`listed`] for what comes after the start.
async fn offers_listed<T, F>(
    most: usize,
    key: fn(&T) -> &str,
    page: impl FnMut(Option<PaginatedRequestParams>) -> F,
) -> List<T>
where
    F: Future<Output = Result<(Vec<T>, Option<String>), ServiceError>>,
{
    listed(sleep(LIST_LIMIT), PAGE_LIMIT, most, key, page).await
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
    let mut taken = HashSet::new();
    prompts.retain(|p| !p.typed.is_empty() && taken.insert(names::key(&p.typed)));
    before - prompts.len()
}

fn capabilities(peer: &Peer<RoleClient>) -> ServerCapabilities {
    let info = peer.peer_info();
    info.map(|info| info.capabilities.clone())
        .unwrap_or_default()
}

/// The server declares tools. One that does not may have them all the same.
fn has_tools(peer: &Peer<RoleClient>) -> bool {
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
        let why = match &list.end {
            End::Whole | End::Cut => return None,
            End::Endless => text::endless_list(MAX_LIST_PAGES),
            End::Late(why) => why.clone(),
            End::Failed(error) => match self.not_renewed(error) {
                Some(problem) => problem.screen,
                None => self.said(error),
            },
        };
        let what = if list.items.is_empty() { none } else { part };
        Some(format!("{what}: {why}"))
    }

    /// The tools of a server that is starting until `over`, the end of its start timeout, however long a
    /// page takes. How many of them are offered is decided later ([`crate::offer`]). An error: none came,
    /// or the server wants a sign-in.
    pub(crate) async fn read_tools(
        &self,
        peer: &Peer<RoleClient>,
        over: Instant,
    ) -> Result<List<Tool>, Problem> {
        let page = |params: Option<PaginatedRequestParams>| async move {
            let page = peer.list_tools(Some(params.unwrap_or_default())).await?;
            Ok((page.tools, page.next_cursor))
        };
        let list = listed(
            sleep_until(over),
            Duration::MAX,
            usize::MAX,
            |tool| tool.name.as_ref(),
            page,
        );
        let mut list = list.await;
        let none = list.items.is_empty();
        match &list.end {
            // It may serve resources and prompts only.
            End::Failed(ServiceError::McpError(_)) if none && !has_tools(peer) => {
                list.end = End::Whole;
            }
            End::Failed(error) if none || error.is_authorization_required() => {
                return Err(self.not_listed(error).await);
            }
            End::Late(_) if none => {
                return Err(Problem::start_timeout(
                    self.config.startup_timeout.as_secs(),
                ));
            }
            _ => {}
        }
        Ok(list)
    }

    async fn read_resources(&self, peer: &Peer<RoleClient>) -> Taken<Resource> {
        let page = |params| async move {
            let page = peer.list_resources(params).await?;
            Ok((page.resources, page.next_cursor))
        };
        let resources = offers_listed(MAX_RESOURCES, |r| r.uri.as_str(), page);
        let page = |params| async move {
            let page = peer.list_resource_templates(params).await?;
            Ok((page.resource_templates, page.next_cursor))
        };
        let templates = offers_listed(MAX_TEMPLATES, |t| t.uri_template.as_str(), page);
        let (resources, templates) = tokio::join!(resources, templates);
        let mut notes = Vec::new();
        notes.extend(self.missing(&resources, text::NO_RESOURCE_LIST, text::PART_OF_RESOURCES));
        // Many servers with resources know no templates: that is no problem to tell.
        let known = Some(&templates).filter(|list| !list.items.is_empty());
        notes.extend(known.and_then(|list| self.missing(list, "", text::PART_OF_TEMPLATES)));
        if matches!(resources.end, End::Cut) || matches!(templates.end, End::Cut) {
            notes.push(text::resources_cut(MAX_RESOURCES, MAX_TEMPLATES));
        }
        let cut = resources.is_part() || templates.is_part();
        let found = resources.items.into_iter().map(|r| self.resource(r));
        let mut items: Vec<Resource> = found
            .chain(templates.items.into_iter().map(|t| self.template(t)))
            .collect();
        let before = items.len();
        items.retain(|r| usable(&r.address));
        if items.len() < before {
            notes.push(text::bad_addresses(before - items.len()));
        }
        self.taken(items, cut, &notes)
    }

    async fn read_prompts(&self, peer: &Peer<RoleClient>) -> Taken<Prompt> {
        let page = |params| async move {
            let page = peer.list_prompts(params).await?;
            Ok((page.prompts, page.next_cursor))
        };
        let prompts = offers_listed(MAX_PROMPTS, |p| p.name.as_str(), page).await;
        let mut notes = Vec::new();
        notes.extend(self.missing(&prompts, text::NO_PROMPT_LIST, text::PART_OF_PROMPTS));
        if matches!(prompts.end, End::Cut) {
            notes.push(text::prompts_cut(MAX_PROMPTS));
        }
        let cut = prompts.is_part();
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
        self.taken(whole, cut, &notes)
    }

    /// A list that has been read.
    fn taken<T>(&self, items: Vec<T>, cut: bool, notes: &[String]) -> Taken<T> {
        Taken {
            items,
            cut,
            reading: false,
            notes: notes.iter().map(|note| self.clean(note)).collect(),
        }
    }

    /// Asks what the server offers now on its connection `id`, which gave `tools`, on a task of its own.
    /// The lists are [`Taken::reading`] at once and come independently: a long one holds up no other. The
    /// task gives the warnings about them, which name the server.
    pub(crate) fn start_lists(
        self: &Arc<Self>,
        peer: Peer<RoleClient>,
        id: usize,
        tools: &List<Tool>,
    ) -> JoinHandle<Vec<String>> {
        let missing = self.missing(tools, text::LIST_FAILED, text::PART_OF_TOOLS);
        let missing = missing.iter().map(|note| self.clean(note)).collect();
        let declared = capabilities(&peer);
        let (resources, prompts) = (declared.resources.is_some(), declared.prompts.is_some());
        self.lists_begin(id, resources, prompts, missing);
        let server = Arc::clone(self);
        tokio::spawn(async move {
            let resources = async {
                if resources {
                    let list = server.read_resources(&peer).await;
                    server.list_came(id, |offered| offered.resources = list);
                }
            };
            let prompts = async {
                if prompts {
                    let list = server.read_prompts(&peer).await;
                    server.list_came(id, |offered| offered.prompts = list);
                }
            };
            tokio::join!(resources, prompts);
            server.list_warnings(id)
        })
    }

    /// What is wrong with the lists of the connection `id`, if there is no later one.
    fn list_warnings(&self, id: usize) -> Vec<String> {
        let offered = Arc::clone(&self.offered.borrow());
        if offered.connection != Some(id) {
            return Vec::new();
        }
        let named = |note: String| format!("{} {}: {note}", text::SERVER, self.name());
        offered.notes().into_iter().map(named).collect()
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

    /// Items `from`, `from + 1`, ..., so many.
    fn numbers(from: usize, count: usize) -> Vec<String> {
        (from..from + count).map(|n| n.to_string()).collect()
    }

    fn next() -> Option<String> {
        Some("next".to_owned())
    }

    /// A server that never ends its list is left after the pages that count, also when each is the same.
    #[tokio::test]
    async fn an_endless_list_ends() {
        for (new, read) in [(1, MAX_LIST_PAGES), (0, 1)] {
            let mut asked = 0;
            let endless = offers_listed(
                1000,
                |n: &String| n,
                |_| {
                    asked += 1;
                    std::future::ready(Ok((numbers(asked * new, 1), next())))
                },
            );
            let list = endless.await;
            assert_eq!((list.items.len(), asked), (read, MAX_LIST_PAGES));
            assert!(matches!(list.end, End::Endless), "{:?}", list.end);
            assert!(list.is_part());
        }
        let big = |_| std::future::ready(Ok((numbers(0, 100_000), None)));
        let list = offers_listed(10, |n: &String| n, big).await;
        assert_eq!(list.items.len(), 10);
        assert!(matches!(list.end, End::Cut), "{:?}", list.end);
    }

    /// Enough items: no further page is asked for, which could only fail. One that came before does not
    /// count.
    #[tokio::test]
    async fn a_list_stops_at_its_limit() {
        for more in [true, false] {
            let mut asked = 0;
            let list = offers_listed(
                10,
                |n: &String| n,
                |_| {
                    asked += 1;
                    let twice = [numbers(0, 10), numbers(0, 10)].concat();
                    std::future::ready(Ok((twice, next().filter(|_| more))))
                },
            );
            let list = list.await;
            assert_eq!((list.items, asked), (numbers(0, 10), 1));
            assert_eq!(matches!(list.end, End::Cut), more, "{:?}", list.end);
            assert_eq!(matches!(list.end, End::Whole), !more, "{:?}", list.end);
        }
    }

    /// Reads ten pages that take so long each.
    async fn ten_pages(each: Duration) -> List<String> {
        let mut asked = 0;
        let pages = |_| {
            asked += 1;
            let (from, next) = (asked * 2, next().filter(|_| asked < 10));
            async move {
                sleep(each).await;
                Ok((numbers(from, 2), next))
            }
        };
        offers_listed(1000, |n: &String| n, pages).await
    }

    /// The time is that of a page; a list as a whole has a larger one.
    #[tokio::test(start_paused = true)]
    async fn a_list_of_slow_pages_is_read_to_its_end() {
        let list = ten_pages(PAGE_LIMIT.mul_f64(0.98)).await;
        assert_eq!(list.items.len(), 20);
        assert!(matches!(list.end, End::Whole), "{:?}", list.end);

        let none = ten_pages(PAGE_LIMIT.mul_f64(1.1)).await;
        assert!(none.items.is_empty());
        let late = text::no_list_in(PAGE_LIMIT.as_secs());
        assert!(matches!(&none.end, End::Late(why) if *why == late));
    }

    /// The pages read before one fails or does not come, or before the time of the whole list is over, are
    /// kept.
    #[tokio::test(start_paused = true)]
    async fn a_later_page_that_fails_leaves_the_ones_before_it() {
        let slow = PAGE_LIMIT.mul_f64(1.1);
        for (limit, over, late) in [
            (PAGE_LIMIT, LIST_LIMIT, Some(text::no_list_in(5))),
            (
                LIST_LIMIT,
                PAGE_LIMIT,
                Some(text::LIST_NOT_IN_TIME.to_owned()),
            ),
            (LIST_LIMIT, LIST_LIMIT, None),
        ] {
            let mut asked = 0;
            let pages = |_| {
                asked += 1;
                let first = asked == 1;
                async move {
                    if first {
                        return Ok((numbers(1, 2), next()));
                    }
                    sleep(slow).await;
                    Err(ServiceError::TransportClosed)
                }
            };
            let list = listed(sleep(over), limit, 10, |n: &String| n, pages).await;
            assert_eq!(list.items, numbers(1, 2));
            assert!(list.is_part(), "{:?}", list.end);
            let why = match list.end {
                End::Late(why) => Some(why),
                _ => None,
            };
            assert_eq!(why, late);
        }
    }
}
