//! Characters the keyboard layout has no key for (`№`, `—`), on Windows.
//!
//! A console hands such a character over as an Alt code: Alt down, digits, Alt up that carries the
//! character. crossterm reports only the end of it, as a `Release` without a `Press`, and the
//! handlers of the keys take presses only. [`AltCodes::take`] turns it into a press.
//!
//! An ordinary key gives a release too, and its press need not have been seen: it went to another
//! window or program, Shift went up first (`A`, then the release of `a`), the layout changed in
//! between. But a release without Shift, Ctrl and Alt carries what its key types without them. So
//! only a character that no key types so is taken, and only without a press of its own before it
//! (programs that type for the user send any character as a press and a release). When in doubt the
//! character is dropped: a phantom one is worse. The app still hears of a dropped one
//! ([`AppInput::LostKey`](crate::app::AppInput::LostKey)): the rest of its paste is no typing.
//!
//! What answers the questions of the program is never taken, whatever the layouts: the Latin and
//! the Russian letters, the digits 0-9 and the space. The console gives them as ordinary keys.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};

use crate::app::ANSWER_DELAY;

/// A press whose release has not come for so long is forgotten: the release went to another window
/// or carried another character. No longer than a question waits before it takes answers, so what
/// was pressed before the question cannot hide a character of a paste into it.
const HELD: Duration = ANSWER_DELAY;

/// Tells the Alt codes among the keys of one input stream.
pub(super) struct AltCodes {
    /// What the keys type without Shift, Ctrl and Alt, asked anew each time (layouts come and go);
    /// `None`: a system without Alt codes, every key is left as it is.
    plain: Option<fn() -> Vec<char>>,
    /// The characters pressed and not released yet, and when.
    pressed: Vec<(char, Instant)>,
}

impl AltCodes {
    pub(super) fn of_this_system() -> Self {
        #[cfg(windows)]
        let plain = Some(naparnik_winsandbox::plain_characters as fn() -> Vec<char>);
        #[cfg(not(windows))]
        let plain = None;
        Self::new(plain)
    }

    fn new(plain: Option<fn() -> Vec<char>>) -> Self {
        Self {
            plain,
            pressed: Vec::new(),
        }
    }

    /// The key as the handlers get it: the character of an Alt code as a press, any other key
    /// unchanged. `None`: the release of a character that was not pressed, and it is not taken.
    /// `at`: when the key was read.
    pub(super) fn take(&mut self, key: KeyEvent, at: Instant) -> Option<KeyEvent> {
        let (Some(plain), KeyCode::Char(c)) = (self.plain, key.code) else {
            return Some(key);
        };
        self.pressed
            .retain(|(_, since)| at.saturating_duration_since(*since) < HELD);
        // Whatever the modifiers: Shift may go up or down between the press and the release.
        let held = self.pressed.iter().position(|(pressed, _)| *pressed == c);
        if let Some(n) = held {
            self.pressed.swap_remove(n);
        }
        if key.kind != KeyEventKind::Release {
            self.pressed.push((c, at));
            return Some(key);
        }
        if held.is_some() {
            return Some(key);
        }
        let taken = key.modifiers.is_empty() && !may_answer(c) && without_key(c, &plain());
        taken.then(|| KeyEvent::new(key.code, key.modifiers))
    }
}

/// The characters that answer the questions of the program, and the raw control characters.
fn may_answer(c: char) -> bool {
    let russian = matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё');
    russian || c.is_ascii_alphanumeric() || c.is_control() || c == ' '
}

