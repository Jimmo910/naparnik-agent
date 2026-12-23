//! `[workmate]`: the `.workmate` directories of the EDT Naparnik plugin (`crate::workmate`).
//! A user setting: the project file may not set it (ignored with a warning, like `base_url`).

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The variable that names the workspace directory (the one that contains `.workmate`).
pub const WORKMATE_WORKSPACE_ENV: &str = "NAPARNIK_WORKMATE_WORKSPACE";
/// The variable that names the directory of the user level (the one that contains `.workmate`)
/// instead of the home directory: tests (which must never read the real home on any OS; on
/// Windows the home comes from the profile, not from `HOME`/`USERPROFILE`) and users who keep
/// the user level elsewhere.
pub const WORKMATE_HOME_ENV: &str = "NAPARNIK_WORKMATE_HOME";

/// `[workmate]`: whether the `.workmate` directories are read, and the workspace level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkmateSettings {
    /// `false`: no `.workmate` directory is read at all (`AGENTS.md` still is).
    pub enabled: bool,
    /// The directory that contains the workspace `.workmate` (`--workmate-workspace`,
    /// `NAPARNIK_WORKMATE_WORKSPACE`, `[workmate] workspace`); `None`: no workspace level.
    pub workspace: Option<PathBuf>,
    /// The directory that contains the user's `.workmate` (`NAPARNIK_WORKMATE_HOME` only);
    /// `None`: the home directory.
    pub home: Option<PathBuf>,
}

impl Default for WorkmateSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            workspace: None,
            home: None,
        }
    }
}

/// `[workmate]` of one layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkmateLayer {
    pub enabled: Option<bool>,
    pub workspace: Option<PathBuf>,
    /// Only from the environment ([`WORKMATE_HOME_ENV`]): no settings file key.
    #[serde(skip)]
    pub home: Option<PathBuf>,
}

impl WorkmateLayer {
    pub(super) fn apply(&self, settings: &mut WorkmateSettings) {
        if let Some(v) = self.enabled {
            settings.enabled = v;
        }
        if let Some(v) = &self.workspace {
            settings.workspace = Some(v.clone());
        }
        if let Some(v) = &self.home {
            settings.home = Some(v.clone());
        }
    }

    /// The layer of the environment: the workspace and the user level's directory (`get`: the
    /// value of a variable, empty ones count as unset).
    pub(super) fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Option<Self> {
        let workspace = get(WORKMATE_WORKSPACE_ENV).map(PathBuf::from);
        let home = get(WORKMATE_HOME_ENV).map(PathBuf::from);
        (workspace.is_some() || home.is_some()).then_some(Self {
            enabled: None,
            workspace,
            home,
        })
    }

    /// The command-line layer: `--workmate-workspace DIR`.
    pub fn workspace(dir: &Path) -> Self {
        Self {
            enabled: None,
            workspace: Some(dir.to_path_buf()),
            home: None,
        }
    }
}
