//! The real terminal: raw mode, bracketed paste, an inline viewport at the bottom with the
//! history printed above it (`Terminal::insert_before`, so it lands in the native scrollback),
//! and the event loop ([`run`]): one task waits on terminal events, engine events, a tick and
//! SIGTERM, feeds them to the [`App`] and carries out its effects. The tick comes from a thread
//! of its own ([`crate::ticker`]: a task that blocks the async runtime must not stop the app's
//! clock); [`crate::stall`] is the diagnostic log of a loop that stops ticking.
//!
//! Where the terminal supports it, crossterm's `DISAMBIGUATE_ESCAPE_CODES` keyboard enhancement is
//! pushed so Shift+Enter (a new line in the input field) is told apart from Enter; it is popped
//! again with the rest of the terminal state.
//!
//! **The cursor position is asked once, at start-up** (before the event stream exists). The reply
//! to a query (`ESC[6n`) comes on the input that crossterm's `EventStream` reads (on Windows
//! `console_events` does): its reader thread holds crossterm's reader lock while it waits for a
//! key, so a query made while the stream is polled times out after 2 s (the TUI died on its
//! first message that way: ratatui's `insert_before` calls `Terminal::clear`, which asks).
//! After start-up the terminal is driven through [`Anchored`], a backend that answers ratatui's
//! cursor questions itself and reports the size the viewport was laid out for; the viewport's
//! place is ratatui's `viewport_area`, moved by `insert_before` and re-anchored by
//! [`Screen::resize`] (see [`reanchor`]).
//!
//! **The viewport is as tall as the live parts need** ([`live_rows`]): the separator, the input
//! field and the status line when idle; an open dialog, running tools, the plan or a streaming
//! answer make it grow up to [`viewport_rows`] while they are there, and it shrinks back after
//! ([`refit`] before each frame), so no empty rows stay between the history and the input field.
//! ratatui fixes an inline viewport's height when the terminal is made, so a new height is a new
//! terminal on the same backend, opened at the viewport's top row (no query either).
//!
//! **The mouse** belongs to the TUI on the adaptive screen (unless the user's settings or `/mouse`
//! leave it to the terminal): there is no native scrollback there, so the wheel scrolls the
//! app's transcript ([`mouse`]). The inline viewport never takes it.
//!
//! The terminal is restored on every way out: a normal return, an error (the viewport is cleared
//! too, then the guard's `Drop`), a panic of the thread that runs the TUI (a hook restores it
//! first, then the previous hook prints the message; panics of other threads are caught by tokio
//! and leave the terminal alone) and SIGTERM (the loop ends normally; the adaptive screen also takes
//! SIGHUP, so that the session ends its background commands when the window is closed). Ctrl+C arrives as a key in
//! raw mode; the app decides what it does.
//!
//! **The window title and the signals** of an unfocused window are [`crate::notify`]'s; here
//! the focus reports are taken off the input and the title is put back with the rest ([`signals`]).

use std::io::{self, Stdout, Write};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{DisableBracketedPaste, Event as TermEvent, PopKeyboardEnhancementFlags};
use crossterm::execute;
use crossterm::terminal::{LeaveAlternateScreen, disable_raw_mode};
use naparnik_core::config::{PermissionMode, SystemEnv};
use naparnik_core::permissions::Confirmations;
use naparnik_core::protocol::{Event, Op};
use ratatui::backend::{Backend, ClearType, CrosstermBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Rect, Size};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Widget as _};
use ratatui::{Terminal, TerminalOptions, Viewport};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::app::{App, AppInput, AppOptions, PassContext, draw, wanted_rows};
use crate::host::{HostReply, HostRequest, ResumeEntry};
use crate::input::normalize_control;
use crate::stall::StallLog;

mod frame_cursor;
use frame_cursor::draw_frame;

/// How often the spinner moves.
pub const TICK: Duration = Duration::from_millis(100);
/// Engine events handled before the viewport is drawn again (a fast stream is drawn in batches).
const EVENT_BATCH: usize = 256;

/// Options of a TUI run.
#[derive(Debug, Clone, Copy)]
pub struct TuiOptions {
    pub no_color: bool,
    pub mode: PermissionMode,
    pub trusted: bool,
    /// The session's confirmations switch (the status line says when they are off).
    pub confirmations: Confirmations,
}

impl TuiOptions {
    /// `no_color` from the environment: `NO_COLOR` set and not empty (no-color.org).
    pub fn from_env(mode: PermissionMode, trusted: bool) -> Self {
        Self {
            no_color: std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()),
            mode,
            trusted,
            confirmations: Confirmations::Normal,
        }
    }
}

