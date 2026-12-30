//! `/config`: the settings as a list, and the few that may be changed from the program. What may
//! be changed is the explicit list [`SETTINGS`]: nothing about permissions, the sandbox, trust,
//! hooks, MCP servers, the network, the limits of the key or addresses belongs there. Values of
//! the other settings are not shown, so the key of the API never is.

use std::ops::RangeInclusive;
use std::path::Path;

use toml_edit::{Array, Value};

use super::{
    DEFAULT_REPLY_LANGUAGE, Notify, ReplyLanguage, Settings, SettingsLayer, StatusPart,
    StatusParts, ThemeName, persist, project,
};

mod text;

/// Where the settings come from.
#[derive(Debug, Clone, Copy)]
pub struct ConfigFiles<'a> {
    pub user: &'a Path,
    /// The project file the loader read; `None`: none, or one it ignored (a link).
    pub project: Option<&'a Path>,
    pub project_trusted: bool,
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigRow {
    /// The name `/config NAME VALUE` takes.
    pub name: String,
    pub line: String,
    /// The value after the one in force, for a changeable setting.
    pub next: Option<String>,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Theme,
    Notify,
    Bool,
    Part(StatusPart),
    Language,
    Share,
}

/// A setting `/config` may change.
#[derive(Debug, Clone, Copy)]
struct Setting {
    table: &'static str,
    key: &'static str,
    kind: Kind,
    /// The running program keeps the old value.
    restart: bool,
}

const fn setting(table: &'static str, key: &'static str, kind: Kind, restart: bool) -> Setting {
    Setting {
        table,
        key,
        kind,
        restart,
    }
}

const SETTINGS: [Setting; 7] = [
    setting("tui", "theme", Kind::Theme, false),
    setting("tui", "notify", Kind::Notify, true),
    setting("tui", "mouse", Kind::Bool, true),
    setting("tui", "history", Kind::Bool, true),
    setting("model", "reply_language", Kind::Language, true),
    setting("compact", "auto", Kind::Bool, true),
    setting("compact", "auto_threshold", Kind::Share, true),
];

/// The values `/config` takes for `compact.auto_threshold`: a tiny share would compact before
/// almost every message and use up the limit of the key. The file takes a wider range.
const SHARES: RangeInclusive<f64> = 0.5..=1.0;

/// Shown with no value and never written.
const FILE_ONLY: [&str; 20] = [
    "mode",
    "permissions",
    "sandbox",
    "trusted_projects",
    "hooks",
    "checks",
    "mcp_servers",
    "server_tools",
    "base_url",
    "api_key_file",
    "account",
    "budget",
    "loop",
    "onec",
    "sessions",
    "workmate",
    "keys",
    "programming_language",
    "ui_language",
    "script_language",
];

/// Every changeable setting: the parts of the status line are one switch each.
fn all() -> impl Iterator<Item = Setting> {
    let parts = StatusPart::ALL.map(|p| setting("tui", "status", Kind::Part(p), false));
    SETTINGS.into_iter().chain(parts)
}

impl Setting {
    fn name(self) -> String {
        match self.kind {
            Kind::Part(part) => format!("{}.{}.{}", self.table, self.key, part.name()),
            _ => format!("{}.{}", self.table, self.key),
        }
    }

    /// The value `layer` sets, as `/config` writes it.
    fn read(self, layer: &SettingsLayer) -> Option<String> {
        let tui = layer.tui.as_ref();
        let flag = |v: Option<bool>| v.map(|v| v.to_string());
        match self.kind {
            Kind::Theme => tui?.theme.clone().filter(|t| ThemeName::parse(t).is_some()),
            Kind::Notify => tui?.notify.map(|n| notify_name(n).to_owned()),
            Kind::Bool => match self.key {
                "mouse" => flag(tui?.mouse),
                "history" => flag(tui?.history),
                _ => flag(layer.compact.as_ref()?.auto),
            },
            // A list with an unknown name is not in force: the loader ignores it whole.
            Kind::Part(part) => {
                let parts = StatusParts::parse(tui?.status.as_deref()?)?;
                Some(parts.has(part).to_string())
            }
            Kind::Language => {
                let language = layer.model.as_ref()?.reply_language.as_ref()?;
                Some(language_name(language).to_owned())
            }
            Kind::Share => {
                let share = layer.compact.as_ref()?.auto_threshold?;
                Some(share.get().to_string())
            }
        }
    }

