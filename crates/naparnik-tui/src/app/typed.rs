//! A pasted text names no resources (`@server:address`): somebody else may have written it. The field
//! tells the typed words of a message with a paste ([`InputState::take_typed`]), and they go to the
//! engine in front of it ([`Op::Typed`]), however the message gets there: at once, from the queue, as
//! the message of a command that is still being prepared, or on every run of a loop.
//!
//! [`InputState::take_typed`]: crate::input::InputState::take_typed

use naparnik_core::protocol::Op;

use super::{App, AppEffect};

impl App {
    /// Sends `message`; `typed`: the words of it the user typed, if a part was pasted.
    pub(super) fn submit_typed(
        &mut self,
        message: String,
        typed: Option<String>,
        fx: &mut Vec<AppEffect>,
    ) {
        self.with_typed(typed, fx, |app, fx| app.submit_or_find(message, fx));
    }

    /// Puts `typed` in front of the message that `send` adds to the effects. A message that does not go
    /// yet finds them in [`App::typed`] meanwhile and keeps them.
    pub(super) fn with_typed(
        &mut self,
        typed: Option<String>,
        fx: &mut Vec<AppEffect>,
        send: impl FnOnce(&mut Self, &mut Vec<AppEffect>),
    ) {
        let from = fx.len();
        self.typed = typed;
        send(self, fx);
        let Some(words) = self.typed.take() else {
            return;
        };
        let to_engine = |effect: &AppEffect| {
            matches!(
                effect,
                AppEffect::SendOp(Op::UserInput { .. } | Op::Btw { .. })
            )
        };
        if let Some(at) = fx[from..].iter().position(to_engine) {
            fx.insert(from + at, AppEffect::SendOp(Op::Typed { words }));
        }
    }
}

#[cfg(test)]
mod tests;
