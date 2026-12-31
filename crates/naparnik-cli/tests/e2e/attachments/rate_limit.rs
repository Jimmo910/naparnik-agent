use super::*;
use naparnik_core::protocol::Event;
use naparnik_core::session::{JournalRecord, read_journal};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    Message,
    Upload,
    Poll,
}

const HTTP: &str = "ошибка сервера (HTTP 429, rate_limit_exceeded): Too many requests";

fn limited(server: &MockServer, request: Request, header: Option<&str>) {
    let target = match request {
        Request::Message => {
            expect_create(server);
            Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
        }
        Request::Upload => Expectation::post(&p("/attachments?wait=false")),
        Request::Poll => {
            upload(server, SHEET, "processing");
            Expectation::get(&p(&format!("/attachments/{SHEET}")))
        }
    };
    // Only the final response supplies the advice. Uploads are never retried.
    if request != Request::Upload {
        for _ in 0..2 {
            server.expect_request(
                target
                    .clone()
                    .respond(MockResponse::empty(429).header("Retry-After", "0")),
            );
        }
    }
    let mut response =
        MockResponse::api_error(429, "rate_limit_exceeded", json!("Too many requests"));
    if let Some(value) = header {
        response = response.header("Retry-After", value);
    }
    server.expect_request(target.respond(response));
}

// The public JSON line and the complete journal line (apart from the clock)
// have the same spelling, field order and escaping as before wait advice.
fn check_records(sb: &Sandbox, stdout: &str, raw: &str) {
    let line = format!("{{\"type\":\"error\",\"kind\":\"rate_limited\",\"message\":\"{raw}\"}}\n");
    assert!(stdout.ends_with(&line), "{stdout}");
    let path = &journals(sb)[0];
    let journal = read_journal(path).unwrap();
    assert!(journal.warnings.is_empty(), "{:?}", journal.warnings);
    let (ts, event) = journal
        .records
        .iter()
        .find_map(|record| match record {
            JournalRecord::Event {
                ts,
                event: event @ Event::Error { .. },
            } => Some((ts, event)),
            _ => None,
        })
        .unwrap();
    let record = format!("{{\"ts\":\"{ts}\",\"event\":{}}}\n", line.trim_end());
    let bytes = std::fs::read_to_string(path).unwrap();
    assert!(bytes.split_inclusive('\n').any(|s| s == record), "{bytes}");
    assert_eq!(*event, serde_json::from_str::<Event>(&line).unwrap());
    assert!(matches!(
        event,
        Event::Error {
            rate_limit: None,
            ..
        }
    ));
}

fn check(request: Request, header: Option<&str>, json: bool, raw: &str) {
    let (sb, server) = setup();
    let mut args = vec!["exec"];
    if request != Request::Message {
        grant(&sb, &server);
        args.extend(["--attach", "form.pdf"]);
    }
    if json {
        args.push("--json");
    }
    args.push("Сравни");
    expect_budget(&server);
    limited(&server, request, header);
    // A final 429 also asks for the key's reset time, even with --json.
    expect_budget(&server);
    let result = run(sb.command(Some(&server.url()), true), &args);
    assert_eq!(result.code, Some(1), "{}", result.stderr);
    server.verify();
    if json {
        check_records(&sb, &result.stdout, raw);
    } else {
        let detail = if request == Request::Message {
            HTTP
        } else {
            "Файл \"form.pdf\""
        };
        let advice = match header {
            Some("300") => "подождите 5 минут и повторите",
            _ => "подождите и повторите позже",
        };
        let expected = format!("Ошибка: {detail}. Сервер просит отправлять запросы реже; {advice}");
        let errors: Vec<_> = result
            .stderr
            .lines()
            .filter(|s| s.starts_with("Ошибка:"))
            .collect();
        assert_eq!(errors, [expected], "{}", result.stderr);
    }
}

#[test]
fn the_final_http_header_reaches_only_the_screen() {
    for header in [Some("300"), None, Some("bad")] {
        for json in [false, true] {
            check(Request::Message, header, json, HTTP);
        }
    }
}

#[test]
fn upload_records_keep_the_original_seconds_even_when_unusable() {
    for (header, seconds) in [
        (Some("300"), 300),
        (None, 3),
        (Some("bad"), 3),
        (Some("0"), 0),
        (Some("86401"), 86401),
    ] {
        let raw = format!(
            r#"Слишком много загрузок. Повторите загрузку файла \"form.pdf\" через {seconds} с."#
        );
        for json in [false, true] {
            check(Request::Upload, header, json, &raw);
        }
    }
}

#[test]
fn polling_records_keep_the_original_refusal() {
    let raw = r#"Слишком много загрузок. Попробуйте загрузить \"form.pdf\" позже."#;
    for header in [Some("300"), None, Some("bad")] {
        check(Request::Poll, header, true, raw);
    }
    check(Request::Poll, Some("300"), false, raw);
    check(Request::Poll, None, false, raw);
}
