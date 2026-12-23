//! The startup header: in-app artwork and three rows of text, the first block of the dialogue.
//! Time arrives from the existing TUI tick.

use std::time::{Duration, Instant};

use naparnik_core::display::sanitize;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::App;
use super::lines::truncate;
use crate::theme::{self, Theme};

// Frame rows share a pixel table. The mint corner unfolds as the tag hops.
const PIXEL_ROWS: [&str; 16] = [
    "..............",
    "...PPPPPPP....",
    "...PPPPPPPM...",
    "...PPPPPPMMM..",
    "...PPEPEPPPP..",
    "...PPPPPPPPP..",
    "...PYYPPPPPP..",
    "..pp.P..P.....",
    "...PPPPPMMM...",
    "...PPEPEMMMM..",
    "...PPPPPPMPP..",
    "..MPYYPPPPPP..",
    ".M.PPPPPPPPP..",
    "...PPPPP......",
    "...PPPPPP.....",
    ".....P..P.....",
];
const LANDED: [usize; 12] = [0, 13, 14, 8, 9, 10, 11, 12, 5, 15, 0, 0];
const FRAMES: [[usize; 12]; 6] = [
    [0, 1, 2, 3, 4, 5, 6, 5, 5, 7, 0, 0],
    [1, 2, 3, 4, 5, 6, 5, 5, 7, 0, 0, 0],
    [1, 2, 8, 9, 10, 11, 12, 5, 7, 0, 0, 0],
    [13, 14, 8, 9, 10, 11, 12, 5, 15, 0, 0, 0],
    LANDED,
    LANDED,
];
const FRAME_TIME: Duration = Duration::from_millis(65);
const ROWS: u16 = 6;
const ART_WIDTH: u16 = 14;
const GAP: u16 = 2;
const MIN_WIDTH: u16 = 36;
/// Narrower than this the header is not shown.
const NO_ROOM: u16 = 12;
/// The rows of the header that have text; the rest are the drawing alone.
const TEXT_ROWS: usize = 3;

#[derive(Debug)]
pub(super) struct Startup {
    title: String,
    provider: String,
    path: String,
    /// `None` after the first message: the status line has the mode.
    mode: Option<String>,
    first_tick: Option<Instant>,
    frame: usize,
    /// What the dialogue printed on exit starts with: no drawing.
    replay: [Line<'static>; 2],
}

impl App {
    /// Puts the startup header in front of the adaptive screen's dialogue, once for its lifetime.
    pub fn set_startup_header(&mut self, title: &str, provider: &str, mode: &str, path: &str) {
        let header = Startup::new(title, provider, mode, path);
        let opts = self.render_options();
        self.transcript.set_header(header, opts);
    }

    pub(super) fn tick_startup(&mut self, now: Instant) {
        let opts = self.render_options();
        if self
            .transcript
            .header_mut()
            .is_some_and(|header| header.tick(now))
        {
            self.transcript.redraw_header(opts);
        }
    }

    /// The first message ends the welcome: the last frame stays, the mode goes.
    pub(super) fn keep_startup(&mut self) {
        let opts = self.render_options();
        if let Some(header) = self.transcript.header_mut() {
            header.keep();
            self.transcript.redraw_header(opts);
        }
    }
}

/// The column the text of the header begins at.
fn text_column(width: u16) -> u16 {
    if width < MIN_WIDTH {
        0
    } else {
        ART_WIDTH + GAP
    }
}

impl Startup {
    fn new(title: &str, provider: &str, mode: &str, path: &str) -> Self {
        let title = sanitize(title).into_owned();
        let path = sanitize(path).into_owned();
        Self {
            replay: [Line::from(title.clone()), Line::from(path.clone())],
            title,
            provider: sanitize(provider).into_owned(),
            path,
            mode: Some(sanitize(mode).into_owned()),
            first_tick: None,
            frame: 0,
        }
    }

    /// `true`: there is another frame to show.
    fn tick(&mut self, now: Instant) -> bool {
        if self.mode.is_none() {
            return false;
        }
        let start = *self.first_tick.get_or_insert(now);
        let elapsed = now.saturating_duration_since(start);
        let frame = elapsed.as_millis() / FRAME_TIME.as_millis();
        let last = FRAMES.len() - 1;
        let next = usize::try_from(frame).unwrap_or(last).min(last);
        std::mem::replace(&mut self.frame, next) != next
    }

    fn keep(&mut self) {
        self.mode = None;
        self.frame = FRAMES.len() - 1;
    }

    pub(super) fn replay(&self) -> &[Line<'static>] {
        &self.replay
    }

    /// The column the text of the row `row` begins at; `None`: the row is the drawing alone.
    pub(super) fn copied_from(&self, width: u16, row: usize) -> Option<usize> {
        (row < TEXT_ROWS).then(|| usize::from(text_column(width)))
    }

