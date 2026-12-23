//! Raw control characters as keys. Some terminals deliver a Ctrl+letter as the control
//! character itself, `KeyCode::Char('\u{4}')` with or without the CONTROL flag (Windows conhost
//! VT input through an ssh ConPTY session: Ctrl+D and Ctrl+C did not quit). [`normalize`] turns
//! U+0001..=U+001A into the letter with CONTROL, and the ones that are keys of their own into
//! those keys, so every binding sees the same key on every platform and no control character
//! is typed into the input field as text.
//!
//! On Windows crossterm asks the active keyboard layout which character a Ctrl+key produces:
//! with the Russian layout on, Ctrl+C arrives as Ctrl+`с` (Cyrillic) and no binding matched.
//! [`normalize`] also turns Ctrl + a letter of the standard Russian layout (ЙЦУКЕН) into Ctrl +
//! the Latin letter of the same key; plain Cyrillic typing and AltGr (Ctrl+Alt) are untouched.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The key a raw control character stands for; other keys are returned unchanged.
pub fn normalize(key: KeyEvent) -> KeyEvent {
    let KeyCode::Char(c) = key.code else {
        return key;
    };
    // Keys of their own keep their modifiers (Ctrl+Backspace deletes a word, Ctrl+Enter is a
    // line break).
    let (code, ctrl) = match c {
        '\u{8}' => (KeyCode::Backspace, false),
        '\t' => (KeyCode::Tab, false),
        '\n' | '\r' => (KeyCode::Enter, false),
        '\u{1}'..='\u{1a}' => {
            let letter = char::from(b'a' + (c as u8) - 1);
            (KeyCode::Char(letter), true)
        }
        _ => match latin_of_russian_key(c) {
            Some(letter)
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                (KeyCode::Char(letter), true)
            }
            _ => return key,
        },
    };
    let mut modifiers = key.modifiers;
    if ctrl {
        modifiers.insert(KeyModifiers::CONTROL);
    }
    KeyEvent {
        code,
        modifiers,
        ..key
    }
}

/// A plain letter of the Russian layout as the Latin letter of the same key (`н` -> `y`, `Ф` ->
/// `A`), for a dialog that waits for a letter answer: with the Russian layout on, the keys y / a
/// / n type н / ф / т. crossterm reports no physical key for an ordinary character (Windows
/// console input and the legacy terminal encoding carry only the character; the kitty protocol's
/// base-layout key is not exposed either), so the character is mapped. Never for text typed into
/// a field: there `н` stays `н`. Ctrl and Alt combinations are left to [`normalize`].
pub fn answer_key(key: KeyEvent) -> KeyEvent {
    match key.code {
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            latin_of_russian_key(c).map_or(key, |letter| KeyEvent {
                code: KeyCode::Char(letter),
                ..key
            })
        }
        _ => key,
    }
}

/// The letters of the standard Russian layout (ЙЦУКЕН) on the keys of the Latin letters, in the
/// order of `a..=z` (`ф` is on A, `и` on B, ...). The keys of `х ъ ж э б ю ё` carry punctuation in
/// the Latin layout and are not bound, so they are not listed.
const RUSSIAN_KEYS: [char; 26] = [
    'ф', 'и', 'с', 'в', 'у', 'а', 'п', 'р', 'ш', 'о', 'л', 'д', 'ь', 'т', 'щ', 'з', 'й', 'к', 'ы',
    'е', 'г', 'м', 'ц', 'ч', 'н', 'я',
];

