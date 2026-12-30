//! The approval question of the line dialogue: what is printed for a request, its prompt and
//! which answers count.

mod asked;
#[cfg(test)]
mod task_tests;

use naparnik_core::danger::{self, Danger};
use naparnik_core::display::sanitize;
use naparnik_core::protocol::{AgentQuestion, ApprovalKind, Decision, Event, Op, Risk};

use super::answers::by_key;
use super::typed::Reply;
use super::{Answer, Answered, Read, Repl, Terminal, limit_decision, now, parse_approval};
use crate::text;

/// The line above the approval prompt. The summary and the reason come from the model, so control
/// characters in them are shown escaped.
pub(super) fn approval_question(kind: ApprovalKind, summary: &str, reason: Option<&str>) -> String {
    let reason = reason.map(|r| format!(": {r}")).unwrap_or_default();
    let line = match kind {
        ApprovalKind::Tool => format!("{}{reason}", text::APPROVAL_NEEDED),
        // The engine's reason says it runs without isolation and why.
        ApprovalKind::Unsandboxed => format!(
            "{} ({} {summary}){reason}",
            text::APPROVAL_NEEDED,
            text::APPROVAL_UNSANDBOXED
        ),
        ApprovalKind::ServerTool => format!(
            "{} ({} {summary}){reason}",
            text::APPROVAL_NEEDED,
            text::APPROVAL_SERVER_TOOL
        ),
        ApprovalKind::ContinueTurn => format!(
            "{}{reason}. {}",
            text::APPROVAL_NEEDED,
            text::APPROVAL_CONTINUE
        ),
        ApprovalKind::ServerToolLimit => format!("{} {summary}{reason}", text::APPROVAL_LIMIT),
        ApprovalKind::RestoreDirs => format!("{}{reason} {summary}", text::APPROVAL_NEEDED),
    };
    sanitize(&line).into_owned()
}

/// The asking engine can remember a server tool, a client tool's rule or consent for agents.
pub(in crate::commands) fn offers_always(
    kind: ApprovalKind,
    always: Option<&str>,
    agent: Option<AgentQuestion>,
) -> bool {
    match kind {
        ApprovalKind::Tool => always.is_some() || agent.and_then(AgentQuestion::consent).is_some(),
        ApprovalKind::ServerTool => always.is_some(),
        ApprovalKind::ContinueTurn
        | ApprovalKind::ServerToolLimit
        | ApprovalKind::Unsandboxed
        | ApprovalKind::RestoreDirs => false,
    }
}

/// What "always" allows, for a call that names files: the paths its rule covers.
pub(super) fn file_rule(rule: Option<&str>, risk: Option<Risk>) -> String {
    let rule = rule.filter(|_| matches!(risk, Some(Risk::ReadOnly | Risk::Edit)));
    rule.map(|rule| {
        let rule = sanitize(rule).replace('\n', "\\n");
        format!("\n[a] {} {rule}", text::APPROVAL_ALWAYS_FOR)
    })
    .unwrap_or_default()
}

/// Lines of an approval preview (the diff of an edit) printed before the question.
pub(super) const APPROVAL_PREVIEW_LINES: usize = 40;

#[derive(Clone, Copy)]
pub(in crate::commands) enum Preview<'a> {
    File(&'a str),
    Execution(&'a str),
    Other(&'a str),
}

fn request_preview<'a>(
    event: &'a Event,
    renderer: &crate::render::Renderer<impl std::io::Write, impl std::io::Write>,
) -> Option<Preview<'a>> {
    let Event::ApprovalRequested {
        call_id,
        risk,
        preview: Some(text),
        ..
    } = event
    else {
        return None;
    };
    Some(match risk {
        // A running agent forwards the edit under its own call.
        Some(Risk::Edit) if !renderer.agent_patch(call_id.as_deref()) => Preview::File(text),
        // An agent's task (including a start under an ask rule) or a background run notice.
        Some(Risk::Execute) => Preview::Execution(text),
        _ => Preview::Other(text),
    })
}

