//! What the program puts before a user message: the preamble when it is due, otherwise only what
//! changed since (a resume or a rewind, rule files, directories added to the project); and the rules of a subdirectory
//! in the result of the call that first touched a file there ([`crate::rules`]).

use naparnik_api::ToolStatus;

use super::{PreambleSource, State};
use crate::preamble::{InstructionFile, build_preamble_for, language_setting};
use crate::protocol::Event;
use crate::rules::{Fresh, model_text as rules_text, text as rules_screen};
use crate::tool::PathAccess;
use crate::{model_text, permissions};

impl State {
    /// The text before the user's `input`, if any. [`State::prefix_taken`] once it is sent.
    pub(super) fn prefix(&mut self, input: &str) -> Option<String> {
        let due = self.preamble_due;
        let fresh = self.config.rules.as_ref().map(|rules| rules.refresh(due));
        let (files, update) = match fresh {
            Some(fresh) => self.show_fresh(fresh),
            None => (None, None),
        };
        let dirs = self.dirs_note(due);
        let note = self.refresh_note.map(str::to_owned);
        // After a compaction, and after a rewind to before their start.
        let running = (due || note.is_some())
            .then(|| self.config.background.running_note())
            .flatten();
        if !due {
            let notes = note.into_iter().chain(running);
            let parts: Vec<String> = notes.chain(update).chain(dirs).collect();
            return (!parts.is_empty()).then(|| rules_text::block(&parts));
        }
        let mut parts: Vec<String> = self.preamble(files.as_deref(), input).into_iter().collect();
        parts.extend(note);
        if let Some((explanation, items)) = &self.last_plan {
            parts.push(model_text::plan_note(explanation.as_deref(), items));
        }
        parts.extend(running);
        parts.extend(update);
        parts.extend(dirs);
        (!parts.is_empty()).then(|| parts.join("\n"))
    }

    fn show_fresh(&self, fresh: Fresh) -> (Option<Vec<InstructionFile>>, Option<String>) {
        for warning in fresh.warnings {
            self.warn(warning);
        }
        if fresh.update.is_some() {
            self.emit(Event::Notice {
                message: rules_screen::updated(&fresh.changed),
            });
        }
        (Some(fresh.files), fresh.update)
    }

    /// The configured preamble; `now`: the rule files as they are now.
    fn preamble(&self, now: Option<&[InstructionFile]>, input: &str) -> Option<String> {
        match &self.config.preamble {
            PreambleSource::None => None,
            PreambleSource::Text(text) => Some(text.clone()),
            PreambleSource::Build { facts, files } => {
                let mut facts = facts.clone();
                facts.mode = self.policy.mode();
                facts.confirmations = self.policy.confirmations();
                let known = self.known_language();
                facts.reply_language = language_setting(&facts.reply_language, input, known);
                let files = now.unwrap_or(files);
                Some(build_preamble_for(&facts, files, input))
            }
        }
    }

    /// The added directories the model does not know of yet; all of them with a preamble.
    fn dirs_note(&self, all: bool) -> Option<String> {
        let dirs = self.policy.guard().extra_roots();
        let known = if all { 0 } else { self.dirs.told };
        let new: Vec<String> = dirs
            .iter()
            .skip(known)
            .map(|dir| permissions::shown_root(dir))
            .collect();
        (!new.is_empty()).then(|| rules_text::added_dirs(&new))
    }

    /// The server took the message with the last [`State::prefix`].
    pub(super) fn prefix_taken(&mut self) {
        self.dirs.told = self.policy.guard().extra_roots().len();
        if let Some(rules) = &self.config.rules {
            rules.taken();
        }
    }

    /// A new or a compacted context, or an earlier place in it, has no rules of subdirectories, and
    /// maybe not the added directories.
    pub(super) fn forget_rules(&mut self) {
        self.dirs.told = 0;
        if let Some(rules) = &self.config.rules {
            rules.forget();
        }
    }

    /// Deliver file contents and directory instructions together after an unconfirmed batch.
    pub(super) fn forget_unconfirmed_reads(&self) {
        self.config.read_tracker.clear();
        if let Some(rules) = &self.config.rules {
            rules.unconfirmed();
        }
    }

    /// The session goes on from an earlier run ([`crate::rules::Rules::resumed`]).
    pub(super) fn rules_resumed(&self) {
        if let Some(rules) = &self.config.rules {
            rules.resumed();
        }
    }

    /// Remembers the files a call names until it ends ([`State::add_rules`]).
    pub(super) fn touch(&self, call_id: &str, paths: &[PathAccess]) {
        if let Some(rules) = &self.config.rules {
            let absolute = |access: &PathAccess| match access {
                PathAccess::Read(path) | PathAccess::Write(path) => self.config.cwd.join(path),
            };
            rules.touch(call_id, paths.iter().map(absolute).collect());
        }
    }

    /// The result `content` of a call with the rules of the directories it was the first to touch;
    /// `screen` keeps showing the result alone.
    pub(super) fn add_rules(
        &mut self,
        (call_id, status): (&str, ToolStatus),
        content: String,
        screen: Option<String>,
    ) -> (String, Option<String>) {
        let rules = self.config.rules.as_ref();
        let Some(rules) = rules.filter(|_| status == ToolStatus::Ok) else {
            return (content, screen);
        };
        let read = self.pending.as_ref().is_some_and(|pending| {
            pending
                .calls
                .iter()
                .any(|call| call.id == call_id && call.name == "read_file")
        });
        let below = rules.for_call(call_id, read.then_some(content.as_str()));
        for warning in below.warnings {
            self.warn(warning);
        }
        let (content, screen) = match below.repeated_read {
            Some(reference) => (reference, screen.or(Some(content))),
            None => (content, screen),
        };
        let Some(text) = below.text else {
            return (content, screen);
        };
        self.emit(Event::Notice {
            message: rules_screen::added_below(&below.files),
        });
        if let Some(pending) = &mut self.pending {
            let start = if below.references_output {
                0
            } else {
                content.len()
            };
            pending.rules_from.insert(call_id.to_owned(), start);
        }
        let with_rules = format!("{content}\n\n{text}");
        (with_rules, screen.or(Some(content)))
    }
}
