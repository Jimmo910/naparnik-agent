//! `[keys]` of the user settings: own keys for the actions of the full-screen interface. One
//! table ([`KeyAction`] -> default key) is read by the interface and by its `/help`. A wrong entry
//! is a warning that names its line, and the action keeps its default key.

use std::path::Path;

use serde::Deserialize;
use toml_edit::{Document, Item};

mod text;

/// `[keys]` of one layer: any names are accepted here, [`read`] checks them and warns.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct KeysLayer {}

/// An action of the interface whose key the user may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Background,
    Mode,
    PageUp,
    PageDown,
    Top,
    Bottom,
    History,
    Editor,
    FindNext,
    FindPrev,
}

impl KeyAction {
    /// In the order of the fields of [`Keymap`].
    pub const ALL: [Self; 10] = [
        Self::Background,
        Self::Mode,
        Self::PageUp,
        Self::PageDown,
        Self::Top,
        Self::Bottom,
        Self::History,
        Self::Editor,
        Self::FindNext,
        Self::FindPrev,
    ];

    /// The name in `[keys]`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Mode => "mode",
            Self::PageUp => "page_up",
            Self::PageDown => "page_down",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::History => "history",
            Self::Editor => "editor",
            Self::FindNext => "find_next",
            Self::FindPrev => "find_prev",
        }
    }

    /// The key without `[keys]`.
    pub fn default_key(self) -> Chord {
        let plain = |key| Chord::new(false, false, false, key);
        let ctrl = |key| Chord::new(true, false, false, key);
        let shift = |key| Chord::new(false, false, true, key);
        match self {
            Self::Background => ctrl(ChordKey::Char('b')),
            Self::Mode => shift(ChordKey::Tab),
            Self::PageUp => plain(ChordKey::PageUp),
            Self::PageDown => plain(ChordKey::PageDown),
            Self::Top => ctrl(ChordKey::Home),
            Self::Bottom => ctrl(ChordKey::End),
            Self::History => ctrl(ChordKey::Char('r')),
            Self::Editor => ctrl(ChordKey::Char('g')),
            Self::FindNext => plain(ChordKey::F(3)),
            Self::FindPrev => shift(ChordKey::F(3)),
        }
    }
}

/// The key of a [`Chord`] without its modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordKey {
    /// A lower-case Latin letter or a digit.
    Char(char),
    F(u8),
    Tab,
    PageUp,
    PageDown,
    Home,
    End,
}

/// A key with its modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: ChordKey,
}

/// Why a value of `[keys]` is not a key of an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refused {
    Unreadable,
    Forbidden,
}

impl Chord {
    pub fn new(ctrl: bool, alt: bool, shift: bool, key: ChordKey) -> Self {
        Self {
            ctrl,
            alt,
            shift,
            key,
        }
    }

    /// `Ctrl+R`, `Alt+P`, `F5`, `Shift+Tab`.
    pub fn label(self) -> String {
        let mut out = String::new();
        for (on, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
        ] {
            if on {
                out.push_str(name);
            }
        }
        match self.key {
            ChordKey::Char(c) => out.push(c.to_ascii_uppercase()),
            ChordKey::F(n) => out.push_str(&format!("F{n}")),
            ChordKey::Tab => out.push_str("Tab"),
            ChordKey::PageUp => out.push_str("PageUp"),
            ChordKey::PageDown => out.push_str("PageDown"),
            ChordKey::Home => out.push_str("Home"),
            ChordKey::End => out.push_str("End"),
        }
        out
    }

    /// `ctrl+r`, `alt+p`, `f5` (any case).
    fn parse(value: &str) -> Result<Self, Refused> {
        let value = value.trim().to_ascii_lowercase();
        let (modifiers, name) = match value.rsplit_once('+') {
            Some((modifiers, name)) => (Some(modifiers), name),
            None => (None, value.as_str()),
        };
        let mut chord = Self::new(false, false, false, parse_key(name)?);
        for modifier in modifiers.into_iter().flat_map(|m| m.split('+')) {
            let flag = match modifier {
                "ctrl" => &mut chord.ctrl,
                "alt" => &mut chord.alt,
                "shift" => &mut chord.shift,
                _ => return Err(Refused::Unreadable),
            };
            if std::mem::replace(flag, true) {
                return Err(Refused::Unreadable);
            }
        }
        Ok(chord)
    }

