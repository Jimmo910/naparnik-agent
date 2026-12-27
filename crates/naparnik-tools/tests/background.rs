//! Background commands with real processes, on every OS: `run_command` of a session,
//! `command_output`, `command_stop`, and every way such a command ends.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use naparnik_core::background::{Background, MAX_RUNNING, Moved};
use naparnik_core::protocol::{Event, Risk};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome, ToolOutput, ToolRegistry};
use naparnik_testkit::{is_gone, wait_until_gone};
use naparnik_tools::{CommandOutput, CommandStop, RunCommand, SessionCommand};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// Starts a process of its own, prints that one's id and waits.
const TREE: &str = if cfg!(windows) {
    "$p = Start-Process powershell -NoNewWindow -PassThru -ArgumentList \
     '-NoProfile','-Command','Start-Sleep 60'; $p.Id; Start-Sleep 60"
} else {
    "sleep 60 & echo $!; wait"
};

/// The tools of one session.
struct Session {
    dir: tempfile::TempDir,
    background: Background,
    ctx: ToolContext,
    events: UnboundedReceiver<Event>,
}

impl Session {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mut ctx = ToolContext::new(root.clone(), root).for_call("c1");
        let (tx, events) = unbounded_channel();
        ctx.events = Some(tx);
        Self {
            dir,
            background: Background::default(),
            ctx,
            events,
        }
    }

    async fn run(&self, args: Value) -> ToolOutput {
        let tool = SessionCommand::new(self.background.clone());
        tool.run(args, &self.ctx).await
    }

    async fn start(&self, command: &str) -> ToolOutput {
        self.run(json!({"command": command, "background": true}))
            .await
    }

    async fn output(&self, id: u32, wait: u64) -> String {
        let tool = CommandOutput::new(self.background.clone());
        let args = json!({"id": id, "wait_sec": wait});
        let out = tool.run(args, &self.ctx).await;
        assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
        out.text
    }

    async fn stop(&self, id: u32) -> String {
        let tool = CommandStop::new(self.background.clone());
        tool.run(json!({"id": id}), &self.ctx).await.text
    }

    /// The process id that [`TREE`] prints.
    async fn pid(&self, id: u32) -> u32 {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            let text = self.output(id, 30).await;
            assert!(text.starts_with("still running\n"), "{text}");
            if let Some(pid) = number_in(&text) {
                assert!(!is_gone(pid).unwrap(), "{text}");
                return pid;
            }
        }
        unreachable!("no process id");
    }

    fn notices(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            if let Event::Notice { message } = event {
                out.push(message);
            }
        }
        out
    }
}

/// The first line that is a number.
fn number_in(text: &str) -> Option<u32> {
    text.lines().find_map(|line| line.trim().parse().ok())
}

#[tokio::test]
async fn the_output_comes_in_parts_and_the_end_with_the_last() {
    let mut session = Session::new();
    let out = session.start("echo one; sleep 1; echo two; exit 3").await;
    assert_eq!(
        out,
        ToolOutput::ok("running in the background, id 1")
            .with_display("работает в фоне, номер 1 (/ps)")
    );
    let mut reads = Vec::new();
    loop {
        let text = session.output(1, 30).await;
        let ended = !text.starts_with("still running\n");
        reads.push(text);
        if ended {
            break;
        }
    }
    let last = reads.last().unwrap();
    assert!(last.starts_with("exit code: 3\n"), "{reads:?}");
    assert!(reads.len() > 1, "{reads:?}");
    let all = reads.concat();
    assert_eq!(all.matches("one").count(), 1, "{reads:?}");
    assert!(all.find("one") < all.find("two"), "{reads:?}");
    assert_eq!(
        session.output(1, 30).await,
        "exit code: 3\n(no new output)",
        "it does not wait for a command that has ended"
    );
    let notice =
        "фоновая команда 1 закончилась (exit code: 3): echo one; sleep 1; echo two; exit 3";
    assert_eq!(session.notices(), [notice]);
}

/// Prints the numbers from 1 to 3000, a line each.
const NUMBERS: &str = if cfg!(windows) {
    "1..3000"
} else {
    "seq 1 3000"
};

