use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::{ConfigRow, PermissionMode, ThemeName};
use naparnik_core::protocol::Event;
use ratatui::{Terminal, backend::TestBackend};

use crate::app::draw::{buffer_line, draw};
use crate::app::{App, AppEffect, AppInput, AppOptions};
use crate::host::{ConfigAnswer, HostReply, HostRequest};

fn press(app: &mut App, code: KeyCode, at: &mut Instant) -> Vec<AppEffect> {
    *at += Duration::from_secs(1);
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    app.handle(AppInput::Key(key, *at))
}

fn screen(app: &App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(80, 30)).unwrap();
    terminal.draw(|frame| draw(app, frame)).unwrap();
    let buf = terminal.backend().buffer();
    (0..buf.area.height)
        .map(|y| buffer_line(buf, y).to_string() + "\n")
        .collect()
}

fn row(name: &str, next: Option<&str>) -> ConfigRow {
    ConfigRow {
        name: name.to_owned(),
        line: format!("{name} row"),
        next: next.map(str::to_owned),
    }
}

#[test]
fn enter_asks_for_the_next_value_of_a_changeable_row_only() {
    let mut app = App::new(AppOptions {
        width: 80,
        height: 30,
        no_color: false,
        mode: PermissionMode::Ask,
        trusted: true,
    });
    let mut at = Instant::now();
    app.input.set_text("/config");
    let fx = press(&mut app, KeyCode::Enter, &mut at);
    let asked = HostRequest::Config {
        set: None,
        list: true,
    };
    assert!(fx.contains(&AppEffect::Host(asked)), "{fx:?}");
    let rows = vec![row("tui.theme", Some("light")), row("sandbox", None)];
    app.handle(AppInput::Host(HostReply::Config(ConfigAnswer {
        rows: rows.clone(),
        set: None,
        said: None,
    })));
    assert!(screen(&app).contains("tui.theme row"), "{}", screen(&app));
    press(&mut app, KeyCode::Char('k'), &mut at);
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    at += Duration::from_millis(40);
    assert!(app.handle(AppInput::Key(enter, at)).is_empty());
    assert!(screen(&app).contains(crate::text::LIST_RETRY));
    let fx = press(&mut app, KeyCode::Enter, &mut at);
    assert!(!screen(&app).contains(crate::text::LIST_RETRY));
    let set = Some(("tui.theme".to_owned(), "light".to_owned()));
    let asked = HostRequest::Config {
        set: set.clone(),
        list: true,
    };
    assert_eq!(fx, [AppEffect::Host(asked)]);
    app.handle(AppInput::Host(HostReply::Config(ConfigAnswer {
        rows,
        set,
        said: Some(Ok("saved".to_owned())),
    })));
    assert_eq!(app.theme_name(), ThemeName::Light);
    assert!(screen(&app).contains("saved"));
    press(&mut app, KeyCode::Down, &mut at);
    assert!(press(&mut app, KeyCode::Enter, &mut at).is_empty());
    press(&mut app, KeyCode::Esc, &mut at);
    assert!(!screen(&app).contains("tui.theme row"));
}

#[test]
fn a_reply_that_comes_during_a_turn_is_a_note() {
    let mut app = App::new(AppOptions {
        width: 80,
        height: 30,
        no_color: false,
        mode: PermissionMode::Ask,
        trusted: true,
    });
    app.handle(AppInput::Engine(Event::TurnStarted));
    let fx = app.handle(AppInput::Host(HostReply::Config(ConfigAnswer {
        rows: vec![row("tui.theme", Some("light"))],
        set: None,
        said: Some(Ok("saved".to_owned())),
    })));
    let noted = fx.iter().any(|effect| match effect {
        AppEffect::InsertHistory(lines) => lines.iter().any(|l| l.to_string().contains("saved")),
        _ => false,
    });
    assert!(noted, "{fx:?}");
    assert!(!screen(&app).contains("tui.theme row"), "{}", screen(&app));
}
