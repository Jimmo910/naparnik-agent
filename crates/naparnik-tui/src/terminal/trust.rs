//! The trust question of the first start. No session, background input reader or project process yet.

use super::{Guard, Reader, TERMINAL_STATE, Terminate, install_panic_hook, mouse};
use crate::app::trust::{Answer, TrustDialog};
use crate::app::{ANSWER_GAP, AppInput, LETTER_GAP};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::widgets::Paragraph;
use std::io;
use std::time::Instant;

/// The question and what tells a typed Enter from a line break of a paste typed as keys.
struct Asked {
    dialog: TrustDialog,
    last_key: Option<Instant>,
    after_char: bool,
    burst: bool,
    /// Enter that waits for [`ANSWER_GAP`].
    enter: Option<KeyEvent>,
}

impl Asked {
    fn new(question: &str) -> Self {
        Self {
            dialog: TrustDialog::first_start(question),
            last_key: None,
            after_char: false,
            burst: false,
            enter: None,
        }
    }

    fn handle(&mut self, input: &AppInput) -> Answer {
        match input {
            AppInput::Key(key, at) if key.kind == KeyEventKind::Press => {
                return self.key(*key, *at);
            }
            AppInput::LostKey(at) => self.refuse(*at, true),
            AppInput::Mouse(event, _) => match event.kind {
                MouseEventKind::ScrollUp => _ = self.dialog.wheel(false),
                MouseEventKind::ScrollDown => _ = self.dialog.wheel(true),
                _ => (),
            },
            _ => (),
        }
        Answer::Open
    }

    fn refuse(&mut self, at: Instant, after_char: bool) {
        self.last_key = Some(at);
        self.after_char = after_char;
        self.enter = None;
    }

    fn key(&mut self, key: KeyEvent, at: Instant) -> Answer {
        let before = self.last_key.replace(at);
        let after_char = self.after_char
            && before.is_some_and(|prev| at.saturating_duration_since(prev) < LETTER_GAP);
        self.after_char = matches!(key.code, KeyCode::Char(_))
            || (after_char && matches!(key.code, KeyCode::Enter | KeyCode::Tab));
        let tail = self.burst;
        self.burst = matches!(key.code, KeyCode::Char(_) | KeyCode::Enter | KeyCode::Tab)
            && before.is_some_and(|before| at.saturating_duration_since(before) < ANSWER_GAP);
        let waiting = self.enter.take().is_some();
        if key.code != KeyCode::Enter {
            return self.dialog.key(key);
        }
        self.enter = (!waiting && !tail && !self.burst && !after_char).then_some(key);
        Answer::Open
    }

    /// No key came for [`ANSWER_GAP`].
    fn quiet(&mut self) -> Answer {
        let enter = self.enter.take();
        enter.map_or(Answer::Open, |key| self.dialog.key(key))
    }

    /// The quiet timer can only answer after all the keys in the pass.
    fn pass(&mut self, mut pass: super::events::Pass) -> io::Result<Answer> {
        while let Some(input) = pass.next_input(&mut None)? {
            if matches!(input, AppInput::Paste(_)) {
                self.refuse(pass.at, false);
            }
            let answer = self.handle(&input);
            if answer != Answer::Open {
                return Ok(answer);
            }
        }
        Ok(Answer::Open)
    }
}