/// Reads the kept output `id` to its end: its numbers and how many parts it took.
async fn read_kept(session: &Session, id: u32) -> (Vec<u32>, usize) {
    let mut numbers = Vec::new();
    for parts in 1..100 {
        let text = session.output(id, 0).await;
        let limit = session.ctx.limits.max_output_chars;
        assert!(text.chars().count() <= limit, "{text}");
        let (head, part) = text.split_once('\n').unwrap();
        assert!(head.starts_with(&format!("[output {id} (")), "{head}");
        numbers.extend(part.lines().map(|line| line.trim().parse::<u32>().unwrap()));
        if head.contains("this is the end") {
            return (numbers, parts);
        }
        assert!(head.contains("call again for the next part"), "{head}");
    }
    unreachable!("the output has no end");
}

/// The middle that was cut out can be read without running the command again, every line once.
#[tokio::test]
async fn a_cut_output_is_read_whole_in_parts() {
    let mut session = Session::new();
    session.ctx.limits.max_output_chars = 2000;
    let all: Vec<u32> = (1..=3000).collect();
    let out = session.run(json!({"command": NUMBERS})).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert!(out.text.starts_with("exit code: 0\n1"), "{}", out.text);
    assert!(out.text.trim_end().ends_with("\n3000"), "{}", out.text);
    let marker = "characters omitted; command_output with id 1 gives the whole output";
    assert!(out.text.contains(marker), "{}", out.text);
    assert!(out.text.chars().count() <= 2000, "{}", out.text);
    let (numbers, parts) = read_kept(&session, 1).await;
    assert_eq!(numbers, all);
    assert!(parts > 5, "{parts}");
    assert_eq!(read_kept(&session, 1).await, (all.clone(), parts), "again");

    // The report about a background command is cut in the same way.
    session.start(NUMBERS).await;
    session.background.get(2).unwrap().ended().await;
    let text = session.output(2, 0).await;
    assert!(text.starts_with("exit code: 0\n1"), "{text}");
    assert!(text.contains("command_output with id 3 "), "{text}");
    assert_eq!(read_kept(&session, 3).await, (all, parts));
}

/// The middle of a cut output is reached with one call, and the note with the cut says how.
#[tokio::test]
async fn a_cut_output_is_searched_and_read_from_a_position() {
    let mut session = Session::new();
    session.ctx.limits.max_output_chars = 2000;
    let out = session.run(json!({"command": NUMBERS})).await;
    assert!(out.text.contains("offset or search"), "{}", out.text);
    let tool = CommandOutput::new(session.background.clone());
    let found = tool
        .run(json!({"id": 1, "search": "1500"}), &session.ctx)
        .await;
    assert_eq!(found.status, ToolOutcome::Ok, "{}", found.text);
    let head = "[search matches in all: 1;";
    assert!(found.text.starts_with(head), "{}", found.text);
    let first = found.text.lines().nth(2).unwrap();
    assert_eq!(first.trim(), "1500", "{}", found.text);
    let from = tool.run(json!({"id": 1, "offset": 1}), &session.ctx).await;
    assert!(from.text.contains("characters 1-"), "{}", from.text);

    for (args, expected) in [
        (json!({"id": 1, "offset": "5"}), "the offset argument"),
        (json!({"id": 1, "search": ""}), "the search argument"),
        (json!({"id": 1, "search": 5}), "the search argument"),
    ] {
        let out = tool.run(args, &session.ctx).await;
        assert_eq!(out.status, ToolOutcome::Error);
        assert!(out.text.contains(expected), "{out:?}");
    }
    session.start("echo hi").await;
    let running = tool.run(json!({"id": 2, "offset": 3}), &session.ctx).await;
    assert!(
        running.text.contains("only for a kept output"),
        "{running:?}"
    );
}

/// An output within the limit is the same with and without a session, and nothing is kept.
#[tokio::test]
async fn a_short_output_stays_as_it_is() {
    let mut session = Session::new();
    let args = json!({"command": NUMBERS});
    let plain = RunCommand.run(args.clone(), &session.ctx).await;
    assert_eq!(session.run(args.clone()).await, plain);
    assert_eq!(session.background.kept_part(1, 100), None);
    // One character over the limit, counted with the exit code.
    session.ctx.limits.max_output_chars = plain.text.chars().count();
    assert_eq!(session.run(args.clone()).await, plain);
    session.ctx.limits.max_output_chars -= 1;
    let cut = session.run(args).await;
    assert!(cut.text.contains("command_output with id 1 "));
    assert!(cut.text.chars().count() < plain.text.chars().count());
    assert_eq!(read_kept(&session, 1).await.0.len(), 3000);
}

