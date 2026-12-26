//! Engine events as text: assistant text to `out` as it streams, everything else (tool lines,
//! warnings, usage) to `err`. Shared by `exec` and the dialogue.

use std::collections::HashMap;
use std::io::{self, Write};

use naparnik_core::config::PermissionMode;
use naparnik_core::display::{sanitize, sanitize_piece};
use naparnik_core::limit_growth;
use naparnik_core::permissions::{Confirmations, mode_label};
use naparnik_core::protocol::{ApprovalKind, CallStatus, Event, PlanItem, PlanStatus, ToolKind};
use naparnik_core::server_tools;

use crate::errors::describe_error;
use crate::text;

/// `Event::Status` without its tag: context, 5 hours, week, mode.
type StatusFields = (Option<f64>, Option<f64>, Option<f64>, PermissionMode);

/// The 5-hour and the weekly limit of `Event::Budget`: percent used and how much it grew.
type BudgetFields = [(f64, Option<f64>); 2];

/// Text output of a session.
pub struct Renderer<O: Write, E: Write> {
    out: O,
    err: E,
    /// The last character written to `out` was not a newline.
    line_open: bool,
    /// Text deltas of the assistant message being streamed.
    streamed: String,
    /// `> name summary` of each call, for results that do not follow their own line.
    calls: HashMap<String, String>,
    /// The last line already printed for each active agent.
    agent_lines: HashMap<String, String>,
    /// The call whose `>` line was printed last (its result goes right under it).
    last_started: Option<String>,
    usage: Option<(u64, u64, u64, u64)>,
    budget: Option<BudgetFields>,
    /// The last `Event::Status` of the turn: context, 5 hours, week, mode.
    status: Option<StatusFields>,
    /// The status line is dimmed (`err` is a terminal).
    dim: bool,
    /// Server calls get their "accepted" and "running on the server" lines (the dialogue); off:
    /// only the call line and the result line (`exec`).
    server_progress: bool,
    /// The session's confirmations switch: the status line says `full-auto, без подтверждений`.
    confirmations: Confirmations,
}

impl<O: Write, E: Write> Renderer<O, E> {
    pub fn new(out: O, err: E) -> Self {
        Self {
            out,
            err,
            line_open: false,
            streamed: String::new(),
            calls: HashMap::new(),
            agent_lines: HashMap::new(),
            last_started: None,
            usage: None,
            budget: None,
            status: None,
            dim: false,
            server_progress: true,
            confirmations: Confirmations::Normal,
        }
    }

    /// Dims the status line with SGR 2 (for a terminal).
    pub fn with_dim(mut self, dim: bool) -> Self {
        self.dim = dim;
        self
    }

    /// Whether server calls get the "accepted" and "running on the server" lines between their
    /// call line and their result line (on by default; `exec` turns them off).
    pub fn with_server_progress(mut self, on: bool) -> Self {
        self.server_progress = on;
        self
    }

    /// The confirmations switch of the session, for the mode in the status line.
    pub fn with_confirmations(mut self, confirmations: Confirmations) -> Self {
        self.confirmations = confirmations;
        self
    }

    /// The status line after a turn: built from numbers and the mode only, so it needs no
    /// escaping and may carry the dim attribute.
    fn status_note(&mut self, line: &str) -> io::Result<()> {
        self.close_line()?;
        if self.dim {
            writeln!(self.err, "\x1b[2m{line}\x1b[0m")?;
        } else {
            writeln!(self.err, "{line}")?;
        }
        self.err.flush()
    }

    /// Ends the open line of assistant text, so that stderr lines start on their own line.
    pub fn close_line(&mut self) -> io::Result<()> {
        if self.line_open {
            self.out.write_all(b"\n")?;
            self.out.flush()?;
            self.line_open = false;
        }
        Ok(())
    }

