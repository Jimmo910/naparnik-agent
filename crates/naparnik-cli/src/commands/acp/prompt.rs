//! The content blocks of `session/prompt` as one message for the model.

use std::path::Path;

use serde_json::Value;

use super::rpc::{Failure, INVALID_PARAMS};
use super::{model_text, text};

/// A content block of the prompt.
pub(super) enum Block {
    Text(String),
    Binary(super::files::Binary),
    /// A link as the text the model reads.
    Link(String),
    /// The text of an embedded resource; `file` is its path, for a `file:` address.
    Resource {
        name: String,
        file: Option<String>,
        text: String,
    },
}

impl Block {
    /// Nothing but white space.
    pub(super) fn is_blank(&self) -> bool {
        matches!(self, Self::Text(text) if text.trim().is_empty())
    }
}

/// The blocks; an error for a block of a kind we did not advertise or for nothing to send.
pub(super) fn blocks(prompt: &Value) -> Result<Vec<Block>, Failure> {
    let items = prompt.as_array().map(Vec::as_slice).unwrap_or_default();
    let blocks: Option<Vec<Block>> = items.iter().map(block).collect();
    let blocks = blocks.ok_or_else(|| Failure::new(INVALID_PARAMS, text::BAD_CONTENT))?;
    let files = blocks
        .iter()
        .filter(|b| matches!(b, Block::Binary(_)))
        .count();
    if files > crate::attachments::MAX_FILES {
        return Err(Failure::new(INVALID_PARAMS, text::TOO_MANY));
    }
    if files > 0
        && !blocks
            .iter()
            .any(|b| matches!(b, Block::Text(s) if !s.trim().is_empty()))
    {
        return Err(Failure::new(
            INVALID_PARAMS,
            naparnik_core::slash::files::text::QUESTION,
        ));
    }
    if blocks.iter().all(Block::is_blank) {
        return Err(Failure::new(INVALID_PARAMS, text::EMPTY_PROMPT));
    }
    Ok(blocks)
}

/// The message, and the names of the attached files whose contents it lacks: those `closed` says
/// yes to.
pub(super) fn message(blocks: Vec<Block>, closed: impl Fn(&Path) -> bool) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut refused = Vec::new();
    for block in blocks {
        match block {
            Block::Binary(_) => continue,
            Block::Text(text) | Block::Link(text) => out.push_str(&text),
            Block::Resource {
                name,
                file: Some(file),
                ..
            } if closed(Path::new(&file)) => {
                out.push_str(&model_text::closed(&name));
                refused.push(name);
            }
            Block::Resource { name, text, .. } => {
                out.push_str(&naparnik_core::attached_file(&name, &text));
            }
        }
    }
    (out, refused)
}

fn block(block: &Value) -> Option<Block> {
    match block["type"].as_str()? {
        "text" => Some(Block::Text(block["text"].as_str()?.to_owned())),
        "image" => super::files::Binary::image(block).map(Block::Binary),
        "resource_link" => Some(Block::Link(linked(block["uri"].as_str()?))),
        "resource" => {
            let resource = &block["resource"];
            let uri = resource["uri"].as_str()?;
            if resource.get("blob").is_some() {
                return super::files::Binary::resource(resource, uri).map(Block::Binary);
            }
            Some(Block::Resource {
                name: readable(uri),
                file: file_path(uri),
                text: resource["text"].as_str()?.to_owned(),
            })
        }
        _ => None,
    }
}

/// A `file:` address as the path our tools take; any other address as it is.
fn readable(uri: &str) -> String {
    file_path(uri).unwrap_or_else(|| uri.to_owned())
}

/// The path of a link, with the lines it points to: `/p/a.rs (L10:20)`.
fn linked(uri: &str) -> String {
    let path = readable(uri);
    let line = |c: char| c.is_ascii_digit() || matches!(c, 'L' | ':' | '-');
    match uri.split_once('#') {
        Some((_, lines)) if path != uri && lines.starts_with('L') && lines.chars().all(line) => {
            format!("{path} ({lines})")
        }
        _ => path,
    }
}