/// The full task or up to [`APPROVAL_PREVIEW_LINES`] lines of changes, then the question.
pub(super) fn approval_text(
    kind: ApprovalKind,
    summary: &str,
    reason: Option<&str>,
    preview: Option<Preview<'_>>,
) -> String {
    let mut out = String::new();
    if let Some(Preview::File(diff)) = preview {
        for line in naparnik_tui::app::approval_diff(diff, u16::MAX, APPROVAL_PREVIEW_LINES) {
            out.push_str(&line);
            out.push('\n');
        }
    } else if let Some(Preview::Execution(task)) = preview {
        for line in task.lines() {
            out.push_str(&sanitize(line));
            out.push('\n');
        }
    } else if let Some(Preview::Other(preview)) = preview {
        let lines: Vec<&str> = preview.lines().collect();
        for line in lines.iter().take(APPROVAL_PREVIEW_LINES) {
            out.push_str(&sanitize(line));
            out.push('\n');
        }
        if lines.len() > APPROVAL_PREVIEW_LINES {
            out.push_str(&text::approval_preview_cut(
                lines.len() - APPROVAL_PREVIEW_LINES,
            ));
            out.push('\n');
        }
    }
    out.push_str(&approval_question(kind, summary, reason));
    out
}

/// The danger of a command the request is about ([`danger::classify`]); `None` for anything else.
pub(in crate::commands) fn call_danger(
    kind: ApprovalKind,
    risk: Option<Risk>,
    summary: &str,
) -> Option<Danger> {
    if kind == ApprovalKind::Tool && risk == Some(Risk::Execute) {
        danger::classify(summary)
    } else {
        None
    }
}

/// What is printed for a request: [`approval_text`], then for a dangerous command the danger
/// line (once: in full-auto the reason already is that line).
pub(in crate::commands) fn request_text(
    kind: ApprovalKind,
    summary: &str,
    reason: Option<&str>,
    preview: Option<Preview<'_>>,
    danger: Option<Danger>,
) -> String {
    let mut out = approval_text(kind, summary, reason, preview);
    if let Some(danger) = danger.map(|d| d.to_string())
        && reason != Some(danger.as_str())
    {
        out.push_str(&format!("\n{}", capitalize(&danger)));
    }
    out
}

/// The first letter in upper case (a line of its own).
pub(in crate::commands) fn capitalize(line: &str) -> String {
    let mut chars = line.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The prompt after the question: `[a]` only when "always" is offered.
pub(super) fn approval_prompt(kind: ApprovalKind, always: bool) -> &'static str {
    if kind == ApprovalKind::ServerToolLimit {
        text::APPROVAL_LIMIT_PROMPT
    } else if kind == ApprovalKind::Unsandboxed {
        text::APPROVAL_UNSANDBOXED_PROMPT
    } else if always {
        text::APPROVAL_PROMPT
    } else {
        text::APPROVAL_PROMPT_ONCE
    }
}

/// An answer to a question that is not the limit one; `a` counts only when "always" is offered
/// (otherwise it is asked again, like anything else).
pub(super) fn tool_answer(line: &str, always: bool) -> Option<Answer> {
    parse_approval(line).filter(|answer| always || *answer != Answer::Always)
}

/// The lines above the prompt of a question about an agent: what "always" means there and the
/// answer of its own, as the TUI words them. Empty for any other question.
fn agent_answers(agent: Option<AgentQuestion>, kind: ApprovalKind, offered: bool) -> String {
    let always = match (agent, kind, offered) {
        (Some(_), ApprovalKind::ServerTool, true) => Some(text::APPROVAL_AGENT_SERVER_TOOL),
        _ => agent.and_then(AgentQuestion::always_label),
    };
    let finish = agent
        .is_some_and(AgentQuestion::can_finish)
        .then_some(AgentQuestion::FINISH_LABEL);
    let line = |key: &str, label: Option<&str>| label.map(|label| format!("\n[{key}] {label}"));
    [line("a", always), line("o", finish)]
        .into_iter()
        .flatten()
        .collect()
}

