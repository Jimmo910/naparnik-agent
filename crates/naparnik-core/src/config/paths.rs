//! Where configuration and data live, the project root, and the environment as a parameter.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::ConfigError;

/// Name of the program's directory inside the OS config and data directories.
pub const APP_DIR: &str = "naparnik";
/// Settings file name (user and project).
pub const CONFIG_FILE: &str = "config.toml";
/// Key file name inside the user config directory.
pub const KEY_FILE: &str = "api_key";
/// Relative path, using Git separators.
pub const PROJECT_SETTINGS: &str = ".workmate/settings_naparnik.toml";
/// Legacy project settings directory.
pub const PROJECT_DIR: &str = ".naparnik";

/// Read access to environment variables; tests pass a map instead of the real environment.
pub trait EnvSource {
    fn var(&self, name: &str) -> Option<String>;
}

impl std::fmt::Debug for dyn EnvSource + '_ {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EnvSource")
    }
}

/// The process environment.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemEnv;

impl SystemEnv {
    fn raw(name: &str) -> Option<std::ffi::OsString> {
        std::env::var_os(name)
    }

    /// Presence counts, including an empty or non-Unicode value.
    pub fn is_child_command() -> bool {
        Self::raw(crate::tool::CHILD_COMMAND_VAR).is_some()
    }
}

impl EnvSource for SystemEnv {
    fn var(&self, name: &str) -> Option<String> {
        Self::raw(name)?.into_string().ok()
    }
}

impl EnvSource for HashMap<String, String> {
    fn var(&self, name: &str) -> Option<String> {
        self.get(name).cloned()
    }
}

/// The program's own directories: `<config>/naparnik` and `<data>/naparnik`.
///
/// `<config>`: Linux `~/.config` (`$XDG_CONFIG_HOME`), macOS `~/Library/Application Support`,
/// Windows `%APPDATA%`. `NAPARNIK_CONFIG_DIR` / `NAPARNIK_DATA_DIR` replace the whole
/// `.../naparnik` directory (portable installs, tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    pub config: PathBuf,
    pub data: PathBuf,
}

impl Dirs {
    /// From explicit base directories (`<config>`, `<data>`).
    pub fn from_bases(config_base: &Path, data_base: &Path) -> Self {
        Self {
            config: config_base.join(APP_DIR),
            data: data_base.join(APP_DIR),
        }
    }

    /// The real directories of this OS user, with the `NAPARNIK_*_DIR` overrides.
    pub fn system(env: &dyn EnvSource) -> Result<Self, ConfigError> {
        // Consent, the path guard and every agent's sandbox must see the same
        // directory even when --cwd or a project copy gives them a different root.
        let config_override = non_empty(env.var("NAPARNIK_CONFIG_DIR"))
            .map(std::path::absolute)
            .transpose()
            .map_err(|e| ConfigError::BadEnv {
                name: "NAPARNIK_CONFIG_DIR".to_owned(),
                message: e.to_string(),
            })?;
        let data_override = non_empty(env.var("NAPARNIK_DATA_DIR")).map(PathBuf::from);
        if let (Some(config), Some(data)) = (&config_override, &data_override) {
            return Ok(Self {
                config: config.clone(),
                data: data.clone(),
            });
        }
        let base = directories::BaseDirs::new().ok_or(ConfigError::NoHome)?;
        let defaults = Self::from_bases(base.config_dir(), base.data_dir());
        Ok(Self {
            config: config_override.unwrap_or(defaults.config),
            data: data_override.unwrap_or(defaults.data),
        })
    }

    /// `<config>/naparnik/config.toml`.
    pub fn user_config_file(&self) -> PathBuf {
        self.config.join(CONFIG_FILE)
    }

    /// The file and the path guard must agree even with a relative data directory and `--cwd`.
    pub fn budget_file(&self) -> PathBuf {
        let path = self.data.join("budget.json");
        std::path::absolute(&path).unwrap_or(path)
    }

    /// `<config>/naparnik/api_key` (written by `naparnik login`).
    pub fn default_key_file(&self) -> PathBuf {
        self.config.join(KEY_FILE)
    }

    /// `<config>/naparnik/mcp-auth`: the sign-ins to MCP servers (`/mcp login`), a file per server
    /// address.
    pub fn mcp_auth_dir(&self) -> PathBuf {
        self.config.join("mcp-auth")
    }
}

/// The nearest directory from `cwd` upwards that contains `.git` (a directory or a file, as in
/// worktrees); `cwd` itself if there is none.
pub fn find_project_root(cwd: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(cwd)
        .to_path_buf()
}

/// Preferred project settings path.
pub fn project_config_file(project_root: &Path) -> PathBuf {
    project_root.join(PROJECT_SETTINGS)
}

pub(crate) fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn dirs_from_bases() {
        let d = Dirs::from_bases(Path::new("cfg"), Path::new("dat"));
        assert_eq!(d.config, Path::new("cfg").join("naparnik"));
        assert_eq!(d.data, Path::new("dat").join("naparnik"));
        assert_eq!(
            d.user_config_file(),
            Path::new("cfg").join("naparnik").join("config.toml")
        );
        assert_eq!(
            d.default_key_file(),
            Path::new("cfg").join("naparnik").join("api_key")
        );
    }

    #[test]
    fn overrides_replace_the_app_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("c");
        let dat = tmp.path().join("d");
        let d = Dirs::system(&env(&[
            ("NAPARNIK_CONFIG_DIR", cfg.to_str().unwrap()),
            ("NAPARNIK_DATA_DIR", dat.to_str().unwrap()),
        ]))
        .unwrap();
        assert_eq!(
            d,
            Dirs {
                config: cfg,
                data: dat
            }
        );
    }

    #[test]
    fn project_root_is_the_nearest_git_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let sub = repo.join("src").join("deep");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        assert_eq!(find_project_root(&sub), repo);
        // A worktree has a `.git` file.
        let wt = tmp.path().join("wt");
        std::fs::create_dir_all(wt.join("a")).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: elsewhere").unwrap();
        assert_eq!(find_project_root(&wt.join("a")), wt);
        // No repository: the directory itself.
        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(find_project_root(&plain), plain);
        assert_eq!(project_config_file(&repo), repo.join(PROJECT_SETTINGS));
    }
}
