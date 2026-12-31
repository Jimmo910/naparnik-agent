//! The approval dialog for `Event::ApprovalRequested` (and, in `asked`, for the model's own questions,
//! `Event::Question`): the question (summary and reason) and the
//! choices "Да (y)", "Да, всегда для <rule> (a)", "Нет (n)", "Нет, с пояснением (Tab)"; the last
//! one opens a comment field whose text goes into `Decision::Deny { comment }`.
//!
//! The dialog takes the keyboard while it is open: text typed before it appeared stays in the input
//! field and is never read as an answer. Keys: `y`, `a`, `n`, `Tab` pick a choice directly; Up/Down
//! (or `k`/`j`) move the highlight and Enter takes it; digits `1`-`4` pick by number; Esc denies.
//! It opens with nothing highlighted: Enter does nothing until a choice is highlighted. When keys
//! count as an answer at all (on screen, after [`ANSWER_DELAY`](super::ANSWER_DELAY), not in a
//! burst) is the app's decision ([`App`](super::App)); an answer is held in
//! [`ApprovalPrompt::pending`] until the quiet interval for its key has passed.
//! The keys count, not the letters: with the Russian layout on, the keys y / a / n / j / k type
//! н / ф / т / о / л, and they answer and move the same ([`crate::input::answer_key`], so `н` is
//! "yes", the key of `y`, never "нет"); the comment field keeps them as text. "Всегда" is not
//! offered for the
//! continue-the-turn question, nor for a call of a client tool that no saved rule would allow next
//! time (the engine decides it: [`ApprovalPrompt::always_for`]), such as a dangerous command
//! ([`naparnik_core::danger::classify`]): the dialog names the danger in a line of its own under
//! the question (once: in full-auto the reason already is that line).
//!
//! In a question about an agent ([`AgentQuestion`]) "всегда" may mean that all agents of the project
//! work without questions, and a running agent has one more choice, "Закончить и отдать найденное"
//! (`o`, щ).
//! At agent startup the title, reason and task scroll together. The user can decline on
//! any page and approve once the whole task has been shown.
//!
//! The question shows the command line by line: each further line of a command of several lines
//! starts with a continuation mark ([`text::APPROVAL_CONTINUATION`]), so `git status #\nrm -rf x`
//! never reads as one commented-out line. A question taller than the room left for it shows its
//! first lines, "… ещё N строк" and its last lines; the choices (one line each; "всегда"
//! about agents or a file is never cut but wrapped) always come first. A dialog that still does not
//! fit waits for a frame with all choices, except for declining an agent's task.
//!
//! The question about a run without the sandbox never hides a line of its command: when the
//! command does not fit, the dialog shows a window of it with a line "строки a-b из N" and
//! PgDn/PgUp scroll it ([`ApprovalPrompt::scroll_key`]); the dialog counts as on
//! screen, and takes an answer, only once every line of the command has been drawn. The reason
//! under the question is one paragraph of at most 300 characters (the engine caps the model's
//! reason, [`naparnik_core::display::paragraph`]).
//!
//! An edit's question carries the engine's preview of the change (the unified diff); the dialog
//! shows up to [`MAX_DIFF_LINES`](super::MAX_DIFF_LINES) lines between the question and the choices.
//! Both sides of a change take priority over context. A warning about omitted changes
//! must fit too, or the dialog takes no answer.

mod agent;
mod always;
mod asked;
mod diff;
mod preview;
mod refused;
#[cfg(test)]
mod task_tests;

pub use diff::approval_diff;

use std::cell::{Cell, RefCell};
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::danger;
use naparnik_core::display::sanitize;
use naparnik_core::protocol::{AgentQuestion, ApprovalKind, Decision, Risk};
use naparnik_core::user_question::UserQuestion;
use ratatui::text::{Line, Span};

use super::lines::{truncate, wrap_all};
use crate::text;
use crate::theme::Theme;
use preview::{PreviewKind, PromptRows};

/// The marker, the number and a space before the text of a choice.
const CHOICE_INDENT: u16 = 5;

/// A choice of the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Allow,
    Always,
    Deny,
    DenyWithComment,
    /// The agent that asks finishes and returns what it has.
    FinishAgent,
}

/// A pending approval request and the dialog's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalPrompt {
    pub request_id: u64,
    pub kind: ApprovalKind,
    pub summary: String,
    pub reason: Option<String>,
    /// The agent's task or a preview of the change, from the engine.
    pub preview: Option<String>,
    preview_kind: PreviewKind,
    body_rows: RefCell<PromptRows>,
    /// What "всегда" allows (a permission rule, or a server tool for this session); `None` when
    /// there is no such choice.
    pub always: Option<String>,
    /// Why the command is dangerous ("опасная команда: удаление файлов"), for a command.
    pub danger: Option<String>,
    risk: Option<Risk>,
    /// The question is about an agent and has more choices.
    pub agent: Option<AgentQuestion>,
    /// The model's own question; then nothing above but the id says anything.
    pub(crate) asked: Option<UserQuestion>,
    /// Index into [`ApprovalPrompt::choices`] of the highlighted choice; none at first.
    pub selected: Option<usize>,
    /// `Some` while the comment of "Нет, с пояснением" is typed.
    pub comment: Option<String>,
    comment_pace: refused::CommentPace,
    slash_input: bool,
    /// Text was pasted or typed in a burst and not taken ([`refused`]).
    text_refused: bool,
    /// The dialog can take input after the last frame (set by [`draw`](super::draw)).
    pub(crate) on_screen: Cell<bool>,
    /// When the dialog was first seen on screen: the time of the first key or tick after a frame
    /// that showed it (reset when a frame cannot show it).
    pub(crate) shown_at: Cell<Option<Instant>>,
    /// The decision, its key and the time it was read.
    pub pending: Option<(Decision, KeyCode, Instant)>,
    /// The scrolled window of the question ([`ApprovalPrompt::scroll_key`]).
    pub(crate) scroll: Scroll,
}

