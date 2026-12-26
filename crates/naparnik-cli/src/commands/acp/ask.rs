//! The questions of the engine as `session/request_permission`, with the answers the terminal
//! offers.

use naparnik_core::display::sanitize;
use naparnik_core::protocol::{AgentQuestion, ApprovalKind, Decision, Event, Op, Risk};
use naparnik_core::user_question::{Pick, UserQuestion};
use serde_json::{Value, json};

use super::text;
use super::view::{Call, View, block, call_status};
use crate::commands::repl::question::{call_danger, capitalize, offers_always, request_text};

const ONCE: &str = "allow_once";
const ALWAYS: &str = "allow_always";
const REJECT: &str = "reject_once";

/// An answer the client may choose.
struct Choice {
    name: String,
    kind: &'static str,
    op: Op,
}

/// A question the client was asked.
pub(super) struct Asked {
    call_id: String,
    /// The question is about a call the client knows; otherwise the id is only for the question.
    about_call: bool,
    choices: Vec<Choice>,
    /// Any answer but a choice of [`Self::choices`], or none.
    refusal: Op,
    params: Value,
}

impl Asked {
    /// The question of `event`; `None` for an event that asks nothing.
    pub(super) fn of(event: &Event, view: &View) -> Option<Self> {
        match event {
            Event::ApprovalRequested { .. } => approval(event, view),
            Event::Question {
                request_id,
                call_id,
                question,
            } => Some(user_question(*request_id, call_id.as_deref(), question)),
            _ => None,
        }
    }

    /// `toolCall` and `options` of the request.
    pub(super) fn params(&self) -> &Value {
        &self.params
    }

    /// The op for the client's answer (`None`: there is none) and the update of the call.
    pub(super) fn answer(&self, answer: Option<&Value>) -> (Op, Option<Value>) {
        let outcome = answer.map(|answer| &answer["outcome"]);
        let id = outcome
            .filter(|outcome| outcome["outcome"] == "selected")
            .and_then(|outcome| outcome["optionId"].as_str());
        let chosen = id.and_then(|id| {
            let mut choices = (0..).zip(&self.choices);
            choices.find(|(n, _)| option_id(*n) == id)
        });
        let agreed = chosen.is_some_and(|(_, choice)| choice.kind != REJECT);
        let op = chosen.map_or(&self.refusal, |(_, choice)| &choice.op);
        let status = match (self.about_call, agreed) {
            (true, true) => Some("in_progress"),
            // The engine reports the refused call.
            (true, false) => None,
            (false, true) => Some("completed"),
            (false, false) => Some("failed"),
        };
        let update = status.map(|status| call_status(&self.call_id, status));
        (op.clone(), update)
    }
}

fn option_id(n: usize) -> String {
    format!("option-{n}")
}

/// `toolCall` and `options` of the request. The title and the kind are repeated, so that the client
/// can show the question also for a call it does not know.
fn request(call_id: &str, title: &str, kind: &str, content: &[Value], choices: &[Choice]) -> Value {
    let option = |(n, choice): (usize, &Choice)| json!({"optionId": option_id(n), "name": choice.name, "kind": choice.kind});
    let options: Vec<Value> = (0..).zip(choices).map(option).collect();
    json!({
        "toolCall": {"toolCallId": call_id, "title": title, "kind": kind, "status": "pending", "content": content},
        "options": options,
    })
}

/// The id of a question that is not about a call the client knows.
fn question_id(request_id: u64) -> String {
    format!("question-{request_id}")
}

