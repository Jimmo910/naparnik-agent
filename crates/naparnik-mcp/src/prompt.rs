//! `/server:prompt arguments`: the messages a server returns for a prompt, as one text of the user's
//! message, marked as the server's.

use std::sync::Arc;

use naparnik_core::names::key;
use naparnik_core::server_offers::PromptText;
use naparnik_core::tool::truncate_middle;
use naparnik_core::workmate::Invocation;
use rmcp::model::{ContentBlock, GetPromptRequestParams, PromptMessage, ResourceContents, Role};
use serde_json::{Map, Value};
use tokio::time::Instant;

use crate::line::line;
use crate::offers::{Offered, Offers, Prompt};
use crate::request::Failure;
use crate::resource::not_text;
use crate::server::Server;
use crate::{model_text, text};

/// Longest text of a prompt, in characters; the middle of a longer one is left out.
const MAX_PROMPT_CHARS: usize = 30_000;
/// Longest first line of a prompt on the screen.
const MAX_FIRST_LINE_CHARS: usize = 200;

impl Prompt {
    /// The arguments as the help shows them: `<required> [other]`.
    pub(crate) fn usage(&self) -> String {
        let shown = self.arguments.iter().map(|argument| {
            let name = &argument.shown;
            if argument.required {
                format!("<{name}>")
            } else {
                format!("[{name}]")
            }
        });
        shown.collect::<Vec<_>>().join(" ")
    }

    /// The typed words by the order of the arguments; the last one takes the rest of the line. With
    /// fewer words than arguments the required ones are filled first, then the others from the left.
    /// `None`: a required one is missing, or there is a word for none.
    fn arguments(&self, typed: &str) -> Option<Map<String, Value>> {
        let words = typed.split_whitespace().count();
        let required = self.arguments.iter().filter(|a| a.required).count();
        // Words left for the arguments that can be left out.
        let mut spare = words.checked_sub(required)?;
        let mut given = Map::new();
        let mut rest = typed.trim();
        for (at, argument) in self.arguments.iter().enumerate() {
            if !argument.required {
                if spare == 0 {
                    continue;
                }
                spare -= 1;
            }
            let last = at + 1 == self.arguments.len();
            let split = rest.split_once(char::is_whitespace).filter(|_| !last);
            let (word, after) = split.unwrap_or((rest, ""));
            given.insert(argument.name.clone(), Value::from(word));
            rest = after.trim_start();
        }
        rest.is_empty().then_some(given)
    }

    /// Every argument that can be left out stands behind the required ones.
    fn is_in_order(&self) -> bool {
        self.arguments.is_sorted_by_key(|a| !a.required)
    }
}

/// The text of a part; pictures, sounds and other bytes are refused.
fn part(server: &str, content: ContentBlock) -> Result<String, Failure> {
    let refused = |mime: &str| Err(not_text(text::PROMPT_PART, Some(mime)));
    match content {
        ContentBlock::Text(text) => Ok(text.text),
        ContentBlock::Image(image) => refused(&image.mime_type),
        ContentBlock::Audio(audio) => refused(&audio.mime_type),
        ContentBlock::ResourceLink(link) => Ok(model_text::resource_link(server, &link.uri)),
        ContentBlock::Resource(embedded) => match embedded.resource {
            ResourceContents::TextResourceContents { uri, text, .. } => {
                Ok(model_text::resource(server, &uri, &text))
            }
            ResourceContents::BlobResourceContents { mime_type, .. } => {
                refused(mime_type.as_deref().unwrap_or_default())
            }
            _ => refused(""),
        },
        _ => refused(""),
    }
}

/// The messages in their order. One the server gives as an answer of the assistant is quoted: the
/// model did not say it.
fn body(server: &str, messages: Vec<PromptMessage>) -> Result<String, Failure> {
    let mut parts = Vec::with_capacity(messages.len());
    for message in messages {
        let text = part(server, message.content)?;
        parts.push(match message.role {
            Role::Assistant => model_text::quoted_answer(&text),
            _ => text,
        });
    }
    Ok(parts.join("\n\n"))
}

impl Server {
    /// The prompt the user calls `typed`. For one that is not known the server is connected, if it is not,
    /// and the end of a list that is still being read is waited for, all until `over`.
    async fn prompt_named(self: &Arc<Self>, typed: &str, over: Instant) -> Result<Prompt, String> {
        let wanted = key(typed);
        let find = |offered: &Offered| {
            let mut prompts = offered.prompts.items.iter();
            prompts.find(|prompt| key(&prompt.typed) == wanted).cloned()
        };
        if let Some(prompt) = find(&self.offered()) {
            return Ok(prompt);
        }
        if self.connected_by(over).await.is_err() {
            return Err(self.state_line());
        }
        let enough = |now: &Offered| !now.prompts.reading || find(now).is_some();
        let in_time = self.lists_until(enough, over).await;
        let offered = self.offered();
        find(&offered).ok_or_else(|| self.why_no_prompt(&offered, in_time))
    }

    /// Why a prompt is not in the list `offered`; `in_time`: the list was read to its end, wherever that is.
    fn why_no_prompt(&self, offered: &Offered, in_time: bool) -> String {
        if self.wants_sign_in() {
            return self.state_line();
        }
        if !in_time {
            return text::prompts_not_in_time(self.name(), self.config.tool_timeout.as_secs());
        }
        let why = offered.prompts.notes.first();
        match why.filter(|_| offered.prompts.is_part()) {
            Some(why) => text::prompt_not_found(self.name(), why),
            None => text::NO_SUCH_PROMPT.to_owned(),
        }
    }