    /// The rows at `width`: the drawing with the text beside it, in a narrow window the text.
    pub(super) fn lines(&self, width: u16, no_color: bool) -> Vec<Line<'static>> {
        if width < NO_ROOM {
            return Vec::new();
        }
        let details = match &self.mode {
            Some(mode) => format!("{} · {mode}", self.provider),
            None => self.provider.clone(),
        };
        let room = width - text_column(width);
        let title = Span::styled(self.title.clone(), Theme::default().bold());
        let mut text = [
            Line::from(title),
            Line::from(details),
            Line::from(self.path.clone()),
        ]
        .into_iter()
        .map(|line| truncate(line, room));
        if width < MIN_WIDTH {
            return text.collect();
        }
        let index = if no_color {
            FRAMES.len() - 1
        } else {
            self.frame
        };
        (0..usize::from(ROWS))
            .map(|row| {
                let mut spans = art(&FRAMES[index], row, no_color);
                if let Some(line) = text.next() {
                    spans.push(Span::raw(" ".repeat(usize::from(GAP))));
                    spans.extend(line.spans);
                }
                Line::from(spans)
            })
            .collect()
    }
}

/// The cells of one row of the drawing.
fn art(frame: &[usize; 12], row: usize, no_color: bool) -> Vec<Span<'static>> {
    let upper = PIXEL_ROWS[frame[2 * row]].bytes();
    let lower = PIXEL_ROWS[frame[2 * row + 1]].bytes();
    upper
        .zip(lower)
        .map(|(a, b)| pixel(a, b, no_color))
        .collect()
}

fn pixel(upper: u8, lower: u8, no_color: bool) -> Span<'static> {
    let on = |p| p != b'.' && p != b'E';
    let glyph = match (on(upper), on(lower)) {
        (true, true) => "█",
        (true, false) => "▀",
        (false, true) => "▄",
        (false, false) => " ",
    };
    if no_color {
        return Span::raw(glyph);
    }
    // Style whole cells using the terminal's own 16-color palette, never a background.
    let color = if upper == b'Y' || lower == b'Y' {
        theme::ART_YELLOW
    } else if upper == b'M' || (!on(upper) && lower == b'M') {
        theme::ART_GREEN
    } else {
        theme::ART_RED
    };
    let style = Style::new().fg(color);
    let style = if upper == b'p' || (!on(upper) && lower == b'p') {
        style.add_modifier(ratatui::style::Modifier::DIM)
    } else {
        style
    };
    Span::styled(glyph, style)
}

#[cfg(test)]
mod tests {
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::Op;
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;
    use crate::app::draw::{buffer_line, draw};
    use crate::app::lines::plain;
    use crate::app::{AppEffect, AppInput, AppOptions};
    use crate::host::HostRequest;

    fn app(width: u16, height: u16, no_color: bool) -> App {
        let mut app = App::new(AppOptions {
            width,
            height,
            no_color,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        app.set_startup_header("Naparnik v0.1.1", "provider", "mode", "~/work/demo");
        app
    }

    /// The rows of the screen without the empty cells at their ends.
    fn screen(app: &App) -> Vec<String> {
        let backend = TestBackend::new(app.width(), app.height());
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(app, frame)).unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| buffer_line(&buf, y).to_string())
            .collect()
    }

    fn key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> Vec<AppEffect> {
        app.handle(AppInput::Key(
            KeyEvent::new(code, modifiers),
            Instant::now(),
        ))
    }

    fn send(app: &mut App, text: &str) -> Vec<AppEffect> {
        app.input.set_text(text);
        key(app, KeyCode::Enter, KeyModifiers::NONE)
    }

    fn shown(app: &App, what: &str) -> usize {
        screen(app).iter().filter(|row| row.contains(what)).count()
    }

    fn mouse(app: &mut App, kind: MouseEventKind, column: u16, row: u16) -> Vec<AppEffect> {
        let event = MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        app.handle(AppInput::Mouse(event, Instant::now()))
    }

    /// What a drag from one cell to the other copies.
    fn copied(app: &mut App, from: (u16, u16), to: (u16, u16)) -> String {
        mouse(app, MouseEventKind::Down(MouseButton::Left), from.0, from.1);
        mouse(app, MouseEventKind::Drag(MouseButton::Left), to.0, to.1);
        let effects = mouse(app, MouseEventKind::Up(MouseButton::Left), to.0, to.1);
        match effects.as_slice() {
            [AppEffect::Host(HostRequest::Copy(text))] => text.clone(),
            other => panic!("nothing is copied: {other:?}"),
        }
    }

    #[test]
    fn the_header_stays_above_the_first_message() {
        let mut app = app(80, 24, true);
        let before = screen(&app);
        let effects = send(&mut app, "hello");
        assert!(effects.iter().any(|effect| matches!(
            effect,
            AppEffect::SendOp(Op::UserInput { text }) if text == "hello"
        )));
        let after = screen(&app);
        assert_eq!(
            after[..8],
            [
                "   ▄▄▄▄▄        Naparnik v0.1.1",
                "   ██████▄▄     provider",
                "   ██▄█▄████    ~/work/demo",
                " ▄▀█████████",
                "   ▀▀█▀▀█▀▀▀",
                "",
                "",
                "› hello",
            ]
        );
        // Nothing has jumped: only the mode is gone.
        assert_eq!(before[0], after[0]);
        assert_eq!(before[1], "   ██████▄▄     provider · mode");
        assert_eq!(before[2..6], after[2..6]);
    }

