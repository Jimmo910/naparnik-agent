//! The events of the engine as `session/update` notifications.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use naparnik_core::display::{self, sanitize};
use naparnik_core::protocol::{CallStatus, Event, PlanItem, PlanStatus, ToolCallInfo, ToolKind};
use naparnik_core::server_tools;
use naparnik_core::user_question::UserQuestion;
use serde_json::{Value, json};

use super::text as screen;

const EDIT: &str = "edit";
const EXECUTE: &str = "execute";
const PRESENT_PLAN: &str = "present_plan";

/// What the client was told about a call.
#[derive(Debug, Default)]
pub(super) struct Call {
    pub(super) summary: String,
    pub(super) title: String,
    pub(super) kind: &'static str,
    /// The file the call names.
    pub(super) path: Option<PathBuf>,
    /// The plan the call presents: it stays above the result.
    pub(super) plan: Option<String>,
}

/// The state between events of one session.
pub(super) struct View {
    cwd: PathBuf,
    /// The arguments of the calls that have not started yet.
    arguments: HashMap<String, String>,
    calls: HashMap<String, Call>,
    /// Server calls still waiting for a result.
    accepted: BTreeSet<String>,
    /// Text already sent to the client for the current message.
    streamed: String,
}

pub(super) fn message(text: &str) -> Value {
    json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})
}

/// The answer of a command: a table of the terminal keeps its columns.
pub(super) fn answer(text: &str) -> Value {
    let text = text.trim_end();
    if text.contains('\n') {
        message(&fenced(text))
    } else {
        message(&sanitize(text))
    }
}

/// Content of a tool call or of a question about it.
pub(super) fn block(text: &str) -> Value {
    json!({"type": "content", "content": {"type": "text", "text": text}})
}

pub(super) fn call_status(call_id: &str, status: &str) -> Value {
    json!({"sessionUpdate": "tool_call_update", "toolCallId": call_id, "status": status})
}

impl View {
    pub(super) fn new(cwd: PathBuf) -> Self {
        Self {
            cwd,
            arguments: HashMap::new(),
            calls: HashMap::new(),
            accepted: BTreeSet::new(),
            streamed: String::new(),
        }
    }

    pub(super) fn call(&self, call_id: &str) -> Option<&Call> {
        self.calls.get(call_id)
    }