/// The window of the question's lines and how far it has been seen (set while drawing).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Scroll {
    /// The width at which the command's rows were counted.
    command_width: Cell<u16>,
    /// The first line of the window.
    first: Cell<usize>,
    /// The window of the last [`ApprovalPrompt::lines`]: first line, end (exclusive), total.
    window: Cell<(usize, usize, usize)>,
    /// Every line before this one has been drawn (the window grows it only from where it was).
    seen: Cell<usize>,
    /// Replaces the command's key legend only when painting the finished layout.
    unread_hint: Cell<Option<refused::UnreadHint>>,
}

impl Scroll {
    /// PgDn and PgUp move by the height of the question window less one line.
    pub(super) fn key(&self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::PageDown => self.step(true, usize::MAX),
            KeyCode::PageUp => self.step(false, usize::MAX),
            _ => return false,
        }
        true
    }

    /// A notch of the wheel; `false`: the whole question is in sight, nothing to scroll.
    pub(super) fn wheel(&self, down: bool) -> bool {
        let (first, end, total) = self.window.get();
        if end - first >= total {
            return false;
        }
        self.step(down, super::WHEEL_ROWS);
        true
    }

    /// Moves by `rows`, at most by the window less one line: no line is ever skipped.
    fn step(&self, down: bool, rows: usize) {
        self.unread_hint.set(None);
        let (first, end, total) = self.window.get();
        let step = end.saturating_sub(first).saturating_sub(1).max(1).min(rows);
        self.first.set(match down {
            true if end < total => self.limit_command_scroll(first + step),
            true => first,
            false => first.saturating_sub(step),
        });
    }

    /// Unsandboxed runs require scrolling through the question.
    /// Other questions show the first and last lines around a cut ([`middle_cut`]).
    pub(super) fn within(
        &self,
        require_all: bool,
        question: Vec<Line<'static>>,
        room: usize,
        theme: Theme,
    ) -> Vec<Line<'static>> {
        if require_all {
            return self.scrolled(&question, room, theme, text::approval_scroll);
        }
        self.window.set((0, question.len(), question.len()));
        middle_cut(question, room, theme)
    }

    /// `lines` in at most `room` rows: a window of them and `marker` (its first and last line, the
    /// total) when they do not fit.
    pub(super) fn scrolled(
        &self,
        lines: &[Line<'static>],
        room: usize,
        theme: Theme,
        marker: fn(usize, usize, usize) -> String,
    ) -> Vec<Line<'static>> {
        let total = lines.len();
        let range = self.page(total, room);
        let mut out = lines[range.clone()].to_vec();
        if total <= room {
            return out;
        }
        out.push(Line::from(Span::styled(
            marker(range.start + 1, range.end, total),
            theme.dim(),
        )));
        out
    }

    /// Keep one row for the position marker when there are several pages.
    fn page(&self, total: usize, room: usize) -> std::ops::Range<usize> {
        if total <= room {
            self.window.set((0, total, total));
            return 0..total;
        }
        let height = room.saturating_sub(1).max(1);
        let first = self.first.get().min(total - height);
        self.first.set(first);
        self.window.set((first, first + height, total));
        first..first + height
    }

    /// Every line of the question has been drawn.
    pub(super) fn complete(&self) -> bool {
        let (_, _, total) = self.window.get();
        self.seen.get() >= total
    }

    /// The window just drawn counts as seen when it starts within what was seen already.
    pub(super) fn drawn(&self) {
        let (first, end, _) = self.window.get();
        if first <= self.seen.get() {
            self.seen.set(self.seen.get().max(end));
        }
    }
}

/// What a key did in the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Still open.
    Open,
    /// Answered: the dialog closes.
    Decided(Decision),
}

fn local_only_comment(comment: &str) -> bool {
    matches!(
        naparnik_core::slash::parse(comment.replace('\n', " ").trim()),
        Some(naparnik_core::slash::Command::Research(_))
    )
}

impl ApprovalPrompt {
    /// The dialog for a request; `tool` is the name of the call it is about (from its
    /// `ToolCallStarted`), when known. "Всегда" for a tool: [`Self::always_for`].
    pub fn new(
        request_id: u64,
        kind: ApprovalKind,
        summary: String,
        risk: Option<Risk>,
        reason: Option<String>,
        preview: Option<String>,
        tool: Option<&str>,
    ) -> Self {
        let danger = (kind == ApprovalKind::Tool && risk == Some(Risk::Execute))
            .then(|| danger::classify(&summary))
            .flatten()
            .map(|d| d.to_string());
        Self {
            request_id,
            kind,
            summary,
            reason,
            preview,
            preview_kind: PreviewKind::of(kind, risk, tool),
            body_rows: RefCell::default(),
            always: None,
            danger,
            risk,
            agent: None,
            asked: None,
            selected: None,
            comment: None,
            comment_pace: refused::CommentPace::default(),
            slash_input: false,
            text_refused: false,
            on_screen: Cell::new(false),
            shown_at: Cell::new(None),
            pending: None,
            scroll: Scroll::default(),
        }
    }

