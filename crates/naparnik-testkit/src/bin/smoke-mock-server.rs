//! The mock Naparnik server for the smoke check of release binaries (`scripts/release-smoke.sh`):
//! serves one scripted `naparnik exec` turn and reports whether it went as expected.
//!
//! Usage: `smoke-mock-server STOP_FILE`. Prints the base URL as the first stdout line, then serves
//! until `STOP_FILE` exists (or [`MAX_POLLS`] checks of it, about two minutes, pass). Exit code 0 when exactly the scripted
//! requests came (budget, create, the user message, budget), 1 otherwise (the reason on stderr).

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::json;

/// The answer text the smoke check looks for in the stdout of `naparnik exec`.
const ANSWER: &str = naparnik_testkit::text::SMOKE_ANSWER;
const CONV: &str = "11111111-2222-3333-4444-555555555555";
/// How often the server looks for the stop file.
const POLL: Duration = Duration::from_millis(50);
/// The most checks of the stop file: [`POLL`] times this is the longest wait (120 s, counted
/// without a clock: each check sleeps at least [`POLL`]).
const MAX_POLLS: u32 = 2400;

fn budget() -> Expectation {
    Expectation::get("/public/v1/budget").respond(MockResponse::json(
        200,
        &json!({"limits": {"sliding_5h": {"used_percent": 1.0, "resets_at": null},
                           "weekly": {"used_percent": 1.0, "resets_at": null}}}),
    ))
}

fn main() -> ExitCode {
    let Some(stop_file) = std::env::args_os().nth(1).map(PathBuf::from) else {
        let _ = writeln!(std::io::stderr(), "usage: smoke-mock-server STOP_FILE");
        return ExitCode::from(2);
    };
    let server = MockServer::start();
    server.expect_request(budget());
    server.expect_request(Expectation::post("/public/v1/conversations").respond(
        MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-18T00:00:00+00:00"}),
        ),
    ));
    server.expect_request(
        Expectation::post(&format!("/public/v1/conversations/{CONV}/messages"))
            .json_body_contains(json!({"parent_uuid": null, "role": "user"}))
            .respond(MockResponse::sse(
                SseBuilder::answer("u1", "a1", ANSWER).into_bytes(),
            )),
    );
    server.expect_request(budget());
    let mut out = std::io::stdout();
    if writeln!(out, "{}", server.url())
        .and_then(|()| out.flush())
        .is_err()
    {
        return ExitCode::FAILURE;
    }
    for _ in 0..MAX_POLLS {
        if stop_file.exists() {
            break;
        }
        std::thread::sleep(POLL);
    }
    match server.try_verify() {
        Ok(()) => {
            let _ = writeln!(
                std::io::stderr(),
                "smoke-mock-server: ok, {} requests",
                server.received().len()
            );
            ExitCode::SUCCESS
        }
        Err(msg) => {
            let _ = writeln!(std::io::stderr(), "{msg}");
            ExitCode::FAILURE
        }
    }
}