    /// An approval can leave the turn without a server result, even on a failed send.
    pub(super) fn close_accepted(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.accepted)
            .into_iter()
            .map(|id| call_status(&id, "failed"))
            .collect()
    }

    /// The update for `event`; `None`: the client is not told.
    pub(super) fn update(&mut self, event: &Event) -> Option<Value> {
        match event {
            Event::TextDelta { text } => {
                self.streamed.push_str(text);
                Some(message(text))
            }
            // Late reasoning: a client would start a new block in the middle of the text.
            Event::ReasoningDelta { .. } if !self.streamed.is_empty() => None,
            Event::ReasoningDelta { text } => {
                let content = json!({"type": "text", "text": text});
                Some(json!({"sessionUpdate": "agent_thought_chunk", "content": content}))
            }
            Event::AssistantMessage {
                text, tool_calls, ..
            } => self.assistant_message(text, tool_calls),
            Event::ToolCallStarted {
                call_id,
                name,
                summary,
                kind,
            } => Some(self.started(call_id, name, summary, *kind)),
            // Sending the approval may still fail.
            Event::ToolCallFinished {
                call_id,
                status: CallStatus::Accepted,
                ..
            } => {
                self.call(call_id)?;
                self.accepted.insert(call_id.clone());
                None
            }
            Event::ToolCallFinished {
                call_id,
                status,
                output_preview: output,
                ..
            }
            | Event::ServerToolResult {
                call_id,
                status,
                summary: output,
                ..
            } => self.finished(call_id, *status, output),
            // The message was cut: the next one has not been streamed yet.
            Event::Error { .. } | Event::TurnInterrupted => {
                self.streamed.clear();
                None
            }
            Event::Question {
                call_id: Some(call_id),
                question: UserQuestion::Plan { plan },
                ..
            } => self.presented(call_id, plan),
            Event::PlanUpdated { items, .. } => Some(plan(items)),
            Event::Usage {
                context_tokens,
                max_context,
                ..
            } if *max_context > 0 => Some(
                json!({"sessionUpdate": "usage_update", "used": context_tokens, "size": max_context}),
            ),
            _ => None,
        }
    }

    /// The final message can add to the deltas or replace them.
    fn assistant_message(&mut self, text: &str, calls: &[ToolCallInfo]) -> Option<Value> {
        for call in calls {
            // The new call may be rejected before it starts, even if its id was used before.
            self.calls.remove(&call.id);
            let arguments = call.arguments.clone();
            self.arguments.insert(call.id.clone(), arguments);
        }
        let streamed = std::mem::take(&mut self.streamed);
        if text.is_empty() || text == streamed {
            return None;
        }
        if let Some(rest) = text.strip_prefix(&streamed) {
            return Some(message(rest));
        }
        let note = crate::text::FINAL_TEXT_DIFFERS;
        Some(message(&format!("\n\n> {note}\n\n{text}")))
    }

    fn started(&mut self, call_id: &str, name: &str, summary: &str, kind: ToolKind) -> Value {
        let arguments = self.arguments.remove(call_id).unwrap_or_default();
        let arguments: Value = serde_json::from_str(&arguments).unwrap_or_default();
        let call = Call {
            summary: summary.to_owned(),
            title: title(name, summary, kind),
            kind: tool_kind(name),
            path: arguments["path"].as_str().map(|path| self.cwd.join(path)),
            plan: None,
        };
        let mut update = json!({
            "sessionUpdate": "tool_call", "toolCallId": call_id, "title": call.title,
            "name": name, "kind": call.kind, "status": "in_progress",
        });
        if let Some(path) = &call.path {
            update["locations"] = json!([{"path": path.to_string_lossy()}]);
        }
        // The arguments of an edit are shown as its diff.
        if call.kind != EDIT {
            update["rawInput"] = arguments;
        }
        self.accepted.remove(call_id);
        self.calls.insert(call_id.to_owned(), call);
        update
    }

    /// The call shows its plan from now on.
    fn presented(&mut self, call_id: &str, plan: &str) -> Option<Value> {
        let call = self.calls.get_mut(call_id)?;
        call.plan = Some(plan.to_owned());
        Some(json!({
            "sessionUpdate": "tool_call_update", "toolCallId": call_id, "content": call.content(""),
        }))
    }

    /// `None` for a call the client never heard of: after a cancel or a refusal the engine also
    /// closes the calls it has not started.
    fn finished(&mut self, call_id: &str, status: CallStatus, output: &str) -> Option<Value> {
        // A refusal before start may reuse the id of a server call still awaiting a result.
        let call = self.calls.get(call_id)?;
        self.accepted.remove(call_id);
        let content = call.render(output, Some(status));
        let status = if status == CallStatus::Ok {
            "completed"
        } else {
            "failed"
        };
        let mut update = call_status(call_id, status);
        if !content.is_empty() {
            update["content"] = Value::Array(content);
        }
        Some(update)
    }
}

fn cut_preview(text: &str) -> bool {
    text.strip_suffix('…')
        .is_some_and(|body| body.chars().count() == naparnik_core::engine::PREVIEW_CHARS)
}

impl Call {
    /// A permission question has no engine preview limit.
    pub(super) fn content(&self, text: &str) -> Vec<Value> {
        self.render(text, None)
    }

    fn render(&self, text: &str, status: Option<CallStatus>) -> Vec<Value> {
        let plan = self.plan.iter().map(|plan| block(&sanitize(plan)));
        plan.chain(self.output(text, status)).collect()
    }

