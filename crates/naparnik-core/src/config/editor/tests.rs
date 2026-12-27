use std::path::PathBuf;

use super::*;

struct Dir {
    tmp: tempfile::TempDir,
    user: PathBuf,
    project: PathBuf,
}

impl Dir {
    fn new(user: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        std::fs::write(&file, user).unwrap();
        Self {
            user: file,
            project: tmp.path().join("project.toml"),
            tmp,
        }
    }

    fn files(&self) -> ConfigFiles<'_> {
        ConfigFiles {
            user: &self.user,
            project: Some(&self.project),
            project_trusted: true,
        }
    }

    fn line(&self, name: &str) -> String {
        let rows = config_rows(self.files());
        rows.into_iter().find(|r| r.name == name).unwrap().line
    }

    fn text(&self) -> String {
        std::fs::read_to_string(&self.user).unwrap()
    }
}

/// The list of changeable settings is written out: a new entry must be added here too.
#[test]
fn nothing_about_safety_is_changeable() {
    let names: Vec<String> = SETTINGS.into_iter().map(Setting::name).collect();
    assert_eq!(
        names,
        [
            "tui.theme",
            "tui.notify",
            "tui.mouse",
            "tui.history",
            "model.reply_language",
            "compact.auto",
            "compact.auto_threshold",
        ]
    );
    for setting in all() {
        assert!(!FILE_ONLY.contains(&setting.table) && !FILE_ONLY.contains(&setting.key));
        let name = setting.name();
        let banned = [
            "permission",
            "sandbox",
            "hook",
            "mcp",
            "url",
            "api_key",
            "budget",
        ];
        assert!(banned.iter().all(|word| !name.contains(word)), "{name}");
    }
}

#[test]
fn the_list_has_values_and_sources_and_no_key() {
    let dir = Dir::new("api_key_file = \"secret-name\"\n[tui]\ntheme = \"light\"\n");
    assert_eq!(
        dir.line("tui.theme"),
        "tui.theme = light (файл пользователя)"
    );
    assert_eq!(dir.line("tui.mouse"), "tui.mouse = true (по умолчанию)");
    assert!(dir.line("sandbox").contains("меняется только в файле"));
    let rows = config_rows(dir.files());
    assert!(rows.iter().all(|r| !r.line.contains("secret-name")));
    std::fs::write(&dir.project, "[compact]\nauto = false\n").unwrap();
    assert_eq!(
        dir.line("compact.auto"),
        "compact.auto = false (файл проекта)"
    );
    let said = config_set(dir.files(), "compact.auto", "true").unwrap();
    assert!(said.contains("из файла проекта: false"), "{said}");
}

#[test]
fn a_change_keeps_the_comments() {
    let original = "# mine\nmode = \"ask\"\n\n[tui]\n# colours\ntheme = \"light\" # was dark\n";
    let dir = Dir::new(original);
    let said = config_set(dir.files(), "tui.theme", "contrast").unwrap();
    assert!(said.starts_with("Сохранено:") && !said.contains("перезапуска"));
    assert_eq!(dir.text(), original.replace("\"light\"", "\"contrast\""));
    let said = config_set(dir.files(), "tui.status.week", "false").unwrap();
    assert!(!said.contains("перезапуска"), "{said}");
    assert!(
        dir.text()
            .contains("status = [\"mode\", \"context\", \"5h\", \"loops\"")
    );
    assert_eq!(
        dir.line("tui.status.week"),
        "tui.status.week = false (файл пользователя)"
    );
    let said = config_set(dir.files(), "tui.mouse", "false").unwrap();
    assert!(said.contains("перезапуска"), "{said}");
    config_set(dir.files(), "model.reply_language", "German").unwrap();
    config_set(dir.files(), "compact.auto_threshold", "0.75").unwrap();
    let layer = SettingsLayer::from_file(&dir.user).unwrap().unwrap();
    assert!(layer.model.is_some() && layer.compact.is_some());
    assert!(dir.text().starts_with("# mine\n"));
}

#[test]
fn a_status_switch_keeps_the_other_lines_and_comments() {
    let original = "[tui]\nstatus = [\n    # first\n    \"mode\", # keep\n    \"week\",\n    'loops',\n] # parts\n";
    let dir = Dir::new(original);
    config_set(dir.files(), "tui.status.week", "false").unwrap();
    assert_eq!(dir.text(), original.replace("    \"week\",\n", ""));
    config_set(dir.files(), "tui.status.week", "true").unwrap();
    let saved = dir.text();
    assert!(saved.contains("    # first\n    \"mode\", # keep\n    'loops',\n"));
    assert!(saved.ends_with("] # parts\n"));
    assert_eq!(
        dir.line("tui.status.week"),
        "tui.status.week = true (файл пользователя)"
    );
    config_set(dir.files(), "tui.status.week", "true").unwrap();
    assert_eq!(dir.text(), saved);
}