/// No key types `c`. The case does not matter: the system names some letters as capitals, and Caps
/// Lock changes it. Every layout has the space; without it the system did not name the keys.
fn without_key(c: char, plain: &[char]) -> bool {
    let same = |key: &char| key.to_lowercase().eq(c.to_lowercase());
    plain.contains(&' ') && !plain.iter().any(same)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use crossterm::event::KeyModifiers;
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::{ApprovalKind, Decision, Event, Op, Risk};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::app::{App, AppEffect, AppInput, AppOptions, BURST_GAP, draw};
    use crate::terminal::TuiOptions;
    use crate::terminal::events::key_input;

    const NONE: KeyModifiers = KeyModifiers::NONE;
    const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
    const MS: Duration = Duration::from_millis(1);

    const ENGLISH_AND_RUSSIAN: &str = "`1234567890-=[]\\;',./ *+ABCйцукен";

    thread_local! {
        /// What the keys of the installed layouts type.
        static LAYOUTS: Cell<&'static str> = const { Cell::new("") };
    }

    fn codes(layouts: &'static str) -> AltCodes {
        LAYOUTS.set(layouts);
        AltCodes::new(Some(|| LAYOUTS.get().chars().collect()))
    }

    fn event(c: char, modifiers: KeyModifiers, kind: KeyEventKind) -> KeyEvent {
        KeyEvent::new_with_kind(KeyCode::Char(c), modifiers, kind)
    }

    fn press(c: char, modifiers: KeyModifiers) -> KeyEvent {
        event(c, modifiers, KeyEventKind::Press)
    }

    fn release(c: char, modifiers: KeyModifiers) -> KeyEvent {
        event(c, modifiers, KeyEventKind::Release)
    }

    fn down(c: char) -> KeyEvent {
        press(c, NONE)
    }

    fn up(c: char) -> KeyEvent {
        release(c, NONE)
    }

    /// What the handlers of the keys, which take presses only, get from `keys`.
    fn typed(codes: &mut AltCodes, keys: &[KeyEvent]) -> String {
        let at = Instant::now();
        keys.iter()
            .filter_map(|key| codes.take(*key, at))
            .filter(|key| key.kind == KeyEventKind::Press)
            .filter_map(|key| key.code.as_char())
            .collect()
    }

    #[test]
    fn a_character_without_a_key_is_typed_once_each_time() {
        let mut codes = codes(ENGLISH_AND_RUSSIAN);
        for c in "№—\"@{²€\u{a0}éÉüßї".chars() {
            assert_eq!(typed(&mut codes, &[up(c), up(c)]), format!("{c}{c}"));
        }
        let around = [down('5'), up('5'), up('№'), down('ф'), up('ф'), up('—')];
        assert_eq!(typed(&mut codes, &around), "5№ф—");
        // crossterm makes one press of the two halves of an emoji.
        assert_eq!(typed(&mut codes, &[down('🎄'), down('🎄')]), "🎄🎄");
    }

    #[test]
    fn the_release_of_an_ordinary_key_types_nothing() {
        let ctrl = KeyModifiers::CONTROL;
        let alt_gr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        let cases: [(&str, Vec<KeyEvent>, &str); 11] = [
            ("a key", vec![down('.'), up('.')], "."),
            (
                "Shift up first",
                vec![press('A', SHIFT), up('a'), press('{', SHIFT), up('[')],
                "A{",
            ),
            (
                "Shift up last",
                vec![press('№', SHIFT), release('№', SHIFT)],
                "№",
            ),
            (
                "one character, Shift up in between",
                vec![press('—', SHIFT), up('—')],
                "—",
            ),
            (
                "one character, Shift down in between",
                vec![down('—'), release('—', SHIFT), up('—')],
                "——",
            ),
            (
                "another layout",
                vec![down('ф'), up('a'), down('х'), up('[')],
                "фх",
            ),
            ("pressed elsewhere", "yн1/.* ".chars().map(up).collect(), ""),
            (
                "repeat",
                vec![down('-'), down('-'), down('-'), up('-')],
                "---",
            ),
            ("Ctrl up first", vec![press(']', ctrl), up(']')], "]"),
            ("AltGr", vec![press('€', alt_gr), release('€', alt_gr)], "€"),
            (
                "typed by a program",
                vec![down('№'), down('№'), up('№'), down('№'), up('№')],
                "№№№",
            ),
        ];
        for (name, keys, expected) in cases {
            let mut codes = codes(ENGLISH_AND_RUSSIAN);
            assert_eq!(typed(&mut codes, &keys), expected, "{name}");
        }
    }

    /// The release of a press never came: the press is forgotten in time.
    #[test]
    fn an_old_press_does_not_swallow_an_alt_code() {
        let start = Instant::now();
        for (after, taken) in [
            (HELD - MS, KeyEventKind::Release),
            (HELD, KeyEventKind::Press),
        ] {
            let mut codes = codes(ENGLISH_AND_RUSSIAN);
            codes.take(down('№'), start);
            let key = codes.take(up('№'), start + after).unwrap();
            assert_eq!(key.kind, taken, "{after:?}");
        }
    }

    /// French is added while the program runs: `&` and `é` have keys now (letters are named as
    /// capitals), `—` has none.
    #[test]
    fn a_layout_added_later_counts() {
        let mut codes = codes(ENGLISH_AND_RUSSIAN);
        let keys = ['&', 'é', 'É', '—'].map(up);
        assert_eq!(typed(&mut codes, &keys), "&éÉ—");
        LAYOUTS.set("`1234567890-=[]\\;',./ *+ABCйцукен&É");
        assert_eq!(typed(&mut codes, &keys), "—");
        // The system did not name the keys: nothing is taken.
        LAYOUTS.set("");
        assert_eq!(typed(&mut codes, &keys), "");
    }

    /// Whatever the layouts are: the answers are letters, digits and the space, keys with a name
    /// and raw control characters.
    #[test]
    fn a_release_never_answers_a_question() {
        let mut codes = codes(" ");
        let now = Instant::now();
        let letters = ('a'..='z').chain('A'..='Z').chain('а'..='я');
        let others = "ёЁ \r\n\t\u{3}\u{1b}".chars();
        for c in letters.chain('А'..='Я').chain('0'..='9').chain(others) {
            assert_eq!(codes.take(up(c), now), None, "{c:?}");
        }
        let enter = KeyEvent::new_with_kind(KeyCode::Enter, NONE, KeyEventKind::Release);
        assert_eq!(codes.take(enter, now), Some(enter));
    }

    #[test]
    fn other_systems_keep_every_key() {
        let mut codes = AltCodes::new(None);
        for key in [up('№'), down('№'), up('y')] {
            assert_eq!(codes.take(key, Instant::now()), Some(key));
        }
    }

    #[test]
    fn an_unmatched_release_neither_ends_nor_extends_the_field_burst() {
        for (lost_ms, enter_ms) in [(20, 49), (499, 500)] {
            let mut codes = codes(ENGLISH_AND_RUSSIAN);
            let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
            let at = Instant::now();
            for c in "abc?".chars() {
                app.handle(key_input(&mut codes, down(c), at).unwrap());
            }
            let lost = key_input(&mut codes, up('/'), at + MS * lost_ms).unwrap();
            assert!(matches!(lost, AppInput::LostKey(_)));
            assert!(app.handle(lost).is_empty());
            let enter = KeyEvent::new(KeyCode::Enter, NONE);
            let fx = app.handle(AppInput::Key(enter, at + MS * enter_ms));
            if enter_ms == 49 {
                assert!(fx.is_empty());
                assert_eq!(app.input.text(), "abc?\n");
            } else {
                assert!(fx.contains(&AppEffect::SendOp(Op::UserInput {
                    text: "abc?".into()
                })));
            }
        }
    }

    /// A paste typed as keys, Alt codes in it: one text, its Enter sends nothing.
    #[test]
    fn a_paste_with_alt_codes_stays_one_paste() {
        let mut codes = codes(ENGLISH_AND_RUSSIAN);
        let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
        let enter = |kind| KeyEvent::new_with_kind(KeyCode::Enter, NONE, kind);
        let keys = [
            down('a'),
            up('a'),
            up('№'),
            up('—'),
            enter(KeyEventKind::Press),
            enter(KeyEventKind::Release),
            up('"'),
        ];
        let mut at = Instant::now();
        for key in keys {
            at += MS * 2;
            let effects = app.handle(key_input(&mut codes, key, at).unwrap());
            assert!(!effects.iter().any(|e| matches!(e, AppEffect::SendOp(_))));
            if key.code == KeyCode::Enter {
                assert_eq!(app.input.text(), "a№—\n");
            }
        }
        assert_eq!(app.input.text(), "a№—\n\"");
    }

    /// The keys of a paste, 1 ms apart: `§` and `—` as Alt codes, the rest as ordinary keys.
    fn paste(text: &str) -> Vec<(Duration, KeyEvent)> {
        let keys = |c| match c {
            '§' | '—' => vec![up(c)],
            _ => vec![down(c), up(c)],
        };
        text.chars().flat_map(keys).map(|key| (MS, key)).collect()
    }

    /// Opens a question about a command, types `keys` (each with the time since the one before) once
    /// it takes answers and says whether the command was allowed.
    fn allows(codes: &mut AltCodes, start: Instant, keys: &[(Duration, KeyEvent)]) -> bool {
        let mut app = App::new(AppOptions {
            width: 80,
            height: 25,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.handle(AppInput::Engine(Event::ApprovalRequested {
            request_id: 7,
            call_id: None,
            kind: ApprovalKind::Tool,
            summary: "cargo test".to_owned(),
            risk: Some(Risk::Execute),
            reason: None,
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        }));
        let mut terminal = Terminal::new(TestBackend::new(80, 25)).unwrap();
        terminal.draw(|frame| draw(&app, frame)).unwrap();
        app.handle(AppInput::Tick(start));
        let mut at = start + ANSWER_DELAY;
        let mut effects = Vec::new();
        for (gap, key) in keys {
            at += *gap;
            effects.extend(app.handle(key_input(codes, *key, at).unwrap()));
        }
        effects.extend(app.handle(AppInput::Tick(at + BURST_GAP)));
        let allow = |effect: &AppEffect| {
            matches!(
                effect,
                AppEffect::SendOp(Op::Approval {
                    decision: Decision::Allow,
                    ..
                })
            )
        };
        effects.iter().any(allow)
    }

    /// `§` has a key in some layout and is dropped, `—` is taken: neither leaves a lone `y`.
    #[test]
    fn a_paste_with_alt_codes_allows_no_command() {
        let shift_first = |gap| vec![(MS, up('a')), (gap, down('y'))];
        let cases = [
            ("typed", vec![], paste("y"), true),
            ("dropped before", vec![], paste("§y"), false),
            ("taken before", vec![], paste("—y"), false),
            ("dropped after", vec![], paste("y§"), false),
            ("taken after", vec![], paste("y—"), false),
            (
                "Shift down before the release of an earlier one",
                vec![down('—'), release('—', SHIFT)],
                paste("—y"),
                false,
            ),
            (
                "the release of an earlier one is lost",
                vec![down('—'), press('§', SHIFT)],
                paste("—y"),
                false,
            ),
            (
                "at once after Shift",
                vec![],
                shift_first(BURST_GAP - MS),
                false,
            ),
            ("later than Shift", vec![], shift_first(BURST_GAP), true),
        ];
        for (name, before, keys, expected) in cases {
            let mut codes = codes("1234567890 ABCY§");
            let start = Instant::now();
            for key in before {
                codes.take(key, start);
            }
            assert_eq!(allows(&mut codes, start, &keys), expected, "{name}");
        }
    }
}
