//! `/mcp`: the list of the servers, and the sign-in to one. The host does the work; the app knows that
//! a sign-in waits for the browser, so that Esc or Ctrl+C gives it up.

use naparnik_core::slash::{MCP_USAGE, McpCommand};

use super::{App, AppEffect};
use crate::host::HostRequest;
use crate::text;

impl App {
    pub(super) fn mcp_command(&mut self, command: Option<McpCommand>, fx: &mut Vec<AppEffect>) {
        match command {
            None => self.note(MCP_USAGE, self.theme.warning(), fx),
            Some(McpCommand::Show) => fx.push(AppEffect::Host(HostRequest::Mcp)),
            Some(McpCommand::Login(_)) if self.signing_in => {
                self.note(text::SIGN_IN_RUNS, self.theme.warning(), fx);
            }
            Some(McpCommand::Login(server)) => {
                self.signing_in = true;
                fx.push(AppEffect::Host(HostRequest::McpLogin(server)));
            }
            Some(McpCommand::Logout(server)) => {
                self.signing_out.push(server.clone());
                fx.push(AppEffect::Host(HostRequest::McpLogout(server)));
            }
            Some(McpCommand::Resources(server)) => {
                fx.push(AppEffect::Host(HostRequest::McpResources(server)));
            }
        }
    }

    /// Esc or Ctrl+C with nothing else to stop: `true` if a sign-in was waiting. The host says how it
    /// ended.
    pub(super) fn stop_sign_in(&mut self, fx: &mut Vec<AppEffect>) -> bool {
        if self.signing_in {
            self.quit_armed = None;
            fx.push(AppEffect::Host(HostRequest::McpLoginStop));
        }
        self.signing_in
    }

    pub(super) fn sign_in_ended(&mut self, end: &Result<String, String>, fx: &mut Vec<AppEffect>) {
        self.signing_in = false;
        self.show_sign_in_result(end, fx);
    }

    pub(super) fn show_sign_in_result(
        &mut self,
        end: &Result<String, String>,
        fx: &mut Vec<AppEffect>,
    ) {
        self.refresh_offers();
        match end {
            Ok(done) => self.note_text(done, fx),
            Err(why) => self.note(&format!("{}: {why}", text::ERROR), self.theme.error(), fx),
        }
    }

    pub(super) fn signed_out(&mut self, server: &str) {
        if let Some(index) = self.signing_out.iter().position(|name| name == server) {
            self.signing_out.remove(index);
        }
    }

    /// Logouts still due when the screen closes or switches sessions.
    pub fn take_logouts(&mut self) -> Vec<String> {
        std::mem::take(&mut self.signing_out)
    }

    /// The host is another one now (`/resume`): a sign-in it had is gone.
    pub fn host_replaced(&mut self) {
        self.signing_in = false;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use naparnik_core::config::PermissionMode;

    use super::*;
    use crate::app::{AppInput, AppOptions};
    use crate::host::HostReply;

    fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> Vec<AppEffect> {
        app.last_key = None;
        let key = KeyEvent::new(code, modifiers);
        app.handle(AppInput::Key(key, Instant::now()))
    }

    fn requests(effects: Vec<AppEffect>) -> Vec<HostRequest> {
        let request = |effect| match effect {
            AppEffect::Host(request) => Some(request),
            _ => None,
        };
        effects.into_iter().filter_map(request).collect()
    }

    fn typed(app: &mut App, text: &str) -> Vec<HostRequest> {
        let mut fx = Vec::new();
        app.submit(text.to_owned(), &mut fx);
        requests(fx)
    }

    #[test]
    fn logout_results_identify_each_pending_request() {
        let mut app = App::new(AppOptions {
            width: 80,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        for server in ["one", "one", "two"] {
            typed(&mut app, &format!("/mcp logout {server}"));
        }
        app.handle(AppInput::Host(HostReply::SignOutEnded {
            server: "one".into(),
            end: Ok("Done".into()),
        }));
        app.removal_answered(HostReply::SignOutEnded {
            server: "two".into(),
            end: Err("Busy".into()),
        });
        assert_eq!(app.take_logouts(), ["one"]);
        assert!(app.take_logouts().is_empty());
    }

    #[test]
    fn a_sign_in_waits_for_the_browser_until_esc_or_ctrl_c() {
        let mut app = App::new(AppOptions {
            width: 80,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        assert_eq!(typed(&mut app, "/mcp"), [HostRequest::Mcp]);
        let resources = HostRequest::McpResources(Some("demo".into()));
        assert_eq!(typed(&mut app, "/mcp resources demo"), [resources]);
        assert_eq!(typed(&mut app, "/mcp login"), []);
        let logout = HostRequest::McpLogout("demo".into());
        assert_eq!(typed(&mut app, "/mcp logout demo"), [logout]);
        let stop = [HostRequest::McpLoginStop];
        for (code, modifiers) in [
            (KeyCode::Esc, KeyModifiers::NONE),
            (KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            assert_eq!(requests(press(&mut app, code, modifiers)), []);
            app.quit_armed = None;
            let login = HostRequest::McpLogin("demo".into());
            assert_eq!(typed(&mut app, "/mcp login demo"), [login]);
            assert_eq!(typed(&mut app, "/mcp login other"), []);
            assert_eq!(requests(press(&mut app, code, modifiers)), stop);
            assert!(!app.quit_armed());
            let end = HostReply::SignInEnded(Err("вход отменён".into()));
            app.handle(AppInput::Host(end));
            assert_eq!(requests(press(&mut app, code, modifiers)), []);
            app.quit_armed = None;
        }
        typed(&mut app, "/mcp login demo");
        app.host_replaced();
        assert_eq!(
            requests(press(&mut app, KeyCode::Esc, KeyModifiers::NONE)),
            []
        );
    }
}