    fn default_value(self) -> String {
        match self.kind {
            Kind::Theme => ThemeName::default().name().to_owned(),
            Kind::Notify => notify_name(Notify::default()).to_owned(),
            Kind::Bool | Kind::Part(_) => true.to_string(),
            Kind::Language => DEFAULT_REPLY_LANGUAGE.to_owned(),
            Kind::Share => Settings::default().compact.auto_threshold.get().to_string(),
        }
    }

    /// The values the list walks through.
    fn choices(self) -> Vec<String> {
        let fixed: &[&str] = match self.kind {
            Kind::Theme => return ThemeName::ALL.map(|t| t.name().to_owned()).to_vec(),
            Kind::Notify => &["auto", "bell", "off"],
            Kind::Bool | Kind::Part(_) => &["true", "false"],
            Kind::Language => &["auto", "detect", "off", "Russian", "English"],
            Kind::Share => &["0.7", "0.8", "0.9"],
        };
        fixed.iter().map(|v| (*v).to_owned()).collect()
    }

    /// What the refusal of a value says to give instead.
    fn expected(self) -> String {
        if matches!(self.kind, Kind::Share) {
            return text::SHARE_LIMITS.to_owned();
        }
        format!("{} {}", text::EXPECTED, self.choices().join(", "))
    }

    fn after(self, now: &str) -> Option<String> {
        let choices = self.choices();
        let at = choices.iter().position(|c| c == now);
        let next = at.map_or(0, |i| (i + 1) % choices.len());
        choices.into_iter().nth(next)
    }

    /// A validated value for the setting or the individual status switch.
    fn value(self, value: &str) -> Option<Value> {
        match self.kind {
            Kind::Theme => ThemeName::parse(value).map(|t| t.name().into()),
            Kind::Notify => self
                .choices()
                .iter()
                .any(|c| c == value)
                .then(|| value.into()),
            Kind::Bool | Kind::Part(_) => value.parse::<bool>().ok().map(Value::from),
            Kind::Language => {
                let language = ReplyLanguage::parse(value).ok()?;
                Some(language_name(&language).into())
            }
            Kind::Share => {
                let share = value.parse::<f64>().ok()?;
                SHARES.contains(&share).then(|| share.into())
            }
        }
    }
}

fn notify_name(notify: Notify) -> &'static str {
    match notify {
        Notify::Auto => "auto",
        Notify::Bell => "bell",
        Notify::Off => "off",
    }
}

fn language_name(language: &ReplyLanguage) -> &str {
    match language {
        ReplyLanguage::Auto => "auto",
        ReplyLanguage::Detect => "detect",
        ReplyLanguage::Off => "off",
        ReplyLanguage::Named(name) => name,
    }
}

/// The user's layer and what of the project's one is in force.
struct Layers {
    user: SettingsLayer,
    project: SettingsLayer,
}