/// Some(true) trusts, Some(false) declines, None leaves without recording an answer. With `mouse`
/// the wheel scrolls the text; the guard switches the reporting off again.
pub async fn ask_trust(question: &str, mouse: bool) -> io::Result<Option<bool>> {
    install_panic_hook();
    let _guard = Guard::enter_adaptive()?;
    if mouse {
        let _ = mouse::capture(&TERMINAL_STATE, true);
    }
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut asked = Asked::new(question);
    let mut events = Reader::new();
    let mut terminate = Terminate::new();
    let mut work_started = super::now();
    loop {
        terminal.draw(|frame| {
            let area = frame.area();
            let rows = asked.dialog.rows(area.width, area.height);
            frame.render_widget(Paragraph::new(rows), area);
        })?;
        if let Some(last) = &mut asked.last_key {
            *last += super::now().saturating_duration_since(work_started);
        }
        let answer = tokio::select! {
            // A key that is there already comes before the end of the wait.
            biased;
            () = terminate.recv() => return Ok(None),
            pass = events.next_dialog_pass() => {
                let Some(pass) = pass else { return Ok(None) };
                work_started = pass.at;
                asked.pass(pass)?
            },
            () = tokio::time::sleep(ANSWER_GAP), if asked.enter.is_some() => {
                work_started = super::now();
                asked.quiet()
            },
        };
        match answer {
            Answer::Open => (),
            Answer::Left => return Ok(None),
            Answer::Given(trusted) => return Ok(Some(trusted)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crossterm::event::KeyModifiers;

    use super::*;

    /// The keys, each `gap` after the one before, then quiet: the answers but for `Open`.
    fn answers(codes: &[KeyCode], gap: Duration) -> Vec<Answer> {
        let mut asked = Asked::new("Доверять?");
        asked.dialog.rows(40, 10);
        let mut at = Instant::now();
        let mut given = Vec::new();
        for code in codes {
            at += gap;
            let key = KeyEvent::new(*code, KeyModifiers::NONE);
            given.push(asked.handle(&AppInput::Key(key, at)));
        }
        given.push(asked.quiet());
        given.retain(|answer| *answer != Answer::Open);
        given
    }

    #[test]
    fn a_paste_cancels_enter_and_exit_drops_the_rest_of_the_pass() {
        use crate::terminal::alt_codes::AltCodes;
        use crate::terminal::events::{Record, read_pass};
        use crossterm::event::Event;
        use futures_util::FutureExt as _;

        let key = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        for (first, second, expected) in [
            (KeyCode::Enter, Event::Paste("y".into()), Answer::Open),
            (KeyCode::Esc, key(KeyCode::Enter), Answer::Left),
        ] {
            let mut asked = Asked::new("Доверять?");
            asked.dialog.rows(40, 10);
            let mut codes = AltCodes::of_this_system();
            let mut events = [key(first), second].into_iter();
            let pass = read_pass(&mut codes, Instant::now, async || {
                events.next().map(Ok).map(Record::Event)
            })
            .now_or_never()
            .unwrap()
            .unwrap();
            assert_eq!(asked.pass(pass).unwrap(), expected);
            assert_eq!(asked.quiet(), Answer::Open);
        }
    }

    #[test]
    fn a_lost_key_before_or_after_enter_cannot_answer() {
        let at = Instant::now();
        let enter = AppInput::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), at);
        let lost = AppInput::LostKey(at);
        for inputs in [[&enter, &lost], [&lost, &enter]] {
            let mut asked = Asked::new("Доверять?");
            asked.dialog.rows(40, 10);
            for input in inputs {
                assert_eq!(asked.handle(input), Answer::Open);
            }
            assert_eq!(asked.quiet(), Answer::Open);
        }
    }

    #[test]
    fn a_lost_character_and_its_line_ending_keep_first_start_open() {
        let mut asked = Asked::new("Доверять?");
        asked.dialog.rows(40, 10);
        let at = Instant::now();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let gap = Duration::from_millis(80);
        assert_eq!(asked.handle(&AppInput::LostKey(at)), Answer::Open);
        asked.key(key(KeyCode::Enter), at + gap);
        assert_eq!(asked.quiet(), Answer::Open);
        asked.key(key(KeyCode::Up), at + gap * 2);
        asked.key(key(KeyCode::Enter), at + gap * 3);
        assert_eq!(asked.quiet(), Answer::Given(true));
    }

    #[test]
    fn a_second_enter_cancels_a_waiting_enter() {
        assert_eq!(answers(&[KeyCode::Enter; 2], Duration::from_millis(40)), []);
    }

    #[test]
    fn trust_ignores_the_first_isolated_enter_after_a_burst() {
        let mut asked = Asked::new("Доверять?");
        asked.dialog.rows(40, 10);
        let at = Instant::now();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for c in "abc".chars() {
            asked.key(key(KeyCode::Char(c)), at);
        }
        let tail = at + Duration::from_millis(600);
        asked.key(key(KeyCode::Enter), tail);
        assert_eq!(asked.quiet(), Answer::Open);
        asked.key(key(KeyCode::Enter), tail + Duration::from_millis(500));
        assert_eq!(asked.quiet(), Answer::Given(false));
    }

    #[test]
    fn line_breaks_and_tabs_in_text_leave_first_start_open() {
        let letter = KeyCode::Char('x');
        for gap in [40, 199] {
            let gap = Duration::from_millis(gap);
            for middle in [KeyCode::Enter, KeyCode::Tab] {
                let text = [letter, middle, KeyCode::Enter];
                assert_eq!(answers(&text, gap), []);
                let selected = [KeyCode::Up, letter, middle, KeyCode::Enter];
                assert_eq!(answers(&selected, gap), []);
                let chosen = [letter, middle, KeyCode::Up, KeyCode::Enter];
                assert_eq!(answers(&chosen, gap), [Answer::Given(true)]);
            }
        }
    }

    #[test]
    fn a_line_ending_after_a_slow_paste_does_not_confirm_trust() {
        let keys = [KeyCode::Up, KeyCode::Char('x'), KeyCode::Enter];
        for gap in [25, 40, 199] {
            assert_eq!(answers(&keys, Duration::from_millis(gap)), []);
        }
        assert_eq!(
            answers(&keys, Duration::from_millis(200)),
            [Answer::Given(true)]
        );
    }

    #[test]
    fn a_paste_typed_as_keys_does_not_answer_and_enter_does() {
        let (enter, letter) = (KeyCode::Enter, KeyCode::Char('y'));
        let fast = ANSWER_GAP / 4;
        for paste in [&[enter, letter][..], &[letter, enter], &[enter, enter]] {
            assert_eq!(answers(paste, fast), [], "{paste:?}");
        }
        assert_eq!(answers(&[enter], fast), [Answer::Given(false)]);
        let chosen = [KeyCode::Up, enter];
        assert_eq!(answers(&chosen, ANSWER_GAP), [Answer::Given(true)]);
    }
}
