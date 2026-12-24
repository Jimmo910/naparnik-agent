//! The lists of a server, read once per connection: its tools, then its resources, templates and prompts,
//! all three at once.
//! A server that does not declare resources or prompts is not asked for them, and one that cannot list
//! them keeps its tools. Everything in the lists is the server's own text: it is limited in number and
//! length here and made one safe line where it is to be shown.

use std::collections::HashSet;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::names;
use rmcp::model::{PaginatedRequestParams, ServerCapabilities, Tool};
use rmcp::service::{Peer, RoleClient, ServiceError};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::launch::Problem;
use crate::oauth::Failure;
use crate::offers::{Argument, Prompt, Resource, Taken};
use crate::server::{MAX_LIST_PAGES, Server};
use crate::tool::{has_usable_schema, tool_name};
use crate::{MAX_TOOLS_PER_SERVER, text};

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
    /// The time was over, in words; the request of the sign-in the page was waiting for, if there was one.
    Late(String, Option<Failure>),
    /// Why there is no next page.
    Failed(ServiceError),
    /// The server does not give it to us (401), in words.
    Refused(String),
}

/// What an item of a list is for the limit of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Left out: it is there already, or it cannot be used.
    Out,
    /// Taken, but not counted: something is to be said about it.
    Beside,
    Counted,
}

/// The limits of a reading.
struct Limits<'a> {
    /// How long the first page may take, and how long each one after it.
    first: Duration,
    page: Duration,
    /// The end of the whole reading.
    over: Instant,
    /// How many counted items are taken.
    most: usize,
    /// The request of the sign-in that is still without an answer. Asked while the page is waited for.
    silent: &'a (dyn Fn() -> Option<Failure> + Sync),
}

impl<'a> Limits<'a> {
    /// Of a list that is read after the start.
    fn after_start(most: usize, silent: &'a (dyn Fn() -> Option<Failure> + Sync)) -> Self {
        Self {
            first: PAGE_LIMIT,
            page: PAGE_LIMIT,
            over: sleep(LIST_LIMIT).deadline(),
            most,
            silent,
        }
    }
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
            _ => !self.items.is_empty(),
        }
    }

    /// Its end was not reached, also when nothing came at all.
    fn is_unread(&self) -> bool {
        !matches!(self.end, End::Whole | End::Cut)
    }
}

/// Adds the pages of a list to `items`, each within its time, until there are enough of those that
/// `place` counts; no page is asked for then.
async fn fill<T, F>(
    items: &mut Vec<T>,
    limits: &Limits<'_>,
    mut place: impl FnMut(&T) -> Place,
    mut page: impl FnMut(Option<PaginatedRequestParams>) -> F,
) -> End
where
    F: Future<Output = Result<(Vec<T>, Option<String>), ServiceError>>,
{
    let mut counted = 0;
    let mut params = None;
    let mut limit = limits.first;
    for _ in 0..MAX_LIST_PAGES {
        // Kept to the end of the turn: without it nothing waits for the sign-in any more.
        let mut asked = pin!(page(params));
        let (found, next) = match timeout(limit, asked.as_mut()).await {
            Ok(Ok(read)) => read,
            Ok(Err(error)) => return End::Failed(error),
            Err(_) => return End::Late(text::no_list_in(limit.as_secs()), (limits.silent)()),
        };
        for item in found {
            match place(&item) {
                Place::Out => continue,
                Place::Beside => {}
                Place::Counted if counted == limits.most => return End::Cut,
                Place::Counted => counted += 1,
            }
            items.push(item);
        }
        if next.is_none() {
            return End::Whole;
        }
        if counted == limits.most {
            return End::Cut;
        }
        params = Some(PaginatedRequestParams::default().with_cursor(next));
        limit = limits.page;
    }
    End::Endless
}

/// What is taken of a list that comes in pages ([`fill`]) until its time is over.
async fn listed<T, F>(
    limits: Limits<'_>,
    place: impl FnMut(&T) -> Place,
    page: impl FnMut(Option<PaginatedRequestParams>) -> F,
) -> List<T>
where
    F: Future<Output = Result<(Vec<T>, Option<String>), ServiceError>>,
{
    let mut items = Vec::new();
    let over = async {
        sleep_until(limits.over).await;
        (limits.silent)()
    };
    let end = tokio::select! {
        biased;
        end = fill(&mut items, &limits, place, page) => end,
        silent = over => End::Late(text::LIST_NOT_IN_TIME.to_owned(), silent),
    };
    List { items, end }
}

