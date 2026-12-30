//! What a project's settings file may not set.

use std::path::{Path, PathBuf};

use super::{
    CONFIG_FILE, CheckOrigin, ConfigError, Hook, PROJECT_DIR, PROJECT_SETTINGS, Settings,
    SettingsLayer, project_config_file, text,
};

/// Takes the keys only the user's settings may set out of a project layer; their names, in
/// order (each one is a warning). `current`: the settings before the project layer.
pub(super) fn take_user_only(layer: &mut SettingsLayer, current: &Settings) -> Vec<&'static str> {
    [
        ("base_url", layer.base_url.take().is_some()),
        ("api_key_file", layer.api_key_file.take().is_some()),
        ("account", layer.account.take().is_some()),
        ("trusted_projects", layer.trusted_projects.take().is_some()),
        ("workmate", layer.workmate.take().is_some()),
        (
            "sessions.keep_days",
            layer.sessions.take().is_some_and(|s| s.keep_days.is_some()),
        ),
        (
            "permissions.skip_all_confirmations",
            layer
                .permissions
                .as_mut()
                .is_some_and(|p| p.skip_all_confirmations.take().is_some()),
        ),
        (
            "sandbox.writable",
            layer
                .sandbox
                .as_mut()
                .is_some_and(|s| s.writable.take().is_some()),
        ),
        (
            "sandbox.readable",
            layer
                .sandbox
                .as_mut()
                .is_some_and(|s| s.readable.take().is_some()),
        ),
        (
            "sandbox.windows",
            layer
                .sandbox
                .as_mut()
                .is_some_and(|s| s.windows.take().is_some()),
        ),
        (
            "sandbox.env_pass",
            layer
                .sandbox
                .as_mut()
                .is_some_and(|s| s.env_pass.take().is_some()),
        ),
        (
            "onec.support",
            layer
                .onec
                .as_mut()
                .is_some_and(|onec| onec.drop_weaker(current.onec)),
        ),
        ("tui", layer.tui.take().is_some()),
        ("keys", layer.keys.take().is_some()),
    ]
    .into_iter()
    .filter_map(|(name, was_set)| was_set.then_some(name))
    .collect()
}

/// The warning about the entry `name` of [`take_user_only`] in the project file `path`.
pub(super) fn ignored(path: &Path, name: &str) -> String {
    let why = if name == "onec.support" {
        crate::onec::support::text::PROJECT_WEAKER
    } else {
        text::PROJECT_KEY_IGNORED
    };
    format!("{}: {name} - {why}", path.display())
}

/// Marks the checks and hooks of a project layer as the project's.
pub(super) fn set_origin(layer: &mut SettingsLayer) {
    for check in layer.checks.iter_mut().flatten() {
        check.origin = CheckOrigin::Project;
    }
    for hook in layer.hooks.iter_mut().flatten() {
        hook.origin = CheckOrigin::Project;
    }
}

/// What trusting the project would start, one line each (raw text).
#[derive(Default)]
pub(super) struct Untrusted {
    pub(super) servers: Vec<String>,
    pub(super) checks: Vec<String>,
    pub(super) hooks: Vec<String>,
}

impl Untrusted {
    pub(super) fn of(layer: &SettingsLayer) -> Self {
        let servers = layer.mcp_servers.iter().flatten();
        let checks = layer.checks.iter().flatten();
        Self {
            servers: servers
                .flat_map(|(name, server)| {
                    let variables = server.describe_variables(name);
                    std::iter::once(server.describe(name)).chain(variables)
                })
                .collect(),
            checks: checks.map(|check| check.command.join(" ")).collect(),
            hooks: layer.hooks.iter().flatten().map(Hook::describe).collect(),
        }
    }
}

/// Where the project settings were read from: a part of the pin (`ProjectPin::source`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Workmate,
    Legacy,
    /// The old file under a link in place of the new one. Answers given for the old file alone
    /// do not count: a command could make the link to bring them back.
    LegacyUnderLink,
    Absent,
}

