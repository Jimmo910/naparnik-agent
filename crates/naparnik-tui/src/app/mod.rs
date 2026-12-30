//! The app: a pure state machine ([`App::handle`]) fed with engine events, keys, pastes,
//! resizes and ticks; it answers with effects ([`AppEffect`]) for the event loop: ops for the
//! engine, lines for the terminal's scrollback, quit. [`draw`] renders the live viewport from the
//! state. Nothing here touches the terminal, so everything is tested without one.
//!
//! Live viewport, top to bottom ([`draw`]): the streaming part of the current answer, the tool
//! calls not yet in the history, the plan panel, the approval prompt, the messages waiting in the
//! queue, a separator, the input field and the status line. Finished parts (the user's message,
//! committed answer lines, done tool calls, notes, the final plan) go to the history with [`AppEffect::InsertHistory`].
//!
//! Keys go through [`App::handle_key`] in focus order: the approval dialog, the `/resume` list,
//! the `/diff` view, the `/theme` and `/config` lists,
//! then the input field ([`InputState`], with the slash commands of [`COMMANDS`] and the project
//! files from [`HostReply::Files`] as completions); the keys the field leaves
//! ([`InputAction::Unhandled`]: Esc, Ctrl+C, Ctrl+D on an empty field, Shift+Tab) are the app's.
//!
//! Keys carry the time they were read, and the app goes by it: a key less than [`BURST_GAP`]
//! after the previous one belongs to a burst (a paste the terminal types as keys, as on Windows),
//! where Enter in the input field is a line break and nothing answers a dialog; the approval
//! dialog takes answers only while a frame shows its choices and not before [`ANSWER_DELAY`]
//! after it was first seen, so keys in flight when it opened are dropped (not given to the input
//! field either). Answers wait for quiet after the key, as do the
//! answers to the deletion question of `/resume`, to `/trust` and to `/rewind`.

mod appearance;
mod approval;
mod background;
mod commands;
mod context;
mod diff;
mod draw;
mod field;
mod history;
mod keys;
pub(crate) mod lines;
mod loops;
mod mcp;
mod modal_keys;
mod pictures;
mod plan;
mod queue;
mod removal;
mod resume;
mod rewind;
mod scroll;
mod server_prompts;
mod session_commands;
mod settings;
mod startup;
mod tools;
pub(crate) mod trust;
mod turn_time;
mod typed;
mod workmate;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent};
use naparnik_core::config::{Keymap, PermissionMode, StatusParts};
use naparnik_core::permissions::Confirmations;
use naparnik_core::protocol::{Event, Op};
use ratatui::text::Line;

pub use approval::{ApprovalPrompt, Choice, approval_diff};
pub use commands::next_mode;
pub use draw::{Areas, dialog_lines, draw, layout, wanted_rows};
pub(crate) use field::{LETTER_GAP, PassContext};
pub use history::LayoutHistoryLine;
pub(crate) use keys::relabel;
pub use naparnik_core::slash::{COMMANDS, Command};
pub use pictures::PasteProblem;
pub use resume::{RESUME_ROWS, ResumeList};
pub use scroll::WHEEL_ROWS;
pub use tools::{COMMAND_TAIL, MAX_DIFF_LINES, SPINNER};

use crate::host::{HostReply, HostRequest, ResumeEntry};
use crate::input::{InputAction, InputState};
use crate::markdown::MarkdownStream;
use crate::text;
use crate::theme::Theme;
use approval::Outcome;
use plan::Plan;
use resume::Picked;
use tools::ToolActivity;
use workmate::input_field;

/// What the app reacts to.
#[derive(Debug, Clone)]
pub enum AppInput {
    Engine(Event),
    /// A key and the time it was read. Only `KeyEventKind::Press` events are handled.
    Key(KeyEvent, Instant),
    /// A character that cannot be told from the release of a key came at this time and is dropped:
    /// it types nothing, but counts as a key for the protection of dialogs.
    LostKey(Instant),
    /// A bracketed paste (never submits).
    Paste(String),
    /// A key asked for a paste, and there is nothing to paste.
    PasteFailed(PasteProblem),
    /// The left button, a drag with it or a notch of the wheel, and the time it was read.
    Mouse(MouseEvent, Instant),
    /// The terminal's new size (columns, rows).
    Resize(u16, u16),
    /// Advances the spinner; the app's clock.
    Tick(Instant),
    /// The host's answer to an [`AppEffect::Host`] request.
    Host(HostReply),
}

