//! The window title and the signal that calls the user back: a long turn has ended, or a question
//! waits, while the window is not focused. The state of the dialogue comes in as values and
//! [`Cmd`]s come out, so the TUI (`terminal/signals.rs`) and the line dialogue ([`LineSignals`])
//! share it.
//!
//! Which terminal gets what (their documentation as of 22.12.2026):
//! - OSC 9 (`ESC ] 9 ; text BEL`) is a notification in iTerm2
//!   (<https://iterm2.com/documentation-escape-codes.html>), WezTerm
//!   (<https://wezterm.org/escape-sequences.html>), Ghostty (<https://ghostty.org/docs/vt/reference>),
//!   kitty (<https://sw.kovidgoyal.net/kitty/desktop-notifications/>) and foot (foot-ctlseqs(7),
//!   <https://codeberg.org/dnkl/foot/src/branch/master/doc/foot-ctlseqs.7.scd>).
//! - Windows Terminal gets the bell. It reads OSC 9 as a ConEmu command (progress, working
//!   directory), and its OSC 777 is new in 1.26 and off unless `compatibility.allowOSC777` is set
//!   (<https://github.com/microsoft/terminal/pull/20012>), so it would mostly be silence. The bell
//!   sounds by default and the profile's `bellStyle` decides what else happens
//!   (<https://learn.microsoft.com/windows/terminal/customize-settings/profile-advanced#bell-notification-style>).
//! - No other terminal needs OSC 777 to be told apart, so it is not sent.
//! - tmux, screen and zellij do not hand an OSC 9 on to the terminal around them (tmux only with
//!   `allow-passthrough`, off by default), so there it is the bell.
//!
//! The title: `CSI 22 ; 2 t` saves it and `CSI 23 ; 2 t` restores it (XTWINOPS,
//! <https://invisible-island.net/xterm/ctlseqs/ctlseqs.html>). An empty title is set before the
//! restore, for the terminals without the title stack
//! (<https://github.com/microsoft/terminal/issues/14575>): Windows Terminal then shows the name of the
//! profile, and the ordinary console of Windows the title its window was opened with
//! (`ConhostInternalGetSet::SetWindowTitle` in
//! <https://github.com/microsoft/terminal/blob/main/src/host/outputStream.cpp>). The old title cannot be
//! read: crossterm has no call for it.

use std::fmt;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::{DisableFocusChange, EnableFocusChange};
use crossterm::{Command, execute};
use naparnik_core::config::{EnvSource, Notify};
use naparnik_core::display::{paragraph, strip};
use naparnik_core::protocol::Event;

use crate::text;

/// The end of a turn is signalled when the turn took longer than this (the time it waited for the
/// user's answers not counted).
pub const LONG_TURN: Duration = Duration::from_secs(10);
/// Characters of the project's name in the title and in a notification.
const NAME_CHARS: usize = 40;

/// What is written to the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd {
    SaveTitle,
    Title(String),
    RestoreTitle,
    /// Ask the terminal to report that the window got or lost the focus (mode 1004).
    ReportFocus(bool),
    Bell,
    Osc9(String),
}

impl Command for Cmd {
    fn write_ansi(&self, f: &mut impl fmt::Write) -> fmt::Result {
        match self {
            Self::SaveTitle => f.write_str("\x1b[22;2t"),
            Self::Title(title) => write!(f, "\x1b]2;{title}\x07"),
            Self::RestoreTitle => f.write_str("\x1b]2;\x07\x1b[23;2t"),
            Self::ReportFocus(true) => EnableFocusChange.write_ansi(f),
            Self::ReportFocus(false) => DisableFocusChange.write_ansi(f),
            Self::Bell => f.write_str("\x07"),
            Self::Osc9(message) => write!(f, "\x1b]9;{message}\x07"),
        }
    }

    /// A console without escape sequences: the title through its API, a beep for a signal.
    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        use crossterm::terminal::SetTitle;
        use std::io::Write as _;

