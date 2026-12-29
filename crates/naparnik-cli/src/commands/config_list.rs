//! `/config` of both front ends: the rows of [`config::config_rows`] and a change of one of them.
//! The TUI shows the list itself; the line dialogue prints it.

use std::path::PathBuf;

use naparnik_core::config::{self, ConfigFiles, LoadedConfig};
use naparnik_core::display::sanitize;
use naparnik_tui::host::{ConfigAnswer, HostReply};

/// The files the settings come from.
#[derive(Debug, Clone)]
pub(super) struct Files {
    user: PathBuf,
    /// The project file, when the loader read one.
    project: Option<PathBuf>,
    project_trusted: bool,
}

impl Files {
    pub(super) fn of(config: &LoadedConfig) -> Self {
        Self {
            user: config.user_file.path.clone(),
            project: config
                .project_file
                .found
                .then(|| config.project_file.path.clone()),
            project_trusted: config.project_trusted,
        }
    }

    fn borrowed(&self) -> ConfigFiles<'_> {
        ConfigFiles {
            user: &self.user,
            project: self.project.as_deref(),
            project_trusted: self.project_trusted,
        }
    }

    /// The TUI's request: a change, then the rows when it asks for the list.
    pub(super) fn reply(&self, set: Option<(String, String)>, list: bool) -> HostReply {
        let said = set
            .as_ref()
            .map(|(name, value)| config::config_set(self.borrowed(), name, value));
        let set = set.filter(|_| matches!(said, Some(Ok(_))));
        let rows = if list {
            config::config_rows(self.borrowed())
        } else {
            Vec::new()
        };
        HostReply::Config(ConfigAnswer { rows, set, said })
    }

    /// `/config [NAME VALUE]` of the line dialogue.
    fn answer(&self, arg: &str) -> String {
        if let Some((name, value)) = arg.split_once(char::is_whitespace) {
            return config::config_set(self.borrowed(), name, value.trim())
                .unwrap_or_else(|line| line);
        }
        let rows = config::config_rows(self.borrowed());
        let lines: Vec<String> = rows.into_iter().map(|row| row.line).collect();
        lines.join("\n")
    }
}

pub(super) fn report(config: &LoadedConfig, arg: &str) -> String {
    Files::of(config)
        .answer(arg)
        .lines()
        .map(|line| format!("{}\n", sanitize(line)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_file_the_loader_ignored_is_not_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        // The directory of the settings file is a link: the loader reads no project file.
        let file = config::project_config_file(&project);
        std::fs::write(
            elsewhere.join(file.file_name().unwrap()),
            "[compact]\nauto = false\n",
        )
        .unwrap();
        naparnik_testkit::link_dir(&elsewhere, file.parent().unwrap()).unwrap();
        let dirs = config::Dirs::from_bases(&tmp.path().join("config"), &tmp.path().join("data"));
        let loaded = config::load(config::LoadOptions {
            dirs: &dirs,
            cwd: &project,
            env: &std::collections::HashMap::<String, String>::new(),
            args: &config::SettingsLayer::default(),
            trust_project: false,
        })
        .unwrap();
        let listed = Files::of(&loaded).answer("");
        assert!(listed.contains("compact.auto = true"), "{listed}");
    }

    #[test]
    fn the_line_dialogue_lists_sets_and_refuses() {
        let tmp = tempfile::tempdir().unwrap();
        let files = Files {
            user: tmp.path().join("config.toml"),
            project: None,
            project_trusted: false,
        };
        std::fs::write(&files.user, "# mine\napi_key_file = \"secret-name\"\n").unwrap();
        let listed = files.answer("");
        assert!(listed.contains("tui.theme = dark"), "{listed}");
        assert!(!listed.contains("secret-name"), "{listed}");
        let refused = files.answer("mode full-auto");
        assert!(refused.contains("только в файле"), "{refused}");
        let saved = files.answer("tui.theme light");
        assert!(saved.contains("Сохранено"), "{saved}");
        let text = std::fs::read_to_string(&files.user).unwrap();
        assert!(
            text.starts_with("# mine\n") && text.contains("light"),
            "{text}"
        );
        assert!(!text.contains("full-auto"), "{text}");
    }
}
