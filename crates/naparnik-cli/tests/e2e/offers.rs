//! Resources and prompts of an MCP server with the real program: attached by the user, read by the
//! model, called as a command.

use naparnik_testkit::mcp::offers::README_TEXT;
use naparnik_testkit::mcp::{McpHttpServer, McpScript, OfferLists};
use tokio::runtime::Runtime;

use super::*;

const READ: &str = "read_mcp_resource";
const ARGS: &str = r#"{"server": "t", "address": "memo://readme"}"#;

/// The server `t` with resources and prompts, and `extra` in the user settings.
fn site(sb: &Sandbox, extra: &str) -> (Runtime, McpHttpServer) {
    let script = McpScript {
        offers: Some(0),
        ..McpScript::default()
    };
    scripted(sb, extra, script)
}

fn scripted(sb: &Sandbox, extra: &str, script: McpScript) -> (Runtime, McpHttpServer) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let site = rt.block_on(McpHttpServer::scripted(script)).unwrap();
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    let settings = format!("{extra}\n[mcp_servers.t]\nurl = \"{}\"\n", site.url);
    std::fs::write(sb.config_dir().join("config.toml"), settings).unwrap();
    (rt, site)
}

/// The content of every user message the server got.
fn user_texts(server: &MockServer) -> Vec<String> {
    let received = server.received().into_iter();
    received
        .filter(|r| r.path.ends_with("/messages"))
        .map(|r| r.json())
        .filter(|body| body["role"] == "user")
        .map(|body| text_of(&body["content"]).to_owned())
        .collect()
}

fn asked(site: &McpHttpServer) -> Vec<String> {
    let mut lines = site.log.lines();
    lines.retain(|line| line.starts_with("read ") || line.starts_with("prompt "));
    lines
}

#[test]
fn a_dialogue_attaches_a_resource_and_calls_a_prompt() {
    let sb = Sandbox::new();
    let (_rt, site) = site(&sb, "");
    let server = MockServer::start();
    expect_create(&server);
    expect_user_message(&server, SseBuilder::answer("u1", "a1", "ок").into_bytes());
    expect_budget(&server);
    expect_user_message_after(
        &server,
        "a1",
        SseBuilder::answer("u2", "a2", "ок").into_bytes(),
    );
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\nЧто в @t:memo://readme?\n/t:review\n/t:review src/a.rs\n/mcp\n/mcp resources t\n/quit\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    assert_eq!(asked(&site), ["read memo://readme", "prompt review"]);
    let sent = user_texts(&server);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent[0].contains("Что в @t:memo://readme?"), "{}", sent[0]);
    let end = format!("address=\"memo://readme\">\n{README_TEXT}\n</mcp_resource>");
    assert!(sent[0].ends_with(&end), "{}", sent[0]);
    assert!(sent[1].contains("/t:review src/a.rs\n\n"), "{}", sent[1]);
    assert!(sent[1].contains("Review src/a.rs, focus: -"), "{}", sent[1]);
    // The user sees that the resource is there, how the prompt is called, and what there is.
    let shown = format!("{}{}", r.stdout, r.stderr);
    for part in [
        "Ресурс t:memo://readme приложен",
        "Использование: /t:review <file> [focus]",
        "ресурсов: 7, запросов: 6",
        "memo://readme - Readme (text/plain)",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    assert!(!shown.contains('\x1b'), "{shown:?}");
    // The message is kept as it was typed.
    let list = run(sb.command(Some(&server.url()), true), &["sessions"]);
    assert_eq!(list.code, Some(0), "{}", list.stderr);
    let typed = "Что в @t:memo://readme?";
    assert!(list.stdout.contains(typed), "{}", list.stdout);
    let journal = std::fs::read_to_string(&journals(&sb)[0]).unwrap();
    let is_message = |line: &&str| line.contains("\"user_message\"");
    let messages: Vec<&str> = journal.lines().filter(is_message).collect();
    assert_eq!(messages.len(), 2, "{journal}");
    assert!(!messages[0].contains(README_TEXT), "{}", messages[0]);
}

/// A prompt works as a skill does without a dialogue; without its argument nothing is sent.
#[test]
fn exec_sends_a_prompt_or_says_how_it_is_called() {
    let sb = Sandbox::new();
    let (_rt, site) = site(&sb, "");
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(&server, SseBuilder::answer("u1", "a1", "ок").into_bytes());
    expect_budget(&server);
    let cmd = sb.command(Some(&server.url()), true);
    let r = run(cmd, &["exec", "/t:review src/a.rs"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    let sent = user_texts(&server);
    assert!(sent[0].contains("Review src/a.rs, focus: -"), "{sent:?}");
    assert_eq!(asked(&site), ["prompt review"]);

    let server = MockServer::start();
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "/t:review"],
    );
    assert_ne!(r.code, Some(0));
    let usage = "/t:review <file> [focus]";
    assert!(r.stderr.contains(usage), "{}", r.stderr);
    assert!(user_texts(&server).is_empty());
    assert_eq!(asked(&site).len(), 1);
}