/// The Latin letter on the key of the Russian letter `c` (the case kept): `с` -> `c`, `В` -> `D`.
/// Also for the typed answers of the line dialogue (`н` on its own is `y`).
pub fn latin_of_russian_key(c: char) -> Option<char> {
    let upper = c.is_uppercase();
    let mut lower = c.to_lowercase();
    let low = lower.next()?;
    if lower.next().is_some() {
        return None;
    }
    let index = RUSSIAN_KEYS.iter().position(|&r| r == low)?;
    let letter = char::from(b'a' + u8::try_from(index).ok()?);
    Some(if upper {
        letter.to_ascii_uppercase()
    } else {
        letter
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: char, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), modifiers)
    }

    #[test]
    fn control_characters_become_ctrl_letters() {
        for mods in [KeyModifiers::NONE, KeyModifiers::CONTROL] {
            assert_eq!(
                normalize(key('\u{3}', mods)),
                key('c', KeyModifiers::CONTROL)
            );
            assert_eq!(
                normalize(key('\u{4}', mods)),
                key('d', KeyModifiers::CONTROL)
            );
            assert_eq!(
                normalize(key('\u{15}', mods)),
                key('u', KeyModifiers::CONTROL)
            );
        }
        assert_eq!(
            normalize(key('\u{1}', KeyModifiers::NONE)),
            key('a', KeyModifiers::CONTROL)
        );
        assert_eq!(
            normalize(key('\u{1a}', KeyModifiers::NONE)),
            key('z', KeyModifiers::CONTROL)
        );
    }

    /// Windows with the Russian layout on: crossterm reports Ctrl+C as Ctrl+`с` (U+0441).
    #[test]
    fn ctrl_with_a_russian_letter_is_the_latin_key() {
        let ctrl = KeyModifiers::CONTROL;
        assert_eq!(normalize(key('с', ctrl)), key('c', ctrl));
        assert_eq!(normalize(key('в', ctrl)), key('d', ctrl));
        assert_eq!(normalize(key('ф', ctrl)), key('a', ctrl));
        assert_eq!(normalize(key('й', ctrl)), key('q', ctrl));
        assert_eq!(normalize(key('я', ctrl)), key('z', ctrl));
        let shifted = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        assert_eq!(normalize(key('С', shifted)), key('C', shifted));
        let latin = "qwertyuiopasdfghjklzxcvbnm";
        let russian = "йцукенгшщзфывапролдячсмить";
        for (r, l) in russian.chars().zip(latin.chars()) {
            assert_eq!(normalize(key(r, ctrl)), key(l, ctrl), "{r}");
        }
        // Keys that are punctuation in the Latin layout, plain typing and AltGr stay as they are.
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        for k in [
            key('х', ctrl),
            key('ж', ctrl),
            key('ё', ctrl),
            key('с', KeyModifiers::NONE),
            key('С', KeyModifiers::SHIFT),
            key('с', KeyModifiers::ALT),
            key('с', altgr),
            key('ß', ctrl),
        ] {
            assert_eq!(normalize(k), k);
        }
    }

    /// The answer keys of a dialog with the Russian layout on: н / ф / т are y / a / n, in
    /// either case; Ctrl/Alt combinations, Latin letters and other keys are left as they are.
    #[test]
    fn a_plain_russian_letter_is_the_latin_answer_key() {
        let none = KeyModifiers::NONE;
        let shift = KeyModifiers::SHIFT;
        assert_eq!(answer_key(key('н', none)), key('y', none));
        assert_eq!(answer_key(key('ф', none)), key('a', none));
        assert_eq!(answer_key(key('т', none)), key('n', none));
        assert_eq!(answer_key(key('Н', shift)), key('Y', shift));
        assert_eq!(answer_key(key('Ф', none)), key('A', none));
        assert_eq!(answer_key(key('Т', shift)), key('N', shift));
        assert_eq!(answer_key(key('о', none)), key('j', none));
        for k in [
            key('н', KeyModifiers::CONTROL),
            key('н', KeyModifiers::ALT),
            key('y', none),
            key('ж', none),
            key('1', none),
            KeyEvent::new(KeyCode::Enter, none),
        ] {
            assert_eq!(answer_key(k), k);
        }
    }

    #[test]
    fn keys_of_their_own_and_ordinary_keys() {
        let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert_eq!(
            normalize(key('\r', KeyModifiers::NONE)),
            plain(KeyCode::Enter)
        );
        assert_eq!(
            normalize(key('\n', KeyModifiers::NONE)),
            plain(KeyCode::Enter)
        );
        assert_eq!(
            normalize(key('\t', KeyModifiers::NONE)),
            plain(KeyCode::Tab)
        );
        assert_eq!(
            normalize(key('\u{8}', KeyModifiers::NONE)),
            plain(KeyCode::Backspace)
        );
        assert_eq!(
            normalize(key('\u{8}', KeyModifiers::CONTROL)),
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL)
        );
        for k in [
            key('d', KeyModifiers::CONTROL),
            key('x', KeyModifiers::NONE),
            key('ж', KeyModifiers::NONE),
            plain(KeyCode::Esc),
        ] {
            assert_eq!(normalize(k), k);
        }
    }
}
