use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::{PermissionMode, StatusPart, StatusParts, ThemeName};
use naparnik_core::protocol::Event;
use ratatui::style::{Color, Modifier};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};

use crate::app::draw::{buffer_line, draw, status_line};
use crate::app::{App, AppEffect, AppInput, AppOptions};
use crate::host::{HostReply, HostRequest, ResumeEntry};

fn app() -> App {
    let mut app = App::new(AppOptions {
        width: 80,
        height: 30,
        no_color: false,
        mode: PermissionMode::Ask,
        trusted: true,
    });
    app.set_adaptive_screen(true);
    app
}

/// A key long enough after the one before not to be a part of a paste.
fn press(app: &mut App, code: KeyCode, at: &mut Instant) -> Vec<AppEffect> {
    *at += Duration::from_secs(1);
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    app.handle(AppInput::Key(key, *at))
}

fn command(app: &mut App, text: &str, at: &mut Instant) -> Vec<AppEffect> {
    app.input.set_text(text);
    press(app, KeyCode::Enter, at)
}

fn screen(app: &App) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(80, 30)).unwrap();
    terminal.draw(|frame| draw(app, frame)).unwrap();
    terminal.backend().buffer().clone()
}

fn text(buf: &Buffer) -> String {
    (0..buf.area.height)
        .map(|y| buffer_line(buf, y).to_string() + "\n")
        .collect()
}

fn saved(effects: &[AppEffect]) -> Option<ThemeName> {
    effects.iter().find_map(|effect| match effect {
        AppEffect::Host(HostRequest::SaveTheme(name)) => Some(*name),
        _ => None,
    })
}

#[test]
fn the_list_shows_a_theme_at_once_and_esc_returns_the_one_before() {
    let (mut app, mut at) = (app(), Instant::now());
    command(&mut app, "/theme", &mut at);
    let dark = screen(&app);
    assert!(text(&dark).contains("Тема оформления"), "{}", text(&dark));
    assert!(dark.content.iter().any(|c| c.fg == Color::Green));
    press(&mut app, KeyCode::End, &mut at);
    assert_eq!(app.theme_name(), ThemeName::Colorblind);
    let shown = screen(&app);
    assert!(
        shown
            .content
            .iter()
            .all(|c| c.fg != Color::Green && c.fg != Color::Red)
    );
    assert!(shown.content.iter().any(|c| c.fg == Color::LightBlue));
    let fx = press(&mut app, KeyCode::Esc, &mut at);
    assert_eq!(app.theme_name(), ThemeName::Dark);
    assert_eq!(saved(&fx), None);
    assert!(!text(&screen(&app)).contains("Тема оформления"));
}

#[test]
fn a_line_ending_in_text_keeps_the_theme_preview_open() {
    let (mut app, mut at) = (app(), Instant::now());
    command(&mut app, "/theme", &mut at);
    press(&mut app, KeyCode::Char('j'), &mut at);
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    at += Duration::from_millis(40);
    assert!(app.handle(AppInput::Key(enter, at)).is_empty());
    assert!(text(&screen(&app)).contains("Тема оформления"));
    assert!(text(&screen(&app)).contains(crate::text::LIST_RETRY));
    let fx = press(&mut app, KeyCode::Enter, &mut at);
    assert_eq!(saved(&fx), Some(ThemeName::Light));
    assert!(!text(&screen(&app)).contains(crate::text::LIST_RETRY));
}

#[test]
fn enter_keeps_the_theme_and_asks_to_save_it() {
    let (mut app, mut at) = (app(), Instant::now());
    command(&mut app, "/theme", &mut at);
    press(&mut app, KeyCode::Down, &mut at);
    let fx = press(&mut app, KeyCode::Enter, &mut at);
    assert_eq!(saved(&fx), Some(ThemeName::Light));
    assert_eq!(app.theme_name(), ThemeName::Light);
    assert!(!text(&screen(&app)).contains("Тема оформления"));
}

#[test]
fn a_turn_that_starts_closes_the_list_without_a_choice() {
    let (mut app, mut at) = (app(), Instant::now());
    command(&mut app, "/theme", &mut at);
    press(&mut app, KeyCode::Down, &mut at);
    app.handle(AppInput::Engine(Event::TurnStarted));
    assert_eq!(app.theme_name(), ThemeName::Dark);
}

#[test]
fn a_window_that_takes_the_keys_closes_the_list() {
    let patch = "diff --git a/x.txt b/x.txt\n--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-old\n+new\n";
    let diff = HostReply::Diff {
        patch: patch.into(),
        untracked: Vec::new(),
    };
    let resume = HostReply::ResumeList(vec![ResumeEntry {
        session_id: "k3v9qa".into(),
        path: "k3v9qa.jsonl".into(),
        label: "a session".into(),
        search: String::new(),
    }]);
    for reply in [diff, resume] {
        let (mut app, mut at) = (app(), Instant::now());
        command(&mut app, "/theme", &mut at);
        press(&mut app, KeyCode::Down, &mut at);
        app.handle(AppInput::Host(reply));
        assert_eq!(app.theme_name(), ThemeName::Dark);
        let shown = text(&screen(&app));
        assert!(!shown.contains("Тема оформления"), "{shown}");
        press(&mut app, KeyCode::Esc, &mut at);
        let shown = text(&screen(&app));
        assert!(!shown.contains("Тема оформления"), "{shown}");
    }
}

