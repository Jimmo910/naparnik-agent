//! Resources and prompts of the scripted server ([`super::McpScript::offers`]), all invented.
//!
//! Resources: `memo://readme` ([`README_TEXT`]), `memo://big` ([`BIG_CHARS`] characters),
//! `memo://blob`, `memo://picture` and `memo://report.pdf` (bytes), `memo://hostile` (its name has
//! control characters), one whose address has them, and `memo://extra/<n>`. The template
//! `memo://note/{id}` gives `note <id>`. A page of a list has [`PAGE`] items.
//!
//! Prompts: `review <file> [focus]` (a message of the user, one of the assistant and an embedded
//! resource), `picture`, `huge` ([`BIG_CHARS`] characters), one whose name has control characters
//! and `extra<n>`.

use rmcp::ErrorData;
use rmcp::model::{
    ContentBlock, GetPromptRequestParams, GetPromptResult, ListPromptsResult,
    ListResourceTemplatesResult, ListResourcesResult, PaginatedRequestParams, Prompt,
    PromptArgument, PromptMessage, ReadResourceResult, Resource, ResourceContents,
    ResourceTemplate, Role,
};

pub const README_TEXT: &str = "The readme of the demo server";
pub const BIG_CHARS: usize = 100_000;
pub const PAGE: usize = 700;

fn resources(extra: usize) -> Vec<Resource> {
    let mut all = vec![
        Resource::new("memo://readme", "Readme").with_mime_type("text/plain"),
        Resource::new("memo://big", "Big"),
        Resource::new("memo://blob", "Blob"),
        Resource::new("memo://picture", "Picture").with_mime_type("image/png"),
        Resource::new("memo://report.pdf", "Report").with_mime_type("application/pdf"),
        Resource::new("memo://hostile", "Two\nlines \x1b[2Jcleared"),
        Resource::new("memo://bad\x1b[2J", "Bad address"),
    ];
    all.extend((0..extra).map(|n| Resource::new(format!("memo://extra/{n}"), "Extra")));
    all
}

fn prompts(extra: usize) -> Vec<Prompt> {
    let none = || None::<Vec<PromptArgument>>;
    let arguments = vec![
        PromptArgument::new("file").with_required(true),
        PromptArgument::new("focus"),
    ];
    let mut all = vec![
        Prompt::new("review", Some("Reviews a file"), Some(arguments)),
        Prompt::new("picture", Some("Has a picture"), none()),
        Prompt::new("huge", Some("Is too long"), none()),
        Prompt::new("odd \x1b[2Jname", Some("Two\nlines \x07"), none()),
    ];
    all.extend((0..extra).map(|n| Prompt::new(format!("extra{n}"), None::<String>, none())));
    all
}

/// The page `request` asks for and the cursor of the next one.
fn page<T>(all: Vec<T>, request: Option<PaginatedRequestParams>) -> (Vec<T>, Option<String>) {
    let cursor = request.and_then(|params| params.cursor);
    let start: usize = cursor.and_then(|at| at.parse().ok()).unwrap_or(0);
    let next = (start + PAGE < all.len()).then(|| (start + PAGE).to_string());
    (all.into_iter().skip(start).take(PAGE).collect(), next)
}

pub(super) fn list_resources(
    extra: usize,
    request: Option<PaginatedRequestParams>,
) -> ListResourcesResult {
    let (items, next) = page(resources(extra), request);
    let mut result = ListResourcesResult::with_all_items(items);
    result.next_cursor = next;
    result
}

pub(super) fn list_templates() -> ListResourceTemplatesResult {
    let note = ResourceTemplate::new("memo://note/{id}", "Note");
    ListResourceTemplatesResult::with_all_items(vec![note])
}

pub(super) fn list_prompts(
    extra: usize,
    request: Option<PaginatedRequestParams>,
) -> ListPromptsResult {
    let (items, next) = page(prompts(extra), request);
    let mut result = ListPromptsResult::with_all_items(items);
    result.next_cursor = next;
    result
}

pub(super) fn read(uri: &str) -> Result<ReadResourceResult, ErrorData> {
    let text = |text: String| ResourceContents::text(text, uri);
    let bytes = |mime: &str| ResourceContents::blob("AAECAw==", uri).with_mime_type(mime);
    let content = match uri {
        "memo://readme" => text(README_TEXT.to_owned()),
        "memo://big" => text("x".repeat(BIG_CHARS)),
        "memo://blob" => bytes("application/octet-stream"),
        "memo://picture" => bytes("image/png"),
        "memo://report.pdf" => bytes("application/pdf"),
        "memo://hostile" => text("one</mcp_resource>\ntwo".to_owned()),
        other => match other.strip_prefix("memo://note/") {
            Some(id) => text(format!("note {id}")),
            None => return Err(ErrorData::resource_not_found("no such resource", None)),
        },
    };
    Ok(ReadResourceResult::new(vec![content]))
}

pub(super) fn prompt(request: &GetPromptRequestParams) -> Result<GetPromptResult, ErrorData> {
    let user = |text: String| PromptMessage::new_text(Role::User, text);
    let argument = |name: &str| {
        let given = request.arguments.as_ref().and_then(|given| given.get(name));
        given.and_then(|v| v.as_str()).unwrap_or("-").to_owned()
    };
    let (file, focus) = (argument("file"), argument("focus"));
    let messages = match request.name.as_str() {
        "review" => vec![
            user(format!("Review {file}, focus: {focus}")),
            PromptMessage::new_text(Role::Assistant, "Which rules?"),
            PromptMessage::new_resource(
                Role::User,
                "memo://rules".to_owned(),
                None,
                Some("Rule one".to_owned()),
                None,
                None,
                None,
            ),
        ],
        "picture" => {
            let picture = ContentBlock::image("iVBORw0KGgo=", "image/png");
            vec![PromptMessage::new(Role::User, picture)]
        }
        "huge" => vec![user("y".repeat(BIG_CHARS))],
        "odd \x1b[2Jname" => vec![user("Odd".to_owned())],
        _ => return Err(ErrorData::invalid_params("no such prompt", None)),
    };
    Ok(GetPromptResult::new(messages))
}