    /// The choices offered, in order.
    pub fn choices(&self) -> Vec<Choice> {
        let limit = self.kind == ApprovalKind::ServerToolLimit;
        let offered = |choice: &Choice| match choice {
            Choice::Always => !limit && (self.always.is_some() || self.agents_always().is_some()),
            // At the limit: continue (the engine starts the count again) or stop the turn.
            Choice::DenyWithComment => !limit,
            Choice::FinishAgent => self.agent.is_some_and(AgentQuestion::can_finish),
            Choice::Allow | Choice::Deny => true,
        };
        [
            Choice::Allow,
            Choice::Always,
            Choice::Deny,
            Choice::DenyWithComment,
            // After the usual ones, so that their numbers are the same in every question.
            Choice::FinishAgent,
        ]
        .into_iter()
        .filter(offered)
        .collect()
    }

    fn label(&self, choice: Choice) -> String {
        let limit = self.kind == ApprovalKind::ServerToolLimit;
        match choice {
            Choice::Allow if limit => text::APPROVAL_LIMIT_CONTINUE.to_owned(),
            Choice::Deny if limit => text::APPROVAL_LIMIT_STOP.to_owned(),
            Choice::Allow => text::APPROVAL_YES.to_owned(),
            Choice::Always if self.agents_always().is_some() => {
                format!("{} (a)", self.agents_always().unwrap_or_default())
            }
            Choice::Always => format!(
                "{} {} (a)",
                text::APPROVAL_ALWAYS_FOR,
                sanitize(self.always.as_deref().unwrap_or_default())
                    .replace('\n', text::APPROVAL_LINE_BREAK)
            ),
            Choice::FinishAgent => format!("{} (o)", AgentQuestion::FINISH_LABEL),
            Choice::Deny => text::APPROVAL_NO.to_owned(),
            Choice::DenyWithComment => text::APPROVAL_NO_COMMENT.to_owned(),
        }
    }

    /// Takes `choice`: a decision, or the comment field for "Нет, с пояснением".
    fn take(&mut self, choice: Choice) -> Outcome {
        match choice {
            Choice::Allow | Choice::Always if !self.can_approve() => Outcome::Open,
            Choice::Allow => Outcome::Decided(Decision::Allow),
            Choice::Always => Outcome::Decided(Decision::AllowAlways),
            Choice::FinishAgent => Outcome::Decided(Decision::FinishAgent),
            Choice::Deny => Outcome::Decided(Decision::Deny { comment: None }),
            Choice::DenyWithComment => {
                self.comment = Some(String::new());
                Outcome::Open
            }
        }
    }

    /// Called by [`draw`](super::draw): whether the frame shows the whole dialog. A scrolled
    /// command counts as shown whole only once each of its lines has been drawn.
    pub(crate) fn drawn(&self, whole: bool) {
        if whole {
            self.scroll.drawn();
        }
        let active = if self.preview_kind == PreviewKind::AgentTask {
            self.task_input(whole)
        } else {
            whole && (self.asked.is_some() || self.scroll.complete())
        };
        self.on_screen.set(active);
        if active {
            self.scroll.unread_hint.set(None);
        } else {
            self.shown_at.set(None);
        }
    }

    pub(crate) fn scroll_key(&mut self, key: KeyEvent) -> bool {
        self.scroll.key(key)
    }