    /// Keys a terminal cannot tell from others, plain characters, and the keys that stay.
    fn may_belong_to(self, action: KeyAction) -> bool {
        match self.key {
            // Ctrl+Alt is AltGr; Ctrl+H, I, J, M arrive as Backspace, Tab and Enter, and without
            // the extended protocol some Ctrl+digits arrive as Esc or Backspace.
            ChordKey::Char(c) => {
                let taken = c.is_ascii_digit() || matches!(c, 'c' | 'd' | 'h' | 'i' | 'j' | 'm');
                !self.shift && self.ctrl != self.alt && !(self.ctrl && taken)
            }
            ChordKey::Tab => self == action.default_key(),
            _ => true,
        }
    }
}

fn parse_key(name: &str) -> Result<ChordKey, Refused> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next())
        && c.is_ascii_alphanumeric()
    {
        return Ok(ChordKey::Char(c));
    }
    let function = name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok());
    if let Some(n) = function.filter(|n| (1..=12).contains(n)) {
        return Ok(ChordKey::F(n));
    }
    match name {
        "tab" => Ok(ChordKey::Tab),
        "pageup" => Ok(ChordKey::PageUp),
        "pagedown" => Ok(ChordKey::PageDown),
        "home" => Ok(ChordKey::Home),
        "end" => Ok(ChordKey::End),
        "enter" | "esc" | "up" | "down" | "left" | "right" | "backspace" => Err(Refused::Forbidden),
        _ => Err(Refused::Unreadable),
    }
}

/// The keys in force: one for every action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keymap([Chord; KeyAction::ALL.len()]);

impl Default for Keymap {
    fn default() -> Self {
        Self(KeyAction::ALL.map(KeyAction::default_key))
    }
}

impl Keymap {
    pub fn key(&self, action: KeyAction) -> Chord {
        self.0
            .get(action as usize)
            .copied()
            .unwrap_or_else(|| action.default_key())
    }

    pub fn action_of(&self, chord: Chord) -> Option<KeyAction> {
        KeyAction::ALL.into_iter().find(|&a| self.key(a) == chord)
    }

    fn set(&mut self, action: KeyAction, chord: Chord) {
        if let Some(slot) = self.0.get_mut(action as usize) {
            *slot = chord;
        }
    }
}

/// An accepted entry of `[keys]`.
#[derive(Debug, Clone, Copy)]
struct Own {
    line: usize,
    action: KeyAction,
    chord: Chord,
}

/// The `[keys]` of the user file at `path`: the keys in force and the warnings. A file that cannot
/// be read gives the defaults: the load of the settings reports it.
pub fn read(path: &Path) -> (Keymap, Vec<String>) {
    let raw = std::fs::read_to_string(path).unwrap_or_default();
    let (map, warnings) = parse(&raw);
    let at = path.display();
    let warnings = warnings
        .into_iter()
        .map(|(line, warning)| {
            format!(
                "{at}, {} {line}: {warning}; {}",
                text::LINE,
                text::DEFAULT_STAYS
            )
        })
        .collect();
    (map, warnings)
}

fn parse(raw: &str) -> (Keymap, Vec<(usize, String)>) {
    let mut warnings = Vec::new();
    let mut own = Vec::new();
    if let Ok(doc) = Document::parse(raw)
        && let Some(table) = doc.get("keys").and_then(Item::as_table_like)
    {
        for (name, item) in table.iter() {
            let start = item.span().map_or(0, |span| span.start.min(raw.len()));
            let line = raw.get(..start).unwrap_or_default().matches('\n').count() + 1;
            match entry(name, item) {
                Ok((action, chord)) => own.push(Own {
                    line,
                    action,
                    chord,
                }),
                Err(warning) => warnings.push((line, warning)),
            }
        }
    }
    own.sort_by_key(|o| o.line);
    let map = without_conflicts(own, &mut warnings);
    warnings.sort_by_key(|w| w.0);
    (map, warnings)
}

fn entry(name: &str, item: &Item) -> Result<(KeyAction, Chord), String> {
    let Some(action) = KeyAction::ALL.into_iter().find(|a| a.name() == name) else {
        let names = KeyAction::ALL.map(KeyAction::name).join(", ");
        return Err(format!("keys.{name} - {} {names}", text::UNKNOWN_ACTION));
    };
    let chord = item.as_str().ok_or(Refused::Unreadable);
    let chord = chord.and_then(Chord::parse).and_then(|chord| {
        if chord.may_belong_to(action) {
            Ok(chord)
        } else {
            Err(Refused::Forbidden)
        }
    });
    match chord {
        Ok(chord) => Ok((action, chord)),
        Err(Refused::Unreadable) => Err(format!("keys.{name} - {}", text::UNREADABLE)),
        Err(Refused::Forbidden) => Err(format!("keys.{name} - {}", text::FORBIDDEN)),
    }
}