/// `o` (`щ` with the Russian layout), when the question offers it.
fn agent_decision(line: &str, agent: AgentQuestion) -> Option<Decision> {
    let finish = by_key(line.trim().to_lowercase()) == "o" && agent.can_finish();
    finish.then_some(Decision::FinishAgent)
}

/// The decision a typed line stands for; `None`: not an answer to this question, ask again.
pub(super) fn typed_decision(
    line: &str,
    kind: ApprovalKind,
    always: bool,
    agent: Option<AgentQuestion>,
) -> Option<Decision> {
    if let Some(decision) = agent.and_then(|agent| agent_decision(line, agent)) {
        return Some(decision);
    }
    if kind == ApprovalKind::ServerToolLimit {
        return limit_decision(line);
    }
    match tool_answer(line, always)? {
        Answer::Yes => Some(Decision::Allow),
        Answer::Always => Some(Decision::AllowAlways),
        Answer::No => Some(Decision::Deny { comment: None }),
    }
}

impl Repl {
    /// Asks what an [`Event::ApprovalRequested`] or an [`Event::Question`] asks and returns the op
    /// with the answer; `None` for any other event.
    pub(super) async fn answer_request(&mut self, event: &Event) -> anyhow::Result<Option<Op>> {
        let Event::ApprovalRequested {
            request_id,
            call_id,
            kind,
            summary,
            risk,
            reason,
            agent,
            always,
            ..
        } = event
        else {
            return self.answer_question(event).await;
        };
        let danger = call_danger(*kind, *risk, summary);
        let mut question = self.renderer.agent_call(call_id.as_ref(), *kind, summary);
        let preview = request_preview(event, &self.renderer);
        question += &request_text(*kind, summary, reason.as_deref(), preview, danger);
        if *kind == ApprovalKind::Tool && agent.and_then(AgentQuestion::consent).is_none() {
            question += &file_rule(always.as_deref(), *risk);
        }
        let always = offers_always(*kind, always.as_deref(), *agent);
        question += &agent_answers(*agent, *kind, always);
        self.signals.asked(*request_id, super::now());
        let answer = self.approval(&question, *kind, always, *agent).await?;
        self.signals.answered(super::now());
        Ok(Some(match answer {
            Answered::Decided(decision) => Op::Approval {
                request_id: *request_id,
                decision,
            },
            Answered::Interrupted => Op::Interrupt,
            Answered::Eof => {
                self.eof = true;
                Op::Interrupt
            }
        }))
    }

    /// Asks `question` ([`request_text`]) and reads the answer; `always`: "always" is offered.
    async fn approval(
        &mut self,
        question: &str,
        kind: ApprovalKind,
        always: bool,
        agent: Option<AgentQuestion>,
    ) -> anyhow::Result<Answered> {
        self.renderer.close_line()?;
        self.term
            .lines
            .notice(&self.term.lines.question(question))?;
        let prompt = approval_prompt(kind, always);
        self.keep_typeahead()?;
        // Set again with every prompt, so that of lines pasted together no later one answers.
        let mut asked = now();
        let mut read = self.term.read_line(prompt).await?;
        let decision = loop {
            let line = match read {
                Read::Line(line) => line,
                Read::Eof => return Ok(Answered::Eof),
                Read::Interrupted | Read::Due => return Ok(Answered::Interrupted),
            };
            let decision = typed_decision(&line, kind, always, agent);
            let after = now().saturating_duration_since(asked);
            match self.term.approval_reply(&line, decision, after) {
                Reply::Answer(decision) => break decision,
                Reply::Message => self.typed_in_turn(&line)?,
                Reply::TooSoon => self.term.lines.notice(text::ANSWER_TOO_SOON)?,
                Reply::EndOfPaste => self.term.lines.notice(text::ANSWER_AFTER_TEXT)?,
                Reply::Again => {}
            }
            asked = now();
            read = self.term.read_line(prompt).await?;
        };
        // The limit question has no comment.
        if matches!(decision, Decision::Deny { .. }) && kind != ApprovalKind::ServerToolLimit {
            return self.denial_with_comment().await;
        }
        Ok(Answered::Decided(decision))
    }