impl TuiOptions {
    /// The app for these options at the terminal's current size (80x24 when it is unknown).
    pub fn app(self) -> App {
        let (width, height) = crossterm::terminal::size().unwrap_or((80, 24));
        let mut app = App::new(AppOptions {
            width,
            height,
            no_color: self.no_color,
            mode: self.mode,
            trusted: self.trusted,
        });
        app.set_confirmations(self.confirmations);
        app
    }
}

/// Why [`run`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    /// The user quit, the engine is gone, or SIGTERM or SIGHUP came.
    Quit,
    /// The user chose a session in the `/resume` list: the caller switches to it and runs the
    /// loop again with the same app.
    Resume(ResumeEntry),
    /// The user asked for the external editor (Ctrl+G) on this text: the caller runs it with
    /// the terminal given back ([`AdaptiveTerminal::suspended`]) and runs the loop again.
    Edit(String),
    /// The same for this file itself (a rule file of `/memory`).
    EditFile(PathBuf),
}

/// The host's channels: requests out, answers in (see [`crate::host`]).
pub struct HostIo<'a> {
    pub requests: &'a UnboundedSender<HostRequest>,
    pub replies: &'a mut UnboundedReceiver<HostReply>,
}

/// Rows of the inline viewport for `app` on a terminal of `rows` rows: what its live parts need
/// ([`wanted_rows`]), at most [`viewport_rows`].
pub fn live_rows(app: &App, rows: u16) -> u16 {
    wanted_rows(app, viewport_rows(rows))
}

/// Terminal changes still needing restoration, including on the main thread's panic.
const ALTERNATE: u8 = 2;
static TERMINAL_STATE: AtomicU8 = AtomicU8::new(0);

mod adaptive;
mod alt_codes;
mod console;
#[cfg(windows)]
mod console_events;
mod effects;
mod events;
mod geometry;
mod guard;
mod keyboard;
pub mod line;
mod mouse;
mod signals;
mod terminate;
mod trust;
mod waiting;
pub use trust::ask_trust;
pub use waiting::{await_removals, columns, with_notice};

pub use adaptive::{AdaptiveTerminal, replay_transcript};
use effects::apply;
use events::Reader;
pub use events::app_input;
use geometry::reanchor;
pub use geometry::viewport_rows;
use guard::Guard;
use keyboard::pop_enhancement;
pub use mouse::terminal_copy;
use signals::Signals;
use terminate::Terminate;

/// Puts the terminal back: cursor shown, keyboard enhancement popped, the mouse and focus
/// reporting, paste and raw mode off, the window title restored.
/// Safe to call more than once.
pub fn restore() {
    let mut out = io::stdout();
    pop_enhancement(&TERMINAL_STATE, || {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    });
    // Before raw mode ends, so that a late focus report is not echoed.
    signals::leave(&TERMINAL_STATE, crate::notify::write);
    // Before raw mode ends: on Windows this puts back the console mode of the raw terminal.
    let _ = mouse::capture(&TERMINAL_STATE, false);
    let _ = execute!(out, crossterm::cursor::Show, DisableBracketedPaste);
    let _ = disable_raw_mode();
    if TERMINAL_STATE.fetch_and(!ALTERNATE, Ordering::SeqCst) & ALTERNATE != 0 {
        let _ = execute!(out, LeaveAlternateScreen, crossterm::cursor::Show);
    }
}

/// Installs (once per process) a panic hook that restores the terminal before the previous hook
/// prints the panic message; only for panics of the thread that installs it (see
/// [`chain_panic_hook`]). [`run`] installs it from the thread that runs the TUI.
pub fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| chain_panic_hook(restore));
}

/// Puts `action` in front of the current panic hook, for panics of the calling thread only: the
/// thread whose panic ends the process (the program's main thread, which runs the command and
/// the TUI). A panic of another thread - a tokio worker or blocking thread, whose panic tokio
/// catches and the code recovers from - must not restore the terminal under a running TUI or
/// release the session's locks; the previous hook still reports it.
pub fn chain_panic_hook(action: impl Fn() + Send + Sync + 'static) {
    let owner = std::thread::current().id();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == owner {
            action();
        }
        previous(info);
    }));
}

/// A [`Backend`] that never asks the terminal where its cursor is (see the module docs).
///
/// ratatui asks in `Terminal::clear` (also called by `insert_before`), in `Terminal::resize` and
/// `autoresize`, and when an inline terminal is created. This backend answers with the position
/// it last moved the cursor to; [`open`] moves the cursor to the viewport's anchor first, so the
/// answer is true where ratatui relies on it (creating the terminal) and harmless elsewhere
/// (`clear` only puts the cursor back there; every draw positions it again). It reports the size
/// the viewport was laid out for, so `Terminal::draw` never resizes on its own: a resize goes
/// through [`Screen::resize`], driven by the terminal's resize event.
pub(crate) struct Anchored<B> {
    inner: B,
    size: Size,
    cursor: Position,
    retired: bool,
    frame_show: Option<bool>,
}