/// What the event loop must do.
#[derive(Debug, Clone, PartialEq)]
pub enum AppEffect {
    SendOp(Op),
    /// Logical lines in adaptive mode; already wrapped for the inline fallback.
    InsertHistory(Vec<Line<'static>>),
    /// Logical history with continuation indentation for the adaptive transcript.
    InsertLayoutHistory(Vec<LayoutHistoryLine>),
    /// A complete assistant message; adaptive history renders it at the current width.
    InsertMarkdown(String),
    /// Take the mouse, or leave it to the terminal (`/mouse`).
    Mouse(bool),
    /// Hand this text to the terminal's clipboard (OSC 52).
    TerminalCopy(String),
    Quit,
    /// A request for the host (slash commands that need more than the engine).
    Host(HostRequest),
    /// Resume this session (chosen in the `/resume` list): the loop ends and the host switches.
    Resume(ResumeEntry),
    /// Edit this text in the external editor: the loop ends and the host runs it.
    Edit(String),
    /// Open this file itself in the external editor, in the same way.
    EditFile(PathBuf),
}

/// Start options of the app.
#[derive(Debug, Clone, Copy)]
pub struct AppOptions {
    pub width: u16,
    pub height: u16,
    /// `NO_COLOR`: no colors, only bold/dim/italic.
    pub no_color: bool,
    pub mode: PermissionMode,
    /// The project's settings are trusted (the status line's mark).
    pub trusted: bool,
}

/// Two Ctrl+C on an empty idle field within this time quit; so do two during a turn (the first
/// asked the engine to stop, the second does not wait for it).
pub const DOUBLE_PRESS: Duration = Duration::from_secs(2);

/// Keys that reach the approval dialog sooner than this after it was first on screen do not
/// answer it (they were typed before the question could be read).
pub const ANSWER_DELAY: Duration = Duration::from_millis(500);

/// A key event sooner than this after the previous one is part of a burst: text pasted into a
/// terminal that types it as keys, or separate keystrokes read together after a delay.
pub const BURST_GAP: Duration = Duration::from_millis(8);

/// A dialog waits on both sides of an answer for keys of a paste, even at 25 ms per character.
pub(crate) const ANSWER_GAP: Duration = Duration::from_millis(32);

/// Data for the status line.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusInfo {
    pub mode: PermissionMode,
    /// The session's confirmations switch: with `full-auto` the mode reads
    /// `full-auto, без подтверждений`.
    pub confirmations: Confirmations,
    pub context_percent: Option<f64>,
    pub sliding_5h_percent: Option<f64>,
    pub weekly_percent: Option<f64>,
    /// How much the limits grew, from `Event::Budget`; empty while a turn runs.
    pub sliding_5h_growth: Option<f64>,
    pub weekly_growth: Option<f64>,
    pub session_id: Option<String>,
    pub trusted: bool,
    /// Completion tokens of the running turn (from `Event::Usage`).
    pub turn_tokens: u64,
}

/// A running turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Turn {
    /// When it started: the last tick before `TurnStarted` (or the first one after it).
    pub started: Option<Instant>,
    /// Time the turn spent waiting for the user's answer to a dialog (closed dialogs): not the
    /// model's time, so not in [`App::turn_elapsed`].
    pub waited: Duration,
    /// While a dialog is open: since when it waits (by the app's clock).
    pub waiting_since: Option<Instant>,
}

