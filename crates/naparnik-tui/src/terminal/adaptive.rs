//! Persistent alternate screen for the interactive adaptive transcript.

use std::path::Path;

use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
#[cfg(not(windows))]
use futures_util::StreamExt as _;

use naparnik_core::display::sanitize;

use super::*;
use crate::marks;
use crate::notify::Notifier;

/// Owns the alternate screen and raw mode across interactive session switches.
/// Dropping it restores the original screen before the CLI replays any transcript.
pub struct AdaptiveTerminal {
    // Keep this first: ratatui's cursor restoration must happen before leaving the alternate
    // screen, never against the restored shell screen.
    screen: Screen,
    terminate: Terminate,
    guard: Guard,
}

impl AdaptiveTerminal {
    pub fn start(app: &mut App) -> io::Result<Self> {
        install_panic_hook();
        let guard = Guard::enter_adaptive()?;
        // Not essential: without it the keys still scroll.
        let _ = mouse::capture(&TERMINAL_STATE, app.mouse());
        app.set_old_font(console::old_font(&SystemEnv));
        let (width, height) = crossterm::terminal::size()?;
        let size = Size::new(width.max(1), height.max(1));
        app.handle(AppInput::Resize(size.width, size.height));
        let backend = Anchored {
            inner: CrosstermBackend::new(io::stdout()),
            size,
            cursor: Position::new(0, 0),
            retired: false,
            frame_show: None,
        };
        let terminal = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Fullscreen,
            },
        )?;
        Ok(Self {
            screen: Screen {
                terminal,
                size,
                adaptive: true,
                signals: Signals::default(),
            },
            terminate: Terminate::or_hangup(),
            guard,
        })
    }

    /// The window title and the signals of this run (see [`crate::notify`]).
    pub fn notify(&mut self, notifier: Notifier) {
        let out = self.screen.signals.start(notifier, &TERMINAL_STATE);
        out.iter().for_each(crate::notify::write);
    }

    pub async fn run(
        &mut self,
        ops: &UnboundedSender<Op>,
        events: &mut UnboundedReceiver<Event>,
        mut host: HostIo<'_>,
        app: &mut App,
        stall_log: Option<&Path>,
    ) -> io::Result<Exit> {
        // The window can change while the CLI is switching sessions and no EventStream exists.
        let (width, height) = crossterm::terminal::size()?;
        let (width, height) = (width.max(1), height.max(1));
        app.handle(AppInput::Resize(width, height));
        self.screen.resize(width, height, 0)?;
        Loop::new(stall_log)?
            .run(
                &mut self.screen,
                ops,
                events,
                &mut host,
                app,
                &mut self.terminate,
            )
            .await
    }

    /// Gives the terminal to another program (`run`, the external editor) and takes it back:
    /// it finds the shell's screen in its usual mode; afterwards everything is set up again,
    /// however it ended, and the next frame draws every cell. Nothing reads the keyboard
    /// meanwhile: the events of [`Self::run`] are gone, on Windows with their thread (`console_events`).
    /// There it also finds an empty input and our title.
    pub fn suspended<T>(&mut self, app: &App, run: impl FnOnce() -> T) -> io::Result<T> {
        if cfg!(windows) {
            signals::keep_title(&TERMINAL_STATE);
        }
        restore();
        if cfg!(windows) {
            events::discard_waiting();
        }
        let out = run();
        self.guard.resume_adaptive()?;
        let _ = mouse::capture(&TERMINAL_STATE, app.mouse());
        let signals = self.screen.signals.resume(&TERMINAL_STATE);
        signals.iter().for_each(crate::notify::write);
        self.screen.terminal.clear()?;
        Ok(out)
    }

    /// Draws the app while its loop is not running (the CLI waits for a deletion).
    pub fn redraw(&mut self, app: &mut App) -> io::Result<()> {
        app.prepare_transcript();
        draw_frame(&mut self.screen.terminal, false, |frame| draw(app, frame))?;
        Ok(())
    }

    /// Wait for cancellation while the CLI switches sessions without its usual input loop.
    pub async fn wait_for_interrupt(&mut self) {
        let mut input = events::Events::new();
        loop {
            tokio::select! {
                () = self.terminate.recv() => return,
                event = input.next() => match event {
                    Some(Ok(TermEvent::Key(key))) if is_interrupt(normalize_control(key)) => return,
                    Some(Ok(event)) => signals::note_focus(&mut self.screen.signals.focused, &event),
                    Some(Err(_)) | None => return,
                },
            }
        }
    }
}

fn is_interrupt(key: crossterm::event::KeyEvent) -> bool {
    key.kind != KeyEventKind::Release
        && key.code == KeyCode::Char('c')
        && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// Resize only the application-owned screen. Ratatui resets its buffers after a size change;
/// it may clear this alternate screen, but never the primary shell buffer.
pub(super) fn resize_fullscreen<B: Backend>(
    terminal: &mut Terminal<Anchored<B>>,
    size: Size,
) -> Result<(), B::Error> {
    terminal.backend_mut().size = size;
    terminal.resize(Rect::new(0, 0, size.width, size.height))
}

/// Replay the user-visible transcript once, after the adaptive screen has been dropped.
/// Replay uses the last measured layout and leaves the original scrollback to the terminal. Sanitized
/// plain text is deliberate: no styling/control escape is copied into shell history.
pub fn replay_transcript(app: &App) -> io::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    replay_lines(&mut out, app.transcript(), app.old_font())?;
    out.flush()
}

fn replay_lines<'a>(
    out: &mut impl Write,
    lines: impl IntoIterator<Item = &'a Line<'static>>,
    old_font: bool,
) -> io::Result<()> {
    for line in lines {
        // As one text: an emoji may be cut between two spans.
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        let text = sanitize(&text);
        if old_font {
            writeln!(out, "{}", marks::rewrite(&text))?;
        } else {
            writeln!(out, "{text}")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::text::Span;

    #[test]
    fn replay_writes_rendered_lines_without_controls() {
        let lines = [
            Line::from(vec![Span::raw("hello "), Span::raw("world")]),
            Line::from("colored\x1b[2J"),
            Line::default(),
        ];
        let mut out = Vec::new();
        replay_lines(&mut out, &lines, false).unwrap();
        assert_eq!(out, b"hello world\ncolored\\x1b[2J\n\n");
    }

    #[test]
    fn replay_has_the_marks_the_font_of_the_terminal_has() {
        let line = Line::from("● read ✓");
        for (old_font, want) in [(false, "● read ✓\n"), (true, "● read √\n")] {
            let mut out = Vec::new();
            replay_lines(&mut out, [&line], old_font).unwrap();
            assert_eq!(out, want.as_bytes());
        }
    }

    #[test]
    fn fullscreen_resize_updates_the_frame_without_a_cursor_query() {
        use ratatui::backend::TestBackend;

        let size = Size::new(80, 24);
        let backend = Anchored {
            inner: TestBackend::new(size.width, size.height),
            size,
            cursor: Position::new(0, 0),
            retired: false,
            frame_show: None,
        };
        let mut term = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Fullscreen,
            },
        )
        .unwrap();
        let expected = Size::new(64, 20);
        term.backend_mut()
            .inner
            .resize(expected.width, expected.height);
        resize_fullscreen(&mut term, expected).unwrap();
        assert_eq!(term.get_frame().area(), Rect::new(0, 0, 64, 20));
        assert_eq!(term.backend_mut().size, expected);
    }
}
