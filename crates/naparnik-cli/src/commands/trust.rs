//! The trust question of the interactive front ends (line dialogue and TUI): what trusting the
//! project directory would turn on.

use naparnik_core::config::{
    Dirs, LoadOptions, ProjectPin, SettingsLayer, SystemEnv, load_with_trust,
};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use naparnik_core::config::{LoadedConfig, TrustChange, save_trust};
use naparnik_core::display::sanitize;

use naparnik_tui::host::HostReply;

use crate::context::Context;
use crate::text;

/// At most this many characters of one entry in the trust question.
const TRUST_ITEM_MAX_CHARS: usize = 200;
/// At most this many servers (and as many checks) listed in the trust question.
const TRUST_MAX_ITEMS: usize = 20;

/// What trusting the project would turn on, for the trust question (line REPL and TUI): the
/// widening entries that were not applied, every MCP server of the project file (name and
/// command or url), every project check (command) and hook; first, when the project was trusted with
/// another content of the file, which top-level sections changed. Each entry is sanitized
/// for the terminal and cut. Both saved answers suppress the startup question.
pub(super) fn trust_text(config: &LoadedConfig) -> Option<String> {
    (!config.project_trusted && !config.project_declined).then(|| describe(config))
}

fn describe(config: &LoadedConfig) -> String {
    let mut out = match &config.trust_change {
        Some(TrustChange::Changed(sections)) => {
            format!(
                "{}\n",
                text::trust_changed(&trust_item(&sections.join(", ")))
            )
        }
        Some(TrustChange::Unpinned) => format!("{}\n", text::TRUST_UNPINNED),
        None => String::new(),
    };
    let _ = writeln!(
        out,
        "{}\n{}\n{}",
        text::TRUST_HEADER,
        display(&config.project_root),
        text::TRUST_EXPLAIN
    );
    write_skills(&mut out, config);
    if config.project_file.found {
        let _ = writeln!(
            out,
            "{}: {}",
            text::TRUST_FILE,
            display(&config.project_file.path)
        );
    }
    if !config.untrusted_ignored.is_empty() {
        let ignored = config.untrusted_ignored.join(", ");
        let _ = writeln!(out, "  {} {}", text::TRUST_IGNORED, trust_item(&ignored));
    }
    for (label, items) in [
        (text::TRUST_SERVER, &config.untrusted_servers),
        (text::TRUST_CHECK, &config.untrusted_checks),
        (text::TRUST_HOOK, &config.untrusted_hooks),
    ] {
        for item in items.iter().take(TRUST_MAX_ITEMS) {
            let _ = writeln!(out, "  {label} {}", trust_item(item));
        }
        if items.len() > TRUST_MAX_ITEMS {
            let _ = writeln!(out, "  {}", text::trust_more(items.len() - TRUST_MAX_ITEMS));
        }
    }
    out
}

/// The skills of the project that trust switches on: their directories and how many there are.
fn write_skills(out: &mut String, config: &LoadedConfig) {
    if !config.settings.workmate.enabled {
        return;
    }
    let found: Vec<String> = naparnik_core::workmate::project_open_skills(&config.project_root)
        .into_iter()
        .map(|(dir, count)| format!("{dir} ({count})"))
        .collect();
    if !found.is_empty() {
        let _ = writeln!(out, "  {} {}", text::TRUST_SKILLS, found.join(", "));
    }
}

fn display(path: &Path) -> String {
    sanitize(&path.to_string_lossy())
        .replace('\n', "\\n")
        .replace('\t', " ")
}

