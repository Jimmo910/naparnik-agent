//! `/rewind` with the real engine, file tools and journal: what the front ends do is done here
//! by [`Session::rewind`].

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use naparnik_api::{
    Budget, BudgetLimits, CompactStatus, OutgoingContent, OutgoingMessage, Role, ToolStatus,
};
use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::engine::{Engine, EngineConfig, EngineHandle, PreambleSource, ResumeState};
use naparnik_core::hooks::HookRunner;
use naparnik_core::permissions::PermissionPolicy;
use naparnik_core::protocol::{CallStatus, Event, Op, Risk};
use naparnik_core::rewind::{Backups, Choice, FileState, Mark, Offer, Point, plan, points};
use naparnik_core::session::{
    Journal, JournalRecord, JournalWriter, SessionMeta, fork_journal, last_answer, markdown,
    read_journal, recap, remove_journal_files, summarize,
};
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use serde_json::{Value, json};

struct Session {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    journal: PathBuf,
    script: ScriptedBackend,
    engine: EngineHandle,
    /// Numbers the messages of the scripted server.
    turns: usize,
}

fn start(
    root: &Path,
    journal: &Path,
    script: &ScriptedBackend,
    hooks: Option<Arc<dyn HookRunner>>,
    fake: &'static str,
) -> EngineHandle {
    let mut config = EngineConfig::new(root.to_owned(), root.to_owned());
    config.hooks = hooks;
    config.preamble = PreambleSource::Text("ENV".into());
    config.backups = Some(Arc::new(Backups::beside(journal)));
    config.resume = ResumeState::from_journal(&read_journal(journal).unwrap());
    config.journal = Some(Box::new(JournalWriter::append(journal).unwrap()));
    let mut tools = ToolRegistry::new();
    if fake == "test_command" {
        naparnik_tools::register_file_tools(&mut tools).unwrap();
    }
    tools.register(Arc::new(FakeCommand(fake))).unwrap();
    let mode = PermissionMode::FullAuto;
    let policy =
        PermissionPolicy::new(mode, &PermissionRules::default(), root, Vec::new()).unwrap();
    Engine::spawn(script.shared(), tools, policy, config)
}

impl Session {
    fn new() -> Self {
        Self::with_hooks(None)
    }

    fn with_hooks(hooks: Option<Arc<dyn HookRunner>>) -> Self {
        Self::with_fake(hooks, "test_command")
    }

    fn with_fake(hooks: Option<Arc<dyn HookRunner>>, fake: &'static str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let root = base.join("project");
        std::fs::create_dir(&root).unwrap();
        let meta = SessionMeta::new(root.clone(), root.clone(), "http://x".into());
        let writer = JournalWriter::create(&base.join("data"), &meta).unwrap();
        let journal = writer.path().unwrap().to_owned();
        drop(writer);
        let script = ScriptedBackend::new();
        script.always_budget(Ok(Budget {
            limits: BudgetLimits {
                sliding_5h: None,
                weekly: None,
            },
        }));
        let engine = start(&root, &journal, &script, hooks, fake);
        Self {
            _tmp: tmp,
            root,
            journal,
            script,
            engine,
            turns: 0,
        }
    }

    async fn until(&mut self, last: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut seen = Vec::new();
        loop {
            let next = tokio::time::timeout(Duration::from_secs(20), self.engine.events.recv());
            let event = next.await.expect("no event").expect("the engine stopped");
            let done = last(&event);
            seen.push(event);
            if done {
                return seen;
            }
        }
    }

    /// A turn in which the model makes `calls`, one message each; every call must succeed.
    async fn turn(&mut self, text: &str, calls: &[(&str, Value)]) {
        assert_eq!(self.first_failure(text, calls).await, None);
    }

