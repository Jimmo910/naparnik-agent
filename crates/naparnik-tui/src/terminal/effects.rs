//! What the app asked for, carried out on the screen and the channels.

use std::io;

use naparnik_core::protocol::Op;
use tokio::sync::mpsc::UnboundedSender;

use super::{Exit, HostIo, Screen, TERMINAL_STATE, insert_history, mouse};
use crate::app::AppEffect;

/// Carries out the effects; `Some` when the loop must end.
pub(super) fn apply(
    screen: &mut Screen,
    ops: &UnboundedSender<Op>,
    host: &HostIo<'_>,
    effects: Vec<AppEffect>,
) -> io::Result<Option<Exit>> {
    let mut exit = None;
    for effect in effects {
        match effect {
            AppEffect::SendOp(op) => {
                if ops.send(op).is_err() {
                    exit = Some(Exit::Quit);
                }
            }
            AppEffect::InsertHistory(lines) => {
                if !screen.adaptive {
                    insert_history(&mut screen.terminal, lines)?;
                }
            }
            AppEffect::InsertMarkdown(_) | AppEffect::InsertLayoutHistory(_) => {}
            AppEffect::Mouse(on) => {
                let _ = mouse::capture(&TERMINAL_STATE, on);
            }
            AppEffect::TerminalCopy(text) => mouse::terminal_copy(&text)?,
            // A gone host only means the command is not answered.
            AppEffect::Host(request) => {
                let _ = host.requests.send(request);
            }
            AppEffect::Quit => exit = Some(Exit::Quit),
            AppEffect::Resume(entry) => exit = exit.or(Some(Exit::Resume(entry))),
            AppEffect::Edit(text) => exit = exit.or(Some(Exit::Edit(text))),
            AppEffect::EditFile(path) => exit = exit.or(Some(Exit::EditFile(path))),
        }
    }
    Ok(exit)
}