#[test]
fn a_status_switch_keeps_the_last_comment_and_an_empty_list_is_valid() {
    let dir = Dir::new("[tui]\nstatus = [\n    \"mode\", # mode\n]\n");
    config_set(dir.files(), "tui.status.week", "true").unwrap();
    assert_eq!(
        dir.text(),
        "[tui]\nstatus = [\n    \"mode\", # mode\n    \"week\",\n]\n"
    );
    for name in ["tui.status.week", "tui.status.mode"] {
        config_set(dir.files(), name, "false").unwrap();
    }
    let layer = SettingsLayer::from_file(&dir.user).unwrap().unwrap();
    assert!(layer.tui.unwrap().status.unwrap().is_empty());
    assert!(dir.text().contains("# mode"));
}

#[test]
fn concurrent_status_switches_edit_the_same_list() {
    let dir = Dir::new("[tui]\nstatus = [\"mode\", \"week\", \"context\"]\n");
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let (start, dir) = (&start, &dir);
        for name in ["tui.status.week", "tui.status.context"] {
            scope.spawn(move || {
                start.wait();
                config_set(dir.files(), name, "false").unwrap();
            });
        }
    });
    let layer = SettingsLayer::from_file(&dir.user).unwrap().unwrap();
    assert_eq!(layer.tui.unwrap().status.unwrap(), ["mode"]);
}

#[test]
fn a_forbidden_or_wrong_change_writes_nothing() {
    let dir = Dir::new("# mine\n");
    for (name, value) in [
        ("mode", "full-auto"),
        ("permissions.skip_all_confirmations", "true"),
        ("sandbox.mode", "off"),
        ("base_url", "https://example.invalid"),
        ("tui.theme", "pink"),
        ("compact.auto_threshold", "2"),
        ("tui.colour", "x"),
    ] {
        assert!(config_set(dir.files(), name, value).is_err(), "{name}");
    }
    assert_eq!(dir.text(), "# mine\n");
    let refused = config_set(dir.files(), "permissions", "x").unwrap_err();
    assert!(refused.contains("только в файле"), "{refused}");
    assert!(!dir.tmp.path().join("project.toml").exists());
}

#[test]
fn a_status_list_with_an_unknown_name_is_not_in_force() {
    let dir = Dir::new("[tui]\nstatus = [\"mode\", \"colour\"]\n");
    for name in ["tui.status.mode", "tui.status.week"] {
        assert_eq!(dir.line(name), format!("{name} = true (по умолчанию)"));
    }
    config_set(dir.files(), "tui.status.week", "false").unwrap();
    let layer = SettingsLayer::from_file(&dir.user).unwrap().unwrap();
    let kept = StatusPart::ALL
        .into_iter()
        .filter(|&p| p != StatusPart::Week);
    let kept: Vec<&str> = kept.map(StatusPart::name).collect();
    assert_eq!(layer.tui.unwrap().status.unwrap(), kept);
}

#[test]
fn the_share_of_compaction_has_narrower_limits_than_the_file() {
    let dir = Dir::new("# mine\n");
    for value in ["0.01", "0.49", "1.1", "NaN"] {
        let refused = config_set(dir.files(), "compact.auto_threshold", value).unwrap_err();
        assert!(refused.contains("от 0.5 до 1"), "{value}: {refused}");
    }
    assert_eq!(dir.text(), "# mine\n");
    for value in ["0.5", "1"] {
        config_set(dir.files(), "compact.auto_threshold", value).unwrap();
    }
    assert!(SettingsLayer::parse("[compact]\nauto_threshold = 0.01\n").is_ok());
}

/// The keys the reader of the config file knows where `probe` puts the unknown key `zzz`: it
/// names them in its refusal.
fn known_keys(probe: &str) -> Vec<String> {
    let (_, message) = SettingsLayer::parse(probe).unwrap_err();
    let quoted = message.split('`').skip(1).step_by(2);
    quoted
        .filter(|&name| name != "zzz")
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_key_of_the_file_is_changeable_or_of_the_file_only() {
    let changeable: Vec<String> = all().map(Setting::name).collect();
    let top = known_keys("zzz = 1");
    assert!(top.len() > FILE_ONLY.len(), "{top:?}");
    for table in top {
        if all().all(|s| s.table != table) {
            assert!(FILE_ONLY.contains(&table.as_str()), "{table}");
            continue;
        }
        let keys = known_keys(&format!("[{table}]\nzzz = 1"));
        assert!(!keys.is_empty(), "{table}");
        for key in keys {
            let name = format!("{table}.{key}");
            let parts = format!("{name}.");
            let listed = changeable
                .iter()
                .any(|c| *c == name || c.starts_with(&parts));
            assert!(listed, "{name}");
        }
    }
}

#[test]
fn the_defaults_are_those_of_the_settings() {
    let mut settings = Settings::default();
    let dir = Dir::new("");
    for setting in all() {
        let value = setting.default_value();
        config_set(dir.files(), &setting.name(), &value).unwrap();
    }
    let layer = SettingsLayer::from_file(&dir.user).unwrap().unwrap();
    layer.apply_to(&mut settings);
    assert_eq!(settings, Settings::default());
}