impl Source {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Workmate => "workmate",
            Self::Legacy => "legacy",
            Self::LegacyUnderLink => LEGACY_UNDER_LINK,
            Self::Absent => "absent",
        }
    }
}

pub(super) const LEGACY_UNDER_LINK: &str = "legacy-under-link";

/// What is at a settings path.
enum Found {
    File,
    /// This link, to the directory or to the file.
    Link(PathBuf),
    Nothing,
}

/// The settings file to read. A link in place of it or of its directory counts as no file, with
/// one warning; the old file still restricts then ([`Source::LegacyUnderLink`]).
pub(super) fn select(
    root: &Path,
    warnings: &mut Vec<String>,
) -> Result<(PathBuf, Source), ConfigError> {
    let new = project_config_file(root);
    let old = root.join(PROJECT_DIR).join(CONFIG_FILE);
    let found = look(&new)?;
    if matches!(found, Found::File) {
        if old.symlink_metadata().is_ok() {
            warnings.push(text::both_project_files(PROJECT_SETTINGS));
        }
        return Ok((new, Source::Workmate));
    }
    let (path, source, link) = match (found, look(&old)?) {
        (Found::Link(link), Found::File) => (old, Source::LegacyUnderLink, Some(link)),
        (_, Found::File) => {
            warnings.push(text::legacy_project_file(PROJECT_SETTINGS));
            (old, Source::Legacy, None)
        }
        (Found::Link(link), _) | (_, Found::Link(link)) => (new, Source::Absent, Some(link)),
        _ => (new, Source::Absent, None),
    };
    warnings.extend(link.map(|link| text::linked_project_settings(&link)));
    Ok((path, source))
}