    /// What the call gives or would change: the diffs of an edit, any other text as it is.
    fn output(&self, text: &str, status: Option<CallStatus>) -> Vec<Value> {
        if text.trim().is_empty() {
            return Vec::new();
        }
        let Some(path) = self.path.as_ref().filter(|_| self.kind == EDIT) else {
            return vec![block(&fenced(text.trim_end()))];
        };
        let plain = || vec![block(&fenced(&text.trim_end().replace("\r\n", "\n")))];
        if status.is_some_and(|s| s != CallStatus::Ok) {
            return plain();
        }
        // File lines carry a sign. The first empty line separates the checks, whose
        // output may itself contain hunk headers.
        let (comparison, checks) = text.split_once("\n\n").unwrap_or((text, ""));
        let (hunks, mut rest, incomplete) = split_diff(comparison);
        if hunks.is_empty() {
            return plain();
        }
        // The engine may cut the last counted line or a following annotation.
        if incomplete || (status.is_some() && checks.is_empty() && cut_preview(text)) {
            return Self::incomplete(&hunks, text);
        }
        if !checks.is_empty() {
            rest.push('\n');
            rest.push_str(checks);
        }
        let path = path.to_string_lossy();
        let diff = |hunk: &Hunk| {
            let old = (!hunk.old.is_empty()).then_some(hunk.old.as_str());
            json!({"type": "diff", "path": path, "oldText": old, "newText": hunk.new})
        };
        // A check may print CRLF even when its preview ends in the middle of a line.
        let notes = rest.replace("\r\n", "\n");
        Self::with_notes(hunks.iter().map(diff).collect(), &hunks, &notes)
    }

    fn incomplete(hunks: &[Hunk], text: &str) -> Vec<Value> {
        let note = block(crate::text::INCOMPLETE_DIFF);
        Self::with_notes(vec![note], hunks, &text.replace("\r\n", "\n"))
    }

    /// An agent's question has no editor path. Keep the signed lines in the code block.
    pub(super) fn agent_edit(text: &str) -> Vec<Value> {
        let (hunks, ..) = split_diff(text);
        Self::with_notes(Vec::new(), &hunks, text)
    }

    fn with_notes(mut content: Vec<Value>, hunks: &[Hunk], rest: &str) -> Vec<Value> {
        if let Some(omitted) = rest.lines().find_map(display::diff::notice_count) {
            content.push(block(&display::diff::warning(omitted)));
        }
        // An editor gets unescaped excerpts. Check both the excerpts and the cut notices.
        let hidden = rest
            .lines()
            .any(|line| line.starts_with(naparnik_tools::fs::HIDDEN_IN_CUT));
        if hunks.iter().any(Hunk::hides) || hidden {
            content.push(block(screen::HIDDEN_CHARS));
        }
        let spaces: BTreeSet<_> = hunks
            .iter()
            .flat_map(|h| h.old.chars().chain(h.new.chars()))
            .filter(|&c| display::diff::special_space(c))
            .collect();
        if !spaces.is_empty() {
            content.push(block(&screen::special_spaces(spaces)));
        }
        let rest = rest
            .split_terminator('\n')
            .filter(|line| display::diff::notice_count(line).is_none())
            .collect::<Vec<_>>()
            .join("\n");
        if !rest.is_empty() {
            content.push(block(&fenced(&rest)));
        }
        content
    }
}

fn title(name: &str, summary: &str, kind: ToolKind) -> String {
    let title = if name == PRESENT_PLAN {
        screen::PLAN.to_owned()
    } else if kind == ToolKind::Server && summary.is_empty() {
        server_tools::display_name(name).to_owned()
    } else if summary.is_empty() {
        name.to_owned()
    } else if kind == ToolKind::Server || tool_kind(name) == EXECUTE || summary.starts_with(name) {
        summary.to_owned()
    } else {
        format!("{name} {summary}")
    };
    sanitize(&title).into_owned()
}

fn tool_kind(name: &str) -> &'static str {
    match name {
        "read_file" | "bsl_outline" | "form_outline" | "metadata_list" | "metadata_object" => {
            "read"
        }
        "list_dir" | "glob" | "grep" => "search",
        "edit_file" | "write_file" | "apply_agent_patch" => EDIT,
        "run_command" => EXECUTE,
        "update_plan" | "run_agent" => "think",
        PRESENT_PLAN => "switch_mode",
        _ => "other",
    }
}

fn plan(items: &[PlanItem]) -> Value {
    let entry = |item: &PlanItem| {
        let status = match item.status {
            PlanStatus::Pending => "pending",
            PlanStatus::InProgress => "in_progress",
            PlanStatus::Completed => "completed",
        };
        json!({"content": item.step, "priority": "medium", "status": status})
    };
    let entries: Vec<Value> = items.iter().map(entry).collect();
    json!({"sessionUpdate": "plan", "entries": entries})
}

