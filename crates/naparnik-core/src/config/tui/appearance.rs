//! The look of the terminal interface: the colour theme and the parts of the status line
//! (`[tui] theme` and `[tui] status` of the user settings). The names here are those of
//! `config.toml` and of `/theme`. An unknown name is a warning, and the default is used.

use std::path::Path;

use super::super::{Settings, SettingsLayer};
use super::keys;

mod text;

/// `[tui] theme`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ThemeName {
    /// The colours for a dark background.
    #[default]
    Dark,
    /// Readable on a white background.
    Light,
    /// Bold bright colours, nothing dim.
    Contrast,
    /// Blue and orange instead of green and red.
    Colorblind,
}

impl ThemeName {
    /// The line of `/theme` in the command table.
    pub(crate) const COMMAND_ARGS: &str = text::CMD_THEME_ARGS;
    pub(crate) const COMMAND_ABOUT: &str = text::CMD_THEME;
    pub const ALL: [Self; 4] = [Self::Dark, Self::Light, Self::Contrast, Self::Colorblind];

    pub fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Contrast => "contrast",
            Self::Colorblind => "colorblind",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim();
        Self::ALL.into_iter().find(|theme| theme.name() == name)
    }

    /// `dark, light, contrast, colorblind`.
    pub fn names() -> String {
        Self::ALL.map(Self::name).join(", ")
    }
}

/// A part of the TUI's status line that `[tui] status` chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusPart {
    Mode,
    Context,
    FiveHours,
    Week,
    Loops,
    Background,
    Trust,
    Session,
}

impl StatusPart {
    /// In the order of the line.
    pub const ALL: [Self; 8] = [
        Self::Mode,
        Self::Context,
        Self::FiveHours,
        Self::Week,
        Self::Loops,
        Self::Background,
        Self::Trust,
        Self::Session,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Mode => "mode",
            Self::Context => "context",
            Self::FiveHours => "5h",
            Self::Week => "week",
            Self::Loops => "loops",
            Self::Background => "background",
            Self::Trust => "trust",
            Self::Session => "session",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|part| part.name() == name)
    }

    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// The chosen parts; all of them by default. Their order in the line is fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusParts(u8);

impl Default for StatusParts {
    fn default() -> Self {
        StatusPart::ALL.into_iter().collect()
    }
}

impl FromIterator<StatusPart> for StatusParts {
    fn from_iter<I: IntoIterator<Item = StatusPart>>(parts: I) -> Self {
        Self(parts.into_iter().fold(0, |bits, part| bits | part.bit()))
    }
}

impl StatusParts {
    pub fn has(self, part: StatusPart) -> bool {
        self.0 & part.bit() != 0
    }

    /// `None`: one of the names is unknown.
    pub(in crate::config) fn parse(names: &[String]) -> Option<Self> {
        names.iter().map(|name| StatusPart::parse(name)).collect()
    }
}

/// The warnings about `[tui] theme` and `[tui] status` of the file at `path`.
fn warnings(layer: &SettingsLayer, path: &Path) -> Vec<String> {
    let Some(tui) = &layer.tui else {
        return Vec::new();
    };
    let at = path.display();
    let mut out = Vec::new();
    if let Some(name) = &tui.theme
        && ThemeName::parse(name).is_none()
    {
        let themes = ThemeName::names();
        out.push(format!(
            "{at}: tui.theme = \"{name}\" - {} {themes}",
            text::UNKNOWN_THEME
        ));
    }
    let unknown = tui
        .status
        .iter()
        .flatten()
        .find(|n| StatusPart::parse(n).is_none());
    if let Some(name) = unknown {
        let parts = StatusPart::ALL.map(StatusPart::name).join(", ");
        out.push(format!(
            "{at}: tui.status: \"{name}\" - {} {parts}",
            text::UNKNOWN_STATUS_PART
        ));
    }
    out
}

/// The warnings about the look in the user settings file, for a front end that shows them on its
/// own screen. A file that cannot be read has none here: the load of the settings reports it.
pub fn ui_warnings(user_file: &Path) -> Vec<String> {
    let layer = SettingsLayer::from_file(user_file).ok().flatten();
    let mut out = layer.map_or_else(Vec::new, |layer| warnings(&layer, user_file));
    out.extend(keys::read(user_file).1);
    out
}

impl SettingsLayer {
    /// The theme and the status parts of this layer over `settings`; unknown names are left out.
    pub(super) fn apply_look(&self, settings: &mut Settings) {
        let Some(tui) = &self.tui else {
            return;
        };
        if let Some(theme) = tui.theme.as_deref().and_then(ThemeName::parse) {
            settings.tui.theme = theme;
        }
        if let Some(parts) = tui.status.as_deref().and_then(StatusParts::parse) {
            settings.tui.status = parts;
        }
    }

    /// The user file's layer over `settings`, with its warnings about the look.
    pub(in crate::config) fn apply_user(
        &self,
        path: &Path,
        settings: &mut Settings,
        out: &mut Vec<String>,
    ) {
        self.apply_to(settings);
        out.extend(warnings(self, path));
        let (map, warnings) = keys::read(path);
        settings.tui.keys = map;
        out.extend(warnings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(toml: &str) -> SettingsLayer {
        SettingsLayer::parse(toml).unwrap()
    }

    fn applied(toml: &str) -> (Settings, Vec<String>) {
        let mut settings = Settings::default();
        let mut out = Vec::new();
        layer(toml).apply_user(Path::new("config.toml"), &mut settings, &mut out);
        (settings, out)
    }

    #[test]
    fn theme_and_parts_are_read_by_their_names() {
        let (settings, out) = applied("[tui]\ntheme = \"light\"\nstatus = [\"5h\", \"mode\"]\n");
        assert_eq!(settings.tui.theme, ThemeName::Light);
        let want: StatusParts = [StatusPart::Mode, StatusPart::FiveHours]
            .into_iter()
            .collect();
        assert_eq!(settings.tui.status, want);
        assert!(out.is_empty(), "{out:?}");
        for theme in ThemeName::ALL {
            assert_eq!(ThemeName::parse(theme.name()), Some(theme));
        }
        for part in StatusPart::ALL {
            assert!(Settings::default().tui.status.has(part), "{part:?}");
        }
    }

    #[test]
    fn an_empty_list_chooses_nothing() {
        let (settings, out) = applied("[tui]\nstatus = []\n");
        assert!(
            StatusPart::ALL
                .into_iter()
                .all(|p| !settings.tui.status.has(p))
        );
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn unknown_names_warn_and_leave_the_defaults() {
        let (settings, out) = applied("[tui]\ntheme = \"pink\"\nstatus = [\"mode\", \"clock\"]\n");
        assert_eq!(settings.tui, Settings::default().tui);
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(
            out[0].contains("\"pink\"") && out[0].contains("colorblind"),
            "{out:?}"
        );
        assert!(
            out[1].contains("\"clock\"") && out[1].contains("session"),
            "{out:?}"
        );
    }

    #[test]
    fn the_warnings_of_a_file_are_read_again_for_the_screen() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        assert!(ui_warnings(&file).is_empty());
        std::fs::write(&file, "[tui]\ntheme = \"pink\"\n").unwrap();
        assert_eq!(ui_warnings(&file).len(), 1);
        std::fs::write(&file, "[tui\n").unwrap();
        assert!(ui_warnings(&file).is_empty());
    }
}
