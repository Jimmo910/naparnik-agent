//! Signing in to an MCP server with the real program. The browser is the test: it reads the printed
//! address and goes where the server sends it.

use std::io::{BufRead as _, BufReader};
use std::process::Child;

#[cfg(unix)]
use naparnik_testkit::oauth::Refresh;
use naparnik_testkit::oauth::{OAuthMcpServer, OAuthScript, browse};
use tokio::runtime::Runtime;

#[cfg(unix)]
use super::interrupt::interrupt;
#[cfg(unix)]
use super::mcp::alive;
use super::mcp::expect_echo_turn;
use super::*;

const TOKENS: [&str; 2] = ["fake-access", "fake-refresh"];

fn site(sb: &Sandbox) -> (Runtime, OAuthMcpServer) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let site = rt
        .block_on(OAuthMcpServer::start(OAuthScript::default()))
        .unwrap();
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    let settings = format!("[mcp_servers.t]\nurl = \"{}\"\n", site.url);
    std::fs::write(sb.config_dir().join("config.toml"), settings).unwrap();
    (rt, site)
}

/// The program with its output open, as in a remote session: it starts no browser of the machine.
fn spawn(mut cmd: Command, args: &[&str]) -> Child {
    cmd.args(args)
        .env("SSH_CONNECTION", "192.0.2.1 1 192.0.2.2 22")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// Reads `output` up to the line with the address and signs in there; what was read.
fn sign_in_at(output: &mut impl std::io::BufRead, rt: &Runtime) -> String {
    let mut seen = String::new();
    loop {
        let start = seen.len();
        assert_ne!(
            output.read_line(&mut seen).unwrap(),
            0,
            "no address: {seen}"
        );
        let line = seen[start..].trim().to_owned();
        if line.starts_with("http://127.0.0.1:") {
            let page = rt.block_on(browse(&line)).unwrap();
            assert!(page.starts_with("HTTP/1.1 200"), "{page}");
            return seen;
        }
    }
}

/// The browser's reply precedes the token exchange and the connection to the server.
fn repl_sign_in(child: &mut Child, output: &mut impl std::io::BufRead, rt: &Runtime) -> String {
    let mut seen = sign_in_at(output, rt);
    while !seen.contains("выполнен") {
        assert_ne!(
            output.read_line(&mut seen).unwrap(),
            0,
            "REPL ended during sign-in ({}): {}\n{seen}",
            child.wait().unwrap(),
            std::io::read_to_string(child.stderr.take().unwrap()).unwrap()
        );
    }
    seen
}

fn rest_of(mut child: Child, mut output: impl std::io::Read, mut seen: String) -> Run {
    drop(child.stdin.take());
    output.read_to_string(&mut seen).unwrap();
    let mut stderr = String::new();
    let mut errors = child.stderr.take().unwrap();
    std::io::Read::read_to_string(&mut errors, &mut stderr).unwrap();
    Run {
        code: child.wait().unwrap().code(),
        stdout: seen,
        stderr,
    }
}

/// The renewals the authorization server was asked for.
#[cfg(unix)]
fn renewals(site: &OAuthMcpServer) -> usize {
    let lines = site.log.lines();
    lines
        .iter()
        .filter(|line| *line == "token refresh_token")
        .count()
}

/// The token is over; the next renewal replaces the tokens, but the answer with the new ones does not come.
#[cfg(unix)]
fn hold_back(site: &OAuthMcpServer) {
    site.expire_access();
    site.script(|script| script.refresh = Refresh::HeldBack);
}

/// Looks every 20 ms whether `done`, for half a minute.
#[cfg(unix)]
fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `naparnik mcp login t`.
#[cfg(unix)]
fn sign_in(sb: &Sandbox, rt: &Runtime) {
    let program = sb.command(None, true);
    let mut child = spawn(program, &["mcp", "login", "t", "--no-browser"]);
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let seen = sign_in_at(&mut output, rt);
    let login = rest_of(child, output, seen);
    assert_eq!(login.code, Some(0), "{}", login.stderr);
}

/// Ctrl+C while the servers start and one of them renews its sign-in: the new one is stored for the next
/// start, and the process of the other server is gone.
#[cfg(unix)]
#[test]
fn ctrl_c_during_the_start_keeps_the_sign_in() {
    let sb = Sandbox::new();
    let (rt, site) = site(&sb);
    sign_in(&sb, &rt);
    let server = MockServer::start();
    let settings = sb.config_dir().join("config.toml");
    let signed_in = std::fs::read_to_string(&settings).unwrap();
    for args in [&["exec", "q"][..], &["--no-tui"], &["mcp", "list"]] {
        let pid_file = sb.tmp.path().join(format!("{}.pid", args.len()));
        let pid_file = pid_file.with_extension(args[0]);
        // Never answers: the start goes on until it is interrupted.
        let hangs = format!(
            "[mcp_servers.h]\ncommand = \"sh\"\n\
             args = [\"-c\", \"echo $$ > '{}'; exec sleep 300\"]\n\
             startup_timeout_sec = 60\n",
            pid_file.display()
        );
        std::fs::write(&settings, format!("{signed_in}{hangs}")).unwrap();
        let before = renewals(&site);
        hold_back(&site);
        let mut child = spawn(sb.command(Some(&server.url()), true), args);
        // The answer to the question about the trust in the project, where it is asked.
        let _ = child.stdin.as_mut().unwrap().write_all(b"n\n");
        let mut pid = String::new();
        wait_until("the servers did not start", || {
            pid = std::fs::read_to_string(&pid_file).unwrap_or_default();
            pid.ends_with('\n') && renewals(&site) > before
        });
        interrupt(&child);
        let mut errors = BufReader::new(child.stderr.take().unwrap());
        let mut seen = String::new();
        while !seen.contains("Прервано") {
            assert_ne!(errors.read_line(&mut seen).unwrap(), 0, "{seen}");
        }
        site.script(|script| script.refresh = Refresh::Normally);
        assert_eq!(child.wait().unwrap().code(), Some(130), "{args:?}: {seen}");
        wait_until("the other server still runs", || !alive(pid.trim()));

        std::fs::write(&settings, &signed_in).unwrap();
        let next = run(sb.command(None, true), &["mcp", "list"]);
        let shown = next.stdout;
        assert!(shown.contains("работает"), "{args:?}: {shown}");
        assert_eq!(renewals(&site), before + 1, "{args:?}");
    }
    assert!(!site.log.lines().contains(&"token given up".to_owned()));
}

/// The end of the dialogue closes the connection, which needs a new token that does not come: Ctrl+C ends
/// the wait for it.
#[cfg(unix)]
#[test]
fn ctrl_c_ends_the_wait_for_a_renewal() {
    let sb = Sandbox::new();
    let (rt, site) = site(&sb);
    // Over by the clock at once: a DELETE that is only refused by the server renews nothing.
    site.script(|script| script.expires_in = 0);
    sign_in(&sb, &rt);
    let server = MockServer::start();
    let mut child = spawn(sb.command(Some(&server.url()), true), &["--no-tui"]);
    let mut input = child.stdin.take().unwrap();
    input.write_all(b"n\n/mcp\n").unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut seen = String::new();
    while !seen.contains("работает") {
        assert_ne!(output.read_line(&mut seen).unwrap(), 0, "{seen}");
    }
    let before = renewals(&site);
    hold_back(&site);
    input.write_all(b"/quit\n").unwrap();
    wait_until("no renewal", || renewals(&site) > before);
    // While the servers are stopped a press does nothing; then the first one ends the program.
    let mut code = None;
    wait_until("the program did not end", || {
        code = child.try_wait().unwrap();
        if code.is_none() {
            interrupt(&child);
        }
        code.is_some()
    });
    assert_eq!(code.unwrap().code(), Some(130));
}

fn assert_no_token(texts: &[&str]) {
    for text in texts {
        assert!(TOKENS.iter().all(|t| !text.contains(t)), "{text}");
    }
}

#[test]
fn a_sign_in_of_the_command_line_serves_the_sessions_until_logout() {
    let sb = Sandbox::new();
    let (rt, site) = site(&sb);
    let server = MockServer::start();
    let program = || sb.command(Some(&server.url()), true);
    let list = run(program(), &["mcp", "list"]);
    assert_eq!(list.code, Some(0), "{}", list.stderr);
    assert!(
        list.stdout.contains("naparnik mcp login t"),
        "{}",
        list.stdout
    );

    // A server that waits for a sign-in did not start: not all is well.
    expect_budget(&server);
    let doctor = run(program(), &["doctor"]);
    assert_eq!(doctor.code, Some(1), "{}", doctor.stdout);
    assert!(doctor.stdout.contains("/mcp login t"), "{}", doctor.stdout);

    let mut child = spawn(program(), &["mcp", "login", "t", "--no-browser"]);
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let seen = sign_in_at(&mut output, &rt);
    let login = rest_of(child, output, seen);
    assert_eq!(login.code, Some(0), "{}", login.stderr);
    assert!(
        login.stdout.contains("выполнен, инструментов: 11"),
        "{}",
        login.stdout
    );

    let dir = sb.config_dir().join("mcp-auth");
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
    let records = files
        .iter()
        .filter(|f| f.path().extension().is_some_and(|e| e == "json"));
    assert_eq!(records.clone().count(), 1);
    #[cfg(unix)]
    for record in records {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = record.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // There it has the rights of the profile: nobody but the user, the system and the administrators.
    #[cfg(windows)]
    for record in records {
        let rights = naparnik_winsandbox::sddl(&record.path()).unwrap();
        for anybody in [";WD)", ";BU)", ";AU)", ";IU)", ";BG)", ";AN)"] {
            assert!(!rights.contains(anybody), "{anybody}: {rights}");
        }
    }

    // The token is over when the session calls the tool: refreshed on the way.
    site.expire_access();
    expect_echo_turn(&server, "ok", true);
    let exec = run(program(), &["exec", "--mode", "full-auto", "Скажи привет"]);
    assert_eq!(exec.code, Some(0), "{}", exec.stderr);
    server.verify();
    assert!(site.log.lines().contains(&"call echo".to_owned()));
    let journal = std::fs::read_to_string(&journals(&sb)[0]).unwrap();
    assert!(journal.contains("mcp__t__echo"));
    let doctor = run(program(), &["doctor"]);
    assert_no_token(&[&journal, &exec.stdout, &exec.stderr, &login.stdout]);
    assert_no_token(&[&login.stderr, &doctor.stdout, &doctor.stderr]);

    let logout = run(program(), &["mcp", "logout", "t"]);
    assert_eq!(logout.code, Some(0), "{}", logout.stderr);
    assert!(logout.stdout.contains("удалён"), "{}", logout.stdout);
    let list = run(program(), &["mcp", "list"]);
    assert!(
        list.stdout.contains("naparnik mcp login t"),
        "{}",
        list.stdout
    );
    let unknown = run(program(), &["mcp", "login", "nobody", "--no-browser"]);
    assert_eq!(unknown.code, Some(1), "{}", unknown.stdout);
}

/// `/mcp logout` after `naparnik mcp logout` in another terminal disconnects the session and says so.
#[test]
fn repl_logout_after_a_logout_in_a_terminal() {
    // Exercise the intermittent exit in fresh Windows processes. Every run must pass.
    for _ in 0..if cfg!(windows) { 16 } else { 1 } {
        logout_in_a_terminal();
    }
}

fn logout_in_a_terminal() {
    let sb = Sandbox::new();
    let (rt, _site) = site(&sb);
    let server = MockServer::start();
    let program = || sb.command(Some(&server.url()), true);
    let mut child = spawn(program(), &["--no-tui"]);
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    // First the question about the trust in the project.
    input.write_all(b"n\n/mcp login t\n").unwrap();
    let seen = repl_sign_in(&mut child, &mut output, &rt);
    let logout = run(program(), &["mcp", "logout", "t"]);
    assert_eq!(logout.code, Some(0), "{}", logout.stderr);
    input
        .write_all(b"/mcp logout t\n/mcp logout t\n/tools\n/mcp\n/quit\n")
        .unwrap();
    drop(input);
    let run = rest_of(child, output, seen);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let (_, after) = run.stdout.split_once("уже был удалён").unwrap();
    assert!(after.contains("эта сессия отключена"), "{after}");
    assert!(after.contains("Сохранённого входа на сервер t нет"));
    assert!(!after.contains("mcp__t__echo"), "{after}");
    assert!(after.contains("нужен вход: /mcp login t"), "{after}");
}

/// The tools of the server come into the running session with the sign-in and leave it with the logout:
/// no restart.
#[test]
fn repl_offers_the_tools_from_the_sign_in_to_the_logout() {
    let sb = Sandbox::new();
    let (rt, site) = site(&sb);
    let server = MockServer::start();
    expect_echo_turn(&server, "ok", false);
    let args = ["--no-tui", "--mode", "full-auto"];
    let mut child = spawn(sb.command(Some(&server.url()), true), &args);
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    // First the question about the trust in the project.
    input.write_all(b"n\n/mcp login t\n").unwrap();
    let seen = repl_sign_in(&mut child, &mut output, &rt);
    input
        .write_all("/tools\nСкажи привет\n/mcp logout t\n/tools\n/mcp\n/quit\n".as_bytes())
        .unwrap();
    drop(input);
    let run = rest_of(child, output, seen);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    server.verify();
    let (before, after) = run.stdout.split_once("удалён с этого компьютера").unwrap();
    assert!(before.contains("  mcp__t__echo\n"), "{before}");
    assert!(!after.contains("mcp__t__echo"), "{after}");
    assert!(after.contains("нужен вход: /mcp login t"), "{after}");
    assert!(!after.contains("инструментов: "), "{after}");
    assert!(site.log.lines().contains(&"call echo".to_owned()));
    assert_no_token(&[&run.stdout, &run.stderr]);
}
