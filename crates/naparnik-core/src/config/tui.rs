//! `[tui]`: the terminal interface. A user setting: the project file may not set it.

use serde::Deserialize;

use super::{Settings, SettingsLayer};

mod appearance;
mod keys;

pub use appearance::{StatusPart, StatusParts, ThemeName, ui_warnings};
pub use keys::{Chord, ChordKey, KeyAction, Keymap, KeysLayer, read as read_keys};

/// `[tui]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TuiSettings {
    /// The TUI takes the mouse at the start (`/mouse` switches it for the session); `false`: the
    /// mouse stays with the terminal.
    pub mouse: bool,
    /// The sent messages are kept between sessions ([`crate::input_history`]).
    pub history: bool,
    /// How the user is called back to an unfocused window.
    pub notify: Notify,
    /// The colours (`/theme`).
    pub theme: ThemeName,
    /// The parts of the status line.
    pub status: StatusParts,
    /// The keys of the actions (`[keys]`).
    pub keys: Keymap,
}

/// `[tui] notify`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Notify {
    /// A notification where the terminal is known to show one, else the bell.
    #[default]
    Auto,
    /// The bell only.
    Bell,
    Off,
}

impl Default for TuiSettings {
    fn default() -> Self {
        Self {
            mouse: true,
            history: true,
            notify: Notify::default(),
            theme: ThemeName::default(),
            status: StatusParts::default(),
            keys: Keymap::default(),
        }
    }
}

/// `[tui]` of one layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TuiLayer {
    pub mouse: Option<bool>,
    pub history: Option<bool>,
    pub notify: Option<Notify>,
    /// A name of [`ThemeName`]; an unknown one is a warning, not an error of the file.
    pub theme: Option<String>,
    /// Names of [`StatusPart`].
    pub status: Option<Vec<String>>,
}

impl SettingsLayer {
    /// The sections a project file never sets: it is stripped of them before.
    pub(super) fn apply_user_only(&self, settings: &mut Settings) {
        if let Some(v) = &self.account {
            settings.account.clone_from(v);
        }
        if let Some(v) = self.sessions.as_ref().and_then(|s| s.keep_days) {
            settings.sessions.keep_days = v;
        }
        if let Some(v) = self.tui.as_ref().and_then(|t| t.mouse) {
            settings.tui.mouse = v;
        }
        if let Some(v) = self.tui.as_ref().and_then(|t| t.history) {
            settings.tui.history = v;
        }
        if let Some(v) = self.tui.as_ref().and_then(|t| t.notify) {
            settings.tui.notify = v;
        }
        self.apply_look(settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_is_auto_bell_or_off() {
        assert_eq!(Settings::default().tui.notify, Notify::Auto);
        for (value, want) in [
            ("auto", Notify::Auto),
            ("bell", Notify::Bell),
            ("off", Notify::Off),
        ] {
            let layer = SettingsLayer::parse(&format!("[tui]\nnotify = \"{value}\"\n")).unwrap();
            let mut settings = Settings::default();
            layer.apply_user_only(&mut settings);
            assert_eq!(settings.tui.notify, want, "{value}");
        }
        assert!(SettingsLayer::parse("[tui]\nnotify = \"loud\"\n").is_err());
    }
}