    /// A command typed into the wrong modal must not make its letters answer y/a/n.
    pub(super) fn blocks_slash(&mut self, key: KeyEvent) -> bool {
        if self.comment.is_some() {
            return false;
        }
        if self.slash_input {
            self.slash_input = !matches!(key.code, KeyCode::Enter | KeyCode::Esc);
            return true;
        }
        if key.code == KeyCode::Char('/')
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            self.pending = None;
            self.slash_input = true;
        }
        self.slash_input
    }

    /// A key while the dialog is open (Ctrl+C is handled by the app before this).
    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if let Some(comment) = &mut self.comment {
            match key.code {
                KeyCode::Enter => {
                    if local_only_comment(comment) {
                        comment.clear();
                        return Outcome::Open;
                    }
                    let text = comment.replace('\n', " ").trim().to_owned();
                    return Outcome::Decided(Decision::Deny {
                        comment: Some(text).filter(|t| !t.is_empty()),
                    });
                }
                KeyCode::Esc => return Outcome::Decided(Decision::Deny { comment: None }),
                KeyCode::Backspace => {
                    comment.pop();
                }
                KeyCode::Char(c) if plain => comment.push(c),
                _ => {}
            }
            return Outcome::Open;
        }
        // Not a text field: the keys of y / a / n answer with the Russian layout on too.
        let key = crate::input::answer_key(key);
        let choices = self.choices();
        let by_key = match key.code {
            KeyCode::Esc => return Outcome::Decided(Decision::Deny { comment: None }),
            KeyCode::Tab if choices.contains(&Choice::DenyWithComment) => {
                Some(Choice::DenyWithComment)
            }
            KeyCode::Enter => self.selected.and_then(|i| choices.get(i)).copied(),
            KeyCode::Up => {
                self.up(choices.len());
                None
            }
            KeyCode::Down => {
                self.down(choices.len());
                None
            }
            KeyCode::Char(c) if plain => match c {
                'y' | 'Y' => Some(Choice::Allow),
                'a' | 'A' if choices.contains(&Choice::Always) => Some(Choice::Always),
                'n' | 'N' => Some(Choice::Deny),
                'k' => {
                    self.up(choices.len());
                    None
                }
                'j' => {
                    self.down(choices.len());
                    None
                }
                '1'..='9' => c
                    .to_digit(10)
                    .and_then(|d| usize::try_from(d).ok())
                    .and_then(|d| choices.get(d.wrapping_sub(1)).copied()),
                _ => self.agent_choice(c),
            },
            _ => None,
        };
        match by_key {
            Some(choice) => self.take(choice),
            None => Outcome::Open,
        }
    }

    /// Up from nothing highlighted goes to the last choice.
    fn up(&mut self, count: usize) {
        self.selected = Some(match self.selected {
            None => count.saturating_sub(1),
            Some(i) => i.saturating_sub(1),
        });
    }

    /// Down from nothing highlighted goes to the first choice.
    fn down(&mut self, count: usize) {
        self.selected = Some(match self.selected {
            None => 0,
            Some(i) => (i + 1).min(count.saturating_sub(1)),
        });
    }

    fn title(&self, width: u16, theme: Theme) -> Vec<Line<'static>> {
        let summary = sanitize(&self.summary);
        let lead = match self.kind {
            ApprovalKind::ContinueTurn => text::APPROVAL_CONTINUE.to_owned(),
            ApprovalKind::ServerTool => {
                format!("{} {}", text::APPROVAL_QUESTION, text::SERVER_TOOL)
            }
            ApprovalKind::ServerToolLimit => text::APPROVAL_LIMIT.to_owned(),
            ApprovalKind::Tool => text::APPROVAL_QUESTION.to_owned(),
            ApprovalKind::RestoreDirs => text::APPROVAL_DIRS.to_owned(),
            ApprovalKind::Unsandboxed => text::APPROVAL_UNSANDBOXED.to_owned(),
        };
        let style = theme.warning().patch(theme.bold());
        let question: Vec<Line<'static>> = summary
            .split('\n')
            .enumerate()
            .map(|(n, part)| {
                if n == 0 {
                    Line::from(Span::styled(format!("{lead} {part}"), style))
                } else {
                    Line::from(vec![
                        Span::styled(text::APPROVAL_CONTINUATION, theme.dim()),
                        Span::styled(part.to_owned(), style),
                    ])
                }
            })
            .collect();
        wrap_all(question, width)
    }

    /// Reserve the choices and keys first, then fit the question and preview above them.
    pub(crate) fn lines(&self, width: u16, theme: Theme, rows: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for (n, choice) in self.choices().into_iter().enumerate() {
            lines.extend(self.choice_lines(n, choice, width, theme));
        }
        match &self.comment {
            Some(comment) => {
                lines.push(refused::comment_line(
                    text::APPROVAL_COMMENT,
                    comment,
                    width,
                    theme,
                ));
                lines.push(Line::from(Span::styled(
                    self.comment_pace.hint(comment, text::APPROVAL_COMMENT_KEYS),
                    theme.dim(),
                )));
            }
            None => {
                lines.push(Line::from(Span::styled(self.keys(), theme.dim())));
            }
        }
        let mut tail = wrap_all(lines, width);
        let mut head = self.head(width, rows.saturating_sub(tail.len()), theme);
        if self.preview_kind == PreviewKind::AgentTask {
            self.task_hint(&mut tail, theme);
        }
        head.extend(tail);
        head
    }

    /// The choice with index `n`: one line, cut to the width; what "всегда" means for agents or
    /// a file is never cut but wrapped under itself.
    fn choice_lines(
        &self,
        n: usize,
        choice: Choice,
        width: u16,
        theme: Theme,
    ) -> Vec<Line<'static>> {
        let highlighted = self.selected == Some(n);
        let marker = if highlighted && self.comment.is_none() {
            "› "
        } else {
            "  "
        };
        let style = if highlighted {
            theme.accent().patch(theme.bold())
        } else {
            ratatui::style::Style::new()
        };
        let label = self.label(choice);
        let rows = self.label_rows(choice, label, width.saturating_sub(CHOICE_INDENT));
        let line = |(row, text): (usize, String)| {
            let lead = if row == 0 {
                format!("{marker}{}. ", n + 1)
            } else {
                " ".repeat(usize::from(CHOICE_INDENT))
            };
            truncate(
                Line::from(Span::styled(format!("{lead}{text}"), style)),
                width,
            )
        };
        rows.into_iter().enumerate().map(line).collect()
    }

    /// The reason lines under the question, then the danger of a dangerous command (once: in
    /// full-auto the reason already is that line).
    fn reason_lines(&self, width: u16, theme: Theme) -> Vec<Line<'static>> {
        let mut reason = self
            .reason
            .as_deref()
            .map(|reason| {
                let lines = sanitize(reason)
                    .lines()
                    .map(|l| Line::from(Span::styled(format!("  {l}"), theme.dim())))
                    .collect();
                wrap_all(lines, width)
            })
            .unwrap_or_default();
        if let Some(danger) = self.danger.as_deref()
            && self.reason.as_deref() != Some(danger)
        {
            reason.extend(wrap_all(
                vec![Line::from(Span::styled(
                    format!("  {}", capitalize(danger)),
                    theme.warning(),
                ))],
                width,
            ));
        }
        reason
    }
}