#[derive(Debug)]
pub struct App {
    width: u16,
    height: u16,
    theme: Theme,
    /// The terminal's font lacks some of the marks (`crate::marks`).
    old_font: bool,
    /// The parts of the status line.
    status_parts: StatusParts,
    /// The `/theme` list while it is open.
    themes: Option<appearance::ThemeList>,
    /// The `/config` list while it is open.
    config: Option<settings::ConfigList>,
    /// The keys of the actions (`[keys]`).
    keys: Keymap,
    /// `Some` while a turn runs.
    pub turn: Option<Turn>,
    /// The assistant message being streamed.
    stream: Option<MarkdownStream>,
    tools: ToolActivity,
    plan: Option<Plan>,
    pub input: InputState,
    files: pictures::Files,
    next_inspection: u64,
    pub approval: Option<ApprovalPrompt>,
    /// The `/resume` list while it is open.
    pub resume: Option<ResumeList>,
    /// The sessions whose deletion was asked for and is not answered yet.
    removing: Vec<std::path::PathBuf>,
    /// `/rewind` and the first Esc that may open it.
    rewind: rewind::Rewind,
    /// The `/diff` view while it is open.
    diff: Option<diff::DiffView>,
    /// The mode for the branch of a `/fork` being switched to.
    fork_mode: Option<PermissionMode>,
    /// The trust question of `/trust` while it is open.
    trust: Option<trust::TrustDialog>,
    /// `/resume N`: the number to pick when the list arrives.
    resume_pick: Option<String>,
    /// `/mcp login` waits for the browser.
    signing_in: bool,
    signing_out: Vec<String>,
    /// The server conversation (for `/status`).
    conversation: Option<String>,
    pub status: StatusInfo,
    /// Spinner frame, advanced by ticks while something runs.
    spinner: usize,
    /// The app's clock: the time of the last tick.
    last_tick: Option<Instant>,
    /// A first Ctrl+C on an empty idle field (with the clock then); a second one within
    /// [`DOUBLE_PRESS`] quits.
    quit_armed: Option<Option<Instant>>,
    /// When the last key was read, adjusted for time spent processing and drawing.
    last_key: Option<Instant>,
    paste_guard: field::PasteGuard,
    /// The typed words of the message being sent, if a part of it was pasted (`typed.rs`).
    typed: Option<String>,
    /// A key that would answer the question of a window and when it was read: given to the window
    /// once no key follows it within the quiet interval for that key.
    held: Option<(KeyEvent, Instant)>,
    loops: loops::Loops,
    queue: queue::Queue,
    background: naparnik_core::background::Background,
    workmate: workmate::Workmate,
    transcript: history::Transcript,
    mouse: history::Mouse,
    /// The numbers of the last answer in the current context (for `/context`).
    context_usage: Option<naparnik_core::context_report::LastUsage>,
    /// The host's wording of an engine event, applied before the app takes it.
    reword: fn(Event, Option<&str>) -> Event,
    network_hint: Option<String>,
}

