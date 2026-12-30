//! `exec --output-schema`: the answer checked against a JSON Schema.

use super::*;

const SCHEMA: &str = r#"{"type": "object", "required": ["verdict"], "additionalProperties": false,
 "properties": {"verdict": {"type": "string", "enum": ["ok", "bad"]}, "count": {"type": "integer"}}}"#;

fn put_schema(sb: &Sandbox, schema: &str) {
    std::fs::write(sb.tmp.path().join("project").join("schema.json"), schema).unwrap();
}

/// The turns of a new conversation: the task answered with the first of `answers`, each repair
/// with the next one, under the answer before it.
fn expect_turns(server: &MockServer, answers: &[&str]) {
    expect_budget(server);
    expect_create(server);
    for (i, answer) in answers.iter().enumerate() {
        let (user, assistant) = (format!("u{i}"), format!("a{i}"));
        let sse = SseBuilder::answer(&user, &assistant, answer).into_bytes();
        match i {
            0 => expect_user_message(server, sse),
            _ => expect_user_message_after(server, &format!("a{}", i - 1), sse),
        }
        expect_budget(server);
    }
}

fn exec_with_schema(sb: &Sandbox, server: &MockServer, more: &[&str]) -> Run {
    let mut args = vec!["exec", "--output-schema", "schema.json"];
    args.extend_from_slice(more);
    args.push("Проверь проект");
    run(sb.command(Some(&server.url()), true), &args)
}

/// The content of every user message the server got.
fn sent(server: &MockServer) -> Vec<String> {
    server
        .received()
        .iter()
        .filter(|r| r.path.ends_with("/messages"))
        .filter_map(|r| {
            let body = r.json();
            (body["role"] == "user").then(|| body["content"].as_str().unwrap().to_owned())
        })
        .collect()
}

#[test]
fn an_answer_that_fits_is_alone_on_stdout() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    put_schema(&sb, SCHEMA);
    expect_turns(&server, &["{\n  \"verdict\": \"ok\",\n  \"count\": 2\n}\n"]);
    let r = exec_with_schema(&sb, &server, &[]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "{\"verdict\":\"ok\",\"count\":2}\n");
    // The model's own text is shown, on stderr.
    assert!(r.stderr.contains("  \"count\": 2\n"), "{}", r.stderr);
    server.verify();
    let sent = sent(&server);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("Проверь проект\n\n[naparnik output schema]\n"));
    assert!(sent[0].ends_with(SCHEMA), "{}", sent[0]);
}

#[test]
fn one_fence_around_the_answer_is_taken_off_without_a_repair() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    put_schema(&sb, SCHEMA);
    // The whole answer is one untagged code fence. The mock holds no reply to a repair request,
    // so a repair would end this run with an error.
    expect_turns(&server, &["```\n{\"verdict\": \"ok\"}\n```\n"]);
    let r = exec_with_schema(&sb, &server, &[]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "{\"verdict\":\"ok\"}\n");
    assert!(!r.stderr.contains("повторный запрос"), "{}", r.stderr);
    server.verify();
    // One request to the model: taking the fence off costs no repair.
    let sent = sent(&server);
    assert_eq!(sent.len(), 1, "{sent:?}");
}

#[test]
fn a_wrong_answer_is_repaired_by_the_next_turn() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    put_schema(&sb, SCHEMA);
    let fenced = "Исправил:\n```json\n{\"verdict\": \"ok\"}\n```";
    expect_turns(&server, &["{\"verdict\": \"maybe\"}", fenced]);
    let r = exec_with_schema(&sb, &server, &[]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "{\"verdict\":\"ok\"}\n");
    assert!(
        r.stderr
            .contains("повторный запрос 1 из 2:\n  $.verdict: значения нет в enum"),
        "{}",
        r.stderr
    );
    server.verify();
    let sent = sent(&server);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(
        sent[1].contains("- $.verdict: value is not one of the enum values"),
        "{}",
        sent[1]
    );
    // Marked as the program's own: a recap does not show it as the user's words.
    assert!(
        sent[1].contains("\n\n[naparnik command]\nYour final answer does not match"),
        "{}",
        sent[1]
    );
}

#[test]
fn a_key_twice_in_the_answer_is_refused() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    put_schema(&sb, SCHEMA);
    let twice = "{\"verdict\": \"maybe\", \"verdict\": \"ok\"}";
    expect_turns(&server, &[twice, "{\"verdict\": \"ok\"}"]);
    let r = exec_with_schema(&sb, &server, &[]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "{\"verdict\":\"ok\"}\n");
    assert!(
        r.stderr
            .contains("$: ключ \"verdict\" повторяется в одном объекте"),
        "{}",
        r.stderr
    );
    server.verify();
}