#[cfg(test)]
thread_local! {
    /// Cursor position questions ratatui asked an [`Anchored`] backend on this thread (answered
    /// there, never forwarded), over every terminal [`refit`] opens.
    static ANCHORED_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl<B: Backend> Backend for Anchored<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut content = content.peekable();
        if self.frame_show.is_some() && content.peek().is_some() {
            self.inner.hide_cursor()?;
        }
        self.inner.draw(content)
    }

    fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
        self.inner.append_lines(n)
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        if self.retired {
            return Ok(());
        }
        if let Some(show) = &mut self.frame_show {
            *show = true;
            return Ok(());
        }
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        #[cfg(test)]
        ANCHORED_QUERIES.with(|n| n.set(n.get() + 1));
        Ok(self.cursor)
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        let position = position.into();
        self.inner.set_cursor_position(position)?;
        self.cursor = position;
        Ok(())
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> Result<Size, Self::Error> {
        Ok(self.size)
    }

    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.inner.flush()
    }
}

/// An inline terminal of `rows` rows on `inner`, for a screen of `size`, anchored at `cursor`:
/// the cursor is moved there and the viewport opens on that row (moved up when the rows below
/// do not suffice, as ratatui does). Nothing is asked from the terminal.
fn open<B: Backend>(
    inner: B,
    size: Size,
    cursor: Position,
    rows: u16,
) -> Result<Terminal<Anchored<B>>, B::Error> {
    let mut backend = Anchored {
        inner,
        size,
        cursor,
        retired: false,
        frame_show: None,
    };
    backend.set_cursor_position(cursor)?;
    Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(rows),
        },
    )
}

/// Clears the viewport (it is not part of the transcript) and leaves the cursor, shown, at its
/// top-left cell, where the shell continues. Nothing is asked from the terminal.
fn close<B: Backend>(terminal: &mut Terminal<Anchored<B>>) -> Result<(), B::Error> {
    let top = terminal.get_frame().area().as_position();
    let backend = terminal.backend_mut();
    backend.set_cursor_position(top)?;
    backend.clear_region(ClearType::AfterCursor)?;
    terminal.show_cursor()?;
    terminal.backend_mut().flush()
}

/// An obsolete Ratatui terminal must not restore the hardware cursor when dropped.
/// The replacement frame owns visibility; closing the live terminal still restores it.
fn replace_terminal<B: Backend>(old: &mut Terminal<Anchored<B>>, next: Terminal<Anchored<B>>) {
    old.backend_mut().retired = true;
    *old = next;
}

/// The viewport of `terminal` with `rows` rows instead (see the module docs): the old one is
/// cleared and a terminal of the new height is opened on the same backend at the same top row;
/// when the rows below do not suffice, the screen scrolls up (the history above goes on to the
/// scrollback, as ratatui does when it opens an inline viewport). `placeholder` stands in for the
/// backend in the old terminal, which is dropped. Nothing is asked from the terminal.
fn refit<B: Backend>(
    terminal: &mut Terminal<Anchored<B>>,
    rows: u16,
    placeholder: B,
) -> Result<(), B::Error> {
    let area = terminal.get_frame().area();
    if area.height == rows {
        return Ok(());
    }
    // The caret may have been visible for a draft. Hide it before moving the viewport.
    terminal.hide_cursor()?;
    let backend = terminal.backend_mut();
    let size = backend.size;
    backend.set_cursor_position(area.as_position())?;
    backend.clear_region(ClearType::AfterCursor)?;
    let inner = std::mem::replace(&mut backend.inner, placeholder);
    let next = open(inner, size, area.as_position(), rows)?;
    replace_terminal(terminal, next);
    Ok(())
}

type Term = Terminal<Anchored<CrosstermBackend<Stdout>>>;

/// The inline viewport on the real terminal.
struct Screen {
    terminal: Term,
    adaptive: bool,
    /// The terminal size the viewport is laid out for.
    size: Size,
    signals: Signals,
}

impl Screen {
    /// Opens the viewport at the cursor, as tall as `app` needs it at the terminal's size (the
    /// app learns the size first). The only cursor position query of a run: made before the
    /// event stream exists (see the module docs).
    fn start(app: &mut App) -> io::Result<Self> {
        let (width, height) = crossterm::terminal::size()?;
        let (x, y) = crossterm::cursor::position()?;
        let size = Size::new(width, height);
        app.handle(AppInput::Resize(width, height));
        let terminal = open(
            CrosstermBackend::new(io::stdout()),
            size,
            Position::new(x, y),
            live_rows(app, height),
        )?;
        Ok(Self {
            terminal,
            size,
            adaptive: false,
            signals: Signals::default(),
        })
    }

    /// The viewport with `rows` rows (see [`refit`]).
    fn fit(&mut self, rows: u16) -> io::Result<()> {
        refit(
            &mut self.terminal,
            rows,
            CrosstermBackend::new(io::stdout()),
        )
    }

