//! Hooks (`[[hooks]]` of the settings, [`Hook`]): runs the user's commands on the events of a
//! session ([`naparnik_core::hooks`]).
//!
//! - A hook starts like a check after an edit ([`crate::checks`]): an argument list, the project
//!   root as the working directory, the scrubbed environment, the session's sandbox, a time limit
//!   for the whole process tree. The hooks of an event run one after another, in settings order.
//! - Input: one JSON object on stdin ([`INPUT_VERSION`]). Exit code 0: go on, and a JSON object
//!   `{"text": "..."}` on stdout is for the model (`user_message`, `after_tool`); 2 from
//!   `before_tool`: the call is refused, stderr is the reason, no further hook runs. Anything
//!   else is a failure: a warning, and with `on_error = "deny"` a refusal.
//! - Project hooks run only in a trusted project and only while the files their commands name are
//!   the trusted ones ([`changed_file`], looked at before every run). A hook with `on_error =
//!   "deny"` whose file changed refuses its calls: editing a guard must not switch it off.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use globset::GlobMatcher;
use naparnik_core::config::{
    Check, CheckOrigin, DEFAULT_CHECK_MAX_OUTPUT, FilePins, Hook, HookEvent, OnError, changed_file,
};
use naparnik_core::hooks::{HookAnswer, HookCall, HookRunner};
use naparnik_core::protocol::Event;
use naparnik_core::sandbox::Refusal;
use naparnik_core::tool::{ToolContext, known_names, truncate_middle};
use serde_json::{Value, json};

use crate::checks::display_command;
use crate::command::hook::{self, HookRun};
use crate::{model_text, text};

/// `version` of the hook's input.
pub const INPUT_VERSION: u32 = 1;
/// The exit code that refuses a call.
const REFUSED: i32 = 2;
/// The most characters of a reason or of an error text.
const REASON_CHARS: usize = 1000;

/// What the trust in the project says about its hooks.
#[derive(Debug, Clone, Default)]
pub struct HookTrust {
    pub root: PathBuf,
    pub trusted: bool,
    /// The project was trusted with other settings.
    pub settings_changed: bool,
    /// The files as they were trusted.
    pub files: FilePins,
}

/// Whether a hook runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookState {
    Active,
    /// A hook of a project that is not trusted.
    Untrusted,
    /// This file is not the trusted one.
    FileChanged(String),
}

#[derive(Debug, Clone)]
struct Entry {
    hook: Hook,
    /// `None`: every tool.
    tool: Option<GlobMatcher>,
    /// The warning about its changed file was given.
    warned: Arc<AtomicBool>,
}

impl Entry {
    fn is_for(&self, event: HookEvent, tool: Option<&str>) -> bool {
        let names = |glob: &GlobMatcher, tool| known_names(tool).any(|name| glob.is_match(name));
        self.hook.event == event
            && self
                .tool
                .as_ref()
                .is_none_or(|glob| tool.is_some_and(|tool| names(glob, tool)))
    }
}

/// The hooks of a session.
#[derive(Debug, Clone, Default)]
pub struct Hooks {
    entries: Vec<Entry>,
    trust: HookTrust,
    session_id: String,
    /// The role of the agent whose calls these are.
    agent: Option<String>,
    /// The warning about the skipped project hooks was given.
    warned: Arc<AtomicBool>,
}

/// What one hook said.
enum Verdict {
    GoOn(Option<String>),
    Refused(Refusal),
}

impl Hooks {
    /// An entry with a bad glob is left out (the settings loader refuses such entries first).
    pub fn new(hooks: &[Hook], trust: HookTrust, session_id: &str) -> Self {
        let entries = hooks.iter().filter_map(|hook| {
            let tool = hook.tool.as_deref().map(Check::matcher);
            Some(Entry {
                hook: hook.clone(),
                tool: tool.transpose().ok()?,
                warned: Arc::default(),
            })
        });
        Self {
            entries: entries.collect(),
            trust,
            session_id: session_id.to_owned(),
            agent: None,
            warned: Arc::default(),
        }
    }

    /// The hooks for an agent of the session: only those about tools.
    pub fn for_agent(&self, role: &str) -> Self {
        let mut hooks = self.clone();
        hooks.entries.retain(|e| e.hook.event.is_about_tool());
        hooks.agent = Some(role.to_owned());
        hooks
    }

    /// Every hook and whether it runs now, in settings order.
    pub fn states(&self) -> Vec<(&Hook, HookState)> {
        let state = |entry: &Entry| self.state(&entry.hook, &self.trust.root);
        let entries = self.entries.iter();
        entries.map(|entry| (&entry.hook, state(entry))).collect()
    }

    fn state(&self, hook: &Hook, cwd: &Path) -> HookState {
        if hook.origin == CheckOrigin::User {
            return HookState::Active;
        }
        if !self.trust.trusted {
            return HookState::Untrusted;
        }
        let (root, files) = (&self.trust.root, &self.trust.files);
        match changed_file(&hook.command, Path::new(""), cwd, root, files) {
            Some(file) => HookState::FileChanged(file),
            None => HookState::Active,
        }
    }

