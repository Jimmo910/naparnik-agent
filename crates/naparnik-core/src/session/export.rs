//! What `/export` and `/copy` take from a journal: the user's messages, the model's answers as it
//! wrote them and one line per tool call. No reasoning and no tool output; nothing of the messages
//! gone back over with `/rewind` ([`Journal::branch`]).

use super::{Journal, JournalRecord, text};
use crate::prompts::shown;
use crate::protocol::{Event, Op, ToolKind};
use crate::server_tools;

/// The conversation of `journal` as Markdown, its texts as they were written: what a terminal
/// would obey is the caller's to take out ([`crate::display::as_written`]).
pub fn markdown(journal: &Journal) -> String {
    let title = journal
        .last_state
        .as_ref()
        .and_then(|state| state.title.as_deref())
        .map(one_line)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| text::EXPORT_TITLE.to_owned());
    let mut out = format!(
        "# {title}\n\n{} {}, {}\n",
        text::EXPORT_SESSION,
        journal.meta.session_id,
        journal.meta.created_at
    );
    // Consecutive tool calls make one list.
    let mut in_list = false;
    for record in journal.branch() {
        let (block, is_call) = match record {
            JournalRecord::Event { event, .. } => (event_block(event), is_call(event)),
            JournalRecord::Op {
                op: Op::NewConversation,
                ..
            } => (Some(format!("---\n\n{}", text::EXPORT_NEW)), false),
            JournalRecord::CutAnswer { text: shown, .. } if !shown.trim().is_empty() => {
                (Some(said(text::EXPORT_CUT_ANSWER, shown)), false)
            }
            _ => (None, false),
        };
        let Some(block) = block else {
            continue;
        };
        if !(is_call && in_list) {
            out.push('\n');
        }
        out.push_str(&block);
        out.push('\n');
        in_list = is_call;
    }
    out
}

fn is_call(event: &Event) -> bool {
    matches!(event, Event::ToolCallStarted { .. })
}

/// The Markdown of one event; `None`: it is not part of the export.
fn event_block(event: &Event) -> Option<String> {
    match event {
        Event::UserMessage { text } => Some(said(text::EXPORT_USER, shown(text))),
        Event::AssistantMessage {
            text: answer,
            perhaps_cut,
            ..
        } if !answer.trim().is_empty() => {
            let who = if *perhaps_cut {
                text::EXPORT_PERHAPS_CUT
            } else {
                text::EXPORT_ASSISTANT
            };
            Some(said(who, answer))
        }
        Event::ToolCallStarted {
            name,
            summary,
            kind,
            ..
        } => Some(format!("- {}", call_line(name, summary, *kind))),
        _ => None,
    }
}

fn said(who: &str, what: &str) -> String {
    let what = what.replace("\r\n", "\n");
    format!("## {who}\n\n{}", what.trim_end())
}