/// The first letter in upper case (the danger as a line of its own).
fn capitalize(line: &str) -> String {
    let mut chars = line.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// `lines` in at most `room` lines (but never fewer than two): the first ones, "… ещё N строк",
/// the last ones.
fn middle_cut(lines: Vec<Line<'static>>, room: usize, theme: Theme) -> Vec<Line<'static>> {
    if lines.len() <= room {
        return lines;
    }
    let keep = room.max(2) - 1;
    let first = keep.div_ceil(2);
    let last = keep - first;
    let hidden = lines.len() - first - last;
    let mut out = Vec::with_capacity(keep + 1);
    let mut rest = lines.into_iter();
    out.extend(rest.by_ref().take(first));
    out.push(Line::from(Span::styled(
        text::more_lines(hidden),
        theme.dim(),
    )));
    out.extend(rest.skip(hidden));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_research_command_cannot_answer_a_parent_approval() {
        let mut prompt =
            ApprovalPrompt::new(1, ApprovalKind::Tool, String::new(), None, None, None, None);
        for chr in "/research cancel".chars() {
            assert!(prompt.blocks_slash(KeyEvent::new(KeyCode::Char(chr), KeyModifiers::NONE)));
        }
        assert!(prompt.blocks_slash(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
        assert!(!prompt.blocks_slash(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
        prompt.comment = Some("/research private fixture".to_owned());
        assert_eq!(
            prompt.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Outcome::Open
        );
        assert!(prompt.comment.as_deref() == Some(""));
        prompt.paste("/research fixture-private-paste");
        assert!(matches!(
            prompt.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Outcome::Open
        ));
        assert!(prompt.comment.as_deref() == Some(""));
    }

    #[test]
    fn a_deny_comment_may_name_agents() {
        let mut prompt = prompt(ApprovalKind::Tool);
        assert_eq!(prompt.handle_key(key(KeyCode::Tab)), Outcome::Open);
        let comment = "Поручи агенту в src/main.rs проверить это";
        prompt.paste(comment);
        assert_eq!(
            prompt.handle_key(key(KeyCode::Enter)),
            Outcome::Decided(Decision::Deny {
                comment: Some(comment.into()),
            })
        );
    }

    #[test]
    fn a_paste_into_the_comment_is_cleaned() {
        let mut prompt = prompt(ApprovalKind::Tool);
        prompt.handle_key(key(KeyCode::Tab));
        prompt.paste("a\r\nb\u{1b}[2J\rc");
        assert_eq!(prompt.comment.as_deref(), Some("a\nb[2J\nc"));
        let comment = Some("a b[2J c".to_owned());
        let decided = Outcome::Decided(Decision::Deny { comment });
        assert_eq!(prompt.handle_key(key(KeyCode::Enter)), decided);
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn prompt(kind: ApprovalKind) -> ApprovalPrompt {
        ApprovalPrompt::new(
            1,
            kind,
            "cargo test".into(),
            Some(Risk::Execute),
            None,
            None,
            Some("run_command"),
        )
        .always_for(Some("run_command(cargo test)".into()))
    }

    /// The rule of the engine, whole also when it names a long path; without one there is no
    /// "всегда" and `a` does nothing.
    #[test]
    fn always_names_the_rule_it_adds() {
        assert!(shown(&prompt(ApprovalKind::Tool)).contains("для run_command(cargo test) (a)"));
        let file = |rule: Option<&str>| {
            let (kind, risk) = (ApprovalKind::Tool, Some(Risk::ReadOnly));
            ApprovalPrompt::new(1, kind, "x".into(), risk, None, None, Some("read_file"))
                .always_for(rule.map(str::to_owned))
        };
        let rule = format!("read_file(/{}/конец.md)", "папка/".repeat(20));
        let lines = file(Some(&rule)).lines(40, Theme::default(), 30);
        assert!(lines.iter().all(|line| line.width() <= 40));
        let text: String = lines.iter().map(ToString::to_string).collect();
        assert!(
            text.replace(' ', "").contains(&format!("{rule}(a)")),
            "{text}"
        );
        let mut none = file(None);
        assert_eq!(
            none.choices(),
            [Choice::Allow, Choice::Deny, Choice::DenyWithComment]
        );
        assert_eq!(none.handle_key(key(KeyCode::Char('a'))), Outcome::Open);
        assert_eq!(none.handle_key(key(KeyCode::Char('ф'))), Outcome::Open);
        let text = shown(&none);
        assert!(
            !text.contains("всегда") && text.contains("или y/n/Tab;"),
            "{text}"
        );
        let server = ApprovalPrompt::new(
            1,
            ApprovalKind::ServerTool,
            "search q".into(),
            None,
            None,
            None,
            Some("search"),
        );
        let mut once = server.clone().always_for(None);
        assert!(!once.choices().contains(&Choice::Always));
        assert!(!shown(&once).contains("всегда"));
        assert_eq!(once.handle_key(key(KeyCode::Char('a'))), Outcome::Open);
        let forwarded = server.clone().about_agent(Some(AgentQuestion::Other));
        let mut once = forwarded.clone().always_for(None);
        assert!(!once.choices().contains(&Choice::Always));
        assert_eq!(once.handle_key(key(KeyCode::Char('a'))), Outcome::Open);
        let mut forwarded = forwarded.always_for(Some("search".into()));
        assert!(forwarded.choices().contains(&Choice::Always));
        assert!(forwarded.choices().contains(&Choice::FinishAgent));
        assert!(shown(&forwarded).contains("search до конца работы этого агента (a)"));
        let narrow = forwarded.lines(40, Theme::default(), 20);
        let labels: String = narrow.iter().map(ToString::to_string).collect();
        let labels = labels.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(labels.contains("search до конца работы этого агента (a)"));
        assert_eq!(
            forwarded.handle_key(key(KeyCode::Char('a'))),
            Outcome::Decided(Decision::AllowAlways)
        );
        let server = server.always_for(Some("search".into()));
        assert_eq!(server.always.as_deref(), Some("search в этой сессии"));
        assert!(server.choices().contains(&Choice::Always));
        let cont = prompt(ApprovalKind::ContinueTurn);
        assert_eq!(cont.always, None);
        assert_eq!(
            cont.choices(),
            [Choice::Allow, Choice::Deny, Choice::DenyWithComment]
        );
    }

    /// A run without the sandbox: the question says so, the reason is shown, "always" is
    /// neither offered nor taken by its key.
    #[test]
    fn an_unsandboxed_run_has_no_always_and_shows_the_reason() {
        let mut p = ApprovalPrompt::new(
            1,
            ApprovalKind::Unsandboxed,
            "npm ci".into(),
            Some(Risk::Execute),
            Some("без изоляции; причина: нужна сеть".into()),
            None,
            Some("run_command"),
        );
        assert_eq!(p.always, None);
        assert_eq!(
            p.choices(),
            [Choice::Allow, Choice::Deny, Choice::DenyWithComment]
        );
        assert_eq!(p.handle_key(key(KeyCode::Char('a'))), Outcome::Open);
        let shown: String = p
            .lines(80, Theme::default(), 20)
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    + "\n"
            })
            .collect();
        assert!(
            shown.contains(&format!("{} npm ci", text::APPROVAL_UNSANDBOXED)),
            "{shown}"
        );
        assert!(shown.contains("причина: нужна сеть"), "{shown}");
        assert!(!shown.contains(text::APPROVAL_ALWAYS_FOR), "{shown}");
    }

    #[test]
    fn arrows_move_and_enter_takes_the_highlighted_choice() {
        let mut p = prompt(ApprovalKind::Tool);
        assert_eq!(p.selected, None);
        assert_eq!(p.handle_key(key(KeyCode::Enter)), Outcome::Open);
        assert_eq!(p.handle_key(key(KeyCode::Up)), Outcome::Open);
        assert_eq!(p.selected, Some(3));
        let mut p = prompt(ApprovalKind::Tool);
        p.handle_key(key(KeyCode::Down));
        assert_eq!(p.selected, Some(0));
        p.handle_key(key(KeyCode::Up));
        assert_eq!(p.selected, Some(0));
        p.handle_key(key(KeyCode::Down));
        p.handle_key(key(KeyCode::Char('j')));
        assert_eq!(p.selected, Some(2));
        for _ in 0..5 {
            p.handle_key(key(KeyCode::Down));
        }
        assert_eq!(p.selected, Some(3));
        p.handle_key(key(KeyCode::Char('k')));
        assert_eq!(
            p.handle_key(key(KeyCode::Enter)),
            Outcome::Decided(Decision::Deny { comment: None })
        );
        let mut p = prompt(ApprovalKind::Tool);
        assert_eq!(
            p.handle_key(key(KeyCode::Char('2'))),
            Outcome::Decided(Decision::AllowAlways)
        );
    }

    #[test]
    fn limit_dialog_offers_continue_or_stop_in_plain_words() {
        let mut p = ApprovalPrompt::new(
            1,
            ApprovalKind::ServerToolLimit,
            "Поиск по ИТС: \"дата\"".into(),
            None,
            Some("предел".into()),
            None,
            Some("mcp__knowledge-hub__Search_ITS"),
        );
        assert_eq!(p.always, None);
        assert_eq!(p.choices(), [Choice::Allow, Choice::Deny]);
        let shown: Vec<String> = p
            .lines(80, Theme::default(), 20)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        let shown = shown.join("\n");
        assert!(shown.contains("1. Продолжить (y)"), "{shown}");
        assert!(shown.contains("2. Остановить ход (n)"), "{shown}");
        assert!(
            shown.contains("Предел серверных вызовов подряд. Следующий: Поиск по ИТС: \"дата\""),
            "{shown}"
        );
        assert!(!shown.contains("Tab"), "{shown}");
        // No comment field and no "always" here.
        assert_eq!(p.handle_key(key(KeyCode::Tab)), Outcome::Open);
        assert_eq!(p.handle_key(key(KeyCode::Char('a'))), Outcome::Open);
        assert!(p.comment.is_none());
        assert_eq!(
            p.handle_key(key(KeyCode::Char('2'))),
            Outcome::Decided(Decision::Deny { comment: None })
        );
    }

    #[test]
    fn server_tool_always_uses_the_display_name() {
        let p = ApprovalPrompt::new(
            1,
            ApprovalKind::ServerTool,
            "Загрузка веб-страницы: https://example.com".into(),
            None,
            None,
            None,
            None,
        )
        .always_for(Some("mcp__web__fetch".into()));
        assert_eq!(
            p.always.as_deref(),
            Some("Загрузка веб-страницы в этой сессии")
        );
    }

    fn shown(p: &ApprovalPrompt) -> String {
        p.lines(80, Theme::default(), 20)
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A dangerous command: the danger line, no "always" (by key or number); the reason of
    /// full-auto (the same line) is shown once.
    #[test]
    fn a_dangerous_command_names_the_danger_and_has_no_always() {
        let command = |reason: Option<&str>| {
            ApprovalPrompt::new(
                1,
                ApprovalKind::Tool,
                "cargo test; rm -rf x".into(),
                Some(Risk::Execute),
                reason.map(str::to_owned),
                None,
                Some("run_command"),
            )
        };
        let mut p = command(None);
        assert_eq!(
            p.danger.as_deref(),
            Some("опасная команда: удаление файлов")
        );
        assert_eq!(p.always, None);
        assert_eq!(
            p.choices(),
            [Choice::Allow, Choice::Deny, Choice::DenyWithComment]
        );
        let text = shown(&p);
        assert!(
            text.contains(
                "Разрешить? cargo test; rm -rf x\n  Опасная команда: удаление файлов\n  1. Да (y)"
            ),
            "{text}"
        );
        assert!(!text.contains("всегда"), "{text}");
        assert_eq!(p.handle_key(key(KeyCode::Char('a'))), Outcome::Open);
        assert_eq!(
            p.handle_key(key(KeyCode::Char('2'))),
            Outcome::Decided(Decision::Deny { comment: None })
        );
        let p = command(Some("опасная команда: удаление файлов"));
        assert_eq!(
            shown(&p).matches("удаление файлов").count(),
            1,
            "{}",
            shown(&p)
        );
        // The same text is not a danger for anything but a command.
        let p = ApprovalPrompt::new(
            1,
            ApprovalKind::Tool,
            "rm -rf x".into(),
            Some(Risk::Edit),
            None,
            None,
            Some("edit_file"),
        );
        assert_eq!(p.danger, None);
    }

    /// The question about a run without the sandbox never hides a line of a long command:
    /// it shows a window with where it is, PgDn/PgUp scroll it, and the dialog takes an answer
    /// only after every line has been drawn. Any other question still cuts the middle.
    #[test]
    fn a_long_unsandboxed_command_scrolls_and_is_seen_whole_before_an_answer() {
        let command: String = (1..=40)
            .map(|n| format!("echo line{n:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut p = ApprovalPrompt::new(
            1,
            ApprovalKind::Unsandboxed,
            command.clone(),
            Some(Risk::Execute),
            Some("команда будет выполнена БЕЗ изоляции (песочницы); причина: сеть".into()),
            None,
            Some("run_command"),
        );
        let frame = |p: &ApprovalPrompt| {
            let lines: Vec<String> = p
                .lines(80, Theme::default(), 15)
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect();
            p.drawn(lines.len() <= 15);
            lines.join("\n")
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut frames = 0;
        loop {
            let shown = frame(&p);
            assert!(!shown.contains("ещё"), "{shown}");
            assert!(shown.contains("строки "), "{shown}");
            assert!(shown.contains("1. Да (y)"), "{shown}");
            for n in 1..=40 {
                if shown.contains(&format!("echo line{n:02}")) {
                    seen.insert(n);
                }
            }
            if p.on_screen.get() {
                break;
            }
            assert!(
                seen.len() < 40,
                "every line was shown but no answer is taken"
            );
            assert!(p.scroll_key(key(KeyCode::PageDown)));
            frames += 1;
            assert!(frames < 40, "{shown}");
        }
        assert_eq!(seen.len(), 40);
        assert!(frames >= 3, "{frames}");
        // Back up: still answerable, the window moves.
        assert!(p.scroll_key(key(KeyCode::PageUp)));
        assert!(frame(&p).contains("echo line"));
        assert!(p.on_screen.get());
        // A plain question about the same command keeps the middle cut, no scrolling.
        let tool = ApprovalPrompt::new(
            1,
            ApprovalKind::Tool,
            command,
            Some(Risk::Execute),
            None,
            None,
            Some("run_command"),
        );
        let shown = frame(&tool);
        assert!(shown.contains("ещё"), "{shown}");
        assert!(tool.on_screen.get());
    }

    #[test]
    fn an_edit_requires_room_for_the_warning_even_if_all_choices_fit() {
        let mut p = ApprovalPrompt::new(
            1,
            ApprovalKind::Tool,
            "f".into(),
            Some(Risk::Edit),
            None,
            None,
            Some("edit_file"),
        );
        let rows = p.lines(80, Theme::default(), 20).len();
        p.preview = Some("@@ -1 +1 @@\n-axby\n+a1b2".into());
        let lines = p.lines(80, Theme::default(), rows);
        p.drawn(lines.len() <= rows);
        assert!(!p.on_screen.get());
        let lines = p.lines(80, Theme::default(), rows + 1);
        p.drawn(lines.len() <= rows + 1);
        assert!(p.on_screen.get());
        assert!(lines.iter().any(|line| line.spans.iter().any(|s| {
            s.content.contains("Строк со скрытыми") && s.style == Theme::default().warning()
        })));
        assert!(
            lines
                .iter()
                .any(|l| l.to_string() == "Строк со скрытыми правками: 1")
        );
    }

    #[test]
    fn a_git_patch_keeps_its_file_headers_modes_and_binary_notice_in_order() {
        let patch = "diff --git a/a b/a\nold mode 100644\nnew mode 100755\n--- a/a\n+++ b/a\n\
            @@ -1 +1 @@\n-old\r\n+new\r\ndiff --git a/b b/b\n--- a/b\n+++ b/b\n\
            @@ -1 +1 @@\n-two\r\n+three\r\ndiff --git a/logo b/logo\nGIT binary patch\nliteral 1\nA";
        let p = ApprovalPrompt::new(
            1,
            ApprovalKind::Tool,
            "a, b, logo".into(),
            Some(Risk::Edit),
            None,
            Some(patch.into()),
            Some("apply_agent_patch"),
        )
        .always_for(Some("apply_agent_patch".into()));
        let frame = |height| {
            let room = usize::from(crate::terminal::viewport_rows(height)) - 3;
            p.lines(80, Theme::default(), room)
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        };
        for (height, shown) in [(50, 10), (24, 2)] {
            let view = frame(height);
            let first = patch.lines().take(shown).collect::<Vec<_>>().join("\n");
            let note = text::more_lines(patch.lines().count() - shown);
            assert!(view.contains(&format!("{first}\n{note}")), "{view}");
            assert!(
                !view.contains("\\x0d") && !view.contains("невидимые"),
                "{view}"
            );
        }
        let full = p.lines(80, Theme::default(), 40);
        let full = full
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(full.contains(&patch.replace("\r\n", "\n")), "{full}");
    }

    #[test]
    fn other_letters_and_a_without_always_do_not_answer() {
        let mut p = prompt(ApprovalKind::ContinueTurn);
        for c in ['д', 'ж', 'ф', 'Ф', 'a', 'x'] {
            assert_eq!(p.handle_key(key(KeyCode::Char(c))), Outcome::Open, "{c}");
        }
        assert!(p.comment.is_none());
    }

    /// The owner types with the Russian layout on: the keys y / a / n type н / ф / т (Н / Ф / Т
    /// with Shift or Caps Lock) and answer the same; о / л (the keys j / k) move the highlight.
    #[test]
    fn the_answer_keys_work_with_the_russian_layout() {
        let shift = KeyModifiers::SHIFT;
        for (k, want) in [
            (key(KeyCode::Char('н')), Decision::Allow),
            (key(KeyCode::Char('ф')), Decision::AllowAlways),
            (key(KeyCode::Char('т')), Decision::Deny { comment: None }),
            (KeyEvent::new(KeyCode::Char('Н'), shift), Decision::Allow),
            (
                KeyEvent::new(KeyCode::Char('Ф'), shift),
                Decision::AllowAlways,
            ),
            (
                KeyEvent::new(KeyCode::Char('Т'), shift),
                Decision::Deny { comment: None },
            ),
            (key(KeyCode::Char('Т')), Decision::Deny { comment: None }),
        ] {
            let mut p = prompt(ApprovalKind::Tool);
            assert_eq!(p.handle_key(k), Outcome::Decided(want), "{k:?}");
        }
        let mut p = prompt(ApprovalKind::Tool);
        p.handle_key(key(KeyCode::Char('о')));
        p.handle_key(key(KeyCode::Char('о')));
        assert_eq!(p.selected, Some(1));
        p.handle_key(key(KeyCode::Char('л')));
        assert_eq!(p.selected, Some(0));
        // The limit question: н continues, т stops, ф is not offered.
        let mut p = prompt(ApprovalKind::ServerToolLimit);
        assert_eq!(p.handle_key(key(KeyCode::Char('ф'))), Outcome::Open);
        assert_eq!(
            p.handle_key(key(KeyCode::Char('т'))),
            Outcome::Decided(Decision::Deny { comment: None })
        );
        let mut p = prompt(ApprovalKind::ServerToolLimit);
        assert_eq!(
            p.handle_key(key(KeyCode::Char('н'))),
            Outcome::Decided(Decision::Allow)
        );
    }

    /// The comment field of "Нет, с пояснением" is text: н / ф / т are typed, not answers (nor
    /// while a burst types them).
    #[test]
    fn the_comment_field_takes_russian_letters_as_text() {
        let mut p = prompt(ApprovalKind::Tool);
        assert_eq!(p.handle_key(key(KeyCode::Tab)), Outcome::Open);
        for c in ['н', 'ф', 'т', 'Н', 'y', 'a', 'n'] {
            assert_eq!(p.handle_key(key(KeyCode::Char(c))), Outcome::Open, "{c}");
        }
        p.burst_key(key(KeyCode::Char('т')));
        assert_eq!(p.comment.as_deref(), Some("нфтНyanт"));
        assert_eq!(
            p.handle_key(key(KeyCode::Enter)),
            Outcome::Decided(Decision::Deny {
                comment: Some("нфтНyanт".into())
            })
        );
    }
}