/// The text as a Markdown code block: clients draw content as Markdown.
fn fenced(text: &str) -> String {
    let mut fence = String::from("```");
    while text.contains(&fence) {
        fence.push('`');
    }
    format!(
        "{fence}\n{}\n{fence}",
        sanitize(text.trim_end_matches('\n'))
    )
}

/// The two sides of one piece of a unified diff.
#[derive(Debug, Default, PartialEq, Eq)]
struct Hunk {
    old: String,
    new: String,
}

impl Hunk {
    /// Holds characters that [`sanitize`] escapes.
    fn hides(&self) -> bool {
        display::hides(&self.old) || display::hides(&self.new)
    }

    /// Take a line of file text, leaving notices outside both sides.
    fn push(&mut self, line: &str, left: &mut (usize, usize)) -> Option<(bool, bool)> {
        let (old, new) = sides(line).filter(|_| *left != (0, 0))?;
        let text = line.get(1..).unwrap_or_default();
        if old {
            self.old.push_str(text);
            self.old.push('\n');
            left.0 = left.0.saturating_sub(1);
        }
        if new {
            self.new.push_str(text);
            self.new.push('\n');
            left.1 = left.1.saturating_sub(1);
        }
        Some((old, new))
    }

    /// Undo the separator added by the diff for an unterminated line.
    fn no_newline(&mut self, (old, new): (bool, bool)) {
        if old {
            self.old.pop();
        }
        if new {
            self.new.pop();
        }
    }
}

/// The pieces of a unified diff, its annotations and whether the last piece is incomplete.
fn split_diff(diff: &str) -> (Vec<Hunk>, String, bool) {
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut rest = String::new();
    // Lines of the current piece still to come.
    let mut left = (0, 0);
    let mut previous = (false, false);
    // Tool diffs are joined with LF, without a final separator. A trailing CR is data.
    let crlf = diff.ends_with("\r\n");
    for raw in diff.split_terminator('\n') {
        let line = if crlf {
            raw.strip_suffix('\r').unwrap_or(raw)
        } else {
            raw
        };
        if let Some(counts) = hunk_lines(line).filter(|_| left == (0, 0)) {
            left = counts;
            previous = (false, false);
            hunks.push(Hunk::default());
            continue;
        }
        let Some(hunk) = hunks.last_mut() else {
            if line.starts_with('[') {
                rest.push_str(line);
                rest.push('\n');
            }
            continue;
        };
        if let Some(pair) = hunk.push(line, &mut left) {
            previous = pair;
        } else if line == "\\ No newline at end of file" {
            hunk.no_newline(std::mem::take(&mut previous));
        } else if !line.starts_with('\\') {
            rest.push_str(line);
            rest.push('\n');
        }
    }
    (hunks, rest, left != (0, 0))
}

/// Whether a line of a piece belongs to the old and to the new text.
fn sides(line: &str) -> Option<(bool, bool)> {
    match line.as_bytes().first() {
        Some(b'-') => Some((true, false)),
        Some(b'+') => Some((false, true)),
        Some(b' ') | None => Some((true, true)),
        Some(_) => None,
    }
}