    async fn first_failure(&mut self, text: &str, calls: &[(&str, Value)]) -> Option<Event> {
        self.turns += 1;
        let n = self.turns;
        let id = |what: &str, step: usize| format!("{what}{n}-{step}");
        let answer = |stream: SseBuilder, parent: &str, step: usize| {
            let uuid = id("a", step);
            let stream = stream.assistant_start(&uuid, parent);
            match calls.get(step) {
                Some((tool, args)) => {
                    let (call, args) = (id("c", step), args.to_string());
                    let calls = [(call.as_str(), *tool, args.as_str())];
                    stream.assistant_final(&uuid, parent, "", &calls, "tool_calls", None)
                }
                None => {
                    let text = format!("Ответ {n}");
                    stream.assistant_final(&uuid, parent, &text, &[], "stop", None)
                }
            }
        };
        let user = id("u", 0);
        let first = SseBuilder::new().user_echo(&user, None);
        self.script.expect_send(answer(first, &user, 0));
        for (step, (tool, _)) in calls.iter().enumerate() {
            let (result, parent, call) = (id("t", step), id("a", step), id("c", step));
            let next = SseBuilder::new().tool_message(&result, &parent, &call, tool, "ok", None);
            self.script.expect_send(answer(next, &result, step + 1));
        }
        self.engine
            .ops
            .send(Op::UserInput { text: text.into() })
            .unwrap();
        let events = self
            .until(|e| matches!(e, Event::TurnCompleted { .. } | Event::Error { .. }))
            .await;
        assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
        events.into_iter().find(
            |e| matches!(e, Event::ToolCallFinished { status, .. } if *status != CallStatus::Ok),
        )
    }

    fn read(&self) -> Journal {
        let journal = read_journal(&self.journal).unwrap();
        assert_eq!(journal.warnings, []);
        journal
    }

    fn points(&self) -> Vec<Point> {
        points(&self.read().records)
    }

    fn texts(&self) -> Vec<String> {
        self.points().into_iter().map(|p| p.text).collect()
    }

    fn offer(&self, text: &str) -> Offer {
        let records = self.read().records;
        let mut points = points(&records).into_iter();
        let point = points.find(|p| p.text == text).unwrap();
        let backups = Backups::beside(&self.journal);
        let plan = plan(&records, point.message, |path| backups.state(path));
        Offer::new(point, plan, &self.root)
    }

    /// Carries out `offer`; the warnings.
    async fn carry_out(&mut self, offer: &Offer, choice: Choice, overwrite: bool) -> Vec<String> {
        self.engine
            .ops
            .send(offer.request(choice, overwrite, false))
            .unwrap();
        let events = self.until(|e| matches!(e, Event::Notice { .. })).await;
        let warnings = events.into_iter().filter_map(|e| match e {
            Event::Warning { message } => Some(message),
            _ => None,
        });
        warnings.collect()
    }

    async fn rewind(&mut self, text: &str, choice: Choice) {
        let offer = self.offer(text);
        assert_eq!(offer.plan.conflicts, [], "{offer:?}");
        assert!(offer.choices().contains(&choice), "{offer:?}");
        let warnings = self.carry_out(&offer, choice, false).await;
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    /// Another process goes on with the session.
    async fn restart(&mut self) {
        self.engine.ops.send(Op::Shutdown).unwrap();
        while self.engine.events.recv().await.is_some() {}
        let resumed = ResumeState::from_journal(&self.read()).is_some();
        if resumed {
            self.script.expect_get_conversation(Ok(()));
        }
        self.engine = start(
            &self.root,
            &self.journal,
            &self.script,
            None,
            "test_command",
        );
        // As the front ends do: ops before it belong to the check of the conversation.
        self.until(|e| matches!(e, Event::SessionStarted { .. }))
            .await;
    }

    fn file(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.file(name)).unwrap()
    }

    /// The last message of the user as it was sent.
    fn last_sent(&self) -> (String, OutgoingMessage, String) {
        let mut sent = self.script.sent();
        sent.retain(|(_, m)| m.role == Role::User);
        let (conversation, message) = sent.pop().unwrap();
        let OutgoingContent::Text(text) = &message.content else {
            panic!("{message:?}");
        };
        let text = text.clone();
        (conversation, message, text)
    }
}

fn write(path: &str, content: &str) -> (&'static str, Value) {
    ("write_file", json!({"path": path, "content": content}))
}

fn read(path: &str) -> (&'static str, Value) {
    ("read_file", json!({"path": path}))
}

fn edit(path: &str, old: &str, new: &str) -> (&'static str, Value) {
    let args = json!({"path": path, "old_string": old, "new_string": new});
    ("edit_file", args)
}