    /// Re-lays the viewport out with `rows` rows for a terminal of `width` x `height` (see
    /// [`reanchor`]): the old one is cleared and a terminal of the new height is opened at the
    /// new anchor (ratatui fixes an inline viewport's height when the terminal is made). No
    /// query, no `Terminal::clear`.
    fn resize(&mut self, width: u16, height: u16, rows: u16) -> io::Result<()> {
        let size = if self.adaptive {
            Size::new(width.max(1), height.max(1))
        } else {
            Size::new(width, height)
        };
        if size == self.size {
            return Ok(());
        }
        if self.adaptive {
            adaptive::resize_fullscreen(&mut self.terminal, size)?;
            self.size = size;
            return Ok(());
        }
        let anchor = reanchor(self.terminal.get_frame().area(), self.size, size, rows);
        self.terminal.hide_cursor()?;
        let backend = self.terminal.backend_mut();
        backend.set_cursor_position(Position::new(0, anchor.clear_from))?;
        backend.clear_region(ClearType::AfterCursor)?;
        backend.flush()?;
        let next = open(
            CrosstermBackend::new(io::stdout()),
            size,
            Position::new(0, anchor.top),
            anchor.rows,
        )?;
        replace_terminal(&mut self.terminal, next);
        self.size = size;
        Ok(())
    }
}

fn insert_history<B: Backend>(
    terminal: &mut Terminal<B>,
    lines: Vec<Line<'static>>,
) -> Result<(), B::Error> {
    let height = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    if height == 0 {
        return Ok(());
    }
    terminal.hide_cursor()?;
    terminal.insert_before(height, |buf| {
        Paragraph::new(lines).render(buf.area, buf);
    })
}

/// Runs the TUI until the user quits, the engine's event channel closes, SIGTERM comes or a
/// session is chosen in the `/resume` list. The caller shuts the engine down afterwards (or
/// switches the session and calls this again with the same app: the history stays in the
/// scrollback, the viewport is drawn anew).
///
/// On every way out, an error too, the viewport is cleared and the terminal restored before
/// this returns. A resize re-lays the viewport out ([`reanchor`]): the app re-wraps the live
/// parts to the new width and the viewport gets the rows they need ([`live_rows`]) on the new
/// terminal; the history already in the scrollback is not re-wrapped.
///
/// `stall_log`: the diagnostic log of a loop that stops ticking ([`crate::stall`]), off with
/// `None`.
pub async fn run(
    ops: &UnboundedSender<Op>,
    events: &mut UnboundedReceiver<Event>,
    mut host: HostIo<'_>,
    app: &mut App,
    stall_log: Option<&Path>,
) -> io::Result<Exit> {
    install_panic_hook();
    let mut lp = Loop::new(stall_log)?;
    let guard = Guard::enter()?;
    let mut screen = Screen::start(app)?;
    let mut terminate = Terminate::new();
    let result = lp
        .run(&mut screen, ops, events, &mut host, app, &mut terminate)
        .await;
    let closed = close(&mut screen.terminal);
    drop(guard);
    let exit = result?;
    closed?;
    Ok(exit)
}

/// The time an input was read or a tick was sent: the app's clock.
fn now() -> Instant {
    Instant::now()
}

/// One engine batch or tick may win select while the next key is already
/// waiting. Allow just that one extra frame, within the same time limit.
#[derive(Default)]
struct InputWork {
    remaining: Duration,
}

impl InputWork {
    fn finish_frame(&mut self, app: &mut App, key: Option<Instant>, woke: Instant, end: Instant) {
        const LIMIT: Duration = Duration::from_millis(250);
        let work = if let Some(start) = key {
            let work = end.saturating_duration_since(start).min(LIMIT);
            self.remaining = LIMIT - work;
            work
        } else {
            end.saturating_duration_since(woke)
                .min(std::mem::take(&mut self.remaining))
        };
        app.exclude_input_work(work);
        if key.is_some() {
            app.hint_shown(end);
        }
    }
}

/// The tick source and the stall log of one run of the loop, and how it pastes by key.
struct Loop {
    ticker: crate::ticker::Ticker,
    log: StallLog,
    clipboard: Option<console::ReadClipboard>,
}

impl Loop {
    fn new(stall_log: Option<&Path>) -> io::Result<Self> {
        Ok(Self {
            ticker: crate::ticker::Ticker::start(TICK, now)?,
            log: StallLog::open(stall_log, now),
            clipboard: console::clipboard(&SystemEnv),
        })
    }