#[test]
fn a_name_sets_the_theme_and_an_unknown_one_lists_the_names() {
    let (mut app, mut at) = (app(), Instant::now());
    let fx = command(&mut app, "/theme contrast", &mut at);
    assert_eq!(saved(&fx), Some(ThemeName::Contrast));
    let fx = command(&mut app, "/theme pink", &mut at);
    assert_eq!(saved(&fx), None);
    assert_eq!(app.theme_name(), ThemeName::Contrast);
    let shown = text(&screen(&app));
    assert!(shown.contains("Нет темы \"pink\""), "{shown}");
    assert!(shown.contains("colorblind"), "{shown}");
}

/// Text, a diff, an error, a hint, the header of the list and the status line in every theme.
#[test]
fn no_theme_draws_what_it_forbids() {
    for name in ThemeName::ALL {
        let (mut app, mut at) = (app(), Instant::now());
        app.set_theme(name);
        command(&mut app, "/theme", &mut at);
        let cells = screen(&app).content;
        let has = |colors: &[Color]| cells.iter().any(|c| colors.contains(&c.fg));
        match name {
            ThemeName::Dark => {}
            ThemeName::Light => {
                assert!(!has(&[Color::Yellow, Color::White, Color::Gray]));
                assert!(!has(&[Color::LightYellow, Color::Cyan]));
            }
            ThemeName::Contrast => {
                assert!(cells.iter().all(|c| !c.modifier.contains(Modifier::DIM)));
                assert!(!has(&[
                    Color::Red,
                    Color::Green,
                    Color::Cyan,
                    Color::DarkGray
                ]));
            }
            ThemeName::Colorblind => assert!(!has(&[Color::Red, Color::Green])),
        }
    }
}

#[test]
fn no_color_wins_over_a_theme() {
    let mut app = App::new(AppOptions {
        width: 80,
        height: 30,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: false,
    });
    let mut at = Instant::now();
    app.set_theme(ThemeName::Contrast);
    command(&mut app, "/theme", &mut at);
    let shown = screen(&app);
    assert!(shown.content.iter().all(|c| c.fg == Color::Reset));
    assert!(
        shown
            .content
            .iter()
            .any(|c| c.modifier.contains(Modifier::DIM))
    );
    assert!(text(&shown).contains("NO_COLOR"));
}

fn status(app: &App) -> String {
    status_line(app, 200).to_string()
}

fn with_numbers(mode: PermissionMode, trusted: bool) -> App {
    let mut app = app();
    app.status.mode = mode;
    app.status.trusted = trusted;
    app.status.context_percent = Some(12.0);
    app.status.sliding_5h_percent = Some(34.0);
    app.status.weekly_percent = Some(56.0);
    app.status.session_id = Some("20261218T154328Z-k3v9qa".into());
    app
}

#[test]
fn the_chosen_parts_make_the_status_line() {
    let mut app = with_numbers(PermissionMode::Ask, true);
    assert_eq!(
        status(&app),
        "режим: ask · контекст 12% · 5 ч 34% · неделя 56% · ✓ доверенный · k3v9qa"
    );
    let chosen: StatusParts = [StatusPart::Week, StatusPart::Session]
        .into_iter()
        .collect();
    app.set_status_parts(chosen);
    assert_eq!(status(&app), "неделя 56% · k3v9qa");
    app.set_status_parts(StatusParts::from_iter([StatusPart::Session]));
    assert_eq!(status(&app), "k3v9qa");
    app.set_status_parts(StatusParts::from_iter([]));
    assert_eq!(status(&app), "");
}

#[test]
fn a_mode_other_than_ask_stays_without_its_part() {
    for (mode, label) in [
        (PermissionMode::Plan, "plan"),
        (PermissionMode::AutoEdit, "auto-edit"),
    ] {
        let mut app = with_numbers(mode, true);
        app.set_status_parts(StatusParts::from_iter([]));
        assert_eq!(status(&app), format!("режим: {label}"));
    }
}

#[test]
fn warnings_stay_in_an_empty_status_line() {
    let mut app = with_numbers(PermissionMode::FullAuto, false);
    app.set_status_parts(StatusParts::from_iter([]));
    let shown = status(&app);
    assert!(shown.starts_with("режим: full-auto"), "{shown}");
    assert!(shown.ends_with("✗ недоверенный · /trust"), "{shown}");
}

#[test]
fn a_note_without_parts_ends_with_no_separator() {
    let (mut app, mut at) = (with_numbers(PermissionMode::Ask, true), Instant::now());
    app.set_status_parts(StatusParts::from_iter([]));
    at += Duration::from_secs(1);
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    app.handle(AppInput::Key(ctrl_c, at));
    let shown = status(&app);
    assert!(!shown.is_empty() && !shown.ends_with("· "), "{shown:?}");
    assert!(!shown.ends_with('·'), "{shown:?}");
}
