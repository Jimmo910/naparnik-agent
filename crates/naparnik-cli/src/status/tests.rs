//! Snapshots of both screens at three widths, and the rows that come and go.

use std::time::{Duration, Instant};

use jiff::tz::Offset;
use naparnik_core::config::{AgentConsent, PermissionMode};
use naparnik_core::loops::{LoopLimits, LoopPace, Scheduler};
use naparnik_core::onec::{Detection, DumpFormat, OnecRoot};
use naparnik_core::preamble::InstructionKind;
use naparnik_core::sandbox::bwrap::BwrapBackend;
use naparnik_core::sandbox::{ProbeOutput, ProbeRunner, SandboxPolicy, UnavailableBackend};
use naparnik_core::workmate::{Level, LevelState, LoadOptions, Locations};
use serde_json::json;

use super::*;

/// An unavailable sandbox starts no probe.
struct NoProbe;

impl ProbeRunner for NoProbe {
    fn run(&self, _argv: &[String]) -> std::io::Result<ProbeOutput> {
        Err(std::io::ErrorKind::NotFound.into())
    }
}

/// Every probe succeeds.
struct Works;

impl ProbeRunner for Works {
    fn run(&self, _argv: &[String]) -> std::io::Result<ProbeOutput> {
        Ok(ProbeOutput {
            success: true,
            status: String::new(),
            stderr: String::new(),
        })
    }
}

fn extension(name: &str) -> OnecRoot {
    OnecRoot {
        kind: RootKind::Extension,
        format: DumpFormat::Configurator,
        path: name.into(),
        descriptor: PathBuf::from(name).join("Configuration.xml"),
        name: name.to_owned(),
        synonym: None,
        compatibility_mode: Some("8.3.24".into()),
        platform_version: None,
    }
}

fn rule_file(path: &str, kind: InstructionKind) -> InstructionFile {
    InstructionFile {
        path: path.into(),
        text: "правило".into(),
        kind,
    }
}