    fn process_input(
        &mut self,
        screen: &mut Screen,
        ops: &UnboundedSender<Op>,
        host: &mut HostIo<'_>,
        app: &mut App,
        input: AppInput,
        pass: PassContext,
    ) -> io::Result<Option<Exit>> {
        let input = console::with_paste(input, app, self.clipboard);
        let resized = match input {
            AppInput::Resize(width, height) => Some((width, height)),
            _ => None,
        };
        // The app first: the new viewport's height depends on the re-wrapped parts.
        let effects = app.handle_in_pass(input, pass);
        self.log.part("app");
        if let Some((width, height)) = resized {
            screen.resize(width, height, live_rows(app, height))?;
        }
        let exit = apply(screen, ops, host, effects)?;
        // After each input, so that a turn that ends and starts in one batch is seen.
        screen
            .signals
            .update(app)
            .iter()
            .for_each(crate::notify::write);
        self.log.part("effects");
        Ok(exit)
    }

    /// The loop of [`run`] on an open screen.
    async fn run(
        &mut self,
        screen: &mut Screen,
        ops: &UnboundedSender<Op>,
        events: &mut UnboundedReceiver<Event>,
        host: &mut HostIo<'_>,
        app: &mut App,
        terminate: &mut Terminate,
    ) -> io::Result<Exit> {
        let mut input = Reader::new();
        app.prepare_transcript();
        draw_frame(&mut screen.terminal, app.is_busy(), |frame| {
            draw(app, frame)
        })?;
        let mut work = InputWork::default();
        loop {
            let mut inputs = Vec::new();
            let mut terminal = None;
            let woken_by = tokio::select! {
                pass = input.next_pass() => {
                    let Some(pass) = pass else { return Ok(Exit::Quit) };
                    terminal = Some(pass);
                    "terminal input"
                },
                event = events.recv() => match event {
                    Some(event) => {
                        inputs.push(AppInput::Engine(event));
                        "engine events"
                    }
                    None => return Ok(Exit::Quit),
                },
                reply = host.replies.recv() => {
                    inputs.extend(reply.map(AppInput::Host));
                    "host reply"
                }
                Some(at) = self.ticker.next() => {
                    inputs.push(AppInput::Tick(at));
                    "tick"
                }
                () = terminate.recv() => return Ok(Exit::Quit),
            };
            let woke = now();
            if matches!(inputs.first(), Some(AppInput::Engine(_))) {
                while inputs.len() < EVENT_BATCH {
                    match events.try_recv() {
                        Ok(event) => inputs.push(AppInput::Engine(event)),
                        Err(_) => break,
                    }
                }
            }
            let tick = inputs.iter().find_map(|i| match i {
                AppInput::Tick(at) => Some(*at),
                _ => None,
            });
            self.log.woke(woken_by, tick);
            let mut input_started = None;
            if let Some(mut pass) = terminal {
                let may_submit = pass.may_submit(app);
                input_started = input.prepare_pass(&mut pass, may_submit).await;
                let mut handled = false;
                while let Some(event) = pass.next_input(&mut screen.signals.focused)? {
                    handled = true;
                    let exit = self.process_input(screen, ops, host, app, event, pass.context)?;
                    if let Some(exit) = exit {
                        // Even on resume or edit, never replay the tail in another context.
                        return Ok(exit);
                    }
                }
                if !handled {
                    // A pass of pointer moves or focus reports needs no frame.
                    self.log.done();
                    continue;
                }
            }
            let mut exit = None;
            for input in inputs {
                let pass = PassContext::default();
                exit = exit.or(self.process_input(screen, ops, host, app, input, pass)?);
            }
            if let Some(exit) = exit {
                return Ok(exit);
            }
            if !screen.adaptive {
                screen.fit(live_rows(app, screen.size.height))?;
            }
            app.prepare_transcript();
            draw_frame(&mut screen.terminal, app.is_busy(), |frame| {
                draw(app, frame)
            })?;
            self.log.part("frame");
            self.log.done();
            work.finish_frame(app, input_started, woke, now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AppEffect;
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use ratatui::backend::TestBackend;
    use std::sync::atomic::AtomicUsize;

    /// A backend that counts the cursor position queries that reach it.
    struct Counting {
        inner: TestBackend,
        queries: usize,
        paint: Vec<&'static str>,
        shows: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl Backend for Counting {
        type Error = <TestBackend as Backend>::Error;

        fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
        where
            I: Iterator<Item = (u16, u16, &'a Cell)>,
        {
            let mut content = content.peekable();
            if content.peek().is_some() {
                self.paint.push("paint");
            }
            self.inner.draw(content)
        }

        fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
            self.inner.append_lines(n)
        }

        fn hide_cursor(&mut self) -> Result<(), Self::Error> {
            self.paint.push("hide");
            self.inner.hide_cursor()
        }

        fn show_cursor(&mut self) -> Result<(), Self::Error> {
            self.paint.push("show");
            self.shows.set(self.shows.get() + 1);
            self.inner.show_cursor()
        }

        fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
            self.queries += 1;
            self.inner.get_cursor_position()
        }

        fn set_cursor_position<P: Into<Position>>(
            &mut self,
            position: P,
        ) -> Result<(), Self::Error> {
            self.paint.push("move");
            self.inner.set_cursor_position(position)
        }

        fn clear(&mut self) -> Result<(), Self::Error> {
            self.inner.clear()
        }

        fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
            self.inner.clear_region(clear_type)
        }

        fn size(&self) -> Result<Size, Self::Error> {
            self.inner.size()
        }

        fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
            self.inner.window_size()
        }

        fn flush(&mut self) -> Result<(), Self::Error> {
            self.inner.flush()
        }
    }

    fn counting(width: u16, height: u16, cursor: (u16, u16)) -> Counting {
        let mut inner = TestBackend::new(width, height);
        inner.set_cursor_position(cursor).unwrap();
        Counting {
            inner,
            queries: 0,
            paint: Vec::new(),
            shows: Default::default(),
        }
    }

    #[test]
    fn replacing_viewports_does_not_show_the_hidden_caret() {
        let size = Size::new(30, 12);
        let live = counting(30, 12, (0, 0));
        let shows = std::rc::Rc::clone(&live.shows);
        let mut terminal = open(live, size, Position::new(0, 0), 3).unwrap();
        terminal.draw(|_| {}).unwrap();

        let placeholder = counting(30, 12, (0, 0));
        let dropped_shows = std::rc::Rc::clone(&placeholder.shows);
        refit(&mut terminal, 6, placeholder).unwrap();
        assert_eq!(dropped_shows.get(), 0);
        terminal.draw(|_| {}).unwrap();
        assert_eq!(shows.get(), 0);

        let next = counting(30, 12, (0, 0));
        let next_shows = std::rc::Rc::clone(&next.shows);
        let next = open(next, size, Position::new(0, 0), 3).unwrap();
        replace_terminal(&mut terminal, next);
        assert_eq!(shows.get(), 0);
        terminal.draw(|_| {}).unwrap();
        assert_eq!(next_shows.get(), 0);

        close(&mut terminal).unwrap();
        drop(terminal);
        assert_eq!(next_shows.get(), 1);
    }

    #[test]
    fn busy_frames_hide_before_paint_and_show_after_editor_position() {
        let size = Size::new(30, 12);
        let live = counting(30, 12, (0, 0));
        let mut terminal = open(live, size, Position::new(0, 0), 3).unwrap();
        let paint = |f: &mut ratatui::Frame<'_>| {
            Paragraph::new("viewport").render(f.area(), f.buffer_mut());
            f.set_cursor_position(Position::new(3, f.area().y + 1));
        };
        terminal.backend_mut().inner.paint.clear();
        draw_frame(&mut terminal, true, paint).unwrap();
        assert_eq!(
            terminal.backend().inner.paint,
            ["hide", "paint", "move", "show"]
        );

        terminal.backend_mut().inner.paint.clear();
        draw_frame(&mut terminal, true, paint).unwrap();
        assert!(!terminal.backend().inner.paint.contains(&"hide"));
        assert!(!terminal.backend().inner.paint.contains(&"paint"));
    }