    /// Writes model text to `out`; control characters are shown escaped (see [`sanitize`]).
    /// Chunk by chunk, after what `streamed` holds, so a character to escape at a boundary is
    /// caught too ([`sanitize_piece`]).
    fn write_out(&mut self, chunk: &str) -> io::Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let shown = sanitize_piece(&self.streamed, chunk);
        self.out.write_all(shown.as_bytes())?;
        self.out.flush()?;
        self.line_open = !chunk.ends_with('\n');
        Ok(())
    }

    /// A line on `err`. Summaries, previews, plans and messages come from the model or the
    /// server, so control characters are shown escaped.
    fn note(&mut self, line: &str) -> io::Result<()> {
        self.close_line()?;
        writeln!(self.err, "{}", sanitize(line))?;
        self.err.flush()
    }

    #[expect(clippy::too_many_lines)] // gates: existing offender
    pub fn event(&mut self, event: &Event) -> io::Result<()> {
        match event {
            Event::TextDelta { text } => {
                self.write_out(text)?;
                self.streamed.push_str(text);
            }
            Event::AssistantMessage { text, .. } => self.assistant_message(text)?,
            Event::ToolCallStarted {
                call_id,
                name,
                summary,
                kind,
            } => {
                // Server-tool summaries already name the tool (`server_tools::call_summary`).
                let label = if *kind == ToolKind::Server && !summary.is_empty() {
                    format!("> {summary}")
                } else if *kind == ToolKind::Server {
                    format!("> {}", server_tools::display_name(name))
                } else if summary.is_empty() || summary == name {
                    format!("> {name}")
                } else if summary.starts_with(&format!("{name} ")) {
                    format!("> {summary}")
                } else {
                    format!("> {name} {summary}")
                };
                self.note(&label)?;
                self.agent_lines.remove(call_id);
                self.calls.insert(call_id.clone(), label);
                self.last_started = Some(call_id.clone());
            }
            Event::ToolOutputDelta { call_id, text } => self.agent_progress(call_id, text)?,
            Event::ToolCallFinished {
                status: CallStatus::Accepted,
                ..
            } if !self.server_progress => {}
            Event::ToolCallFinished {
                call_id,
                status,
                output_preview,
                missing,
            } => {
                let previous = self.agent_lines.remove(call_id);
                let result =
                    finished_result(*status, *missing, output_preview, previous.as_deref());
                self.call_finished(call_id, &result)?;
            }
            Event::ServerToolProgress { .. } if !self.server_progress => {}
            Event::ServerToolProgress { name } => {
                self.note(&format!(
                    "  {} {}",
                    text::SERVER_TOOL_RUNNING,
                    server_tools::display_name(name)
                ))?;
            }
            Event::ServerToolResult {
                call_id,
                name,
                status,
                summary,
            } => {
                let label = self.calls.get(call_id).map_or_else(
                    || server_tools::display_name(name).to_owned(),
                    |l| l.trim_start_matches("> ").to_owned(),
                );
                let result = match status {
                    CallStatus::Ok if summary.is_empty() => text::TOOL_OK.to_owned(),
                    CallStatus::Ok => summary.clone(),
                    other => call_result(*other, summary),
                };
                self.last_started = None;
                self.note(&format!("  {label}: {result}"))?;
            }
            Event::PlanUpdated { explanation, items } => {
                self.plan(explanation.as_deref(), items)?;
            }
            Event::Usage {
                prompt_tokens: p,
                completion_tokens: c,
                context_tokens: t,
                max_context: m,
                ..
            } => self.usage = Some((*p, *c, *t, *m)),
            Event::Budget { .. } => self.budget = budget_fields(event),
            Event::Compacted { status } => {
                self.note(&format!("{} ({status})", text::COMPACTED))?;
            }
            Event::Warning { message } => {
                self.note(&format!("{}: {message}", text::WARNING))?;
            }
            Event::Notice { message } => self.note(message)?,
            Event::Error { kind, message } => {
                self.streamed.clear();
                self.note(&format!(
                    "{}: {}",
                    text::ERROR,
                    describe_error(*kind, message)
                ))?;
            }
            Event::Status {
                context_percent,
                sliding_5h_percent,
                weekly_percent,
                mode,
            } => {
                self.status = Some((
                    *context_percent,
                    *sliding_5h_percent,
                    *weekly_percent,
                    *mode,
                ));
            }
            Event::TurnCompleted { .. } => {
                if let Some(line) = self.usage_line() {
                    self.note(&line)?;
                } else {
                    self.close_line()?;
                }
                if let Some(status) = self.status.take() {
                    self.status_note(&status_line(status, self.confirmations))?;
                }
                self.usage = None;
                self.budget = None;
            }
            Event::TurnInterrupted => {
                self.streamed.clear();
                self.note(text::INTERRUPTED)?;
            }
            // The engine goes on with a new conversation on the next input; the message says so.
            Event::ResumeFailed { message, .. } => {
                self.note(&format!("{}: {message}", text::WARNING))?;
            }
            Event::SessionStarted { .. }
            | Event::ConversationStarted { .. }
            | Event::UserMessage { .. }
            | Event::TurnStarted
            | Event::ReasoningDelta { .. }
            | Event::ApprovalRequested { .. }
            | Event::Question { .. } => {}
        }
        Ok(())
    }

    /// The steps of the model's plan with their marks.
    fn plan(&mut self, explanation: Option<&str>, items: &[PlanItem]) -> io::Result<()> {
        let mut lines = vec![text::PLAN.to_owned()];
        if let Some(explanation) = explanation.filter(|e| !e.is_empty()) {
            lines.push(format!("  {explanation}"));
        }
        for item in items {
            let mark = match item.status {
                PlanStatus::Pending => "[ ]",
                PlanStatus::InProgress => "[~]",
                PlanStatus::Completed => "[x]",
            };
            lines.push(format!("  {mark} {}", item.step));
        }
        self.note(&lines.join("\n"))
    }

    /// The result line of the call `call_id`, labelled unless it stands right under its `>` line.
    fn call_finished(&mut self, call_id: &str, result: &str) -> io::Result<()> {
        let line = match (&self.last_started, self.calls.get(call_id)) {
            (Some(last), _) if last == call_id => format!("  {result}"),
            (_, Some(label)) => format!("  {}: {result}", label.trim_start_matches("> ")),
            (_, None) => format!("  {result}"),
        };
        // Whatever follows is no longer right under a `>` line.
        self.last_started = None;
        self.note(&line)
    }

    /// The `>` line of the command or file `summary` an agent asks about under its call
    /// `call_id`: no event has shown it. Empty for every other question.
    pub fn agent_call(&self, call: Option<&String>, kind: ApprovalKind, summary: &str) -> String {
        let label = call.and_then(|id| self.calls.get(id));
        match label.and_then(|label| label.strip_prefix("> run_agent ")) {
            Some(started) if started != summary && kind == ApprovalKind::Tool => {
                format!("> {}\n", sanitize(summary))
            }
            _ => String::new(),
        }
    }

    /// A progress line of an agent (`run_agent`), with the agent's title: several may run at once.
    /// The live output of other calls is for the TUI; their result comes with `ToolCallFinished`.
    fn agent_progress(&mut self, call_id: &str, line: &str) -> io::Result<()> {
        let label = self.calls.get(call_id);
        let Some(agent) = label.and_then(|l| l.strip_prefix("> run_agent ")) else {
            return Ok(());
        };
        let line = line.trim_end();
        self.agent_lines.insert(call_id.to_owned(), line.to_owned());
        let line = format!("  {agent}: {line}");
        self.last_started = None;
        self.note(&line)
    }

    /// The end of one assistant message: text that never came as deltas is
    /// printed now; a final text that differs from the streamed one is printed after a note; the
    /// line is closed, so the next message of the turn starts on a new line.
    fn assistant_message(&mut self, final_text: &str) -> io::Result<()> {
        let streamed = std::mem::take(&mut self.streamed);
        // A whole text is checked strictly; `write_out` leaves what is already escaped as it is.
        let whole = sanitize(final_text);
        if streamed.is_empty() {
            self.write_out(&whole)?;
        } else if streamed != final_text && !final_text.is_empty() {
            self.note(text::FINAL_TEXT_DIFFERS)?;
            self.write_out(&whole)?;
        }
        self.close_line()
    }

    /// `Токены: запрос 1200, ответ 30; контекст 1230 из 384000; лимиты: 5 ч 12.5 %, неделя 3 %`;
    /// a limit that grew says by how much: `5 ч 12.5 % (+0.4)`.
    fn usage_line(&self) -> Option<String> {
        let (prompt, completion, context, max) = self.usage?;
        let mut line = format!(
            "{} {prompt}, {} {completion}",
            text::USAGE,
            text::USAGE_COMPLETION
        );
        if max > 0 {
            line.push_str(&format!(
                "; {} {context} {} {max}",
                text::USAGE_CONTEXT,
                text::USAGE_CONTEXT_OF
            ));
        }
        if let Some([h5, week]) = self.budget {
            line.push_str(&format!(
                "; {} {}, {} {}",
                text::USAGE_LIMITS,
                limit(h5),
                text::USAGE_LIMITS_WEEK,
                limit(week)
            ));
        }
        Some(line)
    }

    #[cfg(test)]
    fn into_parts(self) -> (O, E) {
        (self.out, self.err)
    }
}

