//! `/server:prompt arguments`: the messages a server returns for a prompt, as one text of the user's
//! message, marked as the server's.

use naparnik_core::names::nfc;
use naparnik_core::server_offers::PromptText;
use naparnik_core::tool::truncate_middle;
use naparnik_core::workmate::Invocation;
use rmcp::model::{ContentBlock, GetPromptRequestParams, PromptMessage, ResourceContents, Role};
use serde_json::{Map, Value};

use crate::offers::{Offers, Prompt, line};
use crate::request::Failure;
use crate::resource::not_text;
use crate::{model_text, text};

/// Longest text of a prompt, in characters; the middle of a longer one is left out.
const MAX_PROMPT_CHARS: usize = 30_000;
/// Longest name of an argument on the screen, and the first line of a prompt.
const MAX_ARGUMENT_CHARS: usize = 40;
const MAX_FIRST_LINE_CHARS: usize = 200;

impl Prompt {
    /// The arguments as the help shows them: `<required> [other]`.
    pub(crate) fn usage(&self) -> String {
        let shown = self.arguments.iter().map(|argument| {
            let name = line(&argument.name, MAX_ARGUMENT_CHARS);
            if argument.required {
                format!("<{name}>")
            } else {
                format!("[{name}]")
            }
        });
        shown.collect::<Vec<_>>().join(" ")
    }

    /// The typed words by the order of the arguments; the last one takes the rest of the line.
    /// `None`: a required one is missing, or there is a word for none.
    fn arguments(&self, typed: &str) -> Option<Map<String, Value>> {
        let mut given = Map::new();
        let mut rest = typed.trim();
        for (at, argument) in self.arguments.iter().enumerate() {
            let last = at + 1 == self.arguments.len();
            let split = rest.split_once(char::is_whitespace).filter(|_| !last);
            let (word, after) = split.unwrap_or((rest, ""));
            if !word.is_empty() {
                given.insert(argument.name.clone(), Value::from(word));
            } else if argument.required {
                return None;
            }
            rest = after.trim_start();
        }
        rest.is_empty().then_some(given)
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

impl Offers {
    pub(crate) async fn call_prompt(&self, call: &Invocation) -> Result<PromptText, String> {
        let unknown = || text::NO_SUCH_PROMPT.to_owned();
        let (name, typed) = call.name.split_once(':').ok_or_else(unknown)?;
        // Names of servers are in lower case.
        let server = self.server(&name.to_lowercase()).ok_or_else(unknown)?;
        let offered = server.offered();
        // As the parser of commands compares names.
        let key = |name: &str| nfc(name).to_lowercase();
        let mut prompts = offered.prompts.iter();
        let prompt = prompts.find(|prompt| key(&prompt.typed) == key(typed));
        let prompt = prompt.ok_or_else(unknown)?;
        let arguments = prompt.arguments(&call.args).ok_or_else(|| {
            let usage = format!("/{}:{} {}", server.name(), prompt.typed, prompt.usage());
            text::prompt_usage(usage.trim_end())
        })?;
        let params = GetPromptRequestParams::new(&prompt.name).with_arguments(arguments);
        let answer = server.request(|peer| {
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
