//! `/mcp` in the line dialogue: the lists, the sign-in through the browser (Ctrl+C gives it up) and out.

use naparnik_core::slash::{MCP_USAGE, McpCommand};

use super::Repl;
use crate::mcp;
use crate::text;

impl Repl {
    pub(super) async fn mcp(&mut self, command: Option<McpCommand>) {
        let end = match command {
            None => Ok(MCP_USAGE.to_owned()),
            Some(McpCommand::Show) => {
                let session = &self.session;
                let list = mcp::session_text(&session.mcp, &session.workmate);
                // It may connect a server first.
                tokio::select! {
                    list = list => Ok(list.trim_end().to_owned()),
                    () = self.term.interrupts.next() => {
                        eprintln!("{}", text::INTERRUPTED);
                        return;
                    }
                }
            }
            Some(McpCommand::Resources(server)) => {
                mcp::resources_text(&self.session.mcp, server.as_deref())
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