        match self {
            // Focus events are always reported by the console.
            Self::SaveTitle | Self::ReportFocus(_) => Ok(()),
            Self::Title(title) => SetTitle(title).execute_winapi(),
            Self::RestoreTitle => SetTitle("").execute_winapi(),
            Self::Bell | Self::Osc9(_) => {
                let mut out = io::stdout();
                out.write_all(b"\x07")?;
                out.flush()
            }
        }
    }
}

/// Writes `cmd` to stdout. A failure loses a signal, nothing more, so it is not reported.
pub(crate) fn write(cmd: &Cmd) {
    let _ = execute!(io::stdout(), cmd);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    Bell,
    Osc9,
}

/// The title and the signals of one run.
#[derive(Debug)]
pub struct Notifier {
    project: String,
    /// `false`: this terminal gets no title.
    titled: bool,
    /// The signal for a window known to be unfocused; `None`: no signals.
    signal: Option<Signal>,
    /// The title last written.
    title: String,
    busy: bool,
    /// The request id of the open question.
    question: Option<u64>,
    /// The own time of the running turn, as last told.
    elapsed: Duration,
}

impl Notifier {
    /// For the project at `root`, by `[tui] notify` and by what `env` says about the terminal. A
    /// dumb terminal gets nothing; the Linux console takes a bell but no title.
    pub fn new(notify: Notify, env: &dyn EnvSource, root: &Path) -> Self {
        let term = env.var("TERM").unwrap_or_default();
        let dumb = term == "dumb";
        let signal = match notify {
            _ if dumb => None,
            Notify::Off => None,
            Notify::Auto if takes_osc9(env) => Some(Signal::Osc9),
            Notify::Auto | Notify::Bell => Some(Signal::Bell),
        };
        Self {
            project: project_name(root),
            titled: !dumb && term != "linux",
            signal,
            title: String::new(),
            busy: false,
            question: None,
            elapsed: Duration::ZERO,
        }
    }

    /// The first title, the old one saved before it; again after another program had the terminal.
    pub(crate) fn start(&mut self) -> Vec<Cmd> {
        let mut out = Vec::new();
        self.title.clear();
        if self.titled {
            out.push(Cmd::SaveTitle);
            self.retitle(&mut out);
        }
        out
    }

    pub(crate) fn titled(&self) -> bool {
        self.titled
    }

    /// Whether anything is ever signalled (only then the focus matters).
    pub(crate) fn signals(&self) -> bool {
        self.signal.is_some()
    }

    /// Takes the state of the dialogue and answers with what to write. `busy`: a turn runs;
    /// `question`: the id of the open one; `elapsed`: the own time of the running or just ended
    /// turn (`None`: not known now); `focused`: `None` where the terminal does not say.
    pub(crate) fn update(
        &mut self,
        busy: bool,
        question: Option<u64>,
        elapsed: Option<Duration>,
        focused: Option<bool>,
    ) -> Vec<Cmd> {
        if busy && !self.busy {
            self.elapsed = Duration::ZERO;
        }
        self.elapsed = elapsed.unwrap_or(self.elapsed);
        let asked = question.is_some() && question != self.question;
        let ended = self.busy && !busy && self.elapsed > LONG_TURN;
        (self.busy, self.question) = (busy, question);
        let mut out = Vec::new();
        self.retitle(&mut out);
        let what = if asked {
            Some(text::NOTIFY_QUESTION)
        } else {
            ended.then_some(text::NOTIFY_DONE)
        };
        out.extend(what.and_then(|what| self.signal_for(what, focused)));
        out
    }

    /// Adds the title when it differs from the one last written.
    fn retitle(&mut self, out: &mut Vec<Cmd>) {
        if !self.titled {
            return;
        }
        let state = match (self.question, self.busy) {
            (Some(_), _) => text::STATUS_WAITING,
            (None, true) => text::TITLE_WORKING,
            (None, false) => text::TITLE_READY,
        };
        let title = text::window_title(&self.project, state);
        if title != self.title {
            self.title.clone_from(&title);
            out.push(Cmd::Title(title));
        }
    }

    /// Nothing for a focused window; the bell while the focus is unknown.
    fn signal_for(&self, what: &str, focused: Option<bool>) -> Option<Cmd> {
        let signal = self.signal?;
        match focused {
            Some(true) => None,
            Some(false) if signal == Signal::Osc9 => {
                Some(Cmd::Osc9(text::notification(what, &self.project)))
            }
            _ => Some(Cmd::Bell),
        }
    }
}