/// `/new` drops the kept outputs; an id of another session names nothing.
#[tokio::test]
async fn a_dropped_output_is_told() {
    let mut session = Session::new();
    session.ctx.limits.max_output_chars = 2000;
    session.run(json!({"command": NUMBERS})).await;
    session.output(1, 0).await;
    session.background.stop_everything();
    let tool = CommandOutput::new(session.background.clone());
    let out = tool.run(json!({"id": 1}), &session.ctx).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(out.text.contains("no kept output with this id"), "{out:?}");
}

#[tokio::test]
async fn a_stop_ends_the_whole_tree() {
    let mut session = Session::new();
    session.start(TREE).await;
    let pid = session.pid(1).await;
    let text = session.stop(1).await;
    assert!(text.starts_with("exit code: none - stopped\n"), "{text}");
    wait_until_gone(pid).await.unwrap();
    assert!(session.notices().is_empty(), "the model stopped it itself");
}

#[cfg(windows)]
#[tokio::test]
async fn the_background_job_outlives_the_shell_until_command_stop() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let session = Session::new();
    let command = "$p = Start-Process powershell -NoNewWindow -PassThru \
        -ArgumentList '-NoProfile','-Command','Start-Sleep 60'; $p.Id; exit 0";
    session
        .run(json!({"command": command, "background": true, "timeout_sec": 1}))
        .await;
    let pid = session.pid(1).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(session.background.status().is_some());
    assert!(!is_gone(pid).unwrap());
    let text = session.stop(1).await;
    assert!(text.starts_with("exit code: none - stopped\n"), "{text}");
    wait_until_gone(pid).await.unwrap();
}

/// Neither the timeout nor the end or the interrupt of the turn ends the command; the end of the
/// session does.
#[tokio::test]
async fn it_outlives_its_turn_but_not_the_session() {
    let session = Session::new();
    session
        .run(json!({"command": TREE, "background": true, "timeout_sec": 1}))
        .await;
    let pid = session.pid(1).await;
    session.ctx.cancel.cancel();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(!is_gone(pid).unwrap());
    assert!(session.background.status().is_some());
    session.background.close().await;
    wait_until_gone(pid).await.unwrap();
    let text = session.start("echo late").await.text;
    assert!(text.contains("too many"), "nothing starts any more: {text}");
}

/// The program ends without a word to the session (a panic unwinds through the runtime).
#[test]
fn the_end_of_the_runtime_ends_the_tree() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let session = Session::new();
    let pid = runtime.block_on(async {
        session.start(TREE).await;
        session.pid(1).await
    });
    drop(runtime);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(wait_until_gone(pid)).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_command_stopping_after_timeout_cannot_move_to_the_background() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let session = Session::new();
    let command = "trap '' TERM; while :; do sleep 0.1; done";
    let args = json!({"command": command, "timeout_sec": 1});
    let (out, moved) = tokio::join!(session.run(args), async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        session.background.move_current()
    });
    assert_eq!(moved, Moved::Asked);
    assert_eq!(out.status, ToolOutcome::Timeout, "{}", out.text);
    assert!(session.background.get(1).is_none());
}

