use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::Event;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::*;
use crate::app::{AppInput, AppOptions, layout};
use crate::host::HostReply;

const PATCH: &str = "diff --git a/src/a.bsl b/src/a.bsl\n\
index 1..2 100644\n\
--- a/src/a.bsl\n\
+++ b/src/a.bsl\n\
@@ -1 +1 @@\n\
-\tСтарое\n\
+\tНовое\x1b[2J\n\
diff --git a/Мой модуль.bsl b/Мой модуль.bsl\n\
--- a/Мой модуль.bsl\n\
+++ b/Мой модуль.bsl\n\
@@ -1 +1 @@\n\
-1\n\
+2\n";

fn app() -> App {
    App::new(AppOptions {
        width: 60,
        height: 20,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: true,
    })
}

fn open(app: &mut App, patch: &str, untracked: &[&str]) {
    let untracked = untracked.iter().map(|name| (*name).to_owned()).collect();
    app.handle(AppInput::Host(HostReply::Diff {
        patch: patch.to_owned(),
        untracked,
    }));
}

fn key(app: &mut App, code: KeyCode) {
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    app.handle(AppInput::Key(key, Instant::now()));
    app.last_key = None;
}

/// The rows of the view, without trailing blanks.
fn view(app: &App) -> Vec<String> {
    let area = layout(app, Rect::new(0, 0, 60, 20)).approval;
    let mut buf = Buffer::empty(Rect::new(0, 0, 60, 20));
    let lines = app.diff.as_ref().map_or_else(Vec::new, |view| {
        view.lines(60, app.theme, usize::from(area.height))
    });
    for (y, line) in (0..).zip(&lines) {
        buf.set_line(0, y, line, 60);
    }
    let row = |y: u16| {
        let text: String = (0..60).map(|x| buf[(x, y)].symbol()).collect();
        text.trim_end().to_owned()
    };
    (0..area.height).map(row).collect()
}

#[test]
fn the_view_shows_one_file_and_moves_between_them() {
    let mut app = app();
    open(&mut app, PATCH, &["новый.bsl"]);
    let shown = view(&app);
    assert_eq!(shown[0], "Изменения, файл 1 из 3: src/a.bsl");
    assert!(shown.contains(&"-    Старое".to_owned()), "{shown:?}");
    // Control characters of a file never reach the terminal.
    assert!(
        shown.contains(&"+    Новое\\x1b[2J".to_owned()),
        "{shown:?}"
    );
    assert!(!shown.iter().any(|row| row.contains("+2")), "{shown:?}");
    key(&mut app, KeyCode::Down);
    assert_eq!(view(&app)[0], "Изменения, файл 2 из 3: Мой модуль.bsl");
    // `о` is the key of `j` on the Russian layout.
    key(&mut app, KeyCode::Char('о'));
    let shown = view(&app);
    assert!(shown[0].contains("файл 3 из 3"), "{shown:?}");
    assert_eq!(shown[1], "новый.bsl");
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Up);
    assert!(view(&app)[0].contains("файл 2 из 3"));
    // Nothing reaches the input field, and Esc closes.
    key(&mut app, KeyCode::Char('x'));
    assert!(app.input.is_empty());
    key(&mut app, KeyCode::Esc);
    assert!(app.diff.is_none());
}

#[test]
fn a_long_file_scrolls_by_pages_and_to_the_end() {
    let body: String = (0..100).map(|n| format!("+строка {n}\n")).collect();
    let mut app = app();
    open(&mut app, &format!("diff --git a/a b/a\n{body}"), &[]);
    let first = view(&app);
    assert_eq!(first[1], "diff --git a/a b/a");
    key(&mut app, KeyCode::PageDown);
    let second = view(&app);
    // The next page starts where the first one ended.
    let next: usize = first[first.len() - 2]
        .rsplit(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(second[1], format!("+строка {}", next + 1));
    key(&mut app, KeyCode::End);
    let end = view(&app);
    assert_eq!(end[end.len() - 2], "+строка 99");
    // A page down at the end stays there.
    key(&mut app, KeyCode::PageDown);
    assert_eq!(view(&app), end);
    key(&mut app, KeyCode::PageUp);
    key(&mut app, KeyCode::Home);
    assert_eq!(view(&app), first);
}

#[test]
fn no_changes_is_a_note_and_a_turn_closes_the_view() {
    let mut app = app();
    open(&mut app, "", &[]);
    assert!(app.diff.is_none());
    open(&mut app, PATCH, &[]);
    assert!(app.diff.is_some());
    app.handle(AppInput::Engine(Event::TurnStarted));
    assert!(app.diff.is_none());
    // An answer that comes during a turn does not open it.
    open(&mut app, PATCH, &[]);
    assert!(app.diff.is_none());
}