/// Lists that take longer than a start waits for them: the commands that show them once wait for the
/// end, and a prompt is called, not sent to the model as it was typed.
#[test]
fn lists_that_come_late_are_waited_for() {
    let sb = Sandbox::new();
    let script = McpScript {
        offers: Some(13),
        page_size: Some(2),
        page_delay: std::time::Duration::from_millis(1500),
        ..McpScript::default()
    };
    let (_rt, site) = scripted(&sb, "", script);
    let of_doctor = MockServer::start();
    expect_budget(&of_doctor);
    let of_exec = MockServer::start();
    expect_budget(&of_exec);
    expect_create(&of_exec);
    let answer = SseBuilder::answer("u1", "a1", "ок").into_bytes();
    expect_user_message(&of_exec, answer);
    expect_budget(&of_exec);
    let list = sb.command(None, false);
    let doctor = sb.command(Some(&of_doctor.url()), true);
    let exec = sb.command(Some(&of_exec.url()), true);
    let (list, doctor, exec) = std::thread::scope(|threads| {
        let list = threads.spawn(|| run(list, &["mcp", "list"]));
        let doctor = threads.spawn(|| run(doctor, &["doctor"]));
        let exec = run(exec, &["exec", "/t:review src/a.rs"]);
        (list.join().unwrap(), doctor.join().unwrap(), exec)
    });
    for shown in [&list, &doctor] {
        let counts = "ресурсов: 20, запросов: 19\n";
        assert!(shown.stdout.contains(counts), "{}", shown.stdout);
        assert_eq!(shown.code, Some(0), "{}", shown.stderr);
    }
    assert_eq!(exec.code, Some(0), "{}", exec.stderr);
    let sent = user_texts(&of_exec);
    assert!(sent[0].contains("Review src/a.rs, focus: -"), "{sent:?}");
    assert_eq!(asked(&site), ["prompt review"]);
}

/// The server did not give its list, or it is not there at all: the command does not go to the model as it
/// was typed, and the run fails with one line that says why.
#[test]
fn exec_does_not_send_a_prompt_nobody_knows() {
    let script = McpScript {
        offers: Some(0),
        lists: OfferLists::Broken,
        ..McpScript::default()
    };
    for there in [true, false] {
        let sb = Sandbox::new();
        let (_rt, site) = scripted(&sb, "", script.clone());
        let _site = there.then_some(site);
        let server = MockServer::start();
        let cmd = sb.command(Some(&server.url()), true);
        let r = run(cmd, &["exec", "/t:review src/a.rs"]);
        assert!(!matches!(r.code, None | Some(0)), "{}", r.stderr);
        let why = if there {
            "такого запроса нет среди тех, что передал сервер MCP t"
        } else {
            "сервер MCP t - ошибка: "
        };
        assert!(r.stderr.contains(why), "{}", r.stderr);
        assert!(user_texts(&server).is_empty());
    }
}

/// Each run of a loop asks the server anew.
#[test]
fn a_loop_repeats_a_prompt() {
    let sb = Sandbox::new();
    let (_rt, site) = site(&sb, "");
    let server = MockServer::start();
    expect_create(&server);
    expect_user_message(&server, SseBuilder::answer("u1", "a1", "ок").into_bytes());
    expect_budget(&server);
    let r = run_with_stdin(
        sb.command(Some(&server.url()), true),
        &["--no-tui"],
        "n\n/loop 5m /t:review src/a.rs\n/quit\n",
    );
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    server.verify();
    let sent = user_texts(&server);
    assert!(sent[0].contains("Review src/a.rs, focus: -"), "{sent:?}");
    assert_eq!(asked(&site), ["prompt review"]);
}

/// The model reads by the rules of the server's tools; its list needs none.
#[test]
fn the_model_reads_a_resource_where_the_tools_of_its_server_are_allowed() {
    let allowed = "[permissions]\nallow = [\"mcp__t__*\"]\n";
    for (extra, status, reads) in [(allowed, "ok", 1), ("", "rejected", 0)] {
        let sb = Sandbox::new();
        let (_rt, site) = site(&sb, extra);
        let server = MockServer::start();
        expect_budget(&server);
        expect_create(&server);
        expect_user_message(&server, first_round("u1", "a1", &[("c1", READ, ARGS)]));
        let done = client_round("a1", &[("t1", "c1", READ, status)], "a2", &[], "Готово.");
        expect_tool_message(&server, "a1", done);
        expect_budget(&server);
        let cmd = sb.command(Some(&server.url()), true);
        let r = run(cmd, &["exec", "--mode", "plan", "Прочитай"]);
        server.verify();
        assert_eq!(r.code, Some(if reads == 1 { 0 } else { 2 }), "{}", r.stderr);
        assert_eq!(asked(&site).len(), reads);
        assert!(offered(&server).contains(&READ.to_owned()));
        let (_, got, content) = &tool_message(&server, 2, "a1")[0];
        assert_eq!(got, status);
        assert_eq!(text_of(content).contains(README_TEXT), reads == 1);
    }
}