/// A point between edits where the user saves a file or interrupts the turn.
struct FakeCommand(&'static str);

#[async_trait]
impl Tool for FakeCommand {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.0.into(),
            description: "Simulate a command".into(),
            parameters: json!({"type": "object"}),
        }
    }

    fn risk(&self, args: &Value, _: &ToolContext) -> Risk {
        if self.0 != "test_command" || args["command"] == "patch" {
            Risk::Edit
        } else {
            Risk::Execute
        }
    }

    fn paths(&self, args: &Value, _: &ToolContext) -> Vec<PathAccess> {
        if self.0 != "test_command" {
            vec![PathAccess::Write("a.txt".into())]
        } else if args["command"] == "patch" {
            vec![
                PathAccess::Write("a.txt".into()),
                PathAccess::Write("b.txt".into()),
            ]
        } else {
            Vec::new()
        }
    }

    fn summary(&self, args: &Value, _: &ToolContext) -> String {
        args["command"].as_str().unwrap().into()
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if args["command"] == "patch" {
            std::fs::write(ctx.cwd.join("a.txt"), "first").unwrap();
        }
        if args["command"] == "wait" || args["command"] == "patch" {
            ctx.emit(Event::Notice {
                message: "waiting".into(),
            });
            return std::future::pending().await;
        }
        assert_eq!(args["command"], "save");
        let path = ctx.cwd.join("a.txt");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(path, format!("my {text}")).unwrap();
        ToolOutput::ok("saved")
    }
}

#[tokio::test]
async fn rewind_restores_a_write_when_its_after_tool_hook_was_interrupted() {
    let mut s = Session::with_hooks(Some(Arc::new(common::AfterTool("write_file"))));
    let calls = [("c1", "write_file", r#"{"path":"a.txt","content":"new"}"#)];
    s.script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final("a1", "u1", "", &calls, "tool_calls", None),
        )
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "c1", "write_file", "ok", None));
    s.engine
        .ops
        .send(Op::UserInput {
            text: "write".into(),
        })
        .unwrap();
    s.until(|e| matches!(e, Event::Notice { message } if message == common::WAITING))
        .await;
    s.engine.ops.send(Op::Interrupt).unwrap();
    s.until(|e| matches!(e, Event::TurnInterrupted)).await;
    assert_eq!(s.text("a.txt"), "new");
    s.rewind("write", Choice::Files).await;
    assert!(!s.file("a.txt").exists());
}

/// All calls come in one answer. Only the last may fail or be interrupted.
async fn batch(s: &mut Session, calls: &[(&str, Value)], last: ToolStatus) {
    let args: Vec<_> = calls
        .iter()
        .enumerate()
        .map(|(i, (name, args))| (format!("c{i}"), *name, args.to_string()))
        .collect();
    let batch: Vec<_> = args
        .iter()
        .map(|(id, name, args)| (id.as_str(), *name, args.as_str()))
        .collect();
    s.script.expect_send(
        SseBuilder::new()
            .user_echo("user", None)
            .assistant_start("batch", "user")
            .assistant_final("batch", "user", "", &batch, "tool_calls", None),
    );
    let mut reply = SseBuilder::new();
    let mut parent = "batch".to_owned();
    for (i, (id, name, _)) in batch.iter().enumerate() {
        let status = match (i + 1 == calls.len(), last) {
            (true, ToolStatus::Error) => "error",
            (true, ToolStatus::Rejected) => "rejected",
            _ => "ok",
        };
        let result = format!("t{i}");
        reply = reply.tool_message(&result, &parent, id, name, status, None);
        parent = result;
    }
    if last != ToolStatus::Rejected {
        reply = reply.assistant_start("end", &parent).assistant_final(
            "end",
            &parent,
            "Done",
            &[],
            "stop",
            None,
        );
    }
    s.script.expect_send(reply);
    s.engine
        .ops
        .send(Op::UserInput {
            text: "batch".into(),
        })
        .unwrap();
    if last == ToolStatus::Rejected {
        s.until(|e| matches!(e, Event::Notice { message } if message == "waiting"))
            .await;
        s.engine.ops.send(Op::Interrupt).unwrap();
        s.until(|e| matches!(e, Event::TurnInterrupted)).await;
    } else {
        let events = s
            .until(|e| matches!(e, Event::TurnCompleted { .. } | Event::Error { .. }))
            .await;
        assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    }
    let sent = s.script.sent();
    let OutgoingContent::ToolResults(results) = &sent.last().unwrap().1.content else {
        panic!("expected tool results");
    };
    assert_eq!(results.len(), calls.len());
    let (result, earlier) = results.split_last().unwrap();
    assert!(earlier.iter().all(|r| r.status == ToolStatus::Ok));
    assert_eq!(result.status, last);
    if last == ToolStatus::Error {
        let text = result.content.as_deref().unwrap();
        assert!(text.contains("read it again"));
        assert!(text.contains("in your next answer"));
    }
}

#[tokio::test]
async fn a_read_only_allows_a_write_in_a_later_answer() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    std::fs::write(s.file("a.txt"), "original").unwrap();
    let calls = [read("./a.txt"), write("a.txt", "lost")];
    batch(&mut s, &calls, ToolStatus::Error).await;
    assert_eq!(s.text("a.txt"), "original");
    assert_eq!(s.offer("batch").point.changed, 0);
    s.turn("retry", &[write("a.txt", "updated")]).await;
    assert_eq!(s.text("a.txt"), "updated");
    s.script.verify();
}