/// Looks at the directory of `file`, then at `file`, without following links (a junction is a
/// link too).
fn look(file: &Path) -> Result<Found, ConfigError> {
    for path in file.parent().into_iter().chain([file]) {
        let error = |message: String| ConfigError::Read {
            path: path.to_owned(),
            message,
        };
        match path.symlink_metadata() {
            Ok(m) if m.is_symlink() => return Ok(Found::Link(path.to_owned())),
            Ok(m) if (path == file && m.is_file()) || (path != file && m.is_dir()) => (),
            Ok(_) => return Err(error(text::PERSIST_NOT_REGULAR.into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Found::Nothing),
            Err(e) => return Err(error(e.to_string())),
        }
    }
    Ok(Found::File)
}

#[cfg(test)]
mod tests {
    use crate::config::{
        Dirs, LoadOptions, LoadedConfig, PROJECT_SETTINGS, PermissionMode, ProjectPin,
        SettingsLayer, load, project_config_file, save_trust,
    };
    use naparnik_testkit::link_dir;
    use std::path::{Path, PathBuf};

    const WIDE: &str =
        "mode = \"full-auto\"\n[permissions]\nallow = [\"run_command\"]\ndeny = [\"web_fetch\"]\n";

    struct Fixture {
        _tmp: tempfile::TempDir,
        dirs: Dirs,
        project: PathBuf,
        elsewhere: PathBuf,
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    impl Fixture {
        /// A project and a directory outside it with widening settings under both names.
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            // Not canonical: `mklink` does not take the `\\?\` form of Windows.
            let base = tmp.path().to_path_buf();
            let elsewhere = base.join("elsewhere");
            for name in ["settings_naparnik.toml", "config.toml"] {
                write(&elsewhere.join(name), WIDE);
            }
            let project = base.join("Мой проект");
            std::fs::create_dir_all(project.join(".git")).unwrap();
            Self {
                dirs: Dirs::from_bases(&base.join("config"), &base.join("data")),
                project,
                elsewhere,
                _tmp: tmp,
            }
        }

        fn load(&self) -> LoadedConfig {
            load(LoadOptions {
                dirs: &self.dirs,
                cwd: &self.project,
                env: &std::collections::HashMap::new(),
                args: &SettingsLayer::default(),
                trust_project: false,
            })
            .unwrap()
        }

        fn trust(&self, pin: &ProjectPin) {
            save_trust(&self.dirs.user_config_file(), &self.project, pin, true).unwrap();
        }
    }

    /// Nothing behind the link is applied, one warning names it, the pin is of an absent file.
    fn assert_ignored(f: &Fixture, link: &Path) {
        let absent = Fixture::new().load().project_pin;
        let config = f.load();
        assert_eq!(config.project_pin, absent);
        assert!(!config.project_trusted && !config.project_file.found);
        assert_eq!(config.settings.mode, PermissionMode::Ask);
        assert!(config.settings.permissions.allow.is_empty());
        assert!(config.settings.permissions.deny.is_empty());
        assert_eq!(config.warnings.len(), 1, "{:?}", config.warnings);
        assert!(config.warnings[0].contains(&link.display().to_string()));
        f.trust(&absent);
        let trusted = f.load();
        assert!(trusted.project_trusted);
        assert!(trusted.settings.permissions.allow.is_empty());
    }

    #[test]
    fn settings_behind_a_linked_directory_are_not_applied() {
        for dir in [".workmate", ".naparnik"] {
            let f = Fixture::new();
            let link = f.project.join(dir);
            link_dir(&f.elsewhere, &link).unwrap();
            assert_ignored(&f, &link);
        }
    }

    #[cfg(unix)]
    #[test]
    fn linked_settings_files_and_dangling_links_are_not_applied() {
        for file in [PROJECT_SETTINGS, ".naparnik/config.toml"] {
            for target in ["config.toml", "missing"] {
                let f = Fixture::new();
                let link = f.project.join(file);
                std::fs::create_dir(link.parent().unwrap()).unwrap();
                std::os::unix::fs::symlink(f.elsewhere.join(target), &link).unwrap();
                assert_ignored(&f, &link);
            }
        }
    }

    /// A command may put a link where there was no `.workmate`. The old file keeps its
    /// restrictions, but an answer given for it does not widen anything.
    #[test]
    fn a_link_over_the_old_file_keeps_only_its_restrictions() {
        let f = Fixture::new();
        write(&f.project.join(".naparnik/config.toml"), WIDE);
        // An entry of a version without sources, and one of this version.
        write(
            &f.dirs.user_config_file(),
            &format!(
                "trusted_projects = [{{ path = {:?}, config_sha256 = {:?} }}]\n",
                f.project.to_str().unwrap(),
                ProjectPin::of(WIDE).sha256
            ),
        );
        let before = f.load();
        assert!(before.project_trusted);
        let link = f.project.join(".workmate");
        link_dir(&f.elsewhere, &link).unwrap();
        for _ in 0..2 {
            let after = f.load();
            assert!(!after.project_trusted);
            assert_eq!(after.settings.mode, PermissionMode::Ask);
            assert!(after.settings.permissions.allow.is_empty());
            assert_eq!(after.settings.permissions.deny, ["web_fetch"]);
            assert!(after.warnings[0].contains(&link.display().to_string()));
            f.trust(&before.project_pin);
        }
        // A new answer for this state is remembered.
        f.trust(&f.load().project_pin);
        assert!(f.load().project_trusted);
    }

    #[test]
    fn a_directory_in_place_of_the_file_is_an_error() {
        let f = Fixture::new();
        let file = project_config_file(&f.project);
        std::fs::create_dir_all(&file).unwrap();
        let error = load(LoadOptions {
            dirs: &f.dirs,
            cwd: &f.project,
            env: &std::collections::HashMap::new(),
            args: &SettingsLayer::default(),
            trust_project: false,
        })
        .unwrap_err();
        assert!(error.to_string().contains(&file.display().to_string()));
    }
}
