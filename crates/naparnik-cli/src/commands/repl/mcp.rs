//! `/mcp` in the line dialogue: the lists, the sign-in through the browser (Ctrl+C gives it up) and out.

use naparnik_core::slash::{MCP_USAGE, McpCommand};

use super::Repl;
use crate::mcp;
use crate::text;

impl Repl {
    pub(super) async fn mcp(&mut self, command: Option<McpCommand>) -> std::io::Result<()> {
        let end = match command {
            None => Ok(MCP_USAGE.to_owned()),
            Some(McpCommand::Show) => {
                let session = &self.session;
                let list = mcp::session_text(&session.mcp, &session.workmate);
                // It may connect a server first.
                tokio::select! {
                    list = list => Ok(list.trim_end().to_owned()),
                    () = self.term.interrupts.next() => {
                        return self.term.lines.notice(text::INTERRUPTED);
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
                let mut written = Ok(());
                let say = |address: String| {
                    if written.is_ok() {
                        written = self.term.lines.say(&address);
                    }
                };
                let cancel = self.term.interrupts.next();
                let end = mcp::login(&self.session.mcp, &server, way, say, cancel).await;
                written?;
                end.map_err(|end| end.why)
            }
            Some(McpCommand::Logout(server)) => mcp::logout(&self.session.mcp, &server).await,
        };
        match end {
            Ok(done) => self.term.lines.say(&done),
            Err(why) => self.term.lines.error(why),
        }
    }
}