/// Of the items with one `key` only the first; it counts.
fn once<T>(key: fn(&T) -> &str) -> impl FnMut(&T) -> Place {
    let mut known = HashSet::new();
    move |item| {
        if known.insert(key(item).to_owned()) {
            Place::Counted
        } else {
            Place::Out
        }
    }
}

/// Which tools count: those that [`crate::offer`] offers. The others stay in the list for what it says
/// about them.
struct Usable<'a> {
    server: &'a Server,
    /// The names as the server gives them.
    known: HashSet<String>,
    /// The names of the counted ones, as the model gets them.
    counted: HashSet<String>,
}

impl<'a> Usable<'a> {
    fn new(server: &'a Server) -> Self {
        Self {
            server,
            known: HashSet::new(),
            counted: HashSet::new(),
        }
    }

    fn place(&mut self, tool: &Tool) -> Place {
        if !self.known.insert(tool.name.to_string()) {
            return Place::Out;
        }
        let counts = self.counted.len() < MAX_TOOLS_PER_SERVER
            && self.server.config.tool_enabled(&tool.name)
            && has_usable_schema(tool)
            && self
                .counted
                .insert(tool_name(self.server.name(), &tool.name));
        if counts {
            Place::Counted
        } else {
            Place::Beside
        }
    }
}

/// Which prompts count: those that become commands. Commands are looked up by [`names::key`], so the first
/// prompt with a key is the one that is taken.
#[derive(Default)]
struct Commands {
    /// The names as the server gives them.
    known: HashSet<String>,
    keys: HashSet<String>,
    /// Prompts without a name or with the key of another one.
    left_out: usize,
}

impl Commands {
    /// The place of the prompt `name`, which is typed as `typed` and has so many arguments.
    fn place(&mut self, name: &str, typed: &str, arguments: usize) -> Place {
        if !self.known.insert(name.to_owned()) {
            return Place::Out;
        }
        if arguments > MAX_ARGUMENTS {
            return Place::Beside;
        }
        if typed.is_empty() || !self.keys.insert(names::key(typed)) {
            self.left_out += 1;
            return Place::Out;
        }
        Place::Counted
    }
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

    /// What the user types for the prompt `name`.
    fn typed(&self, name: &str) -> String {
        typed_name(&self.redact(name))
    }

    fn prompt(&self, found: rmcp::model::Prompt) -> Prompt {
        let arguments = found.arguments.unwrap_or_default().into_iter();
        let argument = |argument: rmcp::model::PromptArgument| Argument {
            required: argument.required == Some(true),
            shown: self.said_within(&argument.name, MAX_ARGUMENT_CHARS),
            name: argument.name,
        };
        Prompt {
            typed: self.typed(&found.name),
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
            End::Late(_, Some(silent)) => silent.for_screen(self.name()),
            End::Late(why, None) => why.clone(),
            End::Failed(error) => match self.not_renewed(error) {
                Some(problem) => problem.screen,
                None => self.said(error),
            },
            End::Refused(why) => why.clone(),
        };
        let what = if list.items.is_empty() { none } else { part };
        Some(format!("{what}: {why}"))
    }

    /// The tools of a server that is starting. The first page has until `over`, the end of its start timeout;
    /// each later one also no more than [`PAGE_LIMIT`]. How many of them are offered is decided later
    /// ([`crate::offer`]). An error: none came, or the server wants a sign-in.
    pub(crate) async fn read_tools(
        &self,
        peer: &Peer<RoleClient>,
        over: Instant,
    ) -> Result<List<Tool>, Problem> {
        let page = |params: Option<PaginatedRequestParams>| async move {
            let page = peer.list_tools(Some(params.unwrap_or_default())).await?;
            Ok((page.tools, page.next_cursor))
        };
        let limits = Limits {
            first: Duration::MAX,
            page: PAGE_LIMIT,
            over,
            most: MAX_TOOLS_PER_SERVER,
            silent: &|| self.silent_sign_in(),
        };
        let mut usable = Usable::new(self);
        let mut list = listed(limits, |tool| usable.place(tool), page).await;
        let none = list.items.is_empty();
        match &list.end {
            // It may serve resources and prompts only.
            End::Failed(ServiceError::McpError(_)) if none && !has_tools(peer) => {
                list.end = End::Whole;
            }
            End::Failed(error) => {
                let problem = self.not_listed(error).await;
                // The tools read so far are of no use without a sign-in.
                if none || problem.sign_in {
                    return Err(problem);
                }
                self.explain_refusal(&mut list).await;
            }
            End::Late(_, silent) if none => return Err(self.start_timeout(silent.as_ref())),
            _ => {}
        }
        Ok(list)
    }