#[test]
fn three_wrong_answers_end_with_code_4() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    put_schema(&sb, SCHEMA);
    let answers = ["Готово.", "Итог: {\"verdict\": \"ok\"}", "{\"verdict\": 1}"];
    expect_turns(&server, &answers);
    let r = exec_with_schema(&sb, &server, &[]);
    assert_eq!(r.code, Some(4), "{}", r.stderr);
    assert!(r.stdout.is_empty(), "{}", r.stdout);
    for said in [
        "$: ответ - не одно значение JSON",
        "повторный запрос 2 из 2",
        "после 3 попыток:",
        "$.verdict: нужен тип string, а здесь number",
        "Диалог сохранён:",
    ] {
        assert!(r.stderr.contains(said), "{said}: {}", r.stderr);
    }
    server.verify();
}

#[test]
fn the_repair_turn_has_no_tools() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    put_schema(&sb, SCHEMA);
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(&server, SseBuilder::answer("u0", "a0", "нет").into_bytes());
    expect_budget(&server);
    let write = r#"{"path":"note.txt","content":"x"}"#;
    let call = first_round("u1", "a1", &[("c1", "write_file", write)]);
    expect_user_message_after(&server, "a0", call);
    let echo = [("t1", "c1", "write_file", "rejected")];
    let done = client_round("a1", &echo, "a2", &[], "{\"verdict\":\"ok\"}");
    expect_tool_message(&server, "a1", done);
    expect_budget(&server);
    let r = exec_with_schema(&sb, &server, &["--mode", "full-auto"]);
    // The refusal is the repair's own: it says nothing about the task.
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "{\"verdict\":\"ok\"}\n");
    assert!(!sb.tmp.path().join("project").join("note.txt").exists());
    server.verify();
}

#[test]
fn no_repair_when_the_budget_is_used_up_meanwhile() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    put_schema(&sb, SCHEMA);
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(&server, SseBuilder::answer("u0", "a0", "нет").into_bytes());
    // After the turn, then for the reset time.
    for _ in 0..2 {
        server.expect_request(
            Expectation::get(&p("/budget")).respond(MockResponse::json(200, &budget_at(98.0))),
        );
    }
    let r = exec_with_schema(&sb, &server, &[]);
    assert_eq!(r.code, Some(3), "{}", r.stderr);
    assert!(r.stdout.is_empty(), "{}", r.stdout);
    assert!(
        r.stderr
            .contains("Повторный запрос не отправлен: лимит ключа достиг порога"),
        "{}",
        r.stderr
    );
    assert!(r.stderr.contains("сброс 2026-12-18 03:43"), "{}", r.stderr);
    server.verify();
}

#[test]
fn json_mode_adds_the_answer_to_the_last_event() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    put_schema(&sb, SCHEMA);
    expect_turns(&server, &["{}", "{\"verdict\": \"ok\"}"]);
    let r = exec_with_schema(&sb, &server, &["--json"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let events: Vec<Value> = r
        .stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let ends: Vec<&Value> = events
        .iter()
        .filter(|e| e["type"] == "turn_completed")
        .collect();
    assert_eq!(ends.len(), 2, "{}", r.stdout);
    assert!(ends[0].get("structured").is_none(), "{}", r.stdout);
    assert_eq!(ends[1]["structured"], json!({"verdict": "ok"}));
    assert_eq!(ends[1]["denied_calls"], 0);
    assert_eq!(ends[1]["last_message_uuid"], "a1");
    server.verify();
}

#[test]
fn json_mode_takes_the_fence_off_the_answer() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    put_schema(&sb, SCHEMA);
    expect_turns(&server, &["```\n{\"verdict\": \"ok\"}\n```\n"]);
    let r = exec_with_schema(&sb, &server, &["--json"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let events: Vec<Value> = r
        .stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let ends: Vec<&Value> = events
        .iter()
        .filter(|e| e["type"] == "turn_completed")
        .collect();
    assert_eq!(ends.len(), 1, "{}", r.stdout);
    // The bare JSON, never the fence around it.
    assert_eq!(ends[0]["structured"], json!({"verdict": "ok"}));
    server.verify();
    let sent = sent(&server);
    assert_eq!(sent.len(), 1, "{sent:?}");
}

#[test]
fn a_broken_schema_stops_the_run_before_any_request() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let huge = format!(
        "{{\"type\":\"object\",\"title\":\"{}\"}}",
        "x".repeat(64 * 1024)
    );
    let r = exec_with_schema(&sb, &server, &[]);
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    assert!(
        r.stderr.contains("схема ответа schema.json: "),
        "{}",
        r.stderr
    );
    for (schema, said) in [
        ("{", "схема ответа schema.json: "),
        (
            r#"{"type":"object","pattern":"x"}"#,
            "незнакомое слово схемы \"pattern\" (место #)",
        ),
        (r#"{"type":"array"}"#, "в корне схемы нужно"),
        (huge.as_str(), "файл схемы больше 64 КиБ"),
    ] {
        put_schema(&sb, schema);
        let r = exec_with_schema(&sb, &server, &[]);
        assert_eq!(r.code, Some(1), "{}", r.stderr);
        assert!(r.stderr.contains(said), "{said}: {}", r.stderr);
    }
    assert!(server.received().is_empty());
    server.verify();
}