fn approval(event: &Event, view: &View) -> Option<Asked> {
    let Event::ApprovalRequested {
        request_id,
        call_id,
        kind,
        summary,
        risk,
        reason,
        preview,
        agent,
        always,
        ..
    } = event
    else {
        return None;
    };
    // A running agent asks about its own command under the call that started it.
    let own = |id: &&String| view.call(id).is_some_and(|call| call.summary == *summary);
    let about = call_id.as_ref().filter(own);
    let id = about.cloned().unwrap_or_else(|| question_id(*request_id));
    let other = Call {
        summary: summary.clone(),
        title: sanitize(summary).into_owned(),
        kind: risk_kind(*risk),
        ..Call::default()
    };
    let call = about.and_then(|id| view.call(id)).unwrap_or(&other);

    let danger = call_danger(*kind, *risk, summary);
    let question = request_text(*kind, summary, reason.as_deref(), None, danger);
    let mut content = vec![block(&question)];
    let preview = preview.as_deref().unwrap_or_default();
    content.extend(if about.is_none() && *risk == Some(Risk::Edit) {
        Call::agent_edit(preview)
    } else {
        call.content(preview)
    });

    let op = |decision| Op::Approval {
        request_id: *request_id,
        decision,
    };
    let choice = |name: &str, kind, decision| Choice {
        name: name.to_owned(),
        kind,
        op: op(decision),
    };
    let (yes, no) = yes_no(*kind);
    let refusal = Decision::Deny { comment: None };
    let mut choices = vec![choice(yes, ONCE, Decision::Allow)];
    if offers_always(*kind, always.as_deref(), *agent) {
        let name = always_name(*kind, always.as_deref(), *agent);
        choices.push(choice(&name, ALWAYS, Decision::AllowAlways));
    }
    if agent.is_some_and(AgentQuestion::can_finish) {
        let name = AgentQuestion::FINISH_LABEL;
        choices.push(choice(name, REJECT, Decision::FinishAgent));
    }
    choices.push(choice(no, REJECT, refusal.clone()));
    Some(Asked {
        params: request(&id, &call.title, call.kind, &content, &choices),
        call_id: id,
        about_call: about.is_some(),
        choices,
        refusal: op(refusal),
    })
}

fn yes_no(kind: ApprovalKind) -> (&'static str, &'static str) {
    match kind {
        ApprovalKind::ContinueTurn | ApprovalKind::ServerToolLimit => {
            (text::YES_CONTINUE, text::NO_STOP)
        }
        ApprovalKind::Unsandboxed => (text::YES_UNSANDBOXED, text::NO),
        ApprovalKind::Tool | ApprovalKind::ServerTool | ApprovalKind::RestoreDirs => {
            (text::YES, text::NO)
        }
    }
}

/// What "always" covers.
fn always_name(kind: ApprovalKind, rule: Option<&str>, agent: Option<AgentQuestion>) -> String {
    if kind == ApprovalKind::ServerTool {
        return match agent {
            Some(_) => crate::text::APPROVAL_AGENT_SERVER_TOOL.to_owned(),
            None => text::ALWAYS_SERVER_TOOL.to_owned(),
        };
    }
    if let Some(label) = agent.and_then(AgentQuestion::always_label) {
        return label.to_owned();
    }
    match rule {
        Some(rule) => format!("{}: {}", text::ALWAYS, sanitize(rule)),
        None => text::ALWAYS.to_owned(),
    }
}

fn risk_kind(risk: Option<Risk>) -> &'static str {
    match risk {
        Some(Risk::ReadOnly) => "read",
        Some(Risk::Edit) => "edit",
        Some(Risk::Execute) => "execute",
        Some(Risk::Network) => "fetch",
        None => "other",
    }
}