/// The limits of an [`Event::Budget`]; `None` for any other event.
fn budget_fields(event: &Event) -> Option<BudgetFields> {
    match *event {
        Event::Budget {
            sliding_5h_percent,
            weekly_percent,
            sliding_5h_growth,
            weekly_growth,
        } => Some([
            (sliding_5h_percent, sliding_5h_growth),
            (weekly_percent, weekly_growth),
        ]),
        _ => None,
    }
}

/// `12.5 %`, and `12.5 % (+0.4)` for a limit that grew.
fn limit((used, growth): (f64, Option<f64>)) -> String {
    format!("{} %{}", percent(used), limit_growth::note(growth))
}

/// A long outcome may be cut off by the engine before its first newline.
fn repeated(previous: Option<&str>, preview: &str) -> bool {
    let Some(line) = previous else {
        return false;
    };
    first_line(line).trim_end() == first_line(preview).trim_end()
        || preview
            .strip_suffix('…')
            .is_some_and(|s| !s.is_empty() && line.starts_with(s))
}

/// [`call_result`]; a missing file or directory is said as it is, not as a failure.
fn finished_result(
    status: CallStatus,
    missing: bool,
    preview: &str,
    previous: Option<&str>,
) -> String {
    if missing {
        first_line(preview).to_owned()
    } else if repeated(previous, preview) {
        call_result(status, "")
    } else {
        call_result(status, preview)
    }
}