pub(super) fn answer(ctx: &mut Context, trusted: bool) -> anyhow::Result<()> {
    let saved = save_trust(
        &ctx.dirs.user_config_file(),
        &ctx.config.project_root,
        &ctx.config.project_pin,
        trusted,
    );
    if trusted {
        saved?;
        let shown = ctx.config.project_pin.clone();
        ctx.reload()?;
        anyhow::ensure!(
            ctx.config.project_pin == shown && ctx.config.project_trusted,
            text::TRUST_RACE
        );
    } else if let Err(error) = saved {
        // Keep the restricted configuration already loaded for the question.
        ctx.config
            .warnings
            .push(format!("{} {error}", text::TRUST_NOT_SAVED));
    }
    Ok(())
}

/// An explicit /trust reads a fresh, restricted preview. A later yes may pin only the
/// exact version shown. Current session policies, checks and servers stay together.
pub(super) struct TrustCommand {
    dirs: Dirs,
    root: PathBuf,
    active: bool,
    shown: Option<ProjectPin>,
}

impl TrustCommand {
    pub(super) fn new(ctx: &Context) -> Self {
        Self {
            dirs: ctx.dirs.clone(),
            root: ctx.config.project_root.clone(),
            active: ctx.config.project_trusted,
            shown: None,
        }
    }

    pub(super) fn run(&mut self, arg: &str) -> String {
        self.preview(arg)
            .unwrap_or_else(|e| sanitize(&e.to_string()).into_owned())
    }

    /// The question of the TUI's `/trust`, about the settings as they are now.
    pub(super) fn question(&mut self) -> HostReply {
        self.ask("").unwrap_or_else(|e| failed(&e))
    }

    /// The answer to the question shown last: saved only for the settings it showed, otherwise
    /// the question comes again.
    pub(super) fn answer(&mut self, trusted: bool) -> HostReply {
        self.save_shown(trusted).unwrap_or_else(|e| failed(&e))
    }

    fn save_shown(&mut self, trusted: bool) -> anyhow::Result<HostReply> {
        let current = self.load(false)?;
        if self.shown.take().as_ref() != Some(&current.project_pin) {
            return self.ask(text::TRUST_RACE);
        }
        let file = self.dirs.user_config_file();
        save_trust(&file, &self.root, &current.project_pin, trusted)?;
        Ok(HostReply::Text(text::TRUST_RESTART.into()))
    }

    fn ask(&mut self, notice: &str) -> anyhow::Result<HostReply> {
        let current = self.load(false)?;
        let saved = self.load(true)?;
        let same = saved.project_pin == current.project_pin && saved.changed_files().is_empty();
        let answer = saved.project_trusted.then_some(true);
        let answer = answer.or(saved.project_declined.then_some(false));
        let question = format!("{notice}\n{}", self.describe(&current));
        self.shown = Some(current.project_pin);
        Ok(HostReply::Trust {
            question: question.trim().to_owned(),
            current: answer.filter(|_| same),
        })
    }

    /// The settings now; without `use_saved` as if no answer was recorded.
    fn load(&self, use_saved: bool) -> anyhow::Result<LoadedConfig> {
        let current = load_with_trust(
            LoadOptions {
                dirs: &self.dirs,
                cwd: &self.root,
                env: &SystemEnv,
                args: &SettingsLayer::default(),
                trust_project: false,
            },
            use_saved,
        )?;
        anyhow::ensure!(current.project_root == self.root, text::TRUST_RACE);
        Ok(current)
    }

    /// The session's own state and what trusting the project would turn on.
    fn describe(&self, current: &LoadedConfig) -> String {
        let state = if self.active {
            text::PROJECT_TRUSTED
        } else {
            text::PROJECT_NOT_TRUSTED
        };
        let changed = self.load(true).map(|saved| changed_text(&saved));
        let changed = changed.unwrap_or_default();
        let session = text::TRUST_SESSION;
        format!("{session}: {state}\n{changed}{}", describe(current))
    }