/// A terminal known to show an OSC 9 as a notification, with no multiplexer in between.
fn takes_osc9(env: &dyn EnvSource) -> bool {
    let multiplexer = ["TMUX", "STY", "ZELLIJ"];
    if multiplexer.iter().any(|name| env.var(name).is_some()) {
        return false;
    }
    let var = |name| env.var(name).unwrap_or_default();
    matches!(
        var("TERM_PROGRAM").as_str(),
        "iTerm.app" | "WezTerm" | "ghostty"
    ) || var("LC_TERMINAL") == "iTerm2"
        || matches!(
            var("TERM").as_str(),
            "xterm-ghostty" | "xterm-kitty" | "foot" | "foot-extra"
        )
}

/// The project directory's name without control and invisible characters (they could end the
/// title's sequence or reorder it), cut to [`NAME_CHARS`].
fn project_name(root: &Path) -> String {
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    let clean: String = strip(&name).chars().filter(|c| !c.is_control()).collect();
    paragraph(&clean, NAME_CHARS)
}

/// Where the line dialogue's commands go.
type Sink = Box<dyn FnMut(Cmd) + Send>;

/// The title and the bell of the line dialogue: its turns and questions, by the caller's clock.
/// It has no focus reports, so every signal is the bell. Dropping it puts the title back.
pub struct LineSignals {
    notifier: Option<Notifier>,
    out: Sink,
    started: Option<Instant>,
    waited: Duration,
    asked: Option<Instant>,
}

impl LineSignals {
    /// Writes to stdout; `notifier` is `None` when stdout is not a terminal: nothing is written.
    pub fn stdout(notifier: Option<Notifier>) -> Self {
        Self::new(notifier, Box::new(|cmd| write(&cmd)))
    }

    fn new(mut notifier: Option<Notifier>, mut out: Sink) -> Self {
        if let Some(notifier) = &mut notifier {
            notifier.start().into_iter().for_each(&mut out);
        }
        Self {
            notifier,
            out,
            started: None,
            waited: Duration::ZERO,
            asked: None,
        }
    }

    /// The start and the end of a turn; `goes_on`: the next one starts by itself, so the end of this
    /// one is not the end of the work ([`Self::idle`]).
    pub fn event(&mut self, event: &Event, goes_on: bool, now: Instant) {
        match event {
            Event::TurnStarted => {
                if self.started.is_none() {
                    (self.started, self.waited) = (Some(now), Duration::ZERO);
                }
                self.update(true, None, None);
            }
            Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. }
                if !goes_on =>
            {
                self.idle(now);
            }
            _ => {}
        }
    }

    /// No turn runs and none starts by itself: the end of the work, unless it was told already.
    /// Turns that followed each other count as one.
    pub fn idle(&mut self, now: Instant) {
        let own = |started| {
            now.saturating_duration_since(started)
                .saturating_sub(self.waited)
        };
        let elapsed = self.started.take().map(own);
        self.update(false, None, elapsed);
    }

    /// A question is about to be asked.
    pub fn asked(&mut self, request_id: u64, now: Instant) {
        self.asked = Some(now);
        self.update(true, Some(request_id), None);
    }

    /// The question is answered: its time was not the turn's.
    pub fn answered(&mut self, now: Instant) {
        if let Some(since) = self.asked.take() {
            self.waited = self
                .waited
                .saturating_add(now.saturating_duration_since(since));
        }
        self.update(self.started.is_some(), None, None);
    }

    fn update(&mut self, busy: bool, question: Option<u64>, elapsed: Option<Duration>) {
        if let Some(notifier) = &mut self.notifier {
            let commands = notifier.update(busy, question, elapsed, None);
            commands.into_iter().for_each(&mut self.out);
        }
    }
}

impl Drop for LineSignals {
    fn drop(&mut self) {
        if self.notifier.as_ref().is_some_and(Notifier::titled) {
            (self.out)(Cmd::RestoreTitle);
        }
    }
}

#[cfg(test)]
mod tests;