fn first_line(preview: &str) -> &str {
    preview.lines().find(|l| !l.trim().is_empty()).unwrap_or("")
}

/// `ok`, `ошибка: …`, `отклонено: …` (the first line of the preview).
fn call_result(status: CallStatus, preview: &str) -> String {
    let first = first_line(preview);
    let with = |word: &str| {
        if first.is_empty() {
            word.to_owned()
        } else {
            format!("{word}: {first}")
        }
    };
    match status {
        CallStatus::Ok => text::TOOL_OK.to_owned(),
        CallStatus::Accepted => text::TOOL_ACCEPTED.to_owned(),
        CallStatus::Error => with(text::TOOL_ERROR),
        CallStatus::Timeout => with(text::TOOL_TIMEOUT),
        CallStatus::Rejected => with(text::TOOL_REJECTED),
    }
}

/// `Состояние: контекст 45.5 %, 5 ч 12.5 %, неделя ? %, режим ask` (`?`: not known yet).
fn status_line((context, h5, week, mode): StatusFields, confirmations: Confirmations) -> String {
    let p = |v: Option<f64>| v.map_or_else(|| text::STATUS_UNKNOWN.to_owned(), percent);
    format!(
        "{} {} %, {} {} %, {} {} %, {} {}",
        text::STATUS,
        p(context),
        text::STATUS_5H,
        p(h5),
        text::STATUS_WEEK,
        p(week),
        text::STATUS_MODE,
        mode_label(mode, confirmations)
    )
}