#[tokio::test]
async fn a_reread_must_reach_the_model_before_it_can_apply_both_edits() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("create", &[write("a.txt", "one two")]).await;
    std::fs::write(s.file("a.txt"), "my one two").unwrap();
    let calls = [read("a.txt"), edit("a.txt", "one", "1")];
    batch(&mut s, &calls, ToolStatus::Error).await;
    assert_eq!(s.text("a.txt"), "my one two");
    let edits = [edit("a.txt", "one", "1"), edit("a.txt", "two", "2")];
    batch(&mut s, &edits, ToolStatus::Ok).await;
    assert_eq!(s.text("a.txt"), "my 1 2");
    s.script.verify();
}

#[tokio::test]
async fn a_file_can_be_created_and_edited_in_one_answer() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    let calls = [write("a.txt", "one"), edit("a.txt", "one", "two")];
    batch(&mut s, &calls, ToolStatus::Ok).await;
    assert_eq!(s.text("a.txt"), "two");
    s.script.verify();
}

#[tokio::test]
async fn a_reread_does_not_replace_the_record_of_a_later_edit() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("create", &[write("a.txt", "one")]).await;
    let calls = [read("./a.txt"), edit("a.txt", "one", "two")];
    batch(&mut s, &calls, ToolStatus::Ok).await;
    s.turn("again", &[edit("a.txt", "two", "three")]).await;
    assert_eq!(s.text("a.txt"), "three");
    s.script.verify();
}

#[tokio::test]
async fn an_interrupted_edit_counts_a_changed_file_and_keeps_the_conflict() {
    for name in ["edit_file", "write_file"] {
        for (command, changed) in [("patch", 1), ("wait", 0)] {
            let mut s = Session::with_fake(None, name);
            s.script.expect_create("conv-1");
            std::fs::write(s.file("a.txt"), "original").unwrap();
            let calls = [(name, json!({"command": command}))];
            batch(&mut s, &calls, ToolStatus::Rejected).await;
            let offer = s.offer("batch");
            assert_eq!(offer.point.changed, changed, "{name} {command}");
            assert_eq!(offer.plan.conflicts.len(), changed);
            assert!(offer.plan.changes.is_empty());
        }
    }
}

#[tokio::test]
async fn an_interrupted_write_compares_the_file_without_a_backup() {
    for (command, changed) in [("patch", 1), ("wait", 0)] {
        let mut s = Session::with_fake(None, "write_file");
        s.script.expect_create("conv-1");
        let path = s.file("a.txt");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(naparnik_core::rewind::MAX_FILE_BYTES + 1)
            .unwrap();
        let calls = [("write_file", json!({"command": command}))];
        batch(&mut s, &calls, ToolStatus::Rejected).await;
        let offer = s.offer("batch");
        assert_eq!(offer.point.changed, changed, "{command}");
        assert_eq!(offer.plan.not_covered, [path]);
        assert!(offer.plan.changes.is_empty() && offer.plan.conflicts.is_empty());
    }
}

#[tokio::test]
async fn an_interrupted_patch_counts_only_the_changed_file_over_the_copy_limit() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    for name in ["a.txt", "b.txt"] {
        std::fs::File::create(s.file(name))
            .unwrap()
            .set_len(naparnik_core::rewind::MAX_FILE_BYTES + 1)
            .unwrap();
    }
    let calls = [("test_command", json!({"command": "patch"}))];
    batch(&mut s, &calls, ToolStatus::Rejected).await;
    assert_eq!(s.text("a.txt"), "first");
    assert_eq!(s.points()[0].changed, 1);
    let after: Vec<_> = s
        .read()
        .records
        .into_iter()
        .filter_map(|record| match record {
            JournalRecord::Mark {
                mark: Mark::After { path, .. },
                ..
            } => Some(path),
            _ => None,
        })
        .collect();
    assert_eq!(after, [s.file("a.txt")]);
}

#[tokio::test]
async fn a_write_after_the_interrupt_snapshot_requires_consent() {
    let mut s = Session::with_fake(None, "edit_file");
    s.script.expect_create("conv-1");
    std::fs::write(s.file("a.txt"), "original").unwrap();
    let calls = [("edit_file", json!({"command": "wait"}))];
    batch(&mut s, &calls, ToolStatus::Rejected).await;
    std::fs::write(s.file("a.txt"), "later").unwrap();
    let offer = s.offer("batch");
    assert!(offer.plan.changes.is_empty());
    assert_eq!(offer.plan.conflicts.len(), 1);
    assert!(offer.asks(Choice::Files));
}