    /// The input of the hooks for `call`: one line of JSON.
    fn input(&self, call: HookCall, ctx: &ToolContext) -> Vec<u8> {
        let mut input = call.data;
        for (key, value) in [
            ("version", json!(INPUT_VERSION)),
            ("event", json!(call.event.name())),
            ("session_id", json!(self.session_id)),
            ("project_root", json!(ctx.project_root.to_string_lossy())),
            ("cwd", json!(ctx.cwd.to_string_lossy())),
            ("agent", json!(self.agent)),
        ] {
            input.insert(key.to_owned(), value);
        }
        let mut line = Value::Object(input).to_string().into_bytes();
        line.push(b'\n');
        line
    }

    async fn run_one(&self, entry: &Entry, input: &[u8], ctx: &ToolContext) -> Verdict {
        let hook = &entry.hook;
        let command = display_command(&hook.command);
        match self.state(hook, &ctx.project_root) {
            HookState::Active => {}
            HookState::Untrusted => {
                self.warn_untrusted(ctx);
                return Verdict::GoOn(None);
            }
            HookState::FileChanged(file) => {
                let why = text::hook_file_changed(&command, &file);
                if !entry.warned.swap(true, Ordering::Relaxed) {
                    warn(ctx, why.clone());
                }
                return failed(hook, why);
            }
        }
        let timeout = Duration::from_secs(hook.timeout_sec);
        let run = hook::run(&hook.command, &ctx.project_root, timeout, input, ctx).await;
        let why = match run {
            Ok(run) if run.code == Some(0) => {
                return Verdict::GoOn(added_text(hook.event, &run, &command, ctx));
            }
            Ok(run) if run.code == Some(REFUSED) && hook.event == HookEvent::BeforeTool => {
                return Verdict::Refused(reason(&run));
            }
            Ok(run) => text::hook_exited(&run.status, &cut(&run.stderr)),
            Err(why) => why,
        };
        let why = text::hook_failed(&command, &why);
        warn(ctx, why.clone());
        failed(hook, why)
    }

    fn warn_untrusted(&self, ctx: &ToolContext) {
        if !self.warned.swap(true, Ordering::Relaxed) {
            let message = if self.trust.settings_changed {
                text::HOOKS_TRUST_CHANGED
            } else {
                text::HOOKS_UNTRUSTED
            };
            warn(ctx, message.to_owned());
        }
    }
}

#[async_trait]
impl HookRunner for Hooks {
    fn wants(&self, event: HookEvent, tool: Option<&str>) -> bool {
        self.entries.iter().any(|entry| entry.is_for(event, tool))
    }

    async fn run(&self, call: HookCall, ctx: &ToolContext) -> HookAnswer {
        let (event, tool) = (call.event, call.tool.clone());
        let input = self.input(call, ctx);
        let mut answer = HookAnswer::default();
        for entry in &self.entries {
            if !entry.is_for(event, tool.as_deref()) {
                continue;
            }
            match self.run_one(entry, &input, ctx).await {
                Verdict::GoOn(text) => answer.texts.extend(text),
                Verdict::Refused(refusal) => {
                    answer.refusal = Some(refusal);
                    break;
                }
            }
        }
        answer
    }
}

fn warn(ctx: &ToolContext, message: String) {
    ctx.emit(Event::Warning { message });
}

fn cut(text: &str) -> String {
    truncate_middle(text, REASON_CHARS)
}

/// A hook that did not do its work: `on_error` decides (`why` is for the screen).
fn failed(hook: &Hook, why: String) -> Verdict {
    match hook.on_error {
        OnError::Warn => Verdict::GoOn(None),
        OnError::Deny => Verdict::Refused(Refusal {
            model: model_text::HOOK_FAILED.to_owned(),
            screen: why,
        }),
    }
}

/// The hook's own words, for both.
fn reason(run: &HookRun) -> Refusal {
    if run.stderr.is_empty() {
        return Refusal {
            model: model_text::HOOK_NO_REASON.to_owned(),
            screen: text::HOOK_NO_REASON.to_owned(),
        };
    }
    let reason = cut(&run.stderr);
    Refusal {
        model: reason.clone(),
        screen: reason,
    }
}

/// `text` of the JSON object on stdout; any other output says nothing.
fn added_text(event: HookEvent, run: &HookRun, command: &str, ctx: &ToolContext) -> Option<String> {
    if !matches!(event, HookEvent::UserMessage | HookEvent::AfterTool) {
        return None;
    }
    let stdout = match &run.stdout {
        Ok(stdout) => stdout,
        Err(limit) => {
            warn(ctx, text::hook_output_too_long(command, *limit));
            return None;
        }
    };
    let said: Value = serde_json::from_str(stdout.trim()).ok()?;
    let text = said.get("text")?.as_str()?.trim();
    (!text.is_empty()).then(|| truncate_middle(text, DEFAULT_CHECK_MAX_OUTPUT))
}