    fn preview(&mut self, arg: &str) -> anyhow::Result<String> {
        let shown = self.shown.take();
        let current = self.load(false)?;
        let yes = matches!(arg, "yes" | "y");
        if matches!(arg, "no" | "n") || (yes && shown.as_ref() == Some(&current.project_pin)) {
            save_trust(
                &self.dirs.user_config_file(),
                &self.root,
                &current.project_pin,
                yes,
            )?;
            return Ok(text::TRUST_RESTART.into());
        }
        self.shown = Some(current.project_pin.clone());
        Ok(format!(
            "{}{}",
            self.describe(&current),
            text::TRUST_OPTIONS
        ))
    }
}

/// The files that are not the trusted ones and the servers that do not start because of them, a
/// line each; empty when there are none.
fn changed_text(saved: &LoadedConfig) -> String {
    let files = saved.changed_files().join(", ");
    let servers = saved.changed_servers().join(", ");
    let mut out = String::new();
    if !files.is_empty() {
        let _ = writeln!(out, "{}", trust_item(&text::trust_files_changed(&files)));
    }
    if !servers.is_empty() {
        let line = text::trust_servers_stopped(&servers);
        let _ = writeln!(out, "{}", trust_item(&line));
    }
    out
}

fn failed(e: &anyhow::Error) -> HostReply {
    HostReply::Error(sanitize(&e.to_string()).into_owned())
}