    #[test]
    fn an_empty_message_leaves_the_welcome() {
        let mut app = app(80, 24, true);
        assert!(send(&mut app, " ").is_empty());
        assert_eq!(shown(&app, "provider · mode"), 1);
    }

    #[test]
    fn a_long_dialogue_takes_the_header_up_and_ctrl_home_shows_it() {
        let mut app = app(80, 24, true);
        send(&mut app, "hello");
        app.append_transcript_text(&["answer"; 40].join("\n"));
        assert_eq!(shown(&app, "Naparnik v0.1.1"), 0);
        key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
        assert!(screen(&app)[0].ends_with("Naparnik v0.1.1"));
        mouse(&mut app, MouseEventKind::ScrollDown, 0, 0);
        assert!(screen(&app)[0].starts_with(" ▄▀"));
    }

    #[test]
    fn the_first_message_stops_the_animation_at_the_last_frame() {
        let mut app = app(80, 24, false);
        let at = Instant::now();
        app.handle(AppInput::Tick(at));
        let first = screen(&app);
        app.handle(AppInput::Tick(at + FRAME_TIME));
        assert_ne!(screen(&app), first);
        send(&mut app, "hello");
        let kept = screen(&app);
        app.handle(AppInput::Tick(at + FRAME_TIME * 2));
        assert_eq!(screen(&app), kept);
        let still = self::app(80, 24, true);
        assert_eq!(
            kept[..6].join("\n").replace("provider", "provider · mode"),
            screen(&still)[..6].join("\n")
        );
    }

    #[test]
    fn a_selection_over_the_header_copies_its_text_without_the_drawing() {
        let mut app = app(80, 24, true);
        send(&mut app, "hello");
        assert_eq!(
            copied(&mut app, (0, 0), (20, 7)),
            "Naparnik v0.1.1\nprovider\n~/work/demo\n\n› hello"
        );
        assert_eq!(copied(&mut app, (16, 0), (19, 0)), "Napa");
        // Below a short dialogue is its end, not the beginning of the last row.
        assert_eq!(copied(&mut app, (20, 12), (0, 7)), "› hello");
    }

    #[test]
    fn the_exit_replay_starts_with_the_header_text_only() {
        let mut app = app(80, 24, true);
        send(&mut app, "hello");
        assert_eq!(
            app.transcript().map(plain).collect::<Vec<_>>(),
            ["Naparnik v0.1.1", "~/work/demo", "", "› hello"]
        );
    }

    #[test]
    fn new_and_resume_keep_one_header() {
        let mut app = app(80, 40, true);
        send(&mut app, "/new");
        assert_eq!(shown(&app, "Naparnik v0.1.1"), 1);
        assert!(screen(&app)[0].ends_with("Naparnik v0.1.1"));
        app.reset_transcript_search_scope();
        app.append_transcript_text("resumed recap");
        app.set_startup_header("Naparnik v0.1.1", "provider", "mode", "~/work/demo");
        assert_eq!(shown(&app, "Naparnik v0.1.1"), 1);
        assert_eq!(shown(&app, "resumed recap"), 1);
    }

    #[test]
    fn a_narrow_window_has_the_text_alone_and_a_resize_reflows_it() {
        let mut app = app(80, 24, true);
        send(&mut app, "hello");
        let wide = screen(&app);
        app.handle(AppInput::Resize(30, 24));
        assert_eq!(
            screen(&app)[..5],
            ["Naparnik v0.1.1", "provider", "~/work/demo", "", "› hello"]
        );
        app.handle(AppInput::Resize(80, 24));
        assert_eq!(screen(&app), wide);
        app.handle(AppInput::Resize(11, 24));
        assert_eq!(shown(&app, "Naparnik"), 0);
    }

    #[test]
    fn the_mark_has_fixed_geometry_and_holds_the_final_frame() {
        assert!(
            PIXEL_ROWS
                .iter()
                .all(|row| row.len() == usize::from(ART_WIDTH))
        );
        assert!(FRAMES.iter().flatten().all(|&row| row < PIXEL_ROWS.len()));
        assert_eq!(FRAMES[4], FRAMES[5]);
        let mut state = Startup::new("", "", "", "");
        let now = Instant::now();
        state.tick(now);
        assert_eq!(state.frame, 0);
        state.tick(now + FRAME_TIME);
        assert_eq!(state.frame, 1);
        state.tick(now + Duration::from_secs(10));
        assert_eq!(state.frame, FRAMES.len() - 1);
        state.tick(now + Duration::from_secs(20));
        assert_eq!(state.frame, FRAMES.len() - 1);
    }
}