impl App {
    pub fn new(options: AppOptions) -> Self {
        Self {
            width: options.width.max(1),
            height: options.height.max(1),
            theme: Theme {
                no_color: options.no_color,
                ..Theme::default()
            },
            old_font: false,
            status_parts: StatusParts::default(),
            themes: None,
            config: None,
            keys: Keymap::default(),
            turn: None,
            stream: None,
            tools: ToolActivity::default(),
            plan: None,
            input: input_field(options.width),
            files: pictures::Files::default(),
            next_inspection: 0,
            approval: None,
            resume: None,
            removing: Vec::new(),
            rewind: rewind::Rewind::default(),
            diff: None,
            fork_mode: None,
            trust: None,
            resume_pick: None,
            signing_in: false,
            signing_out: Vec::new(),
            conversation: None,
            status: StatusInfo {
                mode: options.mode,
                confirmations: Confirmations::Normal,
                context_percent: None,
                sliding_5h_percent: None,
                weekly_percent: None,
                sliding_5h_growth: None,
                weekly_growth: None,
                session_id: None,
                trusted: options.trusted,
                turn_tokens: 0,
            },
            spinner: 0,
            last_tick: None,
            quit_armed: None,
            last_key: None,
            paste_guard: field::PasteGuard::default(),
            typed: None,
            held: None,
            loops: loops::Loops::default(),
            queue: queue::Queue::default(),
            background: Default::default(),
            workmate: workmate::Workmate::default(),
            transcript: history::Transcript::default(),
            mouse: history::Mouse::default(),
            context_usage: None,
            reword: |event, _| event,
            network_hint: None,
        }
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    /// The session's confirmations switch (`--yolo`), for the status line.
    pub fn set_confirmations(&mut self, confirmations: Confirmations) {
        self.status.confirmations = confirmations;
    }

    pub fn handle(&mut self, input: AppInput) -> Vec<AppEffect> {
        self.handle_in_pass(input, PassContext::default())
    }

    pub(crate) fn handle_in_pass(&mut self, input: AppInput, pass: PassContext) -> Vec<AppEffect> {
        let mut fx = Vec::new();
        // The time of this input: a key's own, else the app's clock (after a tick, the tick's).
        let at = match &input {
            AppInput::Key(_, at) | AppInput::LostKey(at) | AppInput::Tick(at) => Some(*at),
            _ => None,
        };
        self.loops.see(at, matches!(input, AppInput::Tick(_)));
        match input {
            AppInput::Engine(event) => {
                let event = (self.reword)(event, self.network_hint.as_deref());
                let follow_up = self.follow_up_event(&event);
                self.loops_event(follow_up);
                self.file_event(&event, &mut fx);
                naparnik_core::context_report::LastUsage::track(&mut self.context_usage, &event);
                self.on_event(event.clone(), &mut fx);
                self.queue_event(follow_up, &mut fx);
            }
            AppInput::Key(key, at) if key.kind == KeyEventKind::Press => {
                self.key_pressed(key, at, pass, &mut fx);
            }
            AppInput::LostKey(at) if self.dialog_open() => self.lost_key(at, &mut fx),
            AppInput::Key(..) | AppInput::LostKey(_) => {}
            AppInput::Paste(text) => self.marked_paste(&text, pass.text_at, &mut fx),
            AppInput::PasteFailed(problem) => self.paste_failed(problem, &mut fx),
            AppInput::Mouse(event, at) => self.mouse_event(event, at, &mut fx),
            AppInput::Host(reply) => {
                self.on_host(reply, &mut fx);
                self.yield_themes();
            }
            AppInput::Resize(width, height) => {
                self.width = width.max(1);
                self.height = height.max(1);
                self.input.set_width(self.width);
                self.clear_selection();
                if let Some(approval) = &mut self.approval {
                    approval.laid_out(self.width);
                }
                if let Some(stream) = &mut self.stream {
                    stream.set_width(self.width);
                }
            }
            AppInput::Tick(now) => {
                self.last_tick = Some(now);
                self.mouse_tick();
                self.tick_startup(now);
                self.tick_field(now, &mut fx);
                if let Some(approval) = &self.approval
                    && (approval.on_screen.get() || approval.in_sight.get())
                    && approval.shown_at.get().is_none()
                {
                    approval.shown_at.set(Some(now));
                }
                if let Some(turn) = &mut self.turn
                    && turn.started.is_none()
                {
                    turn.started = Some(now);
                }
                if self.tools.is_running() || self.turn.is_some() {
                    self.spinner = self.spinner.wrapping_add(1);
                }
            }
        }
        self.track_interrupt(&fx);
        self.track_waiting(at.or(self.last_tick));
        self.drive_loops(&mut fx);
        self.record_transcript(&fx);
        self.check_selection();
        fx
    }

    /// Keys in focus order: a selection with the mouse, scrolling the dialogue, the approval
    /// prompt, the trust question, the `/resume` list, global keys, then the input field. `at` is when the key was
    /// read and `burst` also covers a newline or Tab read with text.
    fn handle_key(&mut self, key: KeyEvent, at: Instant, burst: bool, fx: &mut Vec<AppEffect>) {
        let Some(key) = self.remap(key) else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // Also in a burst: held down, these keys can come that fast, and no paste has them.
        if self.view_key(key, fx) {
            return;
        }
        if self.dialog_key(key, at, burst, fx) {
            return;
        }
        if self.field_guard(key, at, burst, fx)
            || self.file_key(key, burst, fx)
            || (!burst && self.handle_find_key(key))
        {
            return;
        }
        if key.code != KeyCode::Esc {
            self.rewind.disarm();
        }
        // Enter in a burst is a line break of the pasted text, never a send.
        let key = if burst && key.code == KeyCode::Enter && key.modifiers.is_empty() {
            KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)
        } else {
            key
        };
        if key.code == KeyCode::Up && key.modifiers.is_empty() && self.edit_queued() {
            self.quit_armed = None;
            return;
        }
        let key = match self.input.handle_key(key) {
            InputAction::Unhandled(key) => key,
            InputAction::Submit(message) => {
                self.quit_armed = None;
                self.submit_noted(message, fx);
                return;
            }
            InputAction::Handled | InputAction::Ignored => {
                self.quit_armed = None;
                return;
            }
        };
        if key.code == KeyCode::Esc && self.turn.is_none() {
            self.quit_armed = None;
            self.idle_esc(at, burst, fx);
            return;
        }
        // The keys the field leaves to the app.
        match key.code {
            KeyCode::Char('c') if ctrl => self.ctrl_c(fx),
            KeyCode::Char('d') if ctrl && self.input.is_empty() => fx.push(AppEffect::Quit),
            KeyCode::Esc => {
                self.quit_armed = None;
                fx.push(AppEffect::SendOp(Op::Interrupt));
            }
            KeyCode::BackTab => {
                self.quit_armed = None;
                self.set_mode(next_mode(self.status.mode), fx);
            }
            _ => self.other_key(key, fx),
        }
    }