    async fn denial_with_comment(&mut self) -> anyhow::Result<Answered> {
        let comment = match self.term.read_approval_comment().await? {
            Read::Line(comment) => Some(comment.trim().to_owned()).filter(|c| !c.is_empty()),
            Read::Eof => {
                self.eof = true;
                None
            }
            Read::Interrupted | Read::Due => return Ok(Answered::Interrupted),
        };
        Ok(Answered::Decided(Decision::Deny { comment }))
    }
}

impl Terminal {
    pub(super) async fn read_approval_comment(&mut self) -> std::io::Result<Read> {
        self.read_comment(text::APPROVAL_COMMENT).await
    }

    /// A line of free text that answers a question; `/research` is not one.
    async fn read_comment(&mut self, prompt: &str) -> std::io::Result<Read> {
        loop {
            let read = self.read_until(prompt, None, true).await?;
            if !matches!(&read, Read::Line(line) if matches!(naparnik_core::slash::parse(line), Some(naparnik_core::slash::Command::Research(_))))
            {
                return Ok(read);
            }
            self.lines.notice(text::RESEARCH_MODAL)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn both_dialogs_show_the_edit_a_running_agent_asks_about() {
        use naparnik_core::config::PermissionMode;
        use naparnik_core::protocol::ToolKind;
        use naparnik_core::tool::{Tool, ToolContext};
        use naparnik_tools::fs::{EditFile, ReadFile};
        use naparnik_tui::{App, AppInput, AppOptions};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ctx = ToolContext::new(root.clone(), root.clone());
        let line = format!(
            "{}old{}old{}\n",
            "a".repeat(1000),
            "b".repeat(2997),
            "c".repeat(997)
        );
        std::fs::write(root.join("f"), line).unwrap();
        ReadFile.run(json!({"path":"f"}), &ctx).await;
        let started = Event::ToolCallStarted {
            call_id: "c1".into(),
            name: "run_agent".into(),
            summary: "code: example".into(),
            kind: ToolKind::Client,
        };
        let mut renderer = crate::render::Renderer::new(Vec::new(), Vec::new());
        renderer.event(&started).unwrap();
        for all in [false, true] {
            let (old, new) = if all {
                ("old", "new")
            } else {
                ("oldb", "newb")
            };
            let args = json!({"path":"f", "old_string":old, "new_string":new, "replace_all":all});
            let event = Event::ApprovalRequested {
                request_id: 1,
                call_id: Some("c1".into()),
                kind: ApprovalKind::Tool,
                summary: "f".into(),
                risk: Some(Risk::Edit),
                reason: None,
                preview: Some(EditFile.preview(&args, &ctx).unwrap()),
                agent: Some(AgentQuestion::Other),
                reads_outside: Vec::new(),
                always: None,
            };
            let check = |shown: &str| {
                assert!(
                    shown.contains("aoldb") && shown.contains("anewb"),
                    "{shown}"
                );
                assert_eq!(
                    shown.contains("Строк со скрытыми правками: 1"),
                    all,
                    "{shown}"
                );
                assert!(!shown.contains("partially shown"), "{shown}");
            };
            let preview = request_preview(&event, &renderer);
            check(&request_text(ApprovalKind::Tool, "f", None, preview, None));
            for width in [80, 40] {
                let mut app = App::new(AppOptions {
                    width,
                    height: 40,
                    no_color: false,
                    mode: PermissionMode::Ask,
                    trusted: true,
                });
                for e in [Event::TurnStarted, started.clone(), event.clone()] {
                    app.handle(AppInput::Engine(e));
                }
                let height = naparnik_tui::terminal::viewport_rows(app.height());
                let lines = naparnik_tui::app::dialog_lines(&app, width, height);
                check(
                    &lines
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
        }
    }

    /// The answers of a question about an agent: named above the prompt, taken only where they are
    /// offered, with the Russian layout too.
    #[test]
    fn a_question_about_an_agent_says_what_always_means() {
        let on = Decision::FinishAgent;
        for (agent, shown, finish) in [
            (
                AgentQuestion::Call { sandboxed: true },
                "\n[a] Да, всегда: агенты без вопросов\n[o] Закончить и отдать найденное",
                Some(&on),
            ),
            (
                AgentQuestion::Call { sandboxed: false },
                "\n[a] Да, всегда: агенты без вопросов и без песочницы\n[o] Закончить и отдать найденное",
                Some(&on),
            ),
            (
                AgentQuestion::Start { sandboxed: false },
                "\n[a] Да, всегда: агенты без вопросов и без песочницы",
                None,
            ),
            (
                AgentQuestion::Other,
                "\n[o] Закончить и отдать найденное",
                Some(&on),
            ),
        ] {
            assert_eq!(agent_answers(Some(agent), ApprovalKind::Tool, true), shown);
            let typed = |line| typed_decision(line, ApprovalKind::Tool, true, Some(agent));
            for key in ["o", "щ", "Щ"] {
                assert_eq!(typed(key).as_ref(), finish, "{agent:?} {key}");
            }
            for key in ["g", "п"] {
                assert_eq!(typed(key), None, "{agent:?} {key}");
            }
            assert_eq!(typed("y"), Some(Decision::Allow));
            assert_eq!(typed("a"), Some(Decision::AllowAlways));
            assert_eq!(typed("ф"), Some(Decision::AllowAlways));
            assert_eq!(typed("н"), Some(Decision::Allow));
        }
        assert_eq!(agent_answers(None, ApprovalKind::Tool, true), "");
        for key in ["g", "o", "п", "щ"] {
            assert_eq!(typed_decision(key, ApprovalKind::Tool, true, None), None);
        }
        let limit = |line| {
            let kind = ApprovalKind::ServerToolLimit;
            typed_decision(line, kind, true, Some(AgentQuestion::Other))
        };
        assert_eq!(limit("o"), Some(Decision::FinishAgent));
        assert_eq!(limit("a"), None);
    }

    #[test]
    fn always_is_offered_only_where_it_saves_something() {
        let rule = Some("read_file(/x/a.md)");
        let call = Some(AgentQuestion::Call { sandboxed: true });
        let other = Some(AgentQuestion::Other);
        for (kind, rule, agent, offered) in [
            (ApprovalKind::Tool, rule, None, true),
            (ApprovalKind::Tool, rule, other, true),
            (ApprovalKind::Tool, None, call, true),
            (ApprovalKind::Tool, None, None, false),
            (ApprovalKind::Tool, None, other, false),
            (ApprovalKind::ServerTool, Some("srv"), None, true),
            (ApprovalKind::ServerTool, Some("srv"), other, true),
            (ApprovalKind::ServerTool, None, None, false),
            (ApprovalKind::ServerTool, None, other, false),
            (ApprovalKind::ContinueTurn, None, None, false),
            (ApprovalKind::ServerToolLimit, None, None, false),
            (ApprovalKind::Unsandboxed, None, None, false),
        ] {
            assert_eq!(offers_always(kind, rule, agent), offered, "{kind:?}");
            let answer = typed_decision("a", kind, offered, agent);
            assert_eq!(answer, offered.then_some(Decision::AllowAlways), "{kind:?}");
            assert_eq!(approval_prompt(kind, offered).contains("[a]"), offered);
            if kind == ApprovalKind::ServerTool {
                let labels = agent_answers(agent, kind, offered);
                assert_eq!(
                    labels.contains("до конца работы этого агента"),
                    offered && agent.is_some()
                );
            }
        }
        let shown = file_rule(rule, Some(Risk::ReadOnly));
        assert_eq!(shown, "\n[a] Да, всегда для read_file(/x/a.md)");
        assert_eq!(file_rule(None, Some(Risk::Edit)), "");
        // The command is on the screen already.
        assert_eq!(file_rule(Some("run_command(ls)"), Some(Risk::Execute)), "");
    }
}
