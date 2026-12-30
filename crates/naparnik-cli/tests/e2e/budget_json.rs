use std::fs;

use super::*;

fn settings(sb: &Sandbox, text: &str) {
    fs::create_dir_all(sb.config_dir()).unwrap();
    fs::write(sb.config_dir().join("config.toml"), text).unwrap();
}

fn file(sb: &Sandbox) -> PathBuf {
    sb.tmp.path().join("data/budget.json")
}

pub(super) fn saved(sb: &Sandbox) -> Value {
    let raw = fs::read_to_string(file(sb)).unwrap();
    assert!(!raw.contains(FAKE_KEY));
    serde_json::from_str(&raw).unwrap()
}

fn reading(sb: &Sandbox, server: &MockServer, body: &Value) -> Value {
    server.expect_request(Expectation::get(&p("/budget")).respond(MockResponse::json(200, body)));
    let r = run(sb.command(Some(&server.url()), true), &["budget", "--json"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout.lines().count(), 1);
    let value: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(saved(sb), value);
    value
}

#[test]
fn one_object_with_only_the_account_timestamp_and_measured_limits() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    settings(&sb, "account = 'Тест-1.a_b'\n");
    let mut response = budget_body();
    response["limits"]["weekly"]["used_percent"] = json!(12.34);
    response["limits"]["weekly"]["extra"] = json!(FAKE_KEY);
    response["unrelated"] = json!("omit");
    let result = reading(&sb, &server, &response);
    let at = result["fetched_at"].as_str().unwrap();
    assert!(at.ends_with('Z') && at.parse::<jiff::Timestamp>().is_ok());
    assert_eq!(
        result,
        json!({"version":1, "account":"Тест-1.a_b", "fetched_at":at,
            "limits":{"sliding_5h":budget_body()["limits"]["sliding_5h"],
                      "weekly":{"used_percent":12.34, "resets_at":null}}})
    );
    assert!(!sb.config_dir().join("budget.json").exists());
    server.verify();
}

#[test]
fn missing_data_differs_from_measured_zero_and_replaces_the_old_file() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let path = file(&sb);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "previous").unwrap();
    let link = sb.tmp.path().join("previous");
    fs::hard_link(&path, &link).unwrap();
    let body = json!({"limits":{"sliding_5h":{"used_percent":null},
                                "weekly":{"used_percent":0.0, "resets_at":"unknown"}}});
    let result = reading(&sb, &server, &body);
    assert_eq!(result["account"], "naparnik");
    assert_eq!(
        result["limits"],
        json!({"sliding_5h":null, "weekly":{"used_percent":0.0,"resets_at":null}})
    );
    assert_eq!(fs::read_to_string(link).unwrap(), "previous");
    for body in [
        json!({}),
        json!({"limits":null}),
        json!({"limits":{"weekly":{}, "sliding_5h":null}}),
    ] {
        let result = reading(&sb, &server, &body);
        assert_eq!(result["limits"], json!({"sliding_5h":null,"weekly":null}));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    server.verify();
}

#[test]
fn a_failed_replace_leaves_no_temporary_file_and_does_not_fail_the_command() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let path = file(&sb);
    fs::create_dir_all(&path).unwrap();
    expect_budget(&server);
    let r = run(sb.command(Some(&server.url()), true), &["budget", "--json"]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let value: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(value["limits"], budget_body()["limits"]);
    assert!(path.is_dir());
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    server.verify();
}

#[test]
fn failures_print_only_to_stderr_and_leave_the_last_reading_intact() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let last = reading(&sb, &server, &budget_body());
    let args = ["budget", "--json"];
    server.expect_request(
        Expectation::get(&p("/budget")).respond(MockResponse::api_error(
            401,
            "invalid_token",
            json!("Invalid token"),
        )),
    );
    for key in [false, true] {
        let r = run(sb.command(Some(&server.url()), key), &args);
        assert_eq!(r.code, Some(1));
        assert!(r.stdout.is_empty() && !r.stderr.is_empty());
        assert_eq!(saved(&sb), last);
    }
    settings(&sb, "account = 'bad label'\n");
    let r = run(sb.command(Some(&server.url()), true), &args);
    assert_eq!(r.code, Some(1));
    assert!(r.stdout.is_empty() && r.stderr.contains("account"));
    assert_eq!(saved(&sb), last);
    server.verify();
}

#[test]
fn a_budget_query_leaves_expired_sessions_and_mcp_servers_alone() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let mcp = MockServer::start();
    settings(
        &sb,
        &format!("[mcp_servers.demo]\nurl = '{}/mcp'", mcp.url()),
    );
    let old = old_journal(&sb, &server.url(), "20261001T100000Z-aaaaaa", 90, None);
    reading(&sb, &server, &budget_body());
    assert_eq!(journals(&sb), [old]);
    assert!(mcp.received().is_empty());
    server.verify();
}

#[test]
fn diagnostics_and_the_journal_share_the_label_of_the_current_reading() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    settings(&sb, "account = 'demo-2'\n");
    let cmd = || sb.command(Some(&server.url()), true);
    expect_budget(&server);
    let doctor = run(cmd(), &["doctor"]);
    assert!(
        doctor.stdout.contains("Аккаунт: demo-2"),
        "{}",
        doctor.stdout
    );
    let previous = saved(&sb);
    assert_eq!(previous["account"], "demo-2");
    assert_eq!(previous["limits"]["weekly"]["used_percent"], 3.0);
    let body = json!({"limits":{"weekly":{"used_percent":5.0}}});
    server.expect_request(Expectation::get(&p("/budget")).respond(MockResponse::json(200, &body)));
    let status = run_with_stdin(cmd(), &["--no-tui"], "n\n/status\n/quit\n");
    assert_eq!(status.code, Some(0), "{}", status.stderr);
    server.verify();
    assert!(status.stdout.contains("demo-2"), "{}", status.stdout);
    assert!(status.stdout.contains("за неделю 5 %"), "{}", status.stdout);
    assert_eq!(saved(&sb)["limits"]["weekly"]["used_percent"], 5.0);
    let log = fs::read_to_string(&journals(&sb)[0]).unwrap();
    let header: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(header["type"], "session_meta");
    assert_eq!(header["version"], 1);
    assert_eq!(header["account"], "demo-2");
}