/// `.workmate` of `project` with a skill for each of `names` that wants an absent tool.
fn catalog(project: &Path, names: &[&str]) -> Catalog {
    for name in names {
        let dir = project.join(".workmate/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let skill = format!("---\nname: {name}\ndescription: Ревью.\n---\nВызови GetMarkers.\n");
        std::fs::write(dir.join("SKILL.md"), skill).unwrap();
    }
    let locations = Locations {
        project: project.to_owned(),
        ..Locations::default()
    };
    let options = LoadOptions {
        enabled: true,
        ..LoadOptions::default()
    };
    Catalog::load(&locations, options)
}

/// The facts of a sample project.
fn about(workmate: Catalog) -> About {
    About {
        version: "0.2.7",
        account: "demo".into(),
        session_id: "20261222-101500-ab12".into(),
        journal: JournalStatus::Recording,
        confirmations: Confirmations::Normal,
        root: "/work/shop".into(),
        copy: None,
        trusted: true,
        ignored: Vec::new(),
        sandbox: Arc::new(CommandSandbox::off()),
        onec: DetectionReport {
            detection: Detection::Roots(["Продажи", "Склад", "Обмен"].map(extension).into()),
            truncated: false,
        },
        support: Vec::new(),
        workmate: Arc::new(workmate),
        instructions: vec![
            rule_file("/work/shop/AGENTS.md", InstructionKind::Agents),
            rule_file(
                "/work/shop/.workmate/WORKMATE.md",
                InstructionKind::Workmate(Level::Project),
            ),
        ],
        added: Vec::new(),
    }
}

/// Nothing special about it.
fn plain() -> About {
    About {
        onec: DetectionReport {
            detection: Detection::None,
            truncated: false,
        },
        instructions: Vec::new(),
        ..about(Catalog::default())
    }
}

fn snapshot(all: bool, width: u16) -> StatusSnapshot {
    StatusSnapshot {
        session_id: None,
        conversation: Some("00000000-0000-4000-8000-000000000001".into()),
        context_percent: Some(5.0),
        mode: PermissionMode::Ask,
        loops: None,
        all,
        width,
    }
}

fn budget(sliding: f64, weekly: f64) -> Budget {
    serde_json::from_value(json!({"limits": {
        "sliding_5h": {"used_percent": sliding, "resets_at": "2026-12-17T20:43:00+00:00"},
        "weekly": {"used_percent": weekly, "resets_at": null}}}))
    .unwrap()
}

fn free(consent: AgentConsent) -> Free {
    Free {
        consent,
        sandboxed: false,
        file: Some("/settings/allow-0123.toml".into()),
    }
}

fn screen<'a>(about: &'a About, now: &'a StatusSnapshot) -> Screen<'a> {
    Screen {
        about,
        now,
        limits: Ok(budget(0.73, 3.42)),
        agents: None,
        tz: TimeZone::fixed(Offset::constant(7)),
    }
}

/// The short screen, its last two lines checked and left out.
fn short(screen: &Screen) -> String {
    let text = screen.render();
    let rows = text.strip_suffix("\n\nПодробнее: /status all");
    rows.unwrap_or_else(|| panic!("{text}")).to_owned()
}

fn fits(text: &str, width: u16) {
    let longest = text.lines().map(|line| line.chars().count()).max();
    assert!(longest <= Some(usize::from(width)), "{text}");
    assert!(text.lines().all(|line| line.trim_end() == line), "{text}");
}

#[test]
fn the_short_screen_at_three_widths() {
    let tmp = tempfile::tempdir().unwrap();
    let about = about(catalog(tmp.path(), &["demo-navyk"]));
    let wide = "\
Версия     0.2.7
Режим      ask
Контекст   5 %
Аккаунт    demo
Лимиты     за 5 часов 0,7 %, за неделю 3,4 %
Проект     /work/shop, доверенный
Песочница  нет, команды выполняются с вашими правами
Агенты     без вопросов; вернуть вопросы: /agents ask
1С         3 расширения
Правила    AGENTS.md, WORKMATE.md
Внимание   навык demo-navyk: нет инструмента GetMarkers";
    let narrow = "\
Версия     0.2.7
Режим      ask
Контекст   5 %
Аккаунт    demo
Лимиты     за 5 часов 0,7 %, за неделю
           3,4 %
Проект     /work/shop, доверенный
Песочница  нет, команды выполняются с
           вашими правами
Агенты     без вопросов; вернуть
           вопросы: /agents ask
1С         3 расширения
Правила    AGENTS.md, WORKMATE.md
Внимание   навык demo-navyk: нет
           инструмента GetMarkers";
    for (width, expected) in [(40, narrow), (80, wide), (120, wide)] {
        let now = snapshot(false, width);
        let mut screen = screen(&about, &now);
        screen.agents = Some(free(AgentConsent::WithoutSandbox));
        let shown = short(&screen);
        assert_eq!(shown, expected, "{width}");
        fits(&shown, width);
    }
}

#[test]
fn everything_at_three_widths() {
    let mut workmate = catalog(Path::new("/nothing/here"), &[]);
    workmate.levels = [
        (Level::User, Some("/home/user/.workmate"), true),
        (Level::Workspace, None, false),
        (Level::Project, Some("/work/shop/.workmate"), false),
    ]
    .map(|(level, dir, exists)| LevelState {
        level,
        dir: dir.map(PathBuf::from),
        exists,
    })
    .into();
    let about = about(workmate);
    let expected = [
        (40, include_str!("snapshots/all-40.txt")),
        (80, include_str!("snapshots/all-80.txt")),
        (120, include_str!("snapshots/all-120.txt")),
    ];
    for (width, expected) in expected {
        let now = snapshot(true, width);
        let mut screen = screen(&about, &now);
        screen.agents = Some(free(AgentConsent::WithoutSandbox));
        let shown = screen.render();
        assert_eq!(
            shown,
            expected.replace('\r', "").trim_end(),
            "{width}\n{shown}"
        );
        fits(&shown, width);
    }
}

#[test]
fn the_vendor_support_is_shown_with_everything() {
    let about = About {
        support: vec!["конфигурация не на поддержке".into()],
        ..about(Catalog::default())
    };
    let now = snapshot(true, 120);
    let shown = screen(&about, &now).render();
    let row = shown.lines().find(|line| line.starts_with("  Поддержка "));
    let row = row.expect("no row about the support");
    assert!(row.ends_with(" конфигурация не на поддержке"), "{shown}");
    let now = snapshot(false, 120);
    assert!(!short(&screen(&about, &now)).contains("Поддержка"));
}

#[test]
fn a_copy_names_its_original() {
    let copy = text::copy_of("рабочая копия, ветка naparnik/fix", "/work/shop");
    let about = About {
        root: "/data/fix".into(),
        copy: Some(copy.clone()),
        ..plain()
    };
    for all in [false, true] {
        let now = snapshot(all, 160);
        let shown = screen(&about, &now).render();
        assert!(shown.contains(&copy), "{shown}");
    }
    assert!(copy.ends_with("исходный каталог /work/shop"));
}

#[test]
fn rows_without_content_are_not_shown() {
    let about = plain();
    let mut now = snapshot(false, 80);
    now.context_percent = None;
    assert_eq!(
        short(&screen(&about, &now)),
        "Версия     0.2.7\n\
         Режим      ask\n\
         Аккаунт    demo\n\
         Лимиты     за 5 часов 0,7 %, за неделю 3,4 %\n\
         Проект     /work/shop, доверенный\n\
         Песочница  нет, команды выполняются с вашими правами"
    );
}

#[test]
fn what_matters_is_never_hidden() {
    let start = Instant::now();
    let mut loops = Scheduler::new(LoopLimits::default(), LoopPace::new());
    loops
        .create(Some(Duration::from_secs(300)), "проверь сборку", start)
        .unwrap();
    let about = About {
        journal: JournalStatus::Off,
        confirmations: Confirmations::SkipAll,
        trusted: false,
        ignored: vec!["mode".into(), "permissions.allow".into()],
        ..plain()
    };
    let mut now = snapshot(false, 80);
    now.mode = PermissionMode::FullAuto;
    now.loops = loops.view(start);
    let mut screen = screen(&about, &now);
    screen.limits = Err("нет сети".into());
    let shown = short(&screen);
    for row in [
        "Режим      full-auto, без подтверждений\n",
        "Лимиты     не удалось получить: нет сети\n",
        "Циклы      1, через 0:00\n",
        "Журнал     не ведётся, продолжить этот сеанс потом будет нельзя\n",
        "Проект     /work/shop, не доверенный\n           его настройки не действуют: mode, permissions.allow\n",
    ] {
        assert!(shown.contains(row), "{row}\n{shown}");
    }
    let now = StatusSnapshot {
        all: true,
        ..now.clone()
    };
    let screen = Screen {
        now: &now,
        ..screen
    };
    let shown = screen.render();
    for part in [
        "  Журнал         не ведётся\n",
        "  Режим          full-auto, без подтверждений\n",
        "  Лимиты         не удалось получить: нет сети\n",
        "  Циклы          1  каждые 5 мин  повторов: 0  следующий: через 0:00  проверь сборку\n",
        "  Доверие       не доверенный\n  Не действуют  mode, permissions.allow\n",
        "\n\nАгенты\n  Вопросы  задают",
    ] {
        let flat = shown.replace("\n                 ", " ");
        assert!(
            shown.contains(part) || flat.contains(part),
            "{part}\n{shown}"
        );
    }
}

#[test]
fn warnings_of_workmate_take_one_row() {
    let tmp = tempfile::tempdir().unwrap();
    let mut workmate = catalog(tmp.path(), &["raz", "dva"]);
    workmate.warnings = vec!["файл X - пропущен".into(), "файл Y - пропущен".into()];
    let about = About {
        workmate: Arc::new(workmate),
        ..plain()
    };
    let now = snapshot(false, 120);
    let shown = short(&screen(&about, &now));
    let row = "\nВнимание   навыки dva, raz: нет нужных инструментов; .workmate: предупреждений 2";
    assert!(shown.ends_with(row), "{shown}");
    let now = snapshot(true, u16::MAX);
    let shown = screen(&about, &now).render();
    for note in about
        .workmate
        .skills()
        .map(|s| about.workmate.tool_note(s).unwrap())
    {
        assert!(shown.contains(&note), "{note}\n{shown}");
    }
    assert!(shown.contains("файл X - пропущен\n"), "{shown}");
}

#[test]
fn the_sandbox_and_a_consent_that_does_not_count() {
    let sandbox = |mode| {
        let reason = "нет программы".to_owned();
        let backend = Arc::new(UnavailableBackend { reason });
        CommandSandbox::new(mode, SandboxPolicy::default(), backend, &NoProbe)
    };
    assert_eq!(
        sandbox_short(&sandbox(SandboxMode::Auto)),
        text::SANDBOX_NONE
    );
    assert_eq!(
        sandbox_short(&sandbox(SandboxMode::Required)),
        text::SANDBOX_REFUSES
    );
    // It starts, but it would refuse every command: both screens say so.
    let policy = SandboxPolicy {
        write_roots: vec!["/".into()],
        network: true,
        ..SandboxPolicy::default()
    };
    let backend = Arc::new(BwrapBackend::with_program(Some("/usr/bin/bwrap".into())));
    let refuses = CommandSandbox::new(SandboxMode::Auto, policy, backend, &Works);
    assert_eq!(sandbox_short(&refuses), text::SANDBOX_REFUSES);
    let about = About {
        sandbox: Arc::new(refuses),
        ..plain()
    };
    let now = snapshot(true, 200);
    let shown = screen(&about, &now).render();
    assert!(
        shown.contains("Песочница не запустит ни одной команды"),
        "{shown}"
    );
    let about = plain();
    let now = snapshot(false, 80);
    let mut screen = screen(&about, &now);
    screen.agents = Some(free(AgentConsent::InSandbox));
    assert!(short(&screen).contains("Агенты     без вопросов только в песочнице; отменить"));
    assert_eq!(
        questions(&free(AgentConsent::InSandbox)),
        text::QUESTIONS_NEED_SANDBOX
    );
}

#[test]
fn numbers_are_for_people() {
    for (value, short, full) in [
        (0.0, "0", "0"),
        (0.02, "меньше 0,1", "0,02"),
        (0.73, "0,7", "0,73"),
        (5.0, "5", "5"),
        (12.55, "12,6", "12,55"),
        (100.0, "100", "100"),
    ] {
        assert_eq!((rounded(value), exact(value)), (short.into(), full.into()));
    }
}

#[test]
fn added_directories_are_shown() {
    let about = About {
        added: vec!["/work/lib".into()],
        ..plain()
    };
    for all in [false, true] {
        let now = snapshot(all, 80);
        let shown = screen(&about, &now).render();
        assert!(shown.contains("/work/lib"), "{shown}");
    }
}