    /// The server has refused to go on with `list` of the connection `id`: if that was made with a sign-in,
    /// the sign-in is over, and the connection is closed as after a call.
    async fn check_refusal<T>(&self, list: &mut List<T>, id: usize) {
        if let End::Failed(error) = &list.end {
            self.list_refused(error, id).await;
        }
        self.explain_refusal(list).await;
    }

    /// Finds the words for a refusal to go on with `list`. The server may have to be asked whether it can be
    /// signed in to: no longer than for a page.
    async fn explain_refusal<T>(&self, list: &mut List<T>) {
        let End::Failed(error) = &list.end else {
            return;
        };
        let why = timeout(PAGE_LIMIT, self.why_list_refused(error)).await;
        if let Some(why) = why.unwrap_or_else(|_| Some(text::NOT_LET_IN_UNKNOWN.to_owned())) {
            list.end = End::Refused(why);
        }
    }

    async fn read_resources(&self, peer: &Peer<RoleClient>, id: usize) -> Taken<Resource> {
        let silent = || self.silent_sign_in();
        let page = |params| async move {
            let page = peer.list_resources(params).await?;
            Ok((page.resources, page.next_cursor))
        };
        let limits = Limits::after_start(MAX_RESOURCES, &silent);
        let resources = listed(limits, once(|r: &rmcp::model::Resource| &r.uri), page);
        let page = |params| async move {
            let page = peer.list_resource_templates(params).await?;
            Ok((page.resource_templates, page.next_cursor))
        };
        let limits = Limits::after_start(MAX_TEMPLATES, &silent);
        let address = once(|t: &rmcp::model::ResourceTemplate| &t.uri_template);
        let templates = listed(limits, address, page);
        let (mut resources, mut templates) = tokio::join!(resources, templates);
        self.check_refusal(&mut resources, id).await;
        self.check_refusal(&mut templates, id).await;
        let mut notes = Vec::new();
        notes.extend(self.missing(&resources, text::NO_RESOURCE_LIST, text::PART_OF_RESOURCES));
        // Many servers with resources know no templates: that is no problem to tell.
        if matches!(templates.end, End::Refused(_)) || !templates.items.is_empty() {
            let (none, part) = (text::NO_TEMPLATE_LIST, text::PART_OF_TEMPLATES);
            notes.extend(self.missing(&templates, none, part));
        }
        if matches!(resources.end, End::Cut) || matches!(templates.end, End::Cut) {
            notes.push(text::resources_cut(MAX_RESOURCES, MAX_TEMPLATES));
        }
        let cut = resources.is_part() || templates.is_part();
        let unread = resources.is_unread();
        let found = resources.items.into_iter().map(|r| self.resource(r));
        let mut items: Vec<Resource> = found
            .chain(templates.items.into_iter().map(|t| self.template(t)))
            .collect();
        let before = items.len();
        items.retain(|r| usable(&r.address));
        if items.len() < before {
            notes.push(text::bad_addresses(before - items.len()));
        }
        Taken {
            unread,
            ..self.taken(items, cut, &notes)
        }
    }

    async fn read_prompts(&self, peer: &Peer<RoleClient>, id: usize) -> Taken<Prompt> {
        let page = |params| async move {
            let page = peer.list_prompts(params).await?;
            Ok((page.prompts, page.next_cursor))
        };
        let mut commands = Commands::default();
        let place = |found: &rmcp::model::Prompt| {
            let arguments = found.arguments.as_ref().map_or(0, Vec::len);
            commands.place(&found.name, &self.typed(&found.name), arguments)
        };
        let silent = || self.silent_sign_in();
        let limits = Limits::after_start(MAX_PROMPTS, &silent);
        let mut prompts = listed(limits, place, page).await;
        self.check_refusal(&mut prompts, id).await;
        let mut notes = Vec::new();
        notes.extend(self.missing(&prompts, text::NO_PROMPT_LIST, text::PART_OF_PROMPTS));
        if matches!(prompts.end, End::Cut) {
            notes.push(text::prompts_cut(MAX_PROMPTS));
        }
        let (cut, unread) = (prompts.is_part(), prompts.is_unread());
        let found = prompts.items.into_iter().map(|p| self.prompt(p));
        let (whole, too_long): (Vec<_>, Vec<_>) =
            found.partition(|prompt| prompt.arguments.len() <= MAX_ARGUMENTS);
        if !too_long.is_empty() {
            let names: Vec<&str> = too_long.iter().map(|p| p.typed.as_str()).collect();
            notes.push(text::too_many_arguments(
                &crate::names_list(&names),
                MAX_ARGUMENTS,
            ));
        }
        if commands.left_out > 0 {
            notes.push(text::same_prompts(commands.left_out));
        }
        Taken {
            unread,
            ..self.taken(whole, cut, &notes)
        }
    }

