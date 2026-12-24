//! `exec`: the network cuts the answer, and the service has kept its text.

use super::*;

/// Nothing tells whether the kept text is whole, so the run fails although the text is shown.
#[test]
fn exec_prints_a_kept_text_once_and_exits_1() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    let begun = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", "Начало ответа")
        .into_bytes();
    server.expect_request(
        Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
            .respond(MockResponse::sse_chunks(vec![begun], Duration::ZERO).abort_after_body()),
    );
    let kept = json!({"uuid": CONV, "messages": [
        {"uuid": "u1", "parent_uuid": null, "role": "user", "content": "Расскажи"},
        {"uuid": "a1", "parent_uuid": "u1", "role": "assistant",
         "content": {"content": "Начало ответа и продолжение.", "tool_calls": null}},
    ]});
    server.expect_request(
        Expectation::get(&p(&format!("/conversations/{CONV}")))
            .respond(MockResponse::json(200, &kept)),
    );
    let r = run(sb.command(Some(&server.url()), true), &["exec", "Расскажи"]);
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    assert_eq!(r.stdout, "Начало ответа и продолжение.\n");
    let notice = "Он может быть неполным";
    assert_eq!(r.stderr.matches(notice).count(), 1, "{}", r.stderr);
    server.verify();
}