/// The path of a `file:` address, without its query and fragment; `None` for any other address.
pub(super) fn file_path(uri: &str) -> Option<String> {
    let (scheme, rest) = uri.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("file") {
        return None;
    }
    // Cut before decoding: an encoded `?` or `#` belongs to the name.
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let rest = rest.strip_prefix("//").unwrap_or(rest);
    let local = rest
        .split_once('/')
        .filter(|(host, _)| host.eq_ignore_ascii_case("localhost"));
    let rest = local
        .and_then(|(host, _)| rest.get(host.len()..))
        .unwrap_or(rest);
    let path = percent_decoded(rest);
    // file:///C:/x
    let drive = path.as_bytes().get(2..4) == Some(&b":/"[..]);
    let path = path.strip_prefix('/').filter(|_| drive).unwrap_or(&path);
    Some(path.to_owned())
}

pub(super) fn percent_decoded(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        let code = tail.get(..2).filter(|_| byte == b'%');
        let code = code.and_then(|hex| std::str::from_utf8(hex).ok());
        let code = code.and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(code.unwrap_or(byte));
        rest = if code.is_some() {
            tail.get(2..).unwrap_or_default()
        } else {
            tail
        };
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sent(prompt: &Value) -> (String, Vec<String>) {
        let secret = |path: &Path| path.ends_with(".env");
        message(blocks(prompt).unwrap(), secret)
    }

    #[test]
    fn links_become_paths_and_files_are_attached() {
        let prompt = json!([
            {"type": "text", "text": "Сравни "},
            {"type": "resource_link", "name": "a", "uri": "file:///p/%D0%9C%20a.bsl#L10:20"},
            {"type": "text", "text": " и "},
            {"type": "resource_link", "name": "b", "uri": "file:///C:/p/100%25.txt?x=1#L2"},
            {"type": "resource", "resource": {"uri": "file://localhost/p/c%23.txt", "text": "привет"}},
        ]);
        let expected = "Сравни /p/М a.bsl (L10:20) и C:/p/100%.txt (L2)\
                        \n<attached_file path=\"/p/c#.txt\">\nпривет\n</attached_file>\n";
        assert_eq!(sent(&prompt), (expected.to_owned(), Vec::new()));
        assert_eq!(
            readable("https://example.com/%20?a#b"),
            "https://example.com/%20?a#b"
        );
        assert_eq!(
            linked("https://example.com/a#L1"),
            "https://example.com/a#L1"
        );
        assert_eq!(linked("file:///p/a#other text"), "/p/a");
        assert_eq!(readable("FILE:/p/a"), "/p/a");
        assert_eq!(readable("file://LocalHost/C:/p/a"), "C:/p/a");
    }

    #[test]
    fn a_closed_file_goes_by_name_only() {
        for uri in [
            "file:///p/.env",
            "file://localhost/p/.env?x#L1",
            "File:/p/%2Eenv",
        ] {
            let resource = json!({"uri": uri, "text": "fake-secret"});
            let (out, refused) = sent(&json!([{"type": "resource", "resource": resource}]));
            assert!(!out.contains("fake-secret"), "{out}");
            assert_eq!(out, model_text::closed("/p/.env"));
            assert_eq!(refused, ["/p/.env"]);
        }
        // Not a file of this computer: the user's text.
        for uri in ["untitled:.env", "/p/.env"] {
            let resource = json!({"uri": uri, "text": "fake-text"});
            let (out, refused) = sent(&json!([{"type": "resource", "resource": resource}]));
            assert!(out.contains("fake-text") && refused.is_empty(), "{out}");
        }
    }

    #[test]
    fn other_content_and_nothing_are_refused() {
        for prompt in [
            json!([{"type": "image", "data": "", "mimeType": "image/png"}]),
            json!([{"type": "resource", "resource": {"uri": "file:///a", "blob": "AA=="}}]),
            json!([{"type": "text", "text": "  "}]),
            json!([]),
            json!(null),
        ] {
            assert!(blocks(&prompt).is_err(), "{prompt}");
        }
    }
}