    /// A list that has been read.
    fn taken<T>(&self, items: Vec<T>, cut: bool, notes: &[String]) -> Taken<T> {
        Taken {
            items,
            cut,
            unread: false,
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
        let cut = matches!(tools.end, End::Cut).then(|| text::tools_cut(MAX_TOOLS_PER_SERVER));
        let missing = missing.iter().chain(&cut);
        let missing = missing.map(|note| self.clean(note)).collect();
        let declared = capabilities(&peer);
        let (resources, prompts) = (declared.resources.is_some(), declared.prompts.is_some());
        self.lists_begin(id, resources, prompts, missing);
        let server = Arc::clone(self);
        tokio::spawn(async move {
            let resources = async {
                if resources {
                    let list = server.read_resources(&peer, id).await;
                    server.list_came(id, |offered| offered.resources = list);
                }
            };
            let prompts = async {
                if prompts {
                    let list = server.read_prompts(&peer, id).await;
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

    /// Names that a lookup cannot tell apart are one name. One with too many arguments is no command: it
    /// takes the name from nobody.
    #[test]
    fn prompts_are_told_apart_as_commands_are() {
        let mut commands = Commands::default();
        let mut place = |name: &str, arguments| commands.place(name, name, arguments);
        assert_eq!(place("B", MAX_ARGUMENTS + 1), Place::Beside);
        for counted in ["\u{439}", "b"] {
            assert_eq!(place(counted, 0), Place::Counted, "{counted}");
        }
        for out in ["\u{438}\u{306}", "\u{419}", "", "b"] {
            assert_eq!(place(out, 0), Place::Out, "{out}");
        }
        // The same name again is no other prompt.
        assert_eq!(commands.left_out, 3);
    }

    /// [`listed`] with the limits of what comes after the start.
    async fn offers_listed<F>(
        most: usize,
        page: impl FnMut(Option<PaginatedRequestParams>) -> F,
    ) -> List<String>
    where
        F: Future<Output = Result<(Vec<String>, Option<String>), ServiceError>>,
    {
        let limits = Limits::after_start(most, &|| None);
        listed(limits, once(|n: &String| n), page).await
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
            let endless = offers_listed(1000, |_| {
                asked += 1;
                std::future::ready(Ok((numbers(asked * new, 1), next())))
            });
            let list = endless.await;
            assert_eq!((list.items.len(), asked), (read, MAX_LIST_PAGES));
            assert!(matches!(list.end, End::Endless), "{:?}", list.end);
            assert!(list.is_part());
        }
        let big = |_| std::future::ready(Ok((numbers(0, 100_000), None)));
        let list = offers_listed(10, big).await;
        assert_eq!(list.items.len(), 10);
        assert!(matches!(list.end, End::Cut), "{:?}", list.end);
    }

    /// Enough items: no further page is asked for, which could only fail. One that came before does not
    /// count.
    #[tokio::test]
    async fn a_list_stops_at_its_limit() {
        for more in [true, false] {
            let mut asked = 0;
            let list = offers_listed(10, |_| {
                asked += 1;
                let twice = [numbers(0, 10), numbers(0, 10)].concat();
                std::future::ready(Ok((twice, next().filter(|_| more))))
            });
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
        offers_listed(1000, pages).await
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
        assert!(matches!(&none.end, End::Late(why, None) if *why == late));
        assert!(!none.is_part() && none.is_unread());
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
            let limits = Limits {
                first: Duration::MAX,
                page: limit,
                over: sleep(over).deadline(),
                ..Limits::after_start(10, &|| None)
            };
            let list = listed(limits, once(|n: &String| n), pages).await;
            assert_eq!(list.items, numbers(1, 2));
            assert!(list.is_part(), "{:?}", list.end);
            let why = match list.end {
                End::Late(why, _) => Some(why),
                _ => None,
            };
            assert_eq!(why, late);
        }
    }

    /// What is taken beside the count neither fills the list nor ends it.
    #[tokio::test]
    async fn only_what_counts_fills_a_list() {
        let mut asked = 0;
        let pages = |_| {
            asked += 1;
            std::future::ready(Ok((numbers(asked * 10, 10), next())))
        };
        // One of ten counts.
        let place = |n: &String| {
            if n.ends_with('0') {
                Place::Counted
            } else {
                Place::Beside
            }
        };
        let list = listed(Limits::after_start(3, &|| None), place, pages).await;
        assert_eq!((list.items.len(), asked), (30, 3));
        assert!(matches!(list.end, End::Cut), "{:?}", list.end);
    }
}