#[tokio::test]
async fn rewind_tracks_the_files_written_by_an_interrupted_patch() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    let calls = [("test_command", json!({"command": "patch"}))];
    batch(&mut s, &calls, ToolStatus::Rejected).await;
    assert_eq!(s.text("a.txt"), "first");
    assert_eq!(s.offer("batch").point.changed, 1);
    s.rewind("batch", Choice::Files).await;
    assert!(!s.file("a.txt").exists());
}

#[tokio::test]
async fn an_edit_before_an_interrupted_command_allows_the_next_edit() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("create", &[write("a.txt", "one")]).await;
    let calls = [
        edit("a.txt", "one", "two"),
        ("test_command", json!({"command": "wait"})),
    ];
    batch(&mut s, &calls, ToolStatus::Rejected).await;
    assert_eq!(s.text("a.txt"), "two");
    s.turn("again", &[edit("a.txt", "two", "three")]).await;
    assert_eq!(s.text("a.txt"), "three");
    s.script.verify();
}

#[tokio::test]
async fn a_user_change_between_two_edits_of_one_answer_stops_the_second_edit() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("create", &[write("a.txt", "one two")]).await;
    let calls = [
        edit("a.txt", "one", "1"),
        ("test_command", json!({"command": "save"})),
        edit("a.txt", "two", "2"),
    ];
    batch(&mut s, &calls, ToolStatus::Error).await;
    assert_eq!(s.text("a.txt"), "my 1 two");
    s.script.verify();
}

#[tokio::test]
async fn files_and_conversation_go_back_and_the_conversation_goes_on_from_there() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    // Windows-1251, CR LF: the bytes come back, not a text.
    let old = b"\xcf\xf0\xe8\xe2\xe5\xf2\r\none\r\n".to_vec();
    std::fs::write(s.file("a.txt"), &old).unwrap();
    s.turn("первое", &[]).await;
    let edits = [
        read("a.txt"),
        edit("a.txt", "one", "two"),
        edit("a.txt", "two", "three"),
        write("new/b.txt", "b"),
    ];
    s.turn("второе", &edits).await;
    s.turn("третье", &[edit("a.txt", "three", "four")]).await;
    let changed: Vec<usize> = s.points().iter().map(|p| p.changed).collect();
    assert_eq!(changed, [0, 2, 1]);

    s.rewind("второе", Choice::Both).await;
    assert_eq!(std::fs::read(s.file("a.txt")).unwrap(), old);
    assert!(!s.file("new/b.txt").exists());
    assert_eq!(s.texts(), ["первое"]);

    // The model must read the file again before it edits it, and is told so.
    s.turn("другое", &[read("a.txt"), edit("a.txt", "one", "2")])
        .await;
    let (conversation, message, text) = s.last_sent();
    assert_eq!(conversation, "conv-1");
    assert_eq!(message.parent_uuid.as_deref(), Some("a1-0"));
    assert!(text.contains("Read files again"), "{text}");
    // The first message of the branch has the environment.
    assert!(!text.contains("ENV"), "{text}");
    assert_eq!(s.texts(), ["первое", "другое"]);

    // The lists and the recap follow the branch that is left.
    let journal = s.read();
    assert_eq!(journal.user_messages(), ["первое", "другое"]);
    assert_eq!(recap(&journal).assistant_text.as_deref(), Some("Ответ 4"));
    assert_eq!(summarize(&s.journal).unwrap().turns, 2);
    s.script.verify();
}

#[tokio::test]
async fn before_the_first_message_a_new_conversation_starts() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("первое", &[write("a.txt", "1")]).await;
    s.turn("второе", &[edit("a.txt", "1", "2")]).await;
    s.rewind("первое", Choice::Conversation).await;
    assert_eq!(s.text("a.txt"), "2");
    assert!(s.texts().is_empty());
    s.script.expect_create("conv-2");
    s.turn("заново", &[]).await;
    let (conversation, message, text) = s.last_sent();
    assert_eq!(
        (conversation.as_str(), message.parent_uuid),
        ("conv-2", None)
    );
    assert!(
        text.contains("ENV") && !text.contains("went back"),
        "{text}"
    );
    // Both conversations are deleted with the session.
    assert_eq!(s.read().conversations(), ["conv-1", "conv-2"]);
    s.script.verify();
}