/// `12.5`, `3`.
pub fn percent(value: f64) -> String {
    let rounded = format!("{value:.2}");
    rounded
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use naparnik_core::protocol::ToolKind;

    fn render(events: &[Event]) -> (String, String) {
        let mut r = Renderer::new(Vec::new(), Vec::new());
        for e in events {
            r.event(e).unwrap();
        }
        let (out, err) = r.into_parts();
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    fn delta(text: &str) -> Event {
        Event::TextDelta { text: text.into() }
    }

    fn message(text: &str) -> Event {
        Event::AssistantMessage {
            uuid: "a".into(),
            text: text.into(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        }
    }

    /// Live command output is a TUI matter: the line renderer prints exactly what it prints
    /// without it (the result line comes from `ToolCallFinished`).
    #[test]
    fn tool_output_deltas_are_not_printed() {
        let started = Event::ToolCallStarted {
            call_id: "c1".into(),
            name: "run_command".into(),
            summary: "make".into(),
            kind: ToolKind::Client,
        };
        let finished = Event::ToolCallFinished {
            call_id: "c1".into(),
            status: CallStatus::Ok,
            output_preview: "exit code: 0\nok".into(),
            missing: false,
        };
        let delta = Event::ToolOutputDelta {
            call_id: "c1".into(),
            text: "ok\n".into(),
        };
        let with = render(&[started.clone(), delta, finished.clone()]);
        let without = render(&[started, finished]);
        assert_eq!(with, without);
    }

    #[test]
    fn a_failed_agents_patch_advice_is_shown_once_even_with_interleaved_events() {
        let start = |id: &str| Event::ToolCallStarted {
            call_id: id.into(),
            name: "run_agent".into(),
            summary: format!("code: {id}"),
            kind: ToolKind::Client,
        };
        let finish = |id: &str, first: &str| Event::ToolCallFinished {
            call_id: id.into(),
            status: CallStatus::Error,
            output_preview: format!("{first}\nanswer"),
            missing: false,
        };
        let line = "сбой, патч не сохранён (git worktree remove --force --force 'copy')";
        let (_, err) = render(&[
            start("one"),
            Event::ToolOutputDelta {
                call_id: "one".into(),
                text: format!("{line}\n"),
            },
            start("two"),
            finish("two", "отдельная ошибка"),
            finish("one", line),
        ]);
        assert_eq!(err.matches("патч не сохранён").count(), 1, "{err}");
        assert!(err.contains("ошибка: отдельная ошибка"), "{err}");
        assert!(err.contains("run_agent code: one: ошибка"), "{err}");
        assert!(repeated(Some(line), "сбой, патч не сохранён…"));
        assert!(!repeated(Some(line), "сбой, другая причина"));
    }

    /// The progress of agents running at once: each line names its agent, control characters are
    /// escaped, and the result line is labelled too.
    #[test]
    fn agent_progress_is_printed_with_the_title() {
        let started = |id: &str, title: &str| Event::ToolCallStarted {
            call_id: id.into(),
            name: "run_agent".into(),
            summary: format!("research: {title}"),
            kind: ToolKind::Client,
        };
        let delta = |id: &str, text: &str| Event::ToolOutputDelta {
            call_id: id.into(),
            text: text.into(),
        };
        let (out, err) = render(&[
            started("c1", "Ключи"),
            started("c2", "Тесты"),
            delta("c1", "запущен\n"),
            delta("c2", "read_file a\x1b[2K.rs\n"),
            delta("c2", "готово\n"),
            Event::ToolCallFinished {
                call_id: "c2".into(),
                status: CallStatus::Ok,
                output_preview: "готово".into(),
                missing: false,
            },
        ]);
        assert_eq!(out, "");
        assert_eq!(
            err,
            "> run_agent research: Ключи\n\
             > run_agent research: Тесты\n\
             \x20 research: Ключи: запущен\n\
             \x20 research: Тесты: read_file a\\x1b[2K.rs\n\
             \x20 research: Тесты: готово\n\
             \x20 run_agent research: Тесты: ok\n"
        );
    }

    /// The question of an agent begins with the command it is about; its own start and the
    /// questions of other calls are on the screen already.
    #[test]
    fn a_question_of_an_agent_shows_the_command() {
        let mut renderer = Renderer::new(Vec::new(), Vec::new());
        for (id, name, summary) in [
            ("c1", "run_agent", "code: Тесты"),
            ("c2", "run_command", "ls"),
        ] {
            let started = Event::ToolCallStarted {
                call_id: id.into(),
                name: name.into(),
                summary: summary.into(),
                kind: ToolKind::Client,
            };
            renderer.event(&started).unwrap();
        }
        let shown =
            |id: &str, kind, summary| renderer.agent_call(Some(&id.to_owned()), kind, summary);
        assert_eq!(
            shown("c1", ApprovalKind::Tool, "make\x1b[2K"),
            "> make\\x1b[2K\n"
        );
        assert_eq!(shown("c1", ApprovalKind::Tool, "code: Тесты"), "");
        assert_eq!(shown("c1", ApprovalKind::ServerTool, "x"), "");
        assert_eq!(shown("c2", ApprovalKind::Tool, "ls"), "");
        assert_eq!(renderer.agent_call(None, ApprovalKind::Tool, "x"), "");
    }

    /// A server call is named in Russian with its argument summary, its result line
    /// carries the result summary; an unknown server tool keeps its name.
    #[test]
    fn server_tool_lines_show_names_and_summaries() {
        let started = |id: &str, name: &str, summary: &str| Event::ToolCallStarted {
            call_id: id.into(),
            name: name.into(),
            summary: summary.into(),
            kind: ToolKind::Server,
        };
        let result = |id: &str, name: &str, status, summary: &str| Event::ServerToolResult {
            call_id: id.into(),
            name: name.into(),
            status,
            summary: summary.into(),
        };
        let (_, err) = render(&[
            started(
                "s1",
                "mcp__syntax-checker__validate",
                "Проверка синтаксиса 1С: 3 строки",
            ),
            Event::ToolCallFinished {
                call_id: "s1".into(),
                status: CallStatus::Accepted,
                output_preview: String::new(),
                missing: false,
            },
            Event::ServerToolProgress {
                name: "mcp__syntax-checker__validate".into(),
            },
            result(
                "s1",
                "mcp__syntax-checker__validate",
                CallStatus::Ok,
                "ошибок нет",
            ),
            started("x1", "other_tool", "other_tool {}"),
            result("x1", "other_tool", CallStatus::Error, "сбой"),
        ]);
        assert_eq!(
            err,
            "> Проверка синтаксиса 1С: 3 строки\n\
             \x20 разрешён, выполняется на сервере\n\
             \x20 выполняется на сервере: Проверка синтаксиса 1С\n\
             \x20 Проверка синтаксиса 1С: 3 строки: ошибок нет\n\
             > other_tool {}\n\
             \x20 other_tool {}: ошибка: сбой\n"
        );
    }

    /// `exec`: a server call is its call line and its result line; a refusal still shows.
    #[test]
    fn without_server_progress_a_server_call_is_two_lines() {
        let name = "mcp__syntax-checker__validate";
        let events = [
            Event::ToolCallStarted {
                call_id: "s1".into(),
                name: name.into(),
                summary: "Проверка синтаксиса 1С: 3 строки".into(),
                kind: ToolKind::Server,
            },
            Event::ToolCallFinished {
                call_id: "s1".into(),
                status: CallStatus::Accepted,
                output_preview: String::new(),
                missing: false,
            },
            Event::ServerToolProgress { name: name.into() },
            Event::ServerToolResult {
                call_id: "s1".into(),
                name: name.into(),
                status: CallStatus::Ok,
                summary: "ошибок нет".into(),
            },
            Event::ToolCallStarted {
                call_id: "s2".into(),
                name: "srv".into(),
                summary: "srv {}".into(),
                kind: ToolKind::Server,
            },
            Event::ToolCallFinished {
                call_id: "s2".into(),
                status: CallStatus::Rejected,
                output_preview: "нет".into(),
                missing: false,
            },
        ];
        let mut r = Renderer::new(Vec::new(), Vec::new()).with_server_progress(false);
        for e in &events {
            r.event(e).unwrap();
        }
        let (_, err) = r.into_parts();
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "> Проверка синтаксиса 1С: 3 строки\n\
             \x20 Проверка синтаксиса 1С: 3 строки: ошибок нет\n\
             > srv {}\n\
             \x20 отклонено: нет\n"
        );
    }

    #[test]
    fn streamed_text_equal_to_the_final_is_printed_once() {
        let (out, err) = render(&[delta("При"), delta("вет"), message("Привет")]);
        assert_eq!(out, "Привет\n");
        assert_eq!(err, "");
    }

    #[test]
    fn a_different_final_text_follows_a_note() {
        let (out, err) = render(&[delta("черновик"), message("Итог")]);
        assert_eq!(out, "черновик\nИтог\n");
        assert_eq!(err, format!("{}\n", text::FINAL_TEXT_DIFFERS));
    }

    #[test]
    fn final_text_without_deltas_is_printed() {
        let (out, err) = render(&[message("только итог")]);
        assert_eq!(out, "только итог\n");
        assert_eq!(err, "");
    }

    #[test]
    fn two_messages_of_a_turn_are_on_separate_lines() {
        let (out, _) = render(&[
            delta("Смотрю файл."),
            message("Смотрю файл."),
            delta("Готово."),
            message("Готово."),
        ]);
        assert_eq!(out, "Смотрю файл.\nГотово.\n");
    }

    #[test]
    fn tool_lines_go_to_stderr() {
        let started = |id: &str, name: &str, summary: &str| Event::ToolCallStarted {
            call_id: id.into(),
            name: name.into(),
            summary: summary.into(),
            kind: ToolKind::Client,
        };
        let finished = |id: &str, status, preview: &str| Event::ToolCallFinished {
            call_id: id.into(),
            status,
            output_preview: preview.into(),
            missing: false,
        };
        let (out, err) = render(&[
            delta("Читаю"),
            started("c1", "read_file", "src/main.rs"),
            finished("c1", CallStatus::Ok, "1\tfn main"),
            started("c2", "edit_file", "a.bsl"),
            started("c3", "run_command", "cargo test"),
            finished("c2", CallStatus::Rejected, "запуск без интерфейса\nещё"),
            finished("c3", CallStatus::Error, ""),
        ]);
        assert_eq!(out, "Читаю\n");
        assert_eq!(
            err,
            "> read_file src/main.rs\n  ok\n> edit_file a.bsl\n> run_command cargo test\n  \
             edit_file a.bsl: отклонено: запуск без интерфейса\n  run_command cargo test: ошибка\n"
        );
    }

    /// A missing file is said as it is: not "ok", not an error and not a refusal.
    #[test]
    fn a_missing_file_is_not_shown_as_a_failure() {
        let started = |id: &str, path: &str| Event::ToolCallStarted {
            call_id: id.into(),
            name: "read_file".into(),
            summary: path.into(),
            kind: ToolKind::Client,
        };
        let missing = |id: &str, preview: &str| Event::ToolCallFinished {
            call_id: id.into(),
            status: CallStatus::Error,
            output_preview: preview.into(),
            missing: true,
        };
        let (_, err) = render(&[
            started("c1", "a.rs"),
            missing("c1", "файла нет: a.rs"),
            started("c2", "b.rs"),
            started("c3", "c.rs"),
            missing("c2", "файла нет: b.rs"),
        ]);
        assert_eq!(
            err,
            "> read_file a.rs\n  файла нет: a.rs\n> read_file b.rs\n> read_file c.rs\n  \
             read_file b.rs: файла нет: b.rs\n"
        );
    }

    #[test]
    fn control_characters_in_summaries_and_previews_are_escaped() {
        let (out, err) = render(&[
            Event::ToolCallStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                summary: "ls\r\x1b[2Krm -rf /".into(),
                kind: ToolKind::Client,
            },
            Event::ToolCallFinished {
                call_id: "c1".into(),
                status: CallStatus::Error,
                output_preview: "\x07\x1b]0;title\x07fail\u{9b}2J".into(),
                missing: false,
            },
            Event::Warning {
                message: "a\x08b".into(),
            },
        ]);
        assert_eq!(out, "");
        assert!(
            !err.contains(['\x1b', '\r', '\x07', '\x08', '\u{9b}']),
            "{err:?}"
        );
        assert_eq!(
            err,
            "> run_command ls\\x0d\\x1b[2Krm -rf /\n  ошибка: \\x07\\x1b]0;title\\x07fail\\x9b2J\n\
             Предупреждение: a\\x08b\n"
        );
    }

    #[test]
    fn streamed_text_with_control_characters_is_escaped() {
        // ESC alone at the end of one chunk, the rest of the sequence in the next.
        let (out, _) = render(&[
            delta("до\x1b"),
            delta("[31mкрасный\tтаб\n"),
            delta("\rконец"),
            message("до\x1b[31mкрасный\tтаб\n\rконец"),
        ]);
        assert_eq!(out, "до\\x1b[31mкрасный\tтаб\n\\x0dконец\n");
        // A final text that never came as deltas is escaped too.
        let (out, _) = render(&[message("\x1b[2Jготово")]);
        assert_eq!(out, "\\x1b[2Jготово\n");
        // As a whole text it cannot end in half a keycap.
        let (out, _) = render(&[message("80\u{FE0F}")]);
        assert_eq!(out, "80\\xfe0f\n");
    }

    #[test]
    fn status_line_follows_the_usage_line_and_is_dimmed_on_a_terminal() {
        let events = [
            Event::Usage {
                prompt_tokens: 1200,
                cached_tokens: 1024,
                completion_tokens: 30,
                context_tokens: 1230,
                max_context: 384000,
            },
            Event::Status {
                context_percent: Some(45.5),
                sliding_5h_percent: Some(12.5),
                weekly_percent: None,
                mode: PermissionMode::AutoEdit,
            },
            Event::TurnCompleted {
                last_message_uuid: None,
                denied_calls: 0,
                executed_calls: 0,
                stopped_by_user: false,
            },
        ];
        let status = "Состояние: контекст 45.5 %, 5 ч 12.5 %, неделя ? %, режим auto-edit";
        let (_, err) = render(&events);
        let lines: Vec<&str> = err.lines().collect();
        assert_eq!(lines.len(), 2, "{err}");
        assert!(lines[0].starts_with("Токены:"), "{err}");
        assert_eq!(lines[1], status);

        let mut r = Renderer::new(Vec::new(), Vec::new()).with_dim(true);
        for e in &events {
            r.event(e).unwrap();
        }
        let err = String::from_utf8(r.into_parts().1).unwrap();
        assert!(
            err.ends_with(&format!("\x1b[2m{status}\x1b[0m\n")),
            "{err:?}"
        );
        // One status per turn: a turn without a Status event prints none.
        let (_, err) = render(&events[2..]);
        assert!(err.is_empty(), "{err}");
    }

    /// Confirmations off: the mode reads `full-auto, без подтверждений`, only while it is
    /// full-auto.
    #[test]
    fn status_line_says_when_confirmations_are_off() {
        let status = |mode| Event::Status {
            context_percent: Some(1.0),
            sliding_5h_percent: Some(2.0),
            weekly_percent: Some(3.0),
            mode,
        };
        let completed = Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls: 0,
            executed_calls: 0,
            stopped_by_user: false,
        };
        let mut r =
            Renderer::new(Vec::new(), Vec::new()).with_confirmations(Confirmations::SkipAll);
        for e in [
            status(PermissionMode::FullAuto),
            completed.clone(),
            status(PermissionMode::Ask),
            completed,
        ] {
            r.event(&e).unwrap();
        }
        let err = String::from_utf8(r.into_parts().1).unwrap();
        assert_eq!(
            err,
            "Состояние: контекст 1 %, 5 ч 2 %, неделя 3 %, режим full-auto, без подтверждений\n\
             Состояние: контекст 1 %, 5 ч 2 %, неделя 3 %, режим ask\n"
        );
    }

    /// What a turn with usage and these limits prints at its end.
    fn turn_with_limits(growth: [Option<f64>; 2]) -> String {
        let (_, err) = render(&[
            Event::Usage {
                prompt_tokens: 1200,
                cached_tokens: 1024,
                completion_tokens: 30,
                context_tokens: 1230,
                max_context: 384000,
            },
            Event::Budget {
                sliding_5h_percent: 12.5,
                weekly_percent: 3.0,
                sliding_5h_growth: growth[0],
                weekly_growth: growth[1],
            },
            Event::TurnCompleted {
                last_message_uuid: None,
                denied_calls: 0,
                executed_calls: 0,
                stopped_by_user: false,
            },
        ]);
        err
    }

    #[test]
    fn usage_line_with_limits_ends_the_turn() {
        assert_eq!(
            turn_with_limits([None, None]),
            "Токены: запрос 1200, ответ 30; контекст 1230 из 384000; лимиты: 5 ч 12.5 %, неделя 3 %\n"
        );
    }

    #[test]
    fn usage_line_says_how_much_a_limit_grew() {
        assert_eq!(
            turn_with_limits([Some(0.4), Some(0.1)]),
            "Токены: запрос 1200, ответ 30; контекст 1230 из 384000; лимиты: 5 ч 12.5 % (+0.4), \
             неделя 3 % (+0.1)\n"
        );
    }

    #[test]
    fn plan_warning_and_error() {
        let (out, err) = render(&[
            Event::PlanUpdated {
                explanation: None,
                items: vec![
                    PlanItem {
                        step: "найти".into(),
                        status: PlanStatus::Completed,
                    },
                    PlanItem {
                        step: "исправить".into(),
                        status: PlanStatus::InProgress,
                    },
                ],
            },
            Event::Warning {
                message: "осторожно".into(),
            },
            delta("Начал"),
            Event::Error {
                kind: naparnik_api::ErrorKind::Unauthorized,
                message: "401".into(),
            },
        ]);
        assert_eq!(out, "Начал\n");
        assert!(
            err.starts_with("План:\n  [x] найти\n  [~] исправить\nПредупреждение: осторожно\n"),
            "{err}"
        );
        assert!(err.contains("naparnik login"), "{err}");
    }
}