/// The defaults with the own keys over them. While two actions have one key, one own entry is
/// dropped: the later one in the file, or the one that took a default key.
fn without_conflicts(mut own: Vec<Own>, warnings: &mut Vec<(usize, String)>) -> Keymap {
    loop {
        let mut map = Keymap::default();
        for o in &own {
            map.set(o.action, o.chord);
        }
        let clash = own.iter().enumerate().rev().find_map(|(index, o)| {
            let other = KeyAction::ALL
                .into_iter()
                .find(|&a| a != o.action && map.key(a) == o.chord)?;
            Some((index, other))
        });
        let Some((index, other)) = clash else {
            return map;
        };
        let dropped = own.remove(index);
        warnings.push((
            dropped.line,
            format!(
                "keys.{} - {} {}",
                dropped.action.name(),
                text::TAKEN,
                other.name()
            ),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(value: &str) -> Chord {
        Chord::parse(value).unwrap()
    }

    #[test]
    fn own_keys_replace_the_defaults() {
        let (map, warnings) =
            parse("[keys]\neditor = \"alt+p\"\nbackground = \"ctrl+g\"\npage_up = \"F5\"\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(map.key(KeyAction::Editor), chord("alt+p"));
        assert_eq!(map.key(KeyAction::Background), chord("ctrl+g"));
        assert_eq!(map.key(KeyAction::PageUp).label(), "F5");
        assert_eq!(map.action_of(chord("ctrl+b")), None);
        // Two actions may swap their keys, and a default may be written out.
        let (map, warnings) =
            parse("keys = { editor = \"ctrl+b\", background = \"ctrl+g\", mode = \"shift+tab\" }");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(map.action_of(chord("ctrl+b")), Some(KeyAction::Editor));
    }

    #[test]
    fn a_conflict_names_the_line_and_keeps_the_default() {
        let (map, warnings) = parse("[keys]\neditor = \"f5\"\nhistory = \"f5\"\n");
        assert_eq!(map.key(KeyAction::Editor), chord("f5"));
        assert_eq!(map.key(KeyAction::History), chord("ctrl+r"));
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].0 == 3 && warnings[0].1.contains("editor"));
        // With a default one.
        let (map, warnings) = parse("[keys]\n\neditor = \"ctrl+r\"\n");
        assert_eq!(map, Keymap::default());
        assert!(warnings[0].0 == 3 && warnings[0].1.contains("history"));
        // A dropped entry frees nothing that another one counted on.
        let text = "[keys]\neditor = \"ctrl+r\"\nbackground = \"ctrl+g\"\n";
        let (map, warnings) = parse(text);
        assert_eq!(map, Keymap::default());
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    #[test]
    fn unknown_unreadable_and_forbidden_entries_are_warnings() {
        let (map, warnings) = parse("[keys]\nsubmit = \"f5\"\neditor = 5\nhistory = \"ctrl+\"\n");
        assert_eq!(map, Keymap::default());
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings[0].0 == 2 && warnings[0].1.contains("page_up"));
        for value in [
            "enter",
            "esc",
            "tab",
            "shift+tab",
            "up",
            "shift+down",
            "backspace",
            "p",
            "shift+p",
            "ctrl+c",
            "ctrl+d",
            "ctrl+shift+c",
            "ctrl+i",
            "ctrl+alt+p",
            "ctrl+0",
            "ctrl+3",
            "ctrl+8",
        ] {
            let (map, warnings) = parse(&format!("[keys]\neditor = \"{value}\"\n"));
            assert_eq!(map, Keymap::default(), "{value}");
            assert_eq!(warnings.len(), 1, "{value}: {warnings:?}");
        }
    }

    #[test]
    fn a_digit_is_a_key_with_alt() {
        let (map, warnings) = parse("[keys]\neditor = \"alt+3\"\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(map.key(KeyAction::Editor), chord("alt+3"));
    }

    #[test]
    fn a_file_that_is_absent_or_broken_gives_the_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        assert_eq!(read(&file), (Keymap::default(), Vec::new()));
        std::fs::write(&file, "[keys\n").unwrap();
        assert_eq!(read(&file), (Keymap::default(), Vec::new()));
        std::fs::write(&file, "[keys]\neditor = \"x\"\n").unwrap();
        assert!(read(&file).1[0].contains("config.toml"));
    }
}