/// Files only, then again further back, then forward in the conversation that was kept.
#[tokio::test]
async fn files_go_back_more_than_once() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("создай", &[write("a.txt", "1")]).await;
    s.turn("два", &[edit("a.txt", "1", "2")]).await;
    s.turn("три", &[edit("a.txt", "2", "3")]).await;
    s.rewind("три", Choice::Files).await;
    assert_eq!(s.text("a.txt"), "2");
    s.rewind("два", Choice::Files).await;
    assert_eq!(s.text("a.txt"), "1");
    // What it was like before "три".
    s.rewind("три", Choice::Files).await;
    assert_eq!(s.text("a.txt"), "2");
    s.rewind("создай", Choice::Files).await;
    assert!(!s.file("a.txt").exists());
    assert_eq!(s.texts(), ["создай", "два", "три"]);
    let changed: Vec<usize> = s.points().iter().map(|p| p.changed).collect();
    assert_eq!(changed, [1, 1, 1]);
    // The conversation goes on where it was; the model learns about the files.
    s.turn("четыре", &[]).await;
    let (_, message, text) = s.last_sent();
    assert_eq!(message.parent_uuid.as_deref(), Some("a3-1"));
    assert!(text.contains("Read files again"), "{text}");
}

#[tokio::test]
async fn a_file_changed_by_something_else_is_named_and_kept_until_the_user_says_so() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("создай", &[write("a.txt", "1"), write("b.txt", "1")])
        .await;
    s.turn("правь", &[edit("a.txt", "1", "2"), edit("b.txt", "1", "2")])
        .await;
    std::fs::write(s.file("a.txt"), "mine").unwrap();
    let offer = s.offer("правь");
    assert!(offer.asks(Choice::Both) && !offer.asks(Choice::Conversation));
    let named = offer.conflict_lines().join("\n");
    assert!(
        named.contains("a.txt") && !named.contains("b.txt"),
        "{named}"
    );
    assert_eq!(s.carry_out(&offer, Choice::Files, false).await, [""; 0]);
    assert_eq!(
        (s.text("a.txt"), s.text("b.txt")),
        ("mine".into(), "1".into())
    );

    // Changed again between the question and the answer.
    let offer = s.offer("правь");
    std::fs::write(s.file("a.txt"), "newer").unwrap();
    let warnings = s.carry_out(&offer, Choice::Files, true).await;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(s.text("a.txt"), "newer");

    let offer = s.offer("правь");
    assert_eq!(s.carry_out(&offer, Choice::Files, true).await, [""; 0]);
    assert_eq!(s.text("a.txt"), "1");
}

#[tokio::test]
async fn a_refused_edit_does_not_claim_the_users_replacement() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("create", &[write("a.txt", "one")]).await;
    std::fs::write(s.file("a.txt"), "my one").unwrap();
    let failure = s
        .first_failure("edit", &[edit("a.txt", "one", "two")])
        .await;
    assert!(matches!(
        failure,
        Some(Event::ToolCallFinished {
            status: CallStatus::Error,
            ..
        })
    ));
    assert_eq!(s.offer("edit").point.changed, 0);
    let offer = s.offer("create");
    assert_eq!(offer.plan.conflicts[0].path, s.file("a.txt"));
    assert_eq!(s.carry_out(&offer, Choice::Files, false).await, [""; 0]);
    assert_eq!(s.text("a.txt"), "my one");
    let journal = s.read();
    let writes = journal.records.iter().filter(|r| {
        matches!(
            r,
            JournalRecord::Mark {
                mark: Mark::After { .. },
                ..
            }
        )
    });
    assert_eq!(writes.count(), 1);
}

#[tokio::test]
async fn a_later_successful_edit_does_not_hide_a_change_between_turns() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("create", &[write("a.txt", "one")]).await;
    std::fs::write(s.file("a.txt"), "my one").unwrap();
    s.turn("edit", &[read("a.txt"), edit("a.txt", "one", "two")])
        .await;
    let offer = s.offer("create");
    assert_eq!(offer.plan.conflicts[0].path, s.file("a.txt"));
    assert_eq!(s.carry_out(&offer, Choice::Files, false).await, [""; 0]);
    assert_eq!(s.text("a.txt"), "my two");

    // The manual change is exactly what undoing just the second turn should restore.
    let edit = s.offer("edit");
    assert!(edit.plan.conflicts.is_empty());
    assert!(!edit.asks(Choice::Files));
    assert_eq!(s.carry_out(&edit, Choice::Files, false).await, [""; 0]);
    assert_eq!(s.text("a.txt"), "my one");
}

