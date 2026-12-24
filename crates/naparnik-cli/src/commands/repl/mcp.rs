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
                let list = mcp::manager_text(&self.session.mcp);
                Ok(list.trim_end().to_owned())
            }
            Some(McpCommand::Login(server)) => {
                let say = |address: String| println!("{address}");
                let late = self.session.late_tools();
                tokio::select! {
                    end = mcp::login(&self.session.mcp, Some(&late), &server, true, say) => end,
                    () = self.term.interrupts.next() => Err(mcp::cancelled(&server)),
                }
            }
            Some(McpCommand::Logout(server)) => mcp::logout(&self.session.mcp, &server).await,
        };
        match end {
            Ok(done) => println!("{done}"),
            Err(why) => eprintln!("{}: {why}", text::ERROR),
        }
    }
}
