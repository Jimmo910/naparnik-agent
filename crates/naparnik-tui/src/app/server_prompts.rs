//! `/server:prompt` of an MCP server: the host asks the server for its text ([`HostRequest::Prompt`]),
//! which is sent as the user's message when it comes. Esc or Ctrl+C gives it up. What the servers
//! offer is completed in the input field: prompts after `/`, resources after `@`.

use naparnik_core::loops::{Run, RunOutcome};
use naparnik_core::server_offers::PromptText;
use naparnik_core::workmate::Invocation;

use super::workmate::{command_infos, send_message};
use super::{App, AppEffect};
use crate::host::HostRequest;
use crate::text;

impl App {
    /// The servers may offer something else now: the completions follow.
    pub(super) fn refresh_offers(&mut self) {
        let catalog = &self.workmate.catalog;
        self.input.set_commands(command_infos(catalog));
        let resources = catalog.offers().map(|offers| offers.resources());
        self.input.set_resources(resources.unwrap_or_default());
    }

    /// Asks for the prompt of `call`; `run`: the loop run it is the task of. `false`: one is awaited
    /// already.
    pub(super) fn prompt_call(
        &mut self,
        call: &Invocation,
        run: Option<Run>,
        fx: &mut Vec<AppEffect>,
    ) -> bool {
        if self.workmate.asked.is_some() {
            self.note(text::PROMPT_RUNS, self.theme.warning(), fx);
            return false;
        }
        self.workmate.asked = Some((call.clone(), run));
        fx.push(AppEffect::Host(HostRequest::Prompt(call.clone())));
        true
    }

    /// The server answered the prompt of `call`.
    pub(super) fn prompt_answer(
        &mut self,
        call: &Invocation,
        end: Result<PromptText, String>,
        fx: &mut Vec<AppEffect>,
    ) {
        // Another one than the awaited: given up meanwhile.
        let Some((call, run)) = self.workmate.asked.take_if(|(asked, _)| asked == call) else {
            return;
        };
        match end {
            Ok(prompt) => {
                for warning in &prompt.warnings {
                    self.note(warning, self.theme.warning(), fx);
                }
                let first = format!("  {}", prompt.first_line);
                self.note(&first, self.theme.dim(), fx);
                send_message(&call.message(&prompt.text), run.as_ref(), fx);
            }
            Err(why) => {
                self.note(&format!("{}: {why}", text::ERROR), self.theme.error(), fx);
                self.no_prompt(run.is_some(), fx);
            }
        }
    }

    /// Esc or Ctrl+C with nothing else to stop: `true` if a prompt was awaited.
    pub(super) fn stop_prompt(&mut self, fx: &mut Vec<AppEffect>) -> bool {
        let Some((_, run)) = self.workmate.asked.take() else {
            return false;
        };
        self.quit_armed = None;
        self.note(text::PROMPT_STOPPED, self.theme.dim(), fx);
        self.no_prompt(run.is_some(), fx);
        true
    }

    /// No turn follows the prompt: its loop run failed, and what waited for the turn goes on.
    fn no_prompt(&mut self, of_run: bool, fx: &mut Vec<AppEffect>) {
        if of_run {
            self.run_without_turn(RunOutcome::Failed, fx);
        }
        if self.turn.is_none() {
            self.send_queued(fx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::Op;
    use naparnik_core::server_offers::{Attached, PromptCommand, ResourceHint, ServerOffers};
    use naparnik_core::workmate::Catalog;

    use super::*;
    use crate::app::{AppInput, AppOptions};
    use crate::host::HostReply;

    #[derive(Debug)]
    struct Demo;

    /// What `async_trait` makes of an async function.
    type Answer<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

    impl ServerOffers for Demo {
        fn prompts(&self) -> Vec<PromptCommand> {
            vec![PromptCommand {
                name: "demo:review".into(),
                args: "<file>".into(),
                about: "Look at a file".into(),
            }]
        }

        fn resources(&self) -> Vec<ResourceHint> {
            vec![ResourceHint {
                word: "demo:memo://readme".into(),
                label: "demo:memo://readme".into(),
                about: "Readme".into(),
                unfinished: false,
            }]
        }

        // The host and the engine ask for these, not the app.
        fn prompt<'a, 'b, 'c>(&'a self, _: &'b Invocation) -> Answer<'c, Result<PromptText, String>>
        where
            'a: 'c,
            'b: 'c,
        {
            Box::pin(std::future::ready(Err(String::new())))
        }

        fn attach<'a, 'b, 'c>(&'a self, _: &'b str, _: usize) -> Answer<'c, Attached>
        where
            'a: 'c,
            'b: 'c,
        {
            Box::pin(std::future::ready(Attached::default()))
        }
    }

    fn app() -> App {
        let mut app = App::new(AppOptions {
            width: 80,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_workmate(Arc::new(Catalog::default().with_offers(Arc::new(Demo))));
        app
    }

    fn press(app: &mut App, code: KeyCode) -> Vec<AppEffect> {
        app.last_key = None;
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        app.handle(AppInput::Key(key, Instant::now()))
    }

    fn typed(app: &mut App, text: &str) -> Vec<AppEffect> {
        let mut fx = Vec::new();
        app.submit(text.to_owned(), &mut fx);
        fx
    }

    fn call() -> Invocation {
        Invocation {
            name: "demo:review".into(),
            args: "a.rs".into(),
        }
    }

    fn answer(app: &mut App, end: Result<PromptText, String>) -> Vec<AppEffect> {
        let call = call();
        app.handle(AppInput::Host(HostReply::Prompt { call, end }))
    }

    fn sent(effects: &[AppEffect]) -> Vec<&str> {
        let text = |effect| match effect {
            &AppEffect::SendOp(Op::UserInput { ref text }) => Some(text.as_str()),
            _ => None,
        };
        effects.iter().filter_map(text).collect()
    }

    fn prompt() -> PromptText {
        PromptText {
            text: "Review a.rs".into(),
            first_line: "Review a.rs".into(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn a_prompt_is_completed_asked_for_and_sent() {
        let mut app = app();
        app.input.set_text("/dem");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/demo:review ");
        app.input.clear();
        let asked = AppEffect::Host(HostRequest::Prompt(call()));
        let fx = typed(&mut app, "/demo:review a.rs");
        assert!(fx.contains(&asked) && sent(&fx).is_empty(), "{fx:?}");
        // One at a time.
        assert!(!typed(&mut app, "/demo:review a.rs").contains(&asked));
        let fx = answer(&mut app, Ok(prompt()));
        let message = call().message("Review a.rs");
        assert_eq!(sent(&fx), [message.as_str()]);
        assert!(sent(&answer(&mut app, Ok(prompt()))).is_empty());
    }

    #[test]
    fn a_prompt_that_fails_or_is_given_up_sends_nothing() {
        let mut app = app();
        typed(&mut app, "/demo:review a.rs");
        assert!(sent(&answer(&mut app, Err("no".into()))).is_empty());
        assert!(!app.is_workmate_pending());
        typed(&mut app, "/demo:review a.rs");
        press(&mut app, KeyCode::Esc);
        assert!(!app.is_workmate_pending());
        assert!(sent(&answer(&mut app, Ok(prompt()))).is_empty());
    }

    #[test]
    fn a_resource_is_completed_after_the_at_sign() {
        let mut app = app();
        app.input.set_text("see @demo");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "see @demo:memo://readme ");
    }
}
