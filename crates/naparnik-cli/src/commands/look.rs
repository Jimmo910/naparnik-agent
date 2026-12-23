//! The look from the user's settings (`[tui] theme`, `[tui] status`) and `/theme` of both front
//! ends. A theme colours the full-screen interface; the line dialogue only lists and saves it.

use std::path::Path;

use naparnik_core::config::{self, SettingsLayer, ThemeName};
use naparnik_core::display::sanitize;
use naparnik_tui::App;
use naparnik_tui::host::HostReply;

use crate::context::Context;
use crate::text as common;

mod text;

/// Gives the TUI the chosen look. The warnings about it are put on its screen too: those printed
/// before it are hidden while it is up.
pub(super) fn apply(ctx: &Context, app: &mut App) {
    app.set_theme(ctx.config.settings.tui.theme);
    app.set_status_parts(ctx.config.settings.tui.status);
    app.set_keys(ctx.config.settings.tui.keys);
    for warning in config::ui_warnings(&ctx.config.user_file.path) {
        app.append_transcript_text(&format!("{}: {warning}", common::WARNING));
    }
}

/// Writes the theme into the user settings; the line to show, `Err`: nothing was written.
fn save(user_file: &Path, theme: ThemeName) -> Result<String, String> {
    match config::save_setting(user_file, "tui", "theme", theme.name()) {
        Ok(()) => Ok(text::saved(theme.name(), user_file)),
        Err(e) => Err(text::not_saved(&e.to_string())),
    }
}

/// The TUI's request to save the theme it shows.
pub(super) fn reply(user_file: &Path, theme: ThemeName) -> HostReply {
    match save(user_file, theme) {
        Ok(line) => HostReply::Text(line),
        Err(line) => HostReply::Error(line),
    }
}

/// The theme the user's file names now.
fn saved_theme(user_file: &Path) -> ThemeName {
    let layer = SettingsLayer::from_file(user_file).ok().flatten();
    let name = layer.and_then(|layer| layer.tui).and_then(|tui| tui.theme);
    name.as_deref()
        .and_then(ThemeName::parse)
        .unwrap_or_default()
}

/// `/theme` of the line dialogue: without a name the names and the current one, else sets it.
fn answer(user_file: &Path, arg: &str) -> String {
    if arg.is_empty() {
        return text::listed(&ThemeName::names(), saved_theme(user_file).name());
    }
    match ThemeName::parse(arg) {
        Some(theme) => save(user_file, theme).unwrap_or_else(|line| line),
        None => text::unknown(arg, &ThemeName::names()),
    }
}

/// Prints [`answer`].
pub(super) fn print(ctx: &Context, arg: &str) {
    println!("{}", sanitize(&answer(&ctx.config.user_file.path, arg)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_dialogue_lists_sets_and_refuses_themes() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        let listed = answer(&file, "");
        assert!(
            listed.contains("colorblind") && listed.contains("dark"),
            "{listed}"
        );
        assert!(!file.exists());

        std::fs::write(&file, "# mine\n").unwrap();
        answer(&file, "light");
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(written.starts_with("# mine\n"), "{written}");
        assert_eq!(saved_theme(&file), ThemeName::Light);

        let refused = answer(&file, "pink");
        assert!(
            refused.contains("pink") && refused.contains("contrast"),
            "{refused}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), written);
    }

    #[test]
    fn a_broken_file_is_said_and_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        std::fs::write(&file, "[tui\n").unwrap();
        let HostReply::Error(line) = reply(&file, ThemeName::Light) else {
            panic!("saved into a broken file");
        };
        assert!(line.contains("не изменён"), "{line}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[tui\n");
    }
}