/// Ctrl+B: the call answers at once, the command goes on past the timeout and the turn.
#[tokio::test]
async fn a_running_command_moves_to_the_background() {
    let mut session = Session::new();
    let tool = SessionCommand::new(session.background.clone());
    let ctx = session.ctx.clone();
    let args = json!({"command": TREE, "timeout_sec": 3});
    let call = tokio::spawn(async move { tool.run(args, &ctx).await });
    while session.background.move_current() == Moved::Nothing {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let out = call.await.unwrap();
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert!(
        out.text.contains("the user moved the command") && out.text.contains("id 1"),
        "{}",
        out.text
    );
    let pid = match number_in(&out.text) {
        Some(pid) => pid,
        None => session.pid(1).await,
    };
    session.ctx.cancel.cancel();
    tokio::time::sleep(Duration::from_millis(3200)).await;
    assert!(!is_gone(pid).unwrap());
    // What it prints now belongs to no call on the screen.
    while let Ok(event) = session.events.try_recv() {
        assert!(!matches!(event, Event::Notice { .. }), "{event:?}");
    }
    // The turn is interrupted: the call does not wait for the end, the command is stopped all the
    // same.
    session.stop(1).await;
    wait_until_gone(pid).await.unwrap();
    session.background.get(1).unwrap().ended().await;
    let text = session.output(1, 0).await;
    assert!(text.starts_with("exit code: none - stopped\n"), "{text}");
}

#[tokio::test]
async fn the_number_of_running_commands_is_limited() {
    let session = Session::new();
    for id in 1..=MAX_RUNNING {
        let text = session.start("sleep 60").await.text;
        assert_eq!(text, format!("running in the background, id {id}"));
    }
    let made = session.dir.path().join("made");
    let refused = session.start("echo x > made").await;
    assert_eq!(refused.status, ToolOutcome::Error);
    assert!(refused.text.contains("too many"), "{}", refused.text);
    assert!(!made.exists());
    // An ordinary command still runs.
    let out = session.run(json!({"command": "echo hi"})).await;
    assert!(out.text.starts_with("exit code: 0\nhi"), "{}", out.text);
    session.stop(2).await;
    let text = session.start("sleep 60").await.text;
    assert!(text.starts_with("running"), "{text}");
    session.background.close().await;
}

/// `exec` and the agents: no background commands, but a cut output is read as in a session.
#[tokio::test]
async fn without_a_session_a_background_command_is_refused() {
    let mut session = Session::new();
    session.ctx.limits.max_output_chars = 2000;
    let tool = SessionCommand::foreground_only(session.background.clone());
    let args = json!({"command": "echo x > made", "background": true});
    assert_eq!(tool.preview(&args, &session.ctx), None);
    let out = tool.run(args, &session.ctx).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(out.text.contains("not available here"), "{}", out.text);
    assert!(!session.dir.path().join("made").exists());
    assert_eq!(tool.spec(), RunCommand.spec());
    assert!(!tool.spec().parameters.to_string().contains("background"));

    let out = tool.run(json!({"command": NUMBERS}), &session.ctx).await;
    assert!(out.text.contains("command_output with id 1 "), "{out:?}");
    let all: Vec<u32> = (1..=3000).collect();
    assert_eq!(read_kept(&session, 1).await.0, all);
}

#[tokio::test]
async fn bad_arguments_are_told() {
    let session = Session::new();
    let bad = session.run(json!({"command": "x", "background": 1})).await;
    assert!(bad.text.contains("background"), "{}", bad.text);
    let tool = CommandOutput::new(session.background.clone());
    session.start("echo hi").await;
    for (args, expected) in [
        (json!({}), "the id argument"),
        (json!({"id": 7}), "no background command 7"),
        (json!({"id": 1, "wait_sec": -1}), "the wait_sec argument"),
    ] {
        let out = tool.run(args, &session.ctx).await;
        assert_eq!(out.status, ToolOutcome::Error);
        assert!(out.text.contains(expected), "{}", out.text);
    }
    session.background.close().await;
}

/// Permissions see the command as they see any other; the question says where it runs. The other
/// two tools never ask.
#[test]
fn the_question_is_that_of_an_ordinary_command() {
    let session = Session::new();
    let tool = SessionCommand::new(session.background.clone());
    let args = json!({"command": "npm run dev", "background": true, "cwd": "sub",
                      "unsandboxed": true, "reason": "порт"});
    assert_eq!(tool.spec().name, RunCommand::NAME);
    assert_eq!(tool.risk(&args, &session.ctx), Risk::Execute);
    assert_eq!(tool.summary(&args, &session.ctx), "npm run dev");
    let paths = RunCommand.paths(&args, &session.ctx);
    assert_eq!(tool.paths(&args, &session.ctx), paths);
    assert_eq!(tool.escalation(&args).as_deref(), Some("порт"));
    let preview = tool.preview(&args, &session.ctx).unwrap();
    assert!(preview.contains("в фоне"), "{preview}");
    assert_eq!(tool.preview(&json!({"command": "ls"}), &session.ctx), None);

    let mut registry = ToolRegistry::new();
    naparnik_tools::register_session_tools(&mut registry, None, &session.background).unwrap();
    let names = registry.names();
    assert_eq!(names[names.len() - 2..], ["command_output", "command_stop"]);
    for name in &names[names.len() - 2..] {
        let tool = registry.get(name).unwrap();
        let args = json!({"id": 1});
        assert_eq!(tool.risk(&args, &session.ctx), Risk::ReadOnly);
        assert_eq!(tool.summary(&args, &session.ctx), "1");
    }
}