#[tokio::test]
async fn resuming_in_another_project_leaves_the_original_alone_by_default() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    let original = s.file("notes.txt");
    std::fs::write(&original, "old").unwrap();
    s.turn(
        "edit",
        &[read("notes.txt"), edit("notes.txt", "old", "new")],
    )
    .await;
    s.root = s.root.with_file_name("other");
    std::fs::create_dir(&s.root).unwrap();
    std::fs::write(s.file("notes.txt"), "other").unwrap();
    s.restart().await;
    let offer = s.offer("edit");
    assert!(offer.asks(Choice::Files));
    assert_eq!(s.carry_out(&offer, Choice::Files, false).await, [""; 0]);
    assert_eq!(std::fs::read_to_string(original).unwrap(), "new");
    assert_eq!(s.text("notes.txt"), "other");
}

/// A file the user has deleted since is "changed" too, and comes back on request.
#[tokio::test]
async fn a_deleted_file_comes_back_after_a_restart_of_the_session() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    std::fs::create_dir(s.file("d")).unwrap();
    std::fs::write(s.file("d/a.txt"), "1").unwrap();
    s.turn("первое", &[]).await;
    s.turn("правь", &[read("d/a.txt"), edit("d/a.txt", "1", "2")])
        .await;
    std::fs::remove_dir_all(s.file("d")).unwrap();
    s.restart().await;
    let offer = s.offer("правь");
    assert_eq!(offer.plan.conflicts[0].now, FileState::Absent);
    assert_eq!(s.carry_out(&offer, Choice::Both, true).await, [""; 0]);
    assert_eq!(s.text("d/a.txt"), "1");
    // Killed right after it: the next process goes on from the same place.
    s.restart().await;
    s.turn("другое", &[]).await;
    assert_eq!(s.last_sent().1.parent_uuid.as_deref(), Some("a1-0"));
    assert_eq!(s.texts(), ["первое", "другое"]);
    s.script.verify();
}

/// The environment goes out again only where it was due for the message gone back to: the first
/// message after the compaction, not one before it.
#[tokio::test]
async fn the_conversation_goes_back_over_a_compaction() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("первое", &[]).await;
    s.turn("правь", &[write("a.txt", "1")]).await;
    s.script.expect_compact(Ok(CompactStatus::Finished));
    let instruction = String::new();
    s.engine.ops.send(Op::Compact { instruction }).unwrap();
    s.until(|e| matches!(e, Event::Compacted { .. })).await;
    s.turn("после", &[]).await;
    assert_eq!(s.offer("после").choices(), [Choice::Conversation]);
    s.rewind("после", Choice::Conversation).await;
    s.turn("после сжатия", &[]).await;
    let (_, message, text) = s.last_sent();
    assert_eq!(message.parent_uuid.as_deref(), Some("a2-1"));
    assert!(text.contains("ENV"), "{text}");

    s.rewind("правь", Choice::Both).await;
    assert!(!s.file("a.txt").exists());
    s.turn("до сжатия", &[]).await;
    let (_, message, text) = s.last_sent();
    assert_eq!(message.parent_uuid.as_deref(), Some("a1-0"));
    assert!(text.contains("Read files again"), "{text}");
    assert!(!text.contains("ENV"), "{text}");
}

#[cfg(unix)]
#[tokio::test]
async fn the_mode_comes_back_and_a_link_is_not_followed() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    std::fs::create_dir(s.file("d")).unwrap();
    for name in ["run.sh", "d/a.txt"] {
        std::fs::write(s.file(name), "1").unwrap();
    }
    std::fs::set_permissions(s.file("run.sh"), PermissionsExt::from_mode(0o750)).unwrap();
    let edits = [
        read("run.sh"),
        edit("run.sh", "1", "2"),
        read("d/a.txt"),
        edit("d/a.txt", "1", "2"),
    ];
    s.turn("правь", &edits).await;
    let kept = Backups::beside(&s.journal).dir().to_owned();
    assert_eq!(mode(&kept), 0o700);
    for entry in std::fs::read_dir(&kept).unwrap() {
        assert_eq!(mode(&entry.unwrap().path()), 0o600);
    }
    std::fs::set_permissions(s.file("run.sh"), PermissionsExt::from_mode(0o600)).unwrap();
    // The directory of the other file is now a link to a place outside with the same file in it.
    let outside = s.root.with_file_name("outside");
    std::fs::rename(s.file("d"), &outside).unwrap();
    std::os::unix::fs::symlink(&outside, s.file("d")).unwrap();
    let offer = s.offer("правь");
    let warnings = s.carry_out(&offer, Choice::Files, true).await;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("ссылку"), "{warnings:?}");
    assert_eq!(std::fs::read_to_string(outside.join("a.txt")).unwrap(), "2");
    assert_eq!(
        (s.text("run.sh").as_str(), mode(&s.file("run.sh"))),
        ("1", 0o750)
    );

    // The copies go with the journal.
    assert!(remove_journal_files(std::slice::from_ref(&s.journal)).is_empty());
    assert!(!kept.exists());
}

