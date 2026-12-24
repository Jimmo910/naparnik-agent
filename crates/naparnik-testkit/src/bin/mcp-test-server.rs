//! The scripted MCP server ([`naparnik_testkit::mcp::ScriptedMcpServer`]) over stdio, for the MCP
//! client tests. Log lines go to the file named by `NAPARNIK_MCP_TEST_LOG`, if set (the first one is
//! `start`); the [`McpScript`] comes from the environment. With `--fail <why>` it is a server that
//! cannot start: it writes more than a pipe holds, then `why`, to stderr and exits.

use std::io::Write as _;

use naparnik_testkit::mcp::{LOG_ENV, McpLog, McpScript, ScriptedMcpServer};
use rmcp::ServiceExt;

/// `<ESC>` in `why` becomes that character.
fn fail_with(why: &str) -> std::process::ExitCode {
    let mut stderr = std::io::stderr().lock();
    for line in 0..5000 {
        let _ = writeln!(stderr, "filler line {line}");
    }
    let _ = writeln!(stderr, "{}", why.replace("<ESC>", "\x1b"));
    std::process::ExitCode::FAILURE
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    let mut args = std::env::args().skip(1);
    if let (Some("--fail"), Some(why)) = (args.next().as_deref(), args.next()) {
        return fail_with(&why);
    }
    let log = std::env::var_os(LOG_ENV).map_or(McpLog::None, |path| McpLog::File(path.into()));
    let script = McpScript::from_env();
    let restarted = !log.lines().is_empty();
    log.push("start");
    if restarted {
        tokio::time::sleep(script.restart_delay).await;
    }
    let Ok(running) = ScriptedMcpServer::with_script(log, script)
        .serve(rmcp::transport::stdio())
        .await
    else {
        return std::process::ExitCode::FAILURE;
    };
    let _ = running.waiting().await;
    std::process::ExitCode::SUCCESS
}