impl Layers {
    fn read(files: ConfigFiles<'_>) -> Self {
        let layer = |path| {
            SettingsLayer::from_file(path)
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let user = layer(files.user);
        let mut project = files.project.map(layer).unwrap_or_default();
        let mut current = Settings::default();
        user.apply_to(&mut current);
        project::take_user_only(&mut project, &current);
        if !files.project_trusted {
            project.restrict_untrusted(&current);
        }
        Self { user, project }
    }

    /// The value in force and where it is from.
    fn value(&self, setting: Setting) -> (String, &'static str) {
        if let Some(v) = setting.read(&self.project) {
            (v, text::PROJECT)
        } else if let Some(v) = setting.read(&self.user) {
            (v, text::USER)
        } else {
            (setting.default_value(), text::DEFAULT)
        }
    }
}

/// As in the loader, a missing or invalid list means all parts.
fn switch_part(old: Option<&mut Value>, part: StatusPart, on: bool) -> Option<Value> {
    let names = StatusPart::ALL.map(StatusPart::name);
    let name = part.name();
    let Some(parts) = old.and_then(Value::as_array_mut) else {
        let defaults = names.into_iter().filter(|&n| on || n != name);
        return Some(Value::Array(defaults.collect()));
    };
    let mut restore_defaults = false;
    for i in (0..parts.len()).rev() {
        let item = parts.get(i).and_then(Value::as_str);
        let unknown = item.is_none_or(|n| !names.contains(&n));
        if unknown || (!on && item == Some(name)) {
            restore_defaults |= unknown;
            remove_part(parts, i);
        }
    }
    for n in names {
        let add = if n == name { on } else { restore_defaults };
        if add && !parts.iter().any(|item| item.as_str() == Some(n)) {
            append_part(parts, n);
        }
    }
    None
}

fn append_part(parts: &mut Array, name: &str) {
    let last = parts.get(parts.len().saturating_sub(1));
    let indent = last.and_then(|item| item.decor().prefix()?.as_str()?.rsplit_once('\n'));
    let Some((_, indent)) = indent else {
        parts.push(name);
        return;
    };
    let mut entry = Value::from(name);
    let tail = parts.trailing().as_str().unwrap_or_default();
    if let Some((line, rest)) = tail.split_once('\n') {
        entry.decor_mut().set_prefix(format!("{line}\n{indent}"));
        parts.set_trailing(format!("\n{rest}"));
    } else {
        entry.decor_mut().set_prefix(format!("\n{indent}"));
    }
    parts.push_formatted(entry);
}

/// A comment after a comma belongs to the following value in toml_edit.
fn remove_part(parts: &mut Array, index: usize) {
    let item = parts.remove(index);
    if parts.is_empty() {
        parts.set_trailing_comma(false);
    }
    let decor = item.decor();
    let mut comments = String::new();
    for raw in [decor.prefix(), decor.suffix()].into_iter().flatten() {
        if let Some(s) = raw.as_str().filter(|s| s.contains('#')) {
            comments.push_str(s.trim_end());
            comments.push('\n');
        }
    }
    if comments.is_empty() {
        return;
    }
    if let Some(next) = parts.get_mut(index) {
        let prefix = next
            .decor()
            .prefix()
            .and_then(|p| p.as_str())
            .unwrap_or_default();
        comments.push_str(prefix.strip_prefix('\n').unwrap_or(prefix));
        next.decor_mut().set_prefix(comments);
    } else {
        let tail = parts.trailing().as_str().unwrap_or_default();
        comments.push_str(tail.strip_prefix('\n').unwrap_or(tail));
        parts.set_trailing(comments);
    }
}

/// The list: the changeable settings with value and source, then those of the file alone.
pub fn config_rows(files: ConfigFiles<'_>) -> Vec<ConfigRow> {
    let layers = Layers::read(files);
    let changeable = all().map(|setting| {
        let (value, source) = layers.value(setting);
        let name = setting.name();
        ConfigRow {
            line: format!("{name} = {value} ({source})"),
            next: setting.after(&value),
            name,
        }
    });
    let fixed = FILE_ONLY.into_iter().map(|name| ConfigRow {
        name: name.to_owned(),
        line: format!("{name} - {}: {}", text::FILE_ONLY, files.user.display()),
        next: None,
    });
    changeable.chain(fixed).collect()
}

/// Sets `name` in the user's file; the line to show, `Err`: nothing was written.
pub fn config_set(files: ConfigFiles<'_>, name: &str, value: &str) -> Result<String, String> {
    let Some(setting) = all().find(|s| s.name() == name) else {
        let section = name.split('.').next().unwrap_or(name);
        return Err(if FILE_ONLY.contains(&section) {
            format!("{name} - {}: {}", text::FILE_ONLY, files.user.display())
        } else {
            format!("{} {name}", text::UNKNOWN)
        });
    };
    let new = setting
        .value(value)
        .ok_or_else(|| format!("{} {name}. {}", text::BAD_VALUE, setting.expected()))?;
    persist::edit_setting(files.user, setting.table, setting.key, |old| {
        match (setting.kind, new.as_bool()) {
            (Kind::Part(part), Some(on)) => switch_part(old, part, on),
            _ => Some(new),
        }
    })
    .map_err(|e| format!("{} {e}", text::NOT_SAVED))?;
    let mut line = format!(
        "{} {name} = {value} ({})",
        text::SAVED,
        files.user.display()
    );
    let (in_force, source) = Layers::read(files).value(setting);
    if source == text::PROJECT {
        line.push_str(&format!("; {} {in_force}", text::OVERRIDDEN));
    } else if setting.restart {
        line.push_str(&format!("; {}", text::RESTART));
    }
    Ok(line)
}

#[cfg(test)]
mod tests;
