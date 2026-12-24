//! `/mcp` in the line dialogue: the list, the sign-in through the browser (Ctrl+C gives it up) and out.

use naparnik_core::slash::{MCP_USAGE, McpCommand};

use super::Repl;
use crate::mcp;
use crate::text;

impl Repl {
    pub(super) async fn mcp(&mut self, command: Option<McpCommand>) {
        let end = match command {
            None => Ok(MCP_USAGE.to_owned()),
            Some(McpCommand::Show) => {
                let list = mcp::session_text(&self.session.mcp).await;
                Ok(list.trim_end().to_owned())
            }
            Some(McpCommand::Login(server)) => {
                let way = mcp::Way {
                    with_browser: true,
                    in_session: true,
                };
                let say = |address: String| println!("{address}");
                let cancel = self.term.interrupts.next();
                let end = mcp::login(&self.session.mcp, &server, way, say, cancel).await;
                end.map_err(|end| end.why)
            }
            Some(McpCommand::Logout(server)) => mcp::logout(&self.session.mcp, &server).await,
        };
        match end {
            Ok(done) => println!("{done}"),
            Err(why) => eprintln!("{}: {why}", text::ERROR),
        }
    }
}