    /// The end of a turn: the rest of the answer, every call, the final plan.
    fn end_turn(&mut self, fx: &mut Vec<AppEffect>) {
        if let Some(stream) = &mut self.stream {
            let streamed = stream.text().to_owned();
            stream.finish(&streamed);
        }
        self.flush_stream(fx);
        self.stream = None;
        let lines = self.tools.take_all(self.history_width(), self.theme);
        self.tool_history(lines, fx);
        self.flush_plan(fx);
        self.approval = None;
        self.turn = None;
        // A press that interrupted the turn does not count toward quitting the idle app.
        self.quit_armed = None;
    }

    #[expect(clippy::too_many_lines)] // gates: existing offender
    fn on_event(&mut self, event: Event, fx: &mut Vec<AppEffect>) {
        match event {
            Event::SessionStarted {
                session_id,
                conversation_uuid,
                ..
            } => {
                self.status.session_id = Some(session_id);
                self.conversation = conversation_uuid;
            }
            Event::ConversationStarted { conversation_uuid } => {
                self.conversation = Some(conversation_uuid);
            }
            Event::TurnStarted => {
                self.quit_armed = None;
                self.close_lists();
                self.status.turn_tokens = 0;
                // What the previous turn took is not what this one takes.
                self.status.sliding_5h_growth = None;
                self.status.weekly_growth = None;
                self.turn = Some(Turn {
                    started: self.last_tick,
                    waited: Duration::ZERO,
                    waiting_since: None,
                });
            }
            Event::TextDelta { text } => {
                let (width, opts) = (self.width, self.render_options());
                if self.stream.is_none() {
                    // A blank line between the previous block and this answer.
                    self.history(vec![Line::default()], fx);
                }
                self.stream
                    .get_or_insert_with(|| MarkdownStream::new(width, opts))
                    .push_delta(&text);
                self.flush_stream(fx);
            }
            Event::AssistantMessage { text, .. } => {
                if self.stream.is_none() && !text.is_empty() {
                    self.history(vec![Line::default()], fx);
                    self.stream = Some(MarkdownStream::new(self.width, self.render_options()));
                }
                if let Some(stream) = &mut self.stream {
                    stream.finish(&text);
                }
                self.flush_stream(fx);
                self.stream = None;
            }
            Event::ToolCallStarted {
                call_id,
                name,
                summary,
                kind,
            } => self.tools.start(&call_id, &name, &summary, kind),
            Event::ToolOutputDelta { call_id, text } => self.tools.output(&call_id, &text),
            finished @ Event::ToolCallFinished { .. } => self.on_call_finished(finished, fx),
            Event::ServerToolProgress { name } => self.tools.server_progress(&name),
            Event::ServerToolResult {
                call_id,
                name,
                status,
                summary,
            } => {
                self.tools.server_result(&call_id, &name, status, &summary);
                self.flush_tools(fx);
            }
            Event::PlanUpdated { explanation, items } => {
                self.plan = Some(Plan { explanation, items });
            }
            q @ (Event::ApprovalRequested { .. } | Event::Question { .. }) => self.open_approval(q),
            usage @ Event::Usage { .. } => self.on_usage(&usage),
            budget @ Event::Budget { .. } => self.on_budget(&budget),
            Event::Status {
                context_percent,
                sliding_5h_percent,
                weekly_percent,
                mode,
            } => {
                self.status.context_percent = context_percent;
                self.status.sliding_5h_percent = sliding_5h_percent;
                self.status.weekly_percent = weekly_percent;
                self.status.mode = mode;
            }
            Event::Compacted { status } => {
                self.status.context_percent = None;
                let note = format!("{} ({status})", text::COMPACTED);
                self.note(&note, self.theme.dim(), fx);
            }
            Event::Warning { message } => {
                self.note(
                    &format!("{}: {message}", text::WARNING),
                    self.theme.warning(),
                    fx,
                );
            }
            Event::Notice { message } => self.note(&message, self.theme.dim(), fx),
            Event::ResumeFailed { message, .. } => {
                self.conversation = None;
                self.note(
                    &format!("{}: {message}", text::WARNING),
                    self.theme.warning(),
                    fx,
                );
            }
            Event::Error { message, .. } => {
                self.end_turn(fx);
                self.note(
                    &format!("{}: {message}", text::ERROR),
                    self.theme.error(),
                    fx,
                );
            }
            Event::TurnCompleted { .. } => self.end_turn(fx),
            Event::TurnInterrupted => {
                self.end_turn(fx);
                self.note(text::TURN_INTERRUPTED, self.theme.dim(), fx);
            }
            Event::AttachmentProgress { .. }
            | Event::UserMessage { .. }
            | Event::ReasoningDelta { .. } => {}
        }
    }
}
