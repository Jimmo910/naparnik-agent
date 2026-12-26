//! The trust question of the first start. No session, background input reader or project process yet.

use super::{Guard, Reader, TERMINAL_STATE, Terminate, install_panic_hook, mouse};
use crate::app::trust::{Answer, TrustDialog};
use crate::app::{AppInput, BURST_GAP};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::widgets::Paragraph;
use std::io;
use std::time::{Duration, Instant};

/// Enter answers when no other key has come for this long.
const QUIET: Duration = BURST_GAP.saturating_mul(4);

/// The question and what tells a typed Enter from a line break of a paste typed as keys.
struct Asked {
    dialog: TrustDialog,
    last_key: Option<Instant>,
    /// Enter that waits for [`QUIET`].
    enter: Option<KeyEvent>,
}

impl Asked {
    fn new(question: &str) -> Self {
        Self {
            dialog: TrustDialog::first_start(question),
            last_key: None,
            enter: None,
        }
    }

    fn handle(&mut self, input: &AppInput) -> Answer {
        match input {
            AppInput::Key(key, at) if key.kind == KeyEventKind::Press => {
                return self.key(*key, *at);
            }
            AppInput::Mouse(event, _) => match event.kind {
                MouseEventKind::ScrollUp => _ = self.dialog.wheel(false),
                MouseEventKind::ScrollDown => _ = self.dialog.wheel(true),
                _ => (),
            },
            _ => (),
        }
        Answer::Open
    }

    fn key(&mut self, key: KeyEvent, at: Instant) -> Answer {
        let before = self.last_key.replace(at);
        self.enter = None;
        if key.code != KeyCode::Enter {
            return self.dialog.key(key);
        }
        let burst = before.is_some_and(|before| at.saturating_duration_since(before) < BURST_GAP);
        self.enter = (!burst).then_some(key);
        Answer::Open
    }

    /// No key came for [`QUIET`].
    fn quiet(&mut self) -> Answer {
        let enter = self.enter.take();
        enter.map_or(Answer::Open, |key| self.dialog.key(key))
    }

    /// Ignore passes of pointer motion or focus reports without restarting the wait.
    async fn next_answer(&mut self, events: &mut Reader) -> io::Result<Answer> {
        let mut focused = None;
        while let Some(mut pass) = events.next_pass().await {
            let Some(first) = pass.next_input(&mut focused)? else {
                continue;
            };
            let mut answer = self.handle(&first);
            while answer == Answer::Open
                && let Some(input) = pass.next_input(&mut focused)?
            {
                answer = self.handle(&input);
            }
            return Ok(answer);
        }
        Ok(Answer::Left)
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
    loop {
        terminal.draw(|frame| {
            let area = frame.area();
            let rows = asked.dialog.rows(area.width, area.height);
            frame.render_widget(Paragraph::new(rows), area);
        })?;
        let answer = tokio::select! {
            // A key that is there already comes before the end of the wait.
            biased;
            () = terminate.recv() => return Ok(None),
            answer = asked.next_answer(&mut events) => answer?,
            () = tokio::time::sleep(QUIET), if asked.enter.is_some() => asked.quiet(),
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
    fn a_paste_typed_as_keys_does_not_answer_and_enter_does() {
        let (enter, letter) = (KeyCode::Enter, KeyCode::Char('y'));
        let fast = BURST_GAP / 4;
        for paste in [&[enter, letter][..], &[letter, enter], &[enter, enter]] {
            assert_eq!(answers(paste, fast), [], "{paste:?}");
        }
        assert_eq!(answers(&[enter], fast), [Answer::Given(false)]);
        let chosen = [KeyCode::Up, enter];
        assert_eq!(answers(&chosen, BURST_GAP), [Answer::Given(true)]);
    }
}
