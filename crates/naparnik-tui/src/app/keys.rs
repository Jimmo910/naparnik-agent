//! The keys of `[keys]`. The handlers of the app and of the input field know one key for every
//! action, the default one; a key of the user's is turned into it here, before them, and a default
//! key that was given up does nothing. The texts that name keys are relabelled from the same table.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::{Chord, ChordKey, KeyAction, Keymap};

use super::App;
use crate::input::latin_of_russian_key;

impl App {
    /// The keys of the actions (`[keys]`).
    pub fn set_keys(&mut self, keys: Keymap) {
        self.keys = keys;
        self.input.set_keys(keys);
    }

    /// The key the handlers get for `key`; `None`: its action has another key now, or a moved
    /// key has nothing to do. An open dialog keeps its own keys: only the way to the ends of the
    /// dialogue works over it, and not on the keys that scroll a window.
    pub(super) fn remap(&self, key: KeyEvent) -> Option<KeyEvent> {
        let Some(chord) = chord_of(key).filter(|_| self.keys != Keymap::default()) else {
            return Some(key);
        };
        let bound = self.keys.action_of(chord);
        let given_up = KeyAction::ALL
            .into_iter()
            .find(|a| a.default_key() == chord);
        let over_dialog = |a: KeyAction| matches!(a, KeyAction::Top | KeyAction::Bottom);
        if self.dialog_open() && (window_key(key) || !bound.or(given_up).is_some_and(over_dialog)) {
            return Some(key);
        }
        match bound {
            Some(action) if action.default_key() == chord => Some(key),
            Some(action) if self.idle(action) => None,
            Some(action) => Some(event_of(action.default_key())),
            None if given_up.is_some() => None,
            None => Some(key),
        }
    }

    /// `key` is the key of an action.
    pub(crate) fn has_action(&self, key: KeyEvent) -> bool {
        chord_of(key).is_some_and(|chord| self.keys.action_of(chord).is_some())
    }

    /// Nothing for the action of a moved key to do. The key is consumed then: turned into the
    /// default one it would reach the input field, which takes Ctrl+B and Ctrl+Home/End as its
    /// own.
    fn idle(&self, action: KeyAction) -> bool {
        match action {
            KeyAction::Background => !self.background.can_move(),
            KeyAction::Top | KeyAction::Bottom => !self.dialog_open() && !self.adaptive_screen(),
            _ => false,
        }
    }
}

/// Home, End, PageUp and PageDown without Ctrl scroll an open window: they stay its keys when
/// `[keys]` gives them to an action.
fn window_key(key: KeyEvent) -> bool {
    matches!(
        key.code,
        KeyCode::Home | KeyCode::End | KeyCode::PageUp | KeyCode::PageDown
    ) && !key.modifiers.contains(KeyModifiers::CONTROL)
}

/// The key as `[keys]` names it, the Russian layout's letters as the Latin ones.
fn chord_of(key: KeyEvent) -> Option<Chord> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let mut shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let code = match key.code {
        KeyCode::Char(c) => {
            shift &= !(ctrl || alt);
            let letter = latin_of_russian_key(c).unwrap_or(c);
            ChordKey::Char(letter.to_ascii_lowercase())
        }
        KeyCode::BackTab => {
            shift = true;
            ChordKey::Tab
        }
        KeyCode::Tab => ChordKey::Tab,
        KeyCode::F(n) => ChordKey::F(n),
        KeyCode::PageUp => ChordKey::PageUp,
        KeyCode::PageDown => ChordKey::PageDown,
        KeyCode::Home => ChordKey::Home,
        KeyCode::End => ChordKey::End,
        _ => return None,
    };
    Some(Chord::new(ctrl, alt, shift, code))
}

/// The key event a default key arrives as.
fn event_of(chord: Chord) -> KeyEvent {
    let code = match chord.key {
        ChordKey::Char(c) => KeyCode::Char(c),
        ChordKey::F(n) => KeyCode::F(n),
        ChordKey::Tab if chord.shift => KeyCode::BackTab,
        ChordKey::Tab => KeyCode::Tab,
        ChordKey::PageUp => KeyCode::PageUp,
        ChordKey::PageDown => KeyCode::PageDown,
        ChordKey::Home => KeyCode::Home,
        ChordKey::End => KeyCode::End,
    };
    let mut modifiers = KeyModifiers::NONE;
    for (on, modifier) in [
        (chord.ctrl, KeyModifiers::CONTROL),
        (chord.alt, KeyModifiers::ALT),
        (chord.shift, KeyModifiers::SHIFT),
    ] {
        if on {
            modifiers |= modifier;
        }
    }
    KeyEvent::new(code, modifiers)
}

/// `text` with the default names of the keys replaced by the names of the keys in force.
pub(crate) fn relabel(keys: &Keymap, text: &str) -> String {
    let mut actions = KeyAction::ALL;
    // `Shift+F3` before `F3`; through marks, so that two swapped keys do not run into one.
    actions.sort_by_key(|a| std::cmp::Reverse(a.default_key().label().len()));
    let mark = |n: usize| {
        let code = 0xE000 + u32::try_from(n).unwrap_or_default();
        char::from_u32(code).unwrap_or_default().to_string()
    };
    let mut out = text.to_owned();
    for (n, action) in actions.iter().enumerate() {
        out = out.replace(&action.default_key().label(), &mark(n));
    }
    for (n, action) in actions.iter().enumerate() {
        out = out.replace(&mark(n), &keys.key(*action).label());
    }
    out
}

#[cfg(test)]
mod tests;
