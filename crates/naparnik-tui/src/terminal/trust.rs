//! The trust question of the first start. No session, background input reader or project process yet.

use super::{Guard, Reader, TERMINAL_STATE, Terminate, install_panic_hook, mouse, next_input};
use crate::app::AppInput;
use crate::app::trust::{Answer, TrustDialog};
use crossterm::event::{KeyEventKind, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::widgets::Paragraph;
use std::io;

fn handle(dialog: &mut TrustDialog, input: &AppInput) -> Answer {
    match input {
        AppInput::Key(key, _) if key.kind == KeyEventKind::Press => return dialog.key(*key),
        AppInput::Mouse(event, _) => match event.kind {
            MouseEventKind::ScrollUp => _ = dialog.wheel(false),
            MouseEventKind::ScrollDown => _ = dialog.wheel(true),
            _ => (),
        },
        _ => (),
    }
    Answer::Open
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
    let mut dialog = TrustDialog::first_start(question);
    let mut events = Reader::new();
    let mut terminate = Terminate::new();
    // Nothing is signalled here.
    let mut focused = None;
    loop {
        terminal.draw(|frame| {
            let area = frame.area();
            let rows = dialog.rows(area.width, area.height);
            frame.render_widget(Paragraph::new(rows), area);
        })?;
        let input = tokio::select! {
            () = terminate.recv() => return Ok(None),
            input = next_input(&mut events, &mut focused) => input.transpose()?,
        };
        let Some(input) = input else {
            return Ok(None);
        };
        match handle(&mut dialog, &input) {
            Answer::Open => (),
            Answer::Left => return Ok(None),
            Answer::Given(trusted) => return Ok(Some(trusted)),
        }
    }
}
