//! `[sandbox]`: the OS sandbox of commands (`run_command` and the checks after edits).
//!
//! - `mode`: `auto` (default; the sandbox when the OS has one, otherwise commands run as before
//!   with one warning per session), `required` (without a working sandbox commands are refused),
//!   `off`.
//! - `network`: commands may use the network (default `false`).
//! - `writable`: more directories commands may write to (`~` is the home directory). Only from the
//!   user file: the project file never sets it (ignored with a warning, like `base_url`).
//! - `readable`: more files and directories commands may read where they see only a part of the file
//!   system (Linux, `crate::sandbox::bwrap::view`). Only from the user file, like `writable`.
//! - `windows`: on Windows, run commands in the sandbox that restricts writing only
//!   (`crate::sandbox::windows`; default `false`: it adds entries to the access lists of the
//!   project). Only from the user file; `mode` alone does not switch it on.
//! - `env_pass`: variable names a sandboxed command still inherits although they look like
//!   credentials or sockets outside the sandbox (`crate::sandbox::is_hidden_env`). Only from the
//!   user file, like `writable`.
//!
//! An untrusted project file may only tighten: `mode` towards `required`, `network = false`.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::text;

/// `[sandbox] mode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SandboxMode {
    /// The sandbox when the OS has a working one; otherwise as without it, with a warning.
    #[default]
    Auto,
    /// Commands run only in a working sandbox.
    Required,
    /// No sandbox.
    Off,
}

impl SandboxMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Required => "required",
            Self::Off => "off",
        }
    }

    /// How much this mode lets commands do without isolation (`required` < `auto` < `off`): the
    /// ordering the "an untrusted project may only tighten" check uses.
    fn width(self) -> u8 {
        match self {
            Self::Required => 0,
            Self::Auto => 1,
            Self::Off => 2,
        }
    }

    /// Lets commands run with less isolation than `other`.
    pub fn is_wider_than(self, other: Self) -> bool {
        self.width() > other.width()
    }
}

/// Effective `[sandbox]` settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SandboxSettings {
    pub mode: SandboxMode,
    pub network: bool,
    /// Extra writable directories from the user file, as written (`~` not expanded yet; see
    /// [`expand_home`]).
    pub writable: Vec<PathBuf>,
    /// More places commands see (Linux), from the user file, as written like `writable`.
    pub readable: Vec<PathBuf>,
    /// The Windows sandbox is switched on (user file).
    pub windows: bool,
    /// Variables a sandboxed command inherits although they are hidden by default (user file).
    pub env_pass: Vec<String>,
}

/// `[sandbox]` of one layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxLayer {
    pub mode: Option<SandboxMode>,
    pub network: Option<bool>,
    #[serde(default, deserialize_with = "paths")]
    pub writable: Option<Vec<PathBuf>>,
    #[serde(default, deserialize_with = "paths")]
    pub readable: Option<Vec<PathBuf>>,
    pub windows: Option<bool>,
    pub env_pass: Option<Vec<String>>,
}

impl SandboxLayer {
    pub(crate) fn apply_to(&self, settings: &mut SandboxSettings) {
        if let Some(v) = self.mode {
            settings.mode = v;
        }
        if let Some(v) = self.network {
            settings.network = v;
        }
        if let Some(v) = self.windows {
            settings.windows = v;
        }
        if let Some(v) = &self.writable {
            settings.writable.extend(v.iter().cloned());
        }
        if let Some(v) = &self.readable {
            settings.readable.extend(v.iter().cloned());
        }
        if let Some(v) = &self.env_pass {
            for name in v {
                if !settings.env_pass.contains(name) {
                    settings.env_pass.push(name.clone());
                }
            }
        }
    }

    /// Keeps only what an untrusted project may set against the settings so far; the names of
    /// the dropped entries.
    pub(crate) fn restrict_untrusted(&mut self, current: &SandboxSettings) -> Vec<&'static str> {
        let mut dropped = Vec::new();
        if self.mode.is_some_and(|m| m.is_wider_than(current.mode)) {
            self.mode = None;
            dropped.push("sandbox.mode");
        }
        if self.network == Some(true) && !current.network {
            self.network = None;
            dropped.push("sandbox.network");
        }
        dropped
    }
}

/// Entries must be absolute or start with `~` (a relative path would depend on the directory the
/// program starts in).
fn paths<'de, D>(deserializer: D) -> Result<Option<Vec<PathBuf>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let paths = Vec::<PathBuf>::deserialize(deserializer)?;
    for path in &paths {
        if !path.is_absolute() && !path.starts_with("~") {
            return Err(serde::de::Error::custom(format!(
                "{}: {}",
                text::SANDBOX_PATH_RELATIVE,
                path.display()
            )));
        }
    }
    Ok(Some(paths))
}

/// `path` with a leading `~` replaced by `home` (`~` alone, `~/x`); other paths as they are.
/// `None` when the path starts with `~` and there is no home directory.
pub fn expand_home(path: &Path, home: Option<&Path>) -> Option<PathBuf> {
    match path.strip_prefix("~") {
        Ok(rest) => home.map(|home| home.join(rest)),
        Err(_) => Some(path.to_path_buf()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_order_and_parsing() {
        assert!(SandboxMode::Off.is_wider_than(SandboxMode::Auto));
        assert!(SandboxMode::Auto.is_wider_than(SandboxMode::Required));
        assert!(!SandboxMode::Required.is_wider_than(SandboxMode::Auto));
        assert!(!SandboxMode::Auto.is_wider_than(SandboxMode::Auto));
        let layer: SandboxLayer = toml::from_str(
            "mode = \"required\"\nnetwork = true\nwritable = [\"~/.cargo\"]\n\
                 env_pass = [\"CI_TOKEN\"]\n",
        )
        .unwrap();
        assert_eq!(layer.mode, Some(SandboxMode::Required));
        assert_eq!(layer.network, Some(true));
        assert_eq!(layer.writable, Some(vec![PathBuf::from("~/.cargo")]));
        assert_eq!(layer.env_pass, Some(vec!["CI_TOKEN".to_owned()]));
        assert!(toml::from_str::<SandboxLayer>("mode = \"maybe\"\n").is_err());
        let err = toml::from_str::<SandboxLayer>("writable = [\"cache\"]\n").unwrap_err();
        assert!(
            err.to_string().contains(text::SANDBOX_PATH_RELATIVE),
            "{err}"
        );
        let layer: SandboxLayer = toml::from_str("readable = [\"~/data\"]\n").unwrap();
        assert_eq!(layer.readable, Some(vec![PathBuf::from("~/data")]));
        let err = toml::from_str::<SandboxLayer>("readable = [\"data\"]\n").unwrap_err();
        assert!(
            err.to_string().contains(text::SANDBOX_PATH_RELATIVE),
            "{err}"
        );
    }

    #[test]
    fn home_is_expanded_only_at_the_start() {
        let home = Path::new("/home/u");
        assert_eq!(
            expand_home(Path::new("~/.cargo"), Some(home)),
            Some(PathBuf::from("/home/u/.cargo"))
        );
        assert_eq!(
            expand_home(Path::new("~"), Some(home)),
            Some(PathBuf::from("/home/u"))
        );
        assert_eq!(
            expand_home(Path::new("/opt/~x"), Some(home)),
            Some(PathBuf::from("/opt/~x"))
        );
        assert_eq!(expand_home(Path::new("~/x"), None), None);
    }
}