    /// Its state on one line, without what it wrote to stderr.
    fn state_line(&self) -> String {
        let state = self.state().describe();
        text::server_state(self.name(), state.lines().next().unwrap_or_default())
    }
}

impl Offers {
    pub(crate) async fn call_prompt(&self, call: &Invocation) -> Result<PromptText, String> {
        let unknown = || text::NO_SUCH_PROMPT.to_owned();
        let (name, typed) = call.name.split_once(':').ok_or_else(unknown)?;
        // Names of servers are in lower case.
        let server = self.server(&name.to_lowercase()).ok_or_else(unknown)?;
        // One for the list and the request.
        let over = server.call_deadline();
        let prompt = server.prompt_named(typed, over).await?;
        let arguments = prompt.arguments(&call.args).ok_or_else(|| {
            let usage = format!("/{}:{} {}", server.name(), prompt.typed, prompt.usage());
            text::prompt_usage(usage.trim_end(), prompt.is_in_order())
        })?;
        let params = GetPromptRequestParams::new(&prompt.name).with_arguments(arguments);
        let answer = server.request_by(over, |peer| {
            let params = params.clone();
            async move { peer.get_prompt(params).await }
        });
        let answer = answer.await.map_err(|why| why.screen)?;
        let whole = body(server.name(), answer.messages).map_err(|why| why.screen)?;
        if whole.trim().is_empty() {
            return Err(text::EMPTY_PROMPT.to_owned());
        }
        let given = truncate_middle(&whole, MAX_PROMPT_CHARS);
        let cut = (given != whole).then(|| text::prompt_cut(MAX_PROMPT_CHARS));
        let notice = server.sandbox_notice().map(|notice| notice.screen);
        Ok(PromptText {
            first_line: line(
                given.trim_start().lines().next().unwrap_or_default(),
                MAX_FIRST_LINE_CHARS,
            ),
            text: model_text::prompt(server.name(), &prompt.typed, &given),
            warnings: cut.into_iter().chain(notice).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use rmcp::model::Resource;

    use super::*;
    use crate::offers::Argument;

    fn prompt(arguments: &[(&str, bool)]) -> Prompt {
        let argument = |(name, required): &(&str, bool)| Argument {
            name: (*name).to_owned(),
            shown: line(name, 40),
            required: *required,
        };
        Prompt {
            name: "p".to_owned(),
            typed: "p".to_owned(),
            about: String::new(),
            arguments: arguments.iter().map(argument).collect(),
        }
    }

    #[test]
    fn arguments_go_by_position_and_the_last_takes_the_rest() {
        let two = prompt(&[("file", true), ("focus\x07", false)]);
        assert_eq!(two.usage(), "<file> [focus\\x07]");
        let given = |typed: &str| two.arguments(typed).map(Value::Object);
        assert_eq!(
            given(" a.rs   the  names "),
            Some(serde_json::json!({"file": "a.rs", "focus\x07": "the  names"}))
        );
        assert_eq!(given("a.rs"), Some(serde_json::json!({"file": "a.rs"})));
        assert_eq!(given(""), None);
        let none = prompt(&[]);
        assert_eq!(none.arguments("").map(|given| given.len()), Some(0));
        assert_eq!(none.arguments("more"), None);
    }

    /// What can be left out may stand before what cannot.
    #[test]
    fn the_required_arguments_are_filled_first() {
        let odd = prompt(&[("style", false), ("file", true), ("depth", false)]);
        assert_eq!(odd.usage(), "[style] <file> [depth]");
        assert!(!odd.is_in_order() && prompt(&[("a", true), ("b", false)]).is_in_order());
        let given = |typed: &str| odd.arguments(typed).map(Value::Object);
        assert_eq!(given(" "), None);
        for (typed, expected) in [
            ("a.rs", serde_json::json!({"file": "a.rs"})),
            (
                "short a.rs",
                serde_json::json!({"style": "short", "file": "a.rs"}),
            ),
            (
                "short a.rs two  levels",
                serde_json::json!({"style": "short", "file": "a.rs", "depth": "two  levels"}),
            ),
        ] {
            assert_eq!(given(typed), Some(expected), "{typed}");
        }
        let last = prompt(&[("style", false), ("text", true)]);
        let given = |typed: &str| last.arguments(typed).map(Value::Object);
        assert_eq!(given("one"), Some(serde_json::json!({"text": "one"})));
        let three = serde_json::json!({"style": "one", "text": "two three"});
        assert_eq!(given("one two three"), Some(three));
    }

    #[test]
    fn messages_become_one_text() {
        let link = Resource::new("memo://a", "A");
        let messages = vec![
            PromptMessage::new_text(Role::User, "one"),
            PromptMessage::new_text(Role::Assistant, "two\nthree"),
            PromptMessage::new_resource_link(Role::User, link),
        ];
        let text = body("s", messages).unwrap();
        assert!(text.starts_with("one\n\n"), "{text}");
        assert!(text.contains("\n> two\n> three\n"), "{text}");
        assert!(text.ends_with(&model_text::resource_link("s", "memo://a")));
        let picture = ContentBlock::image("AAAA", "image/png");
        let refused = body("s", vec![PromptMessage::new(Role::User, picture)]);
        assert!(refused.unwrap_err().screen.contains("картинка"));
    }
}