/// A plan to approve or a question with answers. The client has no text field, so the row that
/// opens one is left out: the user leaves the question and writes the next message.
fn user_question(request_id: u64, call_id: Option<&str>, question: &UserQuestion) -> Asked {
    let id = call_id.map_or_else(|| question_id(request_id), str::to_owned);
    let refusal = if question.leaving_stops() {
        Op::Interrupt
    } else {
        Op::Approval {
            request_id,
            decision: Decision::Deny { comment: None },
        }
    };
    let mut content = vec![block(&sanitize(question.body()))];
    let mut choices = Vec::new();
    for (n, row) in question.rows().into_iter().enumerate() {
        let Some(Pick::Answer(decision)) = question.pick(n) else {
            continue;
        };
        if !row.description.is_empty() {
            let line = format!("{}: {}", row.label, row.description);
            content.push(block(&sanitize(&line)));
        }
        choices.push(Choice {
            name: sanitize(&row.label).into_owned(),
            kind: ONCE,
            op: Op::Approval {
                request_id,
                decision,
            },
        });
    }
    choices.push(Choice {
        // The terminal puts the key in front of it.
        name: capitalize(question.leave()),
        kind: REJECT,
        op: refusal.clone(),
    });
    let kind = match question {
        UserQuestion::Plan { .. } => "switch_mode",
        UserQuestion::Choice { .. } => "other",
    };
    Asked {
        params: request(&id, question.title(), kind, &content, &choices),
        call_id: id,
        about_call: call_id.is_some(),
        choices,
        refusal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use naparnik_core::config::PermissionMode;
    use naparnik_core::user_question::QuestionOption;

    #[test]
    fn an_agents_edit_names_special_spaces_and_omitted_lines() {
        let mut view = View::new(".".into());
        view.update(&Event::ToolCallStarted {
            call_id: "c1".into(),
            name: "run_agent".into(),
            summary: "code: example".into(),
            kind: naparnik_core::protocol::ToolKind::Client,
        });
        let note = naparnik_core::display::diff::notice(1, &[3]);
        let event = Event::ApprovalRequested {
            request_id: 1,
            call_id: Some("c1".into()),
            kind: ApprovalKind::Tool,
            summary: "f".into(),
            risk: Some(Risk::Edit),
            reason: None,
            preview: Some(format!(
                "--- a/f\n+++ b/f\n@@ -1 +1 @@\n-old\n+new\u{a0}\n{note}"
            )),
            agent: Some(AgentQuestion::Other),
            reads_outside: Vec::new(),
            always: None,
        };
        let asked = Asked::of(&event, &view).unwrap();
        let shown = asked.params()["toolCall"]["content"].to_string();
        assert!(
            shown.contains("-old") && shown.contains("+new\u{a0}"),
            "{shown}"
        );
        assert!(shown.contains("U+00A0"), "{shown}");
        assert!(shown.contains("Строк со скрытыми правками: 1"), "{shown}");
        assert!(!shown.contains("partially shown"), "{shown}");
    }

    fn approval_of(
        kind: ApprovalKind,
        always: Option<&str>,
        agent: Option<AgentQuestion>,
    ) -> Asked {
        let event = Event::ApprovalRequested {
            request_id: 7,
            call_id: Some("c1".into()),
            kind,
            summary: "cargo test".into(),
            risk: Some(Risk::Execute),
            reason: None,
            preview: None,
            agent,
            reads_outside: Vec::new(),
            always: always.map(str::to_owned),
        };
        Asked::of(&event, &View::new("/p".into())).unwrap()
    }

    fn kinds(asked: &Asked) -> Vec<&str> {
        asked.choices.iter().map(|choice| choice.kind).collect()
    }

    fn select(n: usize) -> Value {
        json!({"outcome": {"outcome": "selected", "optionId": option_id(n)}})
    }

    fn decided(asked: &Asked, answer: Option<&Value>) -> Decision {
        match asked.answer(answer).0 {
            Op::Approval {
                request_id: 7,
                decision,
            } => decision,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn always_is_offered_only_where_the_terminal_offers_it() {
        let rule = Some("run_command(cargo test)");
        let tool = approval_of(ApprovalKind::Tool, rule, None);
        assert_eq!(kinds(&tool), [ONCE, ALWAYS, REJECT]);
        assert_eq!(decided(&tool, Some(&select(1))), Decision::AllowAlways);
        let once = approval_of(ApprovalKind::Tool, None, None);
        assert_eq!(kinds(&once), [ONCE, REJECT]);
        let outside = approval_of(ApprovalKind::Unsandboxed, rule, None);
        assert_eq!(kinds(&outside), [ONCE, REJECT]);
        let agent = Some(AgentQuestion::Call { sandboxed: true });
        let agent = approval_of(ApprovalKind::Tool, None, agent);
        assert_eq!(kinds(&agent), [ONCE, ALWAYS, REJECT, REJECT]);
        assert_eq!(decided(&agent, Some(&select(2))), Decision::FinishAgent);
    }

    #[test]
    fn only_a_server_tool_the_session_can_remember_offers_always() {
        let once = approval_of(ApprovalKind::ServerTool, None, None);
        assert_eq!(kinds(&once), [ONCE, REJECT]);
        let other = Some(AgentQuestion::Other);
        let forwarded = approval_of(ApprovalKind::ServerTool, Some("srv"), other);
        assert_eq!(kinds(&forwarded), [ONCE, ALWAYS, REJECT, REJECT]);
        assert_eq!(
            forwarded.choices[1].name,
            crate::text::APPROVAL_AGENT_SERVER_TOOL
        );
        assert_eq!(decided(&forwarded, Some(&select(1))), Decision::AllowAlways);
        let once = approval_of(ApprovalKind::ServerTool, None, other);
        assert_eq!(kinds(&once), [ONCE, REJECT, REJECT]);
        let server = approval_of(ApprovalKind::ServerTool, Some("srv"), None);
        assert_eq!(kinds(&server), [ONCE, ALWAYS, REJECT]);
        assert_eq!(server.choices[1].name, text::ALWAYS_SERVER_TOOL);
        assert_eq!(decided(&server, Some(&select(1))), Decision::AllowAlways);
    }

    #[test]
    fn anything_but_a_choice_is_a_refusal() {
        let asked = approval_of(ApprovalKind::Tool, None, None);
        assert_eq!(decided(&asked, Some(&select(0))), Decision::Allow);
        let refused = Decision::Deny { comment: None };
        for answer in [
            select(1),
            select(9),
            json!({"outcome": {"outcome": "cancelled", "optionId": "option-0"}}),
            json!({"outcome": {"outcome": "selected"}}),
            json!({"optionId": "option-0"}),
            Value::Null,
        ] {
            assert_eq!(decided(&asked, Some(&answer)), refused, "{answer}");
        }
        assert_eq!(decided(&asked, None), refused);
    }

    #[test]
    fn a_plan_is_approved_into_a_mode_or_stops_the_turn() {
        let plan = UserQuestion::Plan {
            plan: "1. x".into(),
        };
        let asked = user_question(7, Some("c1"), &plan);
        assert_eq!(kinds(&asked), [ONCE, ONCE, REJECT]);
        let leave = "Остаться в режиме plan и остановиться";
        assert_eq!(asked.choices[2].name, leave);
        let mode = PermissionMode::AutoEdit;
        let approved = Decision::ApprovePlan { mode };
        assert_eq!(decided(&asked, Some(&select(1))), approved);
        assert_eq!(asked.answer(Some(&select(2))).0, Op::Interrupt);
        assert_eq!(asked.answer(None).0, Op::Interrupt);
    }

    #[test]
    fn a_choice_answers_with_its_label() {
        let option = QuestionOption {
            label: "one".into(),
            description: "d".into(),
        };
        let question = UserQuestion::Choice {
            question: "Which?".into(),
            options: vec![option],
        };
        let asked = user_question(7, None, &question);
        assert_eq!(kinds(&asked), [ONCE, REJECT]);
        let answer = Decision::Answer { text: "one".into() };
        assert_eq!(decided(&asked, Some(&select(0))), answer);
        assert_eq!(decided(&asked, None), Decision::Deny { comment: None });
    }
}
