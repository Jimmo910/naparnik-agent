//! A resource tool name alone never grants access. Unknown selectors, including
//! searches across all attachments, must go through a one-time question.

use serde::Deserialize;

pub(crate) fn resource_tool(name: &str) -> bool {
    matches!(name, "ReadResource" | "GrepResources")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    uri: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    scope: String,
    uri: Option<String>,
    attachment_uuid: Option<String>,
    #[serde(rename = "pattern")]
    _pattern: Option<String>,
    #[serde(rename = "query")]
    _query: Option<String>,
}

pub(crate) fn resource_uuid(name: &str, arguments: &str) -> Option<String> {
    let uri = match name {
        "ReadResource" => serde_json::from_str::<Read>(arguments).ok()?.uri,
        "GrepResources" => {
            let search = serde_json::from_str::<Search>(arguments).ok()?;
            if search.scope != "attachment" {
                return None;
            }
            match (search.uri, search.attachment_uuid) {
                (None, Some(id)) => return Some(id),
                (Some(uri), None) => uri,
                _ => return None,
            }
        }
        _ => return None,
    };
    uri.strip_prefix("attachment://").map(str::to_owned)
}