#[tokio::test]
async fn a_running_turn_is_not_rewound() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("первое", &[]).await;
    let offer = s.offer("первое");
    let hanging = SseBuilder::new().user_echo("u9", Some("a1-0"));
    let stream = naparnik_testkit::ScriptedStream::sse(hanging).hang();
    s.script.expect_send(stream);
    let text = "второе".to_owned();
    s.engine.ops.send(Op::UserInput { text }).unwrap();
    s.until(|e| matches!(e, Event::UserMessage { .. })).await;
    s.engine
        .ops
        .send(offer.request(Choice::Conversation, false, false))
        .unwrap();
    s.until(|e| matches!(e, Event::Warning { .. })).await;
    s.engine.ops.send(Op::Interrupt).unwrap();
    s.until(|e| matches!(e, Event::TurnInterrupted)).await;
    assert_eq!(s.texts(), ["первое", "второе"]);
}

/// `/rename`, `/export` and `/copy` after `/rewind`: only the branch that is left counts, and the
/// user's title stays while the conversation does.
#[tokio::test]
async fn the_title_and_the_export_follow_the_branch() {
    let mut s = Session::new();
    let title = "Моё".to_owned();
    s.engine.ops.send(Op::Rename { title }).unwrap();
    s.until(|e| matches!(e, Event::Notice { .. })).await;
    s.script.expect_create("conv-1");
    s.turn("первое", &[]).await;
    s.turn("второе", &[]).await;
    s.rewind("второе", Choice::Conversation).await;
    let journal = s.read();
    let resumed = ResumeState::from_journal(&journal).unwrap();
    assert_eq!(resumed.title.as_deref(), Some("Моё"));
    assert!(resumed.title_by_user);
    let exported = markdown(&journal);
    assert!(exported.contains("первое"), "{exported}");
    assert!(!exported.contains("второе"), "{exported}");
    assert!(!exported.contains("Ответ 2"), "{exported}");
    assert_eq!(last_answer(&journal).as_deref(), Some("Ответ 1"));

    s.rewind("первое", Choice::Conversation).await;
    s.script.expect_create("conv-2");
    s.turn("заново", &[]).await;
    let resumed = ResumeState::from_journal(&s.read()).unwrap();
    assert_eq!(resumed.title, None);
    assert!(!resumed.title_by_user);
}

/// The session of a `/fork` goes back like the one it came from, also once that one is gone.
#[tokio::test]
async fn a_fork_has_the_kept_files() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("создай", &[write("a.txt", "1")]).await;
    s.turn("правь", &[edit("a.txt", "1", "2")]).await;
    let data = s.root.parent().unwrap().join("data");
    let source = std::mem::take(&mut s.journal);
    s.journal = fork_journal(&data, &source).unwrap();
    assert!(remove_journal_files(&[source]).is_empty());
    // The engine of the source stops: the branch gets its own.
    s.restart().await;
    s.rewind("правь", Choice::Both).await;
    assert_eq!(s.text("a.txt"), "1");
    assert_eq!(s.texts(), ["создай"]);
}

/// What the user's own `!command` gave and the model has not seen yet still goes with the next
/// message of the conversation; a new conversation does not get it.
#[tokio::test]
async fn an_unsent_own_command_stays_with_the_conversation() {
    let mut s = Session::new();
    s.script.expect_create("conv-1");
    s.turn("первое", &[]).await;
    s.turn("второе", &[]).await;
    for (back_to, kept) in [("второе", true), ("первое", false)] {
        let command = "own-command".to_owned();
        s.engine.ops.send(Op::UserCommand { command }).unwrap();
        s.until(|e| matches!(e, Event::TurnCompleted { .. })).await;
        s.rewind(back_to, Choice::Conversation).await;
        if !kept {
            s.script.expect_create("conv-2");
        }
        s.turn("дальше", &[]).await;
        let (_, _, text) = s.last_sent();
        assert_eq!(text.contains("$ own-command"), kept, "{text}");
    }
}