    fn history(n: usize) -> Vec<Line<'static>> {
        (0..n).map(|i| Line::from(format!("line {i}"))).collect()
    }

    fn draw_box<B: Backend>(terminal: &mut Terminal<B>) {
        terminal
            .draw(|f| {
                Paragraph::new("viewport").render(f.area(), f.buffer_mut());
                f.set_cursor_position(Position::new(3, f.area().y + 1));
            })
            .unwrap();
    }

    #[test]
    fn history_inserts_and_closing_never_ask_the_terminal_for_the_cursor() {
        // ratatui itself asks on every history insert (the cause of the dead TUI).
        let mut plain = Terminal::with_options(
            counting(30, 10, (0, 2)),
            TerminalOptions {
                viewport: Viewport::Inline(4),
            },
        )
        .unwrap();
        let at_start = plain.backend().queries;
        insert_history(&mut plain, history(3)).unwrap();
        assert!(plain.backend().queries > at_start);

        let mut terminal = open(
            counting(30, 10, (0, 2)),
            Size::new(30, 10),
            (0, 2).into(),
            4,
        )
        .unwrap();
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 2, 30, 4));
        draw_box(&mut terminal);
        for n in [3, 1, 12] {
            insert_history(&mut terminal, history(n)).unwrap();
            draw_box(&mut terminal);
        }
        // The viewport was pushed to the bottom rows, the history is above it.
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 6, 30, 4));
        let row = |terminal: &Terminal<Anchored<Counting>>, y: u16| -> String {
            let screen = terminal.backend().inner.inner.buffer();
            (0..30)
                .map(|x| screen[(x, y)].symbol().to_owned())
                .collect()
        };
        assert!(row(&terminal, 5).starts_with("line 11"));
        assert!(row(&terminal, 6).starts_with("viewport"));
        assert_eq!(terminal.backend().inner.queries, 0);

        // Closing clears the viewport only and leaves the cursor at its top.
        close(&mut terminal).unwrap();
        assert!(row(&terminal, 5).starts_with("line 11"));
        for y in 6..10 {
            assert_eq!(row(&terminal, y).trim(), "", "row {y}");
        }
        terminal
            .backend_mut()
            .inner
            .inner
            .assert_cursor_position(Position::new(0, 6));
        assert_eq!(terminal.backend().inner.queries, 0);
    }

    #[test]
    fn the_viewport_grows_and_shrinks_to_what_is_asked_without_asking_the_terminal() {
        let row = |terminal: &Terminal<Anchored<Counting>>, y: u16| -> String {
            let screen = terminal.backend().inner.inner.buffer();
            (0..30)
                .map(|x| screen[(x, y)].symbol().to_owned())
                .collect::<String>()
                .trim_end()
                .to_owned()
        };
        // The cursor questions ratatui asks are answered by [`Anchored`] (the terminal itself,
        // [`Counting`], is never asked), from the position it last moved the cursor to: right
        // only where ratatui relies on it. Counted over all the terminals `refit` opens: one
        // when a terminal is made (at its anchor) and one per `insert_before` (its
        // `Terminal::clear`); a draw or a `refit` itself asks nothing.
        let base = ANCHORED_QUERIES.with(std::cell::Cell::get);
        let asked_so_far = || ANCHORED_QUERIES.with(std::cell::Cell::get) - base;
        let placeholder = || counting(1, 1, (0, 0));
        let mut asked = Vec::new();
        let mut terminal = open(
            counting(30, 12, (0, 2)),
            Size::new(30, 12),
            (0, 2).into(),
            3,
        )
        .unwrap();
        asked.push(("open", asked_so_far()));
        draw_box(&mut terminal);
        asked.push(("draw", asked_so_far()));
        // Room below: it grows downwards from the same top row.
        refit(&mut terminal, 6, placeholder()).unwrap();
        asked.push(("refit 6", asked_so_far()));
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 2, 30, 6));
        draw_box(&mut terminal);
        // The history pushes it to the bottom rows.
        insert_history(&mut terminal, history(10)).unwrap();
        asked.push(("history", asked_so_far()));
        draw_box(&mut terminal);
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 6, 30, 6));
        assert_eq!(row(&terminal, 5), "line 9");
        // Shrinking keeps it right under the history; the rows below are cleared.
        refit(&mut terminal, 3, placeholder()).unwrap();
        asked.push(("refit 3", asked_so_far()));
        draw_box(&mut terminal);
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 6, 30, 3));
        assert_eq!(row(&terminal, 5), "line 9");
        assert_eq!(row(&terminal, 6), "viewport");
        for y in 7..12 {
            assert_eq!(row(&terminal, y), "", "row {y}");
        }
        // Growing past the bottom scrolls the history up.
        refit(&mut terminal, 8, placeholder()).unwrap();
        asked.push(("refit 8", asked_so_far()));
        draw_box(&mut terminal);
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 4, 30, 8));
        assert_eq!(row(&terminal, 3), "line 9");
        assert_eq!(row(&terminal, 4), "viewport");
        // The same height: nothing happens.
        refit(&mut terminal, 8, placeholder()).unwrap();
        asked.push(("refit 8 again", asked_so_far()));
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 4, 30, 8));
        assert_eq!(terminal.backend().inner.queries, 0);
        assert_eq!(
            asked,
            [
                ("open", 1),
                ("draw", 1),
                ("refit 6", 2),
                ("history", 3),
                ("refit 3", 4),
                ("refit 8", 5),
                ("refit 8 again", 5),
            ]
        );
    }

    #[test]
    fn the_panic_hook_acts_only_for_panics_of_the_thread_that_installed_it() {
        static ACTED: AtomicUsize = AtomicUsize::new(0);
        // A thread of its own stands for the main thread.
        std::thread::spawn(|| {
            chain_panic_hook(|| {
                ACTED.fetch_add(1, Ordering::SeqCst);
            });
            // A panic of another thread (a tokio task or blocking job): caught, left alone.
            let task = std::thread::spawn(|| {
                panic!("in a task");
            });
            assert!(task.join().is_err());
            assert_eq!(ACTED.load(Ordering::SeqCst), 0);
            // A panic of the owner thread.
            let main = std::panic::catch_unwind(|| {
                panic!("in main");
            });
            assert!(main.is_err());
            assert_eq!(ACTED.load(Ordering::SeqCst), 1);
        })
        .join()
        .unwrap();
    }
    #[test]
    fn terminal_events_become_app_inputs() {
        let key = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        let now = Instant::now();
        assert!(
            matches!(app_input(TermEvent::Key(key), now), Some(AppInput::Key(k, at)) if k == key && at == now)
        );
        assert!(matches!(
            app_input(TermEvent::Paste("x\ny".into()), now),
            Some(AppInput::Paste(t)) if t == "x\ny"
        ));
        assert!(matches!(
            app_input(TermEvent::Resize(40, 12), now),
            Some(AppInput::Resize(40, 12))
        ));
        assert!(app_input(TermEvent::FocusGained, now).is_none());
        let mouse = |kind| {
            let (column, row, modifiers) = (3, 4, KeyModifiers::NONE);
            app_input(
                TermEvent::Mouse(MouseEvent {
                    kind,
                    column,
                    row,
                    modifiers,
                }),
                now,
            )
        };
        for kind in [
            MouseEventKind::ScrollUp,
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            assert!(matches!(
                mouse(kind),
                Some(AppInput::Mouse(event, at)) if event.kind == kind && at == now
            ));
        }
        for kind in [
            MouseEventKind::Moved,
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::ScrollLeft,
        ] {
            assert!(mouse(kind).is_none());
        }
    }

    /// Windows conhost through ssh ConPTY: Ctrl+D and Ctrl+C arrive as the raw characters 0x04
    /// and 0x03 and must quit like the keys; other raw control characters are no text.
    #[test]
    fn raw_control_characters_quit_and_are_never_typed() {
        let raw = |c: char, at| {
            let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
            app_input(TermEvent::Key(key), at).unwrap()
        };
        let quits = |fx: &[AppEffect]| fx.contains(&AppEffect::Quit);
        let t0 = Instant::now();
        let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
        assert!(quits(&app.handle(raw('\u{4}', t0))));

        let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
        assert!(!quits(&app.handle(raw('\u{3}', t0))));
        assert!(app.quit_armed());
        let second = raw('\u{3}', t0 + Duration::from_millis(300));
        assert!(quits(&app.handle(second)));

        let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
        for (n, c) in ['a', 'b', '\u{1c}', 'c', '\u{7f}'].into_iter().enumerate() {
            app.handle(raw(c, t0 + Duration::from_millis(100 * n as u64)));
        }
        assert_eq!(app.input.text(), "abc");
        // 0x15 is Ctrl+U: the line is cleared up to the cursor.
        app.handle(raw('\u{15}', t0 + Duration::from_secs(1)));
        assert_eq!(app.input.text(), "");
    }

    /// Windows with the Russian layout on: crossterm reports Ctrl+C as Ctrl+`с` (Cyrillic), Ctrl+D
    /// as Ctrl+`в`; they must act like the Latin keys, and plain Cyrillic is still typed.
    #[test]
    fn ctrl_with_the_russian_layout_acts_like_the_latin_keys() {
        use naparnik_core::protocol::{ApprovalKind, Event, Op, Risk};
        let at = |c: char, modifiers, at| {
            let key = KeyEvent::new(KeyCode::Char(c), modifiers);
            app_input(TermEvent::Key(key), at).unwrap()
        };
        let ctrl = |c: char, t| at(c, KeyModifiers::CONTROL, t);
        let quits = |fx: &[AppEffect]| fx.contains(&AppEffect::Quit);
        let interrupts = |fx: &[AppEffect]| fx.contains(&AppEffect::SendOp(Op::Interrupt));
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);

        let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
        assert!(quits(&app.handle(ctrl('в', t0))));

        let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
        assert!(!quits(&app.handle(ctrl('с', t0))));
        assert!(app.quit_armed());
        assert!(quits(&app.handle(ctrl('с', ms(300)))));

        // During a turn the first Ctrl+с interrupts it; so it does in the approval dialog.
        let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
        app.handle(AppInput::Engine(Event::TurnStarted));
        assert!(interrupts(&app.handle(ctrl('с', t0))));
        let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
        app.handle(AppInput::Engine(Event::ApprovalRequested {
            request_id: 1,
            call_id: None,
            kind: ApprovalKind::Tool,
            summary: "dir".into(),
            risk: Some(Risk::Execute),
            reason: None,
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        }));
        assert!(app.approval.is_some());
        assert!(interrupts(&app.handle(ctrl('с', t0))));
        assert!(app.approval.is_none());

        // Plain Cyrillic is text; Ctrl+г (the key of U) clears the line; Ctrl+в with text in the
        // field deletes forward instead of quitting.
        let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
        for (n, c) in "свет".chars().enumerate() {
            app.handle(at(c, KeyModifiers::NONE, ms(100 * n as u64)));
        }
        assert_eq!(app.input.text(), "свет");
        assert!(!quits(&app.handle(ctrl('в', ms(1000)))));
        assert_eq!(app.input.text(), "свет");
        app.handle(ctrl('г', ms(1100)));
        assert_eq!(app.input.text(), "");
    }
}