/// The numbers of old and new lines of `@@ -1,3 +1,4 @@`.
fn hunk_lines(line: &str) -> Option<(usize, usize)> {
    let (old, rest) = line.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let count = |range: &str| {
        let count = range.split_once(',').map_or("1", |(_, count)| count);
        count.parse().ok()
    };
    Some((count(old)?, count(new)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_before_start_leaves_the_earlier_accepted_call_to_close() {
        let mut view = View::new(".".into());
        view.started("s1", "RenameChat", "", ToolKind::Server);
        let finish = |status| Event::ToolCallFinished {
            call_id: "s1".into(),
            status,
            output_preview: String::new(),
            missing: false,
        };
        assert_eq!(view.update(&finish(CallStatus::Accepted)), None);
        let repeated = ToolCallInfo {
            id: "s1".into(),
            name: "RenameChat".into(),
            arguments: "{}".into(),
        };
        view.assistant_message("", &[repeated]);
        assert_eq!(view.update(&finish(CallStatus::Rejected)), None);
        assert_eq!(view.close_accepted(), [call_status("s1", "failed")]);
        assert!(view.close_accepted().is_empty());
    }

    #[test]
    fn the_final_message_completes_or_corrects_the_stream() {
        let mut view = View::new(".".into());
        let answer = |text: &str| Event::AssistantMessage {
            uuid: "a1".into(),
            text: text.into(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        };
        let delta = |text: &str| Event::TextDelta { text: text.into() };
        view.update(&delta("He"));
        view.update(&delta("l"));
        assert_eq!(view.update(&answer("Hello")), Some(message("lo")));
        view.update(&delta("draft"));
        let note = crate::text::FINAL_TEXT_DIFFERS;
        let corrected = message(&format!("\n\n> {note}\n\ncorrected"));
        assert_eq!(view.update(&answer("corrected")), Some(corrected));
        for final_text in ["same", ""] {
            view.update(&delta("same"));
            assert_eq!(view.update(&answer(final_text)), None);
        }
        assert_eq!(view.update(&answer("whole")), Some(message("whole")));
    }

    #[test]
    fn an_incomplete_hunk_is_shown_only_as_text() {
        let call = Call {
            kind: EDIT,
            path: Some("f".into()),
            ..Call::default()
        };
        let diff = "@@ -1 +1 @@\n-a\n+b\n@@ -5 +5,2 @@\n-c\n+d…";
        assert_eq!(
            call.content(diff),
            [
                block("Сравнение показано не полностью."),
                block(&fenced(diff))
            ]
        );
    }

    fn cut_after(prefix: &str, suffix: &str) -> String {
        let chars = prefix.chars().count() + suffix.chars().count();
        let fill = "я".repeat(naparnik_core::engine::PREVIEW_CHARS - chars);
        format!("{prefix}{fill}{suffix}…")
    }

    fn edit_result(name: &str, status: CallStatus, text: &str) -> Value {
        let mut view = View::new(".".into());
        let args = if name == "apply_agent_patch" {
            json!({"agent": "helper"})
        } else {
            json!({"path": "f"})
        };
        view.arguments.insert("c1".into(), args.to_string());
        view.started("c1", name, "", ToolKind::Client);
        view.finished("c1", status, text).unwrap()["content"].take()
    }

    #[test]
    fn a_cut_check_preserves_the_complete_comparison() {
        let diff = "@@ -1 +1 @@\n-old\n+new";
        let header = "\n\n--- проверка после правки: x ---\n";
        for check in ["output", "@@ -2 +2 @@\n-more\n+"] {
            let text = cut_after(&format!("{diff}{header}{check}"), "");
            let blocks = edit_result("edit_file", CallStatus::Ok, &text);
            assert_eq!(blocks.as_array().unwrap().len(), 2);
            assert_eq!(blocks[0]["type"], "diff");
            assert_eq!(blocks[0]["oldText"], "old\n");
            assert_eq!(blocks[0]["newText"], "new\n");
            assert_eq!(blocks[1], block(&fenced(&text[diff.len() + 1..])));
        }
    }

    #[test]
    fn a_long_edit_error_is_only_text() {
        let error = cut_after("old_string not found\nMost similar fragment:\n1\t", "");
        let blocks = edit_result("edit_file", CallStatus::Error, &error);
        assert_eq!(blocks, json!([block(&fenced(&error))]));
    }

    #[test]
    fn a_long_list_of_patched_files_is_only_text() {
        let mut files: String = (0..150).map(|i| format!("src/module-{i}.bsl\n")).collect();
        files.truncate(naparnik_core::engine::PREVIEW_CHARS);
        files.push('…');
        let blocks = edit_result("apply_agent_patch", CallStatus::Ok, &files);
        assert_eq!(blocks, json!([block(&fenced(&files))]));
    }

    #[test]
    fn a_check_after_creating_an_empty_file_is_only_text() {
        let text = cut_after("[new empty file]\n\n--- проверка после правки: x ---\n", "");
        let blocks = edit_result("write_file", CallStatus::Ok, &text);
        assert_eq!(blocks, json!([block(&fenced(&text))]));
    }

    #[test]
    fn a_cut_in_the_next_header_or_annotation_still_marks_the_comparison() {
        for end in [
            "\n@@ -9 +9,",
            "\n\\ No newline at end",
            "\n… [line cut, first",
        ] {
            let text = cut_after("@@ -1 +1 @@\n-old\n+", end);
            let blocks = edit_result("write_file", CallStatus::Ok, &text);
            assert_eq!(blocks[0], block(crate::text::INCOMPLETE_DIFF));
            assert_eq!(blocks[1], block(&fenced(&text)));
        }
    }

    #[test]
    fn a_preview_cut_in_the_last_line_is_not_file_text() {
        let head = "@@ -0,0 +1 @@\n+";
        let cut = cut_after(head, "");
        let blocks = edit_result("write_file", CallStatus::Ok, &cut);
        assert_eq!(blocks[0], block("Сравнение показано не полностью."));
        assert_eq!(blocks[1], block(&fenced(&cut)));
        let whole = edit_result("write_file", CallStatus::Ok, &format!("{head}x…"));
        assert_eq!(whole[0]["newText"], "x…\n");
    }

    #[test]
    fn a_diff_becomes_its_two_sides_and_what_follows_it() {
        let diff = "--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n a\n--- x\n+++ y\n c\n@@ -9 +9,2 @@\n-d\n\
                    \\ No newline at end of file\n+d\n+e\n- check failed\n… 3 more diff lines";
        let (hunks, rest, incomplete) = split_diff(diff);
        assert!(!incomplete);
        let hunk = |old: &str, new: &str| Hunk {
            old: old.into(),
            new: new.into(),
        };
        assert_eq!(
            hunks,
            [hunk("a\n-- x\nc\n", "a\n++ y\nc\n"), hunk("d", "d\ne\n")]
        );
        assert_eq!(rest, "- check failed\n… 3 more diff lines\n");
        assert_eq!(
            split_diff("(no changes)"),
            (Vec::new(), String::new(), false)
        );
    }

    #[test]
    fn a_bom_annotation_survives_alongside_a_text_change() {
        let diff = "[+ UTF-8 BOM]\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-old\n+new";
        let (hunks, rest, _) = split_diff(diff);
        assert_eq!(rest, "[+ UTF-8 BOM]\n");
        assert_eq!(hunks[0].new, "new\n");
    }

    #[test]
    fn a_new_file_has_no_old_text_and_other_output_is_a_code_block() {
        let call = |kind| Call {
            kind,
            path: Some(PathBuf::from("f")),
            ..Call::default()
        };
        let created = "--- a/f\n+++ b/f\n@@ -0,0 +1 @@\n+x";
        assert_eq!(
            call(EDIT).content(created),
            [json!({"type": "diff", "path": "f", "oldText": null, "newText": "x\n"})]
        );
        // A file that holds a diff was read, not changed.
        let read = call("read").content(created);
        assert_eq!(read, [block(&format!("```\n{created}\n```"))]);
        assert_eq!(fenced("a ``` b\n"), "````\na ``` b\n````");
        assert!(call(EDIT).content(" \n").is_empty());
    }

    #[tokio::test]
    async fn a_line_cut_twice_counts_once_alongside_other_changes() {
        use naparnik_core::tool::{Tool, ToolContext};
        use naparnik_tools::fs::WriteFile;
        use naparnik_tui::app::approval_diff;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ctx = ToolContext::new(root.clone(), root);
        let content = format!("{}\n{}", "x".repeat(5000), "short\n".repeat(299));
        let args = json!({"path":"f","content":content});
        let preview = WriteFile.preview(&args, &ctx).unwrap();
        // Of the tool's 197 additions one is partial. Another 103 are outside the diff.
        let call = Call {
            kind: EDIT,
            path: Some("f".into()),
            ..Call::default()
        };
        assert!(
            call.content(&preview)
                .contains(&block("Строк со скрытыми правками: 104"))
        );
        // Three additions fit above the warning. Only two are complete.
        let shown = approval_diff(&preview, 40, 4);
        assert_eq!(shown.len(), 4);
        assert_eq!(shown[3], "Строк со скрытыми правками: 298");
    }

    #[tokio::test]
    async fn resized_edits_share_the_same_tail_and_count_each_line_only_once() {
        use naparnik_core::tool::{Tool, ToolContext};
        use naparnik_tools::fs::{ReadFile, WriteFile};
        use naparnik_tui::app::approval_diff;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ctx = ToolContext::new(root.clone(), root.clone());
        let call = Call {
            kind: EDIT,
            path: Some(root.join("f")),
            ..Call::default()
        };
        let before = "a".repeat(1000);
        let tail = "the next value depends on this setting. ".repeat(100);
        let old = format!("{before}old{tail}\n");
        std::fs::write(root.join("f"), &old).unwrap();
        ReadFile.run(json!({"path":"f"}), &ctx).await;
        let warning = "Строк со скрытыми правками: 1";
        for word in ["x", "newer"] {
            let mut next = old.replace("old", word);
            for late in [false, true] {
                if late {
                    next.replace_range(4000..4001, "!");
                }
                let args = json!({"path":"f", "content":next});
                let preview = WriteFile.preview(&args, &ctx).unwrap();
                let blocks = call.content(&preview);
                assert_eq!(blocks.contains(&block(warning)), late, "{blocks:?}");
                if !late {
                    let old = blocks[0]["oldText"].as_str().unwrap();
                    let new = blocks[0]["newText"].as_str().unwrap();
                    assert_eq!(old.replace("old", word), new);
                }
                for width in [80, 40] {
                    let lines = approval_diff(&preview, width, 6);
                    if !late {
                        let old = lines.iter().find_map(|s| s.strip_prefix("-…")).unwrap();
                        let new = lines.iter().find_map(|s| s.strip_prefix("+…")).unwrap();
                        assert_eq!(old.replace("old", word), new);
                    }
                    let shown = lines.join("");
                    assert!(shown.contains("old") && shown.contains(word), "{shown}");
                    assert_eq!(shown.contains("Строк со скрытыми"), late, "{shown}");
                    if late {
                        assert!(shown.contains(warning), "{shown}");
                        assert_eq!(approval_diff(&preview, width, 1).join(""), warning);
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn the_editor_and_terminal_account_for_the_same_long_edit() {
        use naparnik_core::tool::{Tool, ToolContext};
        use naparnik_tools::fs::{EditFile, ReadFile, WriteFile};
        use naparnik_tui::app::approval_diff;
        use naparnik_tui::terminal::viewport_rows;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ctx = ToolContext::new(root.clone(), root.clone());
        let call = Call {
            kind: EDIT,
            path: Some(root.join("f")),
            ..Call::default()
        };
        let pad = "a".repeat(3999);
        let tail = "z".repeat(998);
        let file = format!("one\ntwo\nthree\n{pad}old{tail}\nfive\nsix\nseven\n");
        std::fs::write(root.join("f"), &file).unwrap();
        ReadFile.run(json!({"path":"f"}), &ctx).await;
        let args = json!({"path":"f", "old_string":"old", "new_string":"new"});
        let diff = EditFile.preview(&args, &ctx).unwrap();
        for height in [50, 30] {
            // Input, separator, status, question, four choices and keys.
            let room = usize::from(viewport_rows(height)) - 9;
            let shown = approval_diff(&diff, 60, room);
            assert!(shown.len() <= room);
            let text = shown.join("\n");
            assert!(text.contains("aoldz") && text.contains("anewz"), "{text}");
            assert!(!text.contains("Строк со скрытыми"), "{text}");
        }
        let preview = |content: &str| {
            let args = json!({"path":"f", "content":content});
            WriteFile.preview(&args, &ctx).unwrap()
        };
        let changed = file.replace("old", "new");
        let inserted = preview(&changed.replace(&pad, &format!("extra\n{pad}")));
        let blocks = call.content(&inserted);
        assert!(blocks[0]["oldText"].as_str().unwrap().contains("aoldz"));
        assert!(blocks[0]["newText"].as_str().unwrap().contains("anewz"));
        let start = file.find(&pad).unwrap();
        let mut both = file;
        for at in [start + 10, start + 3000] {
            both.replace_range(at..at + 1, "b");
        }
        let twice = preview(&both);
        let warning = block("Строк со скрытыми правками: 1");
        assert!(call.content(&twice).contains(&warning));
        assert!(!call.content(&diff).contains(&warning));
        assert!(
            approval_diff(&twice, 60, 6).contains(&String::from("Строк со скрытыми правками: 1"))
        );
    }

    #[test]
    fn a_check_can_end_mid_line_after_windows_line_breaks() {
        let call = Call {
            kind: EDIT,
            path: Some("f".into()),
            ..Call::default()
        };
        let output = "@@ -1 +1 @@\n-a\n+b\ncheck\none\r\ntwo\r\nthree";
        let blocks = call.content(output);
        assert_eq!(blocks[1], block("```\ncheck\none\ntwo\nthree\n```"));
        let empty = call.content("[new empty file]\ncheck\r\ndone");
        assert_eq!(empty, [block("```\n[new empty file]\ncheck\ndone\n```")]);

        let signed = "@@ -1 +1 @@\n-a\n+b\r\n\\ No newline at end of file";
        let agent = Call::agent_edit(signed);
        assert_eq!(agent.last(), Some(&block(&fenced(signed))));
    }

    #[test]
    fn a_lone_cr_at_the_end_of_the_last_line_survives_in_the_editor() {
        let diff =
            "@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+a\r\n\\ No newline at end of file";
        let (hunks, ..) = split_diff(diff);
        assert_eq!(hunks[0].old, "a");
        assert_eq!(hunks[0].new, "a\r");
    }

    #[tokio::test]
    async fn long_write_previews_show_the_edit_and_warn_even_about_omitted_characters() {
        use naparnik_core::tool::{Tool, ToolContext};
        use naparnik_tools::fs::{ReadFile, WriteFile};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ctx = ToolContext::new(root.clone(), root.clone());
        let call = Call {
            kind: EDIT,
            path: Some(root.join("f")),
            ..Call::default()
        };
        let prefix = "a".repeat(3999);
        let tail = "z".repeat(998);
        let original = format!("{prefix}old{tail}");
        std::fs::write(root.join("f"), &original).unwrap();
        ReadFile.run(json!({"path": "f"}), &ctx).await;
        let preview = |content: String| {
            let args = json!({"path": "f", "content": content});
            call.content(&WriteFile.preview(&args, &ctx).unwrap())
        };
        let blocks = preview(format!("{prefix}new{tail}"));
        let old = blocks[0]["oldText"].as_str().unwrap().trim_end();
        let new = blocks[0]["newText"].as_str().unwrap().trim_end();
        assert!(old.contains("aoldz") && new.contains("anewz"));
        assert!(original.contains(old) && format!("{prefix}new{tail}").contains(new));
        let warning = block(screen::HIDDEN_CHARS);
        assert!(!blocks.contains(&warning));
        // At the end of a long line the newline itself can be the only change.
        let newline = preview(format!("{original}\n"));
        let before = newline[0]["oldText"].as_str().unwrap();
        let after = newline[0]["newText"].as_str().unwrap();
        assert!(before.ends_with('z'));
        assert_eq!(after, format!("{before}\n"));
        for changed in [
            format!("{prefix}\u{200b}{tail}"),
            format!("b{prefix}\u{200b}{tail}"),
        ] {
            assert!(preview(changed).contains(&warning));
        }
    }

    #[test]
    fn hidden_characters_of_a_diff_are_pointed_out() {
        let call = Call {
            kind: EDIT,
            path: Some(PathBuf::from("f")),
            ..Call::default()
        };
        for diff in [
            "@@ -0,0 +1 @@\n+a \u{202e}b",
            "@@ -1 +0,0 @@\n-a\u{200b}b",
            "@@ -0,0 +1 @@\n+a\u{e0072}\u{e006d}b",
        ] {
            let content = call.content(diff);
            assert_eq!(content.len(), 2, "{content:?}");
            assert_eq!(content[1], block(screen::HIDDEN_CHARS));
        }
        assert_eq!(call.content("@@ -0,0 +1 @@\n+\tb\r\n").len(), 1);
        let spaces = call.content("@@ -1 +1 @@\n-a b\n+a\u{202f}b\u{a0}");
        assert_eq!(spaces[0]["newText"], "a\u{202f}b\u{a0}\n");
        assert!(spaces[1].to_string().contains("U+00A0, U+202F"));
    }

    #[test]
    fn a_cut_message_does_not_hide_the_next_one() {
        let next = Event::AssistantMessage {
            uuid: "a1".into(),
            text: "целиком".into(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        };
        let cut = [
            Event::TurnInterrupted,
            Event::Error {
                rate_limit: None,
                kind: naparnik_api::ErrorKind::Other,
                message: "сбой".into(),
            },
        ];
        for event in cut {
            let mut view = View::new("/p".into());
            view.update(&Event::TextDelta {
                text: "Нач".into()
            });
            view.update(&event);
            assert_eq!(view.update(&next), Some(message("целиком")));
        }
    }
}
