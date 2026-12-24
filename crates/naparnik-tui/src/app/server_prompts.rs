//! `/server:prompt` of an MCP server: the host asks the server for its text ([`HostRequest::Prompt`]),
//! which is sent as the user's message when it comes. Esc, Ctrl+C or leaving the conversation gives it
//! up ([`App::stop_waiting`]). What the servers offer is completed in the input field: prompts after
//! `/`, resources after `@`.

use naparnik_core::loops::Run;
use naparnik_core::server_offers::PromptText;
use naparnik_core::workmate::Invocation;

use super::workmate::{Waiting, command_infos, send_message};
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

    /// Asks for the prompt of `call`; `run`: the loop run it is the task of.
    pub(super) fn prompt_call(
        &mut self,
        call: &Invocation,
        run: Option<Run>,
        fx: &mut Vec<AppEffect>,
    ) {
        let id = self.wait_for(call, run, None);
        let call = call.clone();
        fx.push(AppEffect::Host(HostRequest::Prompt { id, call }));
    }

    /// The server answered the prompt `id`.
    pub(super) fn prompt_answer(
        &mut self,
        id: u64,
        end: Result<PromptText, String>,
        fx: &mut Vec<AppEffect>,
    ) {
        let Some(waiting) = self.workmate.answered(id) else {
            return;
        };
        let Waiting {
            call, run, typed, ..
        } = waiting;
        match end {
            Ok(prompt) => {
                for warning in &prompt.warnings {
                    self.note(warning, self.theme.warning(), fx);
                }
                let first = format!("  {}", prompt.first_line);
                self.note(&first, self.theme.dim(), fx);
                self.with_typed(typed, fx, |_, fx| {
                    send_message(&call.message(&prompt.text), run.as_ref(), fx);
                });
            }
            Err(why) => {
                self.note(&format!("{}: {why}", text::ERROR), self.theme.error(), fx);
                self.no_message(run.is_some(), fx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use naparnik_core::config::PermissionMode;
    use naparnik_core::loops::{LoopLimits, LoopPace};
    use naparnik_core::protocol::{Event, Op};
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
            let hint = |word: &str, label: &str| ResourceHint {
                word: word.into(),
                label: label.into(),
                about: "About".into(),
                unfinished: word != label,
            };
            vec![
                hint("demo:memo://readme", "demo:memo://readme"),
                hint("demo:memo://my notes/", "demo:memo://my notes/{id}"),
            ]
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

    fn asked(id: u64) -> AppEffect {
        AppEffect::Host(HostRequest::Prompt { id, call: call() })
    }

    fn answer(app: &mut App, id: u64, end: Result<PromptText, String>) -> Vec<AppEffect> {
        app.handle(AppInput::Host(HostReply::Prompt { id, end }))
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

    fn completed() -> Event {
        Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls: 0,
            executed_calls: 0,
            stopped_by_user: false,
        }
    }

    #[test]
    fn a_prompt_is_completed_asked_for_and_sent() {
        let mut app = app();
        app.input.set_text("/dem");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/demo:review ");
        app.input.clear();
        let fx = typed(&mut app, "/demo:review a.rs");
        assert!(fx.contains(&asked(1)) && sent(&fx).is_empty(), "{fx:?}");
        let fx = answer(&mut app, 1, Ok(prompt()));
        let message = call().message("Review a.rs");
        assert_eq!(sent(&fx), [message.as_str()]);
        assert!(sent(&answer(&mut app, 1, Ok(prompt()))).is_empty());
    }

    /// The host is told to drop the request; what the server says all the same is for nobody, also when
    /// the user calls the same prompt again.
    #[test]
    fn a_prompt_that_fails_or_is_given_up_sends_nothing() {
        let mut app = app();
        typed(&mut app, "/demo:review a.rs");
        assert!(sent(&answer(&mut app, 1, Err("no".into()))).is_empty());
        assert!(!app.is_workmate_pending());
        typed(&mut app, "/demo:review a.rs");
        // As in a turn, also with a draft in the field.
        app.input.set_text("draft");
        let fx = press(&mut app, KeyCode::Esc);
        assert!(fx.contains(&AppEffect::Host(HostRequest::PromptStop)));
        assert!(!app.is_workmate_pending());
        assert_eq!(app.input.text(), "draft");
        let fx = typed(&mut app, "/demo:review a.rs");
        assert!(fx.contains(&asked(3)), "{fx:?}");
        assert!(sent(&answer(&mut app, 2, Ok(prompt()))).is_empty());
        assert!(app.is_workmate_pending());
        assert_eq!(sent(&answer(&mut app, 3, Ok(prompt()))).len(), 1);
    }

    /// What is typed after the call waits for its turn, and is the user's again when there is none.
    #[test]
    fn what_is_typed_while_a_prompt_is_awaited_waits() {
        let mut app = app();
        typed(&mut app, "/demo:review a.rs");
        for text in ["and the tests", "/demo:review a.rs", "/status"] {
            let fx = typed(&mut app, text);
            assert!(fx.is_empty(), "{text}: {fx:?}");
        }
        let fx = answer(&mut app, 1, Ok(prompt()));
        assert_eq!(sent(&fx).len(), 1, "{fx:?}");
        app.handle(AppInput::Engine(Event::TurnStarted));
        let fx = app.handle(AppInput::Engine(completed()));
        assert_eq!(sent(&fx), ["and the tests"]);

        let mut app = self::app();
        typed(&mut app, "/demo:review a.rs");
        typed(&mut app, "and the tests");
        let fx = answer(&mut app, 1, Err("no".into()));
        assert!(sent(&fx).is_empty(), "{fx:?}");
        assert_eq!(app.input.text(), "and the tests");
    }

    /// A loop keeps no text of its prompt: the server gives it on every run.
    #[test]
    fn every_run_of_a_loop_asks_for_the_prompt_anew() {
        let mut app = app();
        app.set_loops(LoopLimits::default(), 97, LoopPace::new());
        let start = Instant::now();
        app.handle(AppInput::Tick(start));
        typed(&mut app, "/loop 1m /demo:review a.rs");
        for run in 1..=2 {
            let at = start + Duration::from_secs(run * 61);
            let fx = app.handle(AppInput::Tick(at));
            assert!(fx.contains(&asked(run)), "{fx:?}");
            let text = format!("Text of run {run}");
            let given = PromptText {
                text: text.clone(),
                ..prompt()
            };
            let fx = answer(&mut app, run, Ok(given));
            assert!(sent(&fx)[0].contains(&text), "{fx:?}");
            app.handle(AppInput::Engine(Event::TurnStarted));
            app.handle(AppInput::Engine(completed()));
        }
    }

    /// The text of a prompt never gets into another conversation than the one it was called in.
    #[test]
    fn a_command_that_leaves_the_conversation_gives_the_prompt_up() {
        for command in ["/new", "/resume", "/rewind", "/fork", "/quit"] {
            let mut app = app();
            typed(&mut app, "/demo:review a.rs");
            typed(&mut app, "behind it");
            let fx = typed(&mut app, command);
            let stop = AppEffect::Host(HostRequest::PromptStop);
            assert_eq!(fx.iter().filter(|e| **e == stop).count(), 1, "{fx:?}");
            // The command itself does not wait.
            assert!(fx.len() > 3, "{command}: {fx:?}");
            assert_eq!(app.input.text(), "behind it", "{command}");
            assert!(sent(&answer(&mut app, 1, Ok(prompt()))).is_empty());
        }
        // A switch the user did not type.
        let mut app = app();
        typed(&mut app, "/demo:review a.rs");
        let catalog = Arc::clone(&app.workmate.catalog);
        app.set_workmate(catalog);
        assert!(sent(&answer(&mut app, 1, Ok(prompt()))).is_empty());
        let fx = typed(&mut app, "/demo:review a.rs");
        assert!(fx.contains(&asked(2)), "{fx:?}");
    }

    /// Only a change of what is offered rebuilds the list: any other answer of the host leaves the
    /// choice where it is.
    #[test]
    fn an_answer_of_the_host_keeps_the_chosen_completion() {
        let mut app = app();
        app.input.set_text("/s");
        press(&mut app, KeyCode::Down);
        app.handle(AppInput::Host(HostReply::Text("limits".into())));
        press(&mut app, KeyCode::Tab);
        let chosen = app.input.text().to_owned();
        app.input.set_text("/s");
        press(&mut app, KeyCode::Tab);
        assert_ne!(chosen, app.input.text());
    }

    /// A list that came after the start of the session is completed too.
    #[test]
    fn what_a_server_offers_later_is_completed() {
        let mut app = app();
        app.input.set_commands(command_infos(&Catalog::default()));
        app.input.set_text("/dem");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/dem");
        app.handle(AppInput::Host(HostReply::OffersChanged));
        app.input.set_text("/dem");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/demo:review ");
    }

    #[test]
    fn a_resource_is_completed_after_the_at_sign() {
        let mut app = app();
        app.input.set_text("see @demo");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "see @demo:memo://readme ");
        // The rest of an address with a space goes inside its quotes.
        app.input.set_text("see @demo:notes");
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Char('7'));
        assert_eq!(app.input.text(), "see @\"demo:memo://my notes/7\"");
    }
}