/// The call as the front ends name it, on one line.
fn call_line(name: &str, summary: &str, kind: ToolKind) -> String {
    let summary = one_line(summary);
    // Server-tool summaries name the tool already.
    let named = kind == ToolKind::Server || summary.starts_with(&format!("{name} "));
    if summary.is_empty() || summary == name {
        match kind {
            ToolKind::Server => server_tools::display_name(name).to_owned(),
            _ => name.to_owned(),
        }
    } else if named {
        summary
    } else {
        format!("{name} {summary}")
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The answers of the model with text, the newest first.
fn answers(journal: &Journal) -> impl Iterator<Item = &str> {
    journal
        .branch()
        .into_iter()
        .rev()
        .filter_map(|record| match record {
            JournalRecord::Event {
                event: Event::AssistantMessage { text, .. },
                ..
            } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
}

/// The last answer of the model, as it wrote it (Markdown).
pub fn last_answer(journal: &Journal) -> Option<String> {
    answers(journal).next().map(str::to_owned)
}

/// The content of the last fenced code block of the newest answer that has one, without the
/// fences and without a final line break.
pub fn last_code_block(journal: &Journal) -> Option<String> {
    answers(journal).find_map(last_block)
}

/// An open fence: its character, its length and the indent of its line.
struct Fence {
    mark: char,
    length: usize,
    indent: usize,
}

impl Fence {
    fn opened_by(line: &str) -> Option<Self> {
        let body = line.trim_start();
        let mark = body.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let length = body.chars().take_while(|c| *c == mark).count();
        // "```a```" on one line is inline code, not a fence.
        let inline = mark == '`' && body[length..].contains('`');
        (length >= 3 && !inline).then_some(Self {
            mark,
            length,
            indent: line.len() - body.len(),
        })
    }

    fn closed_by(&self, line: &str) -> bool {
        let body = line.trim();
        body.chars().count() >= self.length && body.chars().all(|c| c == self.mark)
    }

    /// `line` of the block without the indent the fence had.
    fn strip<'a>(&self, line: &'a str) -> &'a str {
        let spaces = line.len() - line.trim_start_matches(' ').len();
        &line[spaces.min(self.indent)..]
    }
}

/// The last fenced block of `markdown`; one that is not closed ends with the text.
fn last_block(markdown: &str) -> Option<String> {
    let mut last = None;
    let mut open: Option<(Fence, Vec<&str>)> = None;
    for line in markdown.lines() {
        match open.take() {
            None => open = Fence::opened_by(line).map(|fence| (fence, Vec::new())),
            Some((fence, block)) if fence.closed_by(line) => last = Some(block.join("\n")),
            Some((fence, mut block)) => {
                block.push(fence.strip(line));
                open = Some((fence, block));
            }
        }
    }
    open.map(|(_, block)| block.join("\n")).or(last)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::protocol::CallStatus;
    use crate::session::SessionMeta;

    fn journal(records: Vec<JournalRecord>) -> Journal {
        Journal {
            path: PathBuf::from("/x.jsonl"),
            meta: SessionMeta::new("/p".into(), "/p".into(), "http://x".into()),
            records,
            last_state: None,
            warnings: Vec::new(),
        }
    }

    fn event(event: Event) -> JournalRecord {
        JournalRecord::Event {
            ts: String::new(),
            event,
        }
    }

    fn user(text: &str) -> JournalRecord {
        event(Event::UserMessage { text: text.into() })
    }

    fn answer(text: &str) -> JournalRecord {
        event(Event::AssistantMessage {
            uuid: "a".into(),
            text: text.into(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        })
    }

    fn call(name: &str, summary: &str, kind: ToolKind) -> JournalRecord {
        event(Event::ToolCallStarted {
            call_id: "c".into(),
            name: name.into(),
            summary: summary.into(),
            kind,
        })
    }

    #[test]
    fn the_export_has_messages_answers_and_a_line_per_call() {
        let journal = journal(vec![
            user("прочитай\r\nмодуль"),
            answer("  "),
            call("read_file", "a.bsl", ToolKind::Client),
            event(Event::ToolCallFinished {
                call_id: "c".into(),
                status: CallStatus::Ok,
                output_preview: "вывод инструмента".into(),
                missing: false,
            }),
            call("srv", "Поиск по ИТС: дата\nи время", ToolKind::Server),
            answer("Вот:\n\n```bsl\nА = 1;\n```"),
            JournalRecord::Op {
                ts: String::new(),
                op: Op::NewConversation,
            },
        ]);
        let want = format!(
            "# Разговор с Напарником\n\nСессия {}, {}\n\n## Вы\n\nпрочитай\nмодуль\n\n\
             - read_file a.bsl\n- Поиск по ИТС: дата и время\n\n## Напарник\n\nВот:\n\n\
             ```bsl\nА = 1;\n```\n\n---\n\nНачат новый диалог.\n",
            journal.meta.session_id, journal.meta.created_at
        );
        assert_eq!(markdown(&journal), want);
    }

    #[test]
    fn copy_takes_the_last_answer_and_the_newest_code_block() {
        let journal = journal(vec![
            user("q"),
            answer("```\nстарый\n```\n```\nнужный\n```"),
            answer("без кода"),
            user("ещё"),
        ]);
        assert_eq!(last_answer(&journal).as_deref(), Some("без кода"));
        assert_eq!(last_code_block(&journal).as_deref(), Some("нужный"));
        assert_eq!(last_answer(&self::journal(vec![user("q")])), None);
        assert_eq!(last_code_block(&self::journal(vec![answer("x")])), None);
    }

    #[test]
    fn a_code_block_is_taken_without_its_fences() {
        for (markdown, want) in [
            (
                "a\n```bsl\none\n```\nb\n~~~\ntwo\n  in\n~~~\n",
                Some("two\n  in"),
            ),
            // In a list item: the indent of the fence goes.
            ("1. x\n   ```\n   a\n     b\n   ```\n", Some("a\n  b")),
            // Not closed: up to the end.
            ("```\nx\ny", Some("x\ny")),
            // A longer fence holds shorter ones.
            ("````md\n```\ninner\n```\n````", Some("```\ninner\n```")),
            ("```a``` и `b`", None),
            ("без кода", None),
        ] {
            assert_eq!(last_block(markdown).as_deref(), want, "{markdown:?}");
        }
    }
}
