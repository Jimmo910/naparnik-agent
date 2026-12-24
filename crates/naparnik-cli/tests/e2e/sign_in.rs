//! Signing in to an MCP server with the real program. The browser is the test: it reads the printed
//! address and goes where the server sends it.

use std::io::{BufRead as _, BufReader};
use std::process::Child;

use naparnik_testkit::oauth::{OAuthMcpServer, OAuthScript, browse};
use tokio::runtime::Runtime;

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
    let sb = Sandbox::new();
    let (rt, _site) = site(&sb);
    let server = MockServer::start();
    let program = || sb.command(Some(&server.url()), true);
    let mut child = spawn(program(), &["--no-tui"]);
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    // First the question about the trust in the project.
    input.write_all(b"n\n/mcp login t\n").unwrap();
    let mut seen = sign_in_at(&mut output, &rt);
    while !seen.contains("выполнен") {
        assert_ne!(output.read_line(&mut seen).unwrap(), 0, "{seen}");
    }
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
    let mut seen = sign_in_at(&mut output, &rt);
    while !seen.contains("выполнен") {
        assert_ne!(output.read_line(&mut seen).unwrap(), 0, "{seen}");
    }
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