/// One entry of the trust question: terminal controls and line breaks escaped, cut to
/// [`TRUST_ITEM_MAX_CHARS`].
fn trust_item(raw: &str) -> String {
    let clean = sanitize(raw).replace('\n', "\\n").replace('\t', " ");
    match clean.char_indices().nth(TRUST_ITEM_MAX_CHARS) {
        Some((at, _)) => format!("{}…", &clean[..at]),
        None => clean,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use naparnik_core::config::{ConfigFile, ProjectPin, Settings};

    #[test]
    fn only_a_refusal_can_continue_when_the_answer_cannot_be_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        std::fs::create_dir_all(ctx.dirs.config.parent().unwrap()).unwrap();
        std::fs::write(&ctx.dirs.config, "not a directory").unwrap();
        let warnings = ctx.config.warnings.len();
        answer(&mut ctx, false).unwrap();
        assert_eq!(ctx.config.warnings.len(), warnings + 1);
        let warning = &ctx.config.warnings[warnings];
        assert!(warning.contains("Не удалось сохранить ответ"));
        assert!(warning.contains("Напарник продолжит работу без доверия к проекту."));
        assert!(warning.contains("При следующем запуске вопрос появится снова."));
        assert!(warning.contains("config.toml"));
        assert!(!ctx.config.project_trusted);
        assert!(answer(&mut ctx, true).is_err());
        assert!(!ctx.config.project_trusted);
    }

    #[test]
    fn trust_requires_a_fresh_preview_and_keeps_the_running_session() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let mut command = TrustCommand::new(&ctx);
        assert!(command.run("").contains(text::TRUST_HEADER));
        let path = naparnik_core::config::project_config_file(&ctx.cwd);
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "[mcp_servers.new]\ncommand = \"changed\"\n").unwrap();
        assert!(command.run("yes").contains("new (без песочницы): changed"));
        assert!(!ctx.dirs.user_config_file().exists());
        assert_eq!(command.run("yes"), text::TRUST_RESTART);
        assert!(!ctx.config.project_trusted);
        assert_eq!(command.run("no"), text::TRUST_RESTART);
        assert!(!command.run("yes").contains(text::TRUST_RESTART));
    }

    #[test]
    fn the_answer_is_saved_only_for_the_settings_shown() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let mut command = TrustCommand::new(&ctx);
        let asked = |reply| match reply {
            HostReply::Trust { question, current } => (question, current),
            other => panic!("not a question: {other:?}"),
        };
        let saved = HostReply::Text(text::TRUST_RESTART.into());
        let (question, current) = asked(command.question());
        assert!(question.contains(text::TRUST_HEADER) && current.is_none());
        let path = naparnik_core::config::project_config_file(&ctx.cwd);
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        for (command_line, trusted) in [("first", true), ("second", false)] {
            let settings = format!("[mcp_servers.new]\ncommand = \"{command_line}\"\n");
            std::fs::write(&path, settings).unwrap();
            // Changed while the question was open: asked again with the new content.
            let (question, current) = asked(command.answer(trusted));
            assert!(question.starts_with(text::TRUST_RACE), "{question}");
            assert!(question.contains(&format!("new (без песочницы): {command_line}")));
            assert!(current.is_none());
            assert_eq!(command.answer(trusted), saved);
            assert_eq!(asked(command.question()).1, Some(trusted));
        }
    }

    /// `/trust` names the server and the file it does not start for, and "yes" confirms the file
    /// as it is now.
    #[test]
    fn a_changed_file_of_a_server_is_named_and_confirmed() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let path = naparnik_core::config::project_config_file(&ctx.cwd);
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        let settings = "[mcp_servers.own]\ncommand = \"node\"\nargs = [\"server.mjs\"]\n";
        std::fs::write(&path, settings).unwrap();
        let file = ctx.cwd.join("server.mjs");
        std::fs::write(&file, "1").unwrap();
        ctx.reload().unwrap();
        answer(&mut ctx, true).unwrap();
        let mut command = TrustCommand::new(&ctx);
        assert!(!command.run("").contains("own (server.mjs)"));

        std::fs::write(&file, "2").unwrap();
        ctx.reload().unwrap();
        assert_eq!(ctx.config.changed_servers(), ["own (server.mjs)"]);
        let shown = command.run("");
        let line = text::trust_servers_stopped("own (server.mjs)");
        assert!(shown.contains(&line), "{shown}");
        assert_eq!(command.run("yes"), text::TRUST_RESTART);
        ctx.reload().unwrap();
        assert!(ctx.config.project_trusted && ctx.config.changed_servers().is_empty());
    }

    /// The question says that trust switches on the skills of the project, and reads none.
    #[test]
    fn the_skills_of_the_project_are_counted_in_the_question() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        for name in [".agents/skills/a", ".claude/skills/b", ".claude/skills/c"] {
            let dir = ctx.config.project_root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), "secret words").unwrap();
        }
        let shown = TrustCommand::new(&ctx).run("");
        let line = format!(
            "  {} .claude/skills (2), .agents/skills (1)\n",
            text::TRUST_SKILLS
        );
        assert!(shown.contains(&line), "{shown}");
        assert!(!shown.contains("secret words"), "{shown}");
    }

    #[test]
    fn unc_path_remains_legible_and_controls_are_escaped() {
        let root = r"\\server\share\Новый проект";
        assert_eq!(display(Path::new(root)), root);
        assert!(!display(Path::new("dir\nx")).contains('\n'));
    }

    fn untrusted(ignored: &[&str], servers: &[String], checks: &[String]) -> LoadedConfig {
        let file = |path: &str| ConfigFile {
            path: PathBuf::from(path),
            found: true,
        };
        LoadedConfig {
            settings: Settings::default(),
            env_mode: None,
            project_root: PathBuf::from("/p"),
            project_trusted: false,
            project_declined: false,
            trust_change: None,
            project_pin: ProjectPin::of(""),
            user_file: file("/u/config.toml"),
            project_file: file("/p/.naparnik/config.toml"),
            untrusted_ignored: ignored.iter().map(|s| (*s).to_owned()).collect(),
            untrusted_servers: servers.to_vec(),
            untrusted_checks: checks.to_vec(),
            untrusted_hooks: Vec::new(),
            trusted_files: naparnik_core::config::FilePins::new(),
            warnings: Vec::new(),
        }
    }

    /// The trust question names every project server and check, also when the project
    /// file widens nothing else; sanitized and cut.
    #[test]
    fn the_trust_question_lists_project_servers_and_checks() {
        assert!(trust_text(&untrusted(&[], &[], &[])).is_some());
        let mut trusted = untrusted(&["permissions.allow"], &["a: x".into()], &[]);
        trusted.project_trusted = true;
        assert_eq!(trust_text(&trusted), None);

        // Only a server: asked, with its name and command.
        let only_server = trust_text(&untrusted(&[], &["its: its-mcp --stdio".into()], &[]))
            .expect("asked for a server alone");
        assert!(
            only_server.contains("/p/.naparnik/config.toml"),
            "{only_server}"
        );
        assert!(
            only_server.contains(&format!("  {} its: its-mcp --stdio\n", text::TRUST_SERVER)),
            "{only_server}"
        );
        // Only a check: asked, with its command.
        let only_check = trust_text(&untrusted(&[], &[], &["lint --file={path}".into()]))
            .expect("asked for a check alone");
        assert!(
            only_check.contains(&format!("  {} lint --file={{path}}\n", text::TRUST_CHECK)),
            "{only_check}"
        );

        // Everything at once; terminal controls escaped, long entries cut, long lists capped.
        let evil = "e: sh -c \u{1b}]0;x\u{7}\u{1b}[2J\nrm \u{202e}x".to_owned();
        let long = format!("l: {}", "a".repeat(5000));
        let mut servers = vec![evil, long];
        servers.extend((0..30).map(|i| format!("s{i}: run")));
        let all =
            trust_text(&untrusted(&["permissions.allow", "mode"], &servers, &[])).expect("asked");
        assert!(
            !all.contains('\u{1b}') && !all.contains('\u{202e}'),
            "{all:?}"
        );
        assert!(
            all.contains("\\x1b]0;x\\x07\\x1b[2J\\nrm \\x202ex"),
            "{all}"
        );
        assert!(
            all.contains(&format!(
                "  {} permissions.allow, mode\n",
                text::TRUST_IGNORED
            )),
            "{all}"
        );
        assert!(all.lines().all(|l| l.chars().count() < 250), "{all}");
        assert!(all.contains(&format!("{}…\n", "a".repeat(TRUST_ITEM_MAX_CHARS - 3))));
        assert_eq!(all.matches(text::TRUST_SERVER).count(), TRUST_MAX_ITEMS);
        assert!(all.contains(&text::trust_more(12)), "{all}");
    }

    /// A project trusted with another content of its file is asked again, and the question
    /// first says which sections changed (sanitized), or that the entry predates pinning.
    #[test]
    fn the_trust_question_says_what_changed_since_the_trust() {
        let mut config = untrusted(&["permissions.allow"], &["x: sh".into()], &[]);
        let plain = trust_text(&config).expect("asked");
        assert!(plain.starts_with(text::TRUST_HEADER), "{plain}");

        config.trust_change = Some(TrustChange::Changed(vec![
            "mcp_servers".into(),
            "perm\u{1b}[2Jissions".into(),
        ]));
        let changed = trust_text(&config).expect("asked");
        let first = changed.lines().next().unwrap_or_default();
        assert_eq!(
            first,
            text::trust_changed("mcp_servers, perm\\x1b[2Jissions"),
            "{changed}"
        );
        assert!(
            changed.contains(&format!("  {} x: sh\n", text::TRUST_SERVER)),
            "{changed}"
        );
        assert!(!changed.contains('\u{1b}'), "{changed:?}");

        config.trust_change = Some(TrustChange::Changed(Vec::new()));
        let layout = trust_text(&config).expect("asked");
        assert!(layout.starts_with(&text::trust_changed("")), "{layout}");
        assert!(layout.contains("комментарии или оформление"), "{layout}");

        config.trust_change = Some(TrustChange::Unpinned);
        let old = trust_text(&config).expect("asked");
        assert!(old.starts_with(text::TRUST_UNPINNED), "{old}");
        assert!(old.contains(text::TRUST_HEADER), "{old}");
    }
}
