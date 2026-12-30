//! The client tool `apply_agent_patch`: puts the patch of a code agent into the project.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use naparnik_core::permissions::PolicyDecision;
use naparnik_core::protocol::{Event, Risk};
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutcome, ToolOutput, ToolSpec};
use naparnik_tools::worktree::{self, Error};
use serde_json::{Value, json};
use tokio::sync::{Mutex, OwnedMutexGuard};

use super::store::{Record, Store};
use super::{model_text, text};

pub(super) const NAME: &str = "apply_agent_patch";

pub(super) struct ApplyAgentPatch(pub(super) Arc<Store>, pub(super) Arc<Patches>);

impl Record {
    fn checked_bytes(&self) -> Result<Vec<u8>, ToolOutput> {
        let bytes = std::fs::read(&self.patch).map_err(|e| git_failed(e.into(), &self.files))?;
        if self.matches(&bytes) {
            Ok(bytes)
        } else {
            Err(ToolOutput::error(model_text::DAMAGED).with_display(text::DAMAGED))
        }
    }

    fn matches(&self, bytes: &[u8]) -> bool {
        if bytes.is_empty() && !self.files.is_empty() {
            return false;
        }
        self.integrity.as_ref().is_none_or(|(len, hash)| {
            *len == bytes.len() as u64
                && super::patch_hash(&self.patch, bytes).is_ok_and(|actual| actual == *hash)
        })
    }
}

#[derive(Default)]
pub(super) struct Patches {
    // When the engine has stopped, the front end takes the undelivered result here.
    active: Arc<Mutex<Option<Event>>>,
    closing: AtomicBool,
    #[cfg(test)]
    pub(super) started: tokio::sync::Notify,
    #[cfg(test)]
    pub(super) pause: Arc<Mutex<()>>,
    #[cfg(test)]
    partial: AtomicBool,
}

impl Patches {
    #[cfg(test)]
    pub(super) fn simulate_partial(&self) {
        self.partial.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) async fn wait_for_delivery(&self) {
        assert!(self.active.lock().await.is_none());
    }

    #[cfg(test)]
    async fn controlled(
        &self,
        apply: impl Future<Output = Result<(), Error>>,
    ) -> Result<(), Error> {
        self.started.notify_one();
        drop(self.pause.lock().await);
        if self.partial.load(Ordering::Acquire) {
            return Err(Error::Partial("src/a.rs".into()));
        }
        apply.await
    }

    fn start(&self) -> Result<OwnedMutexGuard<Option<Event>>, ToolOutput> {
        let Ok(active) = Arc::clone(&self.active).try_lock_owned() else {
            return Err(ToolOutput::error(model_text::BUSY).with_display(text::BUSY));
        };
        if self.closing.load(Ordering::Acquire) {
            return Err(ToolOutput::error(model_text::CLOSING).with_display(text::CLOSING));
        }
        Ok(active)
    }

    pub(super) async fn settled(&self, waiting: impl FnOnce(&Event)) -> Option<Event> {
        self.closing.store(true, Ordering::Release);
        let mut idle = std::pin::pin!(self.active.lock());
        tokio::select! {
            biased;
            mut result = &mut idle => result.take(),
            () = tokio::time::sleep(std::time::Duration::from_secs(1)) => {
                waiting(&Event::Notice { message: text::WAIT_FOR_PATCH.into() });
                idle.await.take()
            }
        }
    }
}

/// If the turn is interrupted, tell the user before the engine returns to the prompt.
struct Pending<'a> {
    task: tokio::task::JoinHandle<(ToolOutput, Delivery)>,
    ctx: &'a ToolContext,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if !self.task.is_finished() {
            self.ctx.emit(Event::Notice {
                message: text::PATCH_RUNNING.into(),
            });
        }
    }
}

/// The task returns this guard. Even if the caller goes away between task completion and
/// polling its join handle, dropping the unclaimed result delivers it before releasing the lock.
struct Delivery {
    event: Option<Event>,
    always_warn: bool,
    ctx: ToolContext,
    patches: Arc<Patches>,
    active: OwnedMutexGuard<Option<Event>>,
}

impl Delivery {
    /// A partial write needs its own warning even when the tool returns normally.
    /// The screen may close before it reads ToolCallFinished. Show the file list
    /// under the call and keep the full reason in the warning.
    fn failed(mut self, agent: &str, error: Error, files: &[String]) -> (ToolOutput, Self) {
        self.always_warn = matches!(error, Error::Partial(_));
        let (mut output, delivery) = self.finish(agent, git_failed(error, files));
        if delivery.always_warn {
            output.display = Some(text::files(files));
        }
        (output, delivery)
    }

    fn finish(mut self, agent: &str, output: ToolOutput) -> (ToolOutput, Self) {
        self.ctx.sandbox.files_changed();
        self.ctx.support.refresh_after_patch();
        let message = output.display.as_ref().unwrap_or(&output.text);
        self.event = Some(match output.status {
            ToolOutcome::Ok => Event::Notice {
                message: message.clone(),
            },
            _ if self.always_warn => Event::Warning {
                message: text::agent_warning(agent, message),
            },
            _ => Event::Warning {
                message: text::patch_warning(agent, message),
            },
        });
        (output, self)
    }

    fn claim(&mut self) {
        if !self.always_warn && !self.patches.closing.load(Ordering::Acquire) {
            self.event = None;
        }
    }
}

impl Drop for Delivery {
    fn drop(&mut self) {
        let Some(event) = self.event.take() else {
            return;
        };
        // Only the front end knows whether the alternate screen is still up.
        *self.active = match &self.ctx.events {
            Some(tx) if !self.patches.closing.load(Ordering::Acquire) => {
                tx.send(event).err().map(|error| error.0)
            }
            _ => Some(event),
        };
    }
}

impl ApplyAgentPatch {
    fn record(&self, args: &Value) -> Option<Record> {
        self.0.load(args.get("agent")?.as_str()?.trim())
    }

    fn no_patch(&self) -> ToolOutput {
        let known: Vec<String> = self.0.unapplied().into_iter().map(|r| r.agent).collect();
        ToolOutput::error(model_text::no_patch(&known)).with_display(text::NO_PATCH)
    }
}

/// Where git puts the files of a patch now: the top of the repository of the session's project.
/// That need not be [`Record::top`]: a session goes on in a copy (`--worktree`), or without the
/// copy it began in. [`worktree::apply`] checks that git finds the same.
fn target(ctx: &ToolContext) -> PathBuf {
    let project = &ctx.project_root;
    let project = project.canonicalize().unwrap_or_else(|_| project.clone());
    let is_top = |dir: &&Path| {
        let git = dir.join(".git");
        git.is_file() || git.join("HEAD").exists()
    };
    let top = project.ancestors().find(is_top).map(Path::to_path_buf);
    top.unwrap_or(project)
}

/// The project the patch was made for, when that is not the one it would go into.
fn made_elsewhere<'a>(record: &'a Record, ctx: &ToolContext) -> Option<&'a Path> {
    let made_for = record.top.canonicalize();
    let made_for = made_for.unwrap_or_else(|_| record.top.clone());
    (made_for != target(ctx)).then_some(record.top.as_path())
}

/// Puts the patch of `record` into the project at `root`, whose files under `top` were checked. The
/// verification error stays distinct until the result is delivered.
async fn put(
    store: &Store,
    record: &Record,
    root: &Path,
    top: &Path,
    patch: &[u8],
) -> Result<(), Error> {
    // Never cancelled.
    let (closed, cancel) = (store.closed().await?, Default::default());
    worktree::check_apply(root, top, patch, &closed, &cancel).await?;
    let applied = worktree::apply(root, top, patch, &closed, &cancel).await;
    if matches!(applied, Ok(()) | Err(Error::Unverified(_))) {
        // Without the mark a second attempt still ends as a conflict.
        let _ = Store::mark_applied(record);
    }
    applied
}

fn unknown_state(why: &Error, files: &str) -> ToolOutput {
    ToolOutput::error(model_text::unknown_state(&why.to_string(), files))
        .with_display(text::unknown_state(why, files))
}

fn git_failed(error: Error, files: &[String]) -> ToolOutput {
    match error {
        Error::ApplyFailed(why) => unknown_state(&why, &super::list(files)),
        Error::Unverified(why) => ToolOutput::error(model_text::unverified(&why.to_string()))
            .with_display(text::unverified(&why)),
        Error::Conflict(why) => {
            ToolOutput::error(model_text::conflict(&why)).with_display(text::conflict(&why))
        }
        Error::Partial(why) => ToolOutput::error(model_text::partly_applied(&why))
            .with_display(text::partly_applied(&why)),
        other => ToolOutput::error(model_text::not_applied(&other.to_string()))
            .with_display(text::not_applied(&other)),
    }
}

/// The whole patch is in the project. Repeat the warnings about paths it left out.
fn done(record: &Record) -> ToolOutput {
    let files = record.files.join(", ");
    let (submodules, litter) = (&record.submodules, &record.litter);
    let mut model = model_text::applied(&record.agent, &files) + &model_text::ignored(record);
    let mut screen = text::applied(&record.agent, &files) + &text::ignored(record);
    if !submodules.is_empty() {
        model = format!("{model}\n{}", model_text::submodules(submodules));
        screen = format!("{screen}\n{}", text::submodules(submodules));
    }
    if !litter.is_empty() {
        model = format!("{model}\n{}", model_text::litter(litter));
        screen = format!("{screen}\n{}", text::litter(litter));
    }
    ToolOutput::ok(model).with_display(screen)
}

/// The edit rules of the session hold for the files of a patch too.
fn denied(record: &Record, ctx: &ToolContext) -> Option<ToolOutput> {
    let policy = ctx.host.as_ref()?.policy();
    let top = target(ctx);
    record.files.iter().find_map(|file| {
        let paths = [PathAccess::Write(top.join(file))];
        ["edit_file", "write_file"].iter().find_map(|tool| {
            match policy.decide(tool, Risk::Edit, file, &paths, &ctx.cwd) {
                PolicyDecision::Deny { reason } => Some(
                    ToolOutput::error(model_text::file_denied(file, &reason.model()))
                        .with_display(format!("{file}: {}", reason.screen())),
                ),
                _ => None,
            }
        })
    })
}

#[async_trait]
impl Tool for ApplyAgentPatch {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: NAME.into(),
            description: model_text::APPLY_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": model_text::AGENT},
                },
                "required": ["agent"],
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::Edit
    }

    fn paths(&self, args: &Value, ctx: &ToolContext) -> Vec<PathAccess> {
        let Some(record) = self.record(args) else {
            return Vec::new();
        };
        let (top, files) = (target(ctx), record.files.iter());
        files
            .map(|file| PathAccess::Write(top.join(file)))
            .collect()
    }

    /// The agent may be started by the same message: what its patch changes is not known before it
    /// is there, and a decision about no files would let it in unseen.
    fn waits_for_earlier(&self, args: &Value, _ctx: &ToolContext) -> bool {
        self.record(args).is_none()
    }

    async fn precheck(&self, args: &Value, _ctx: &ToolContext) -> Option<ToolOutput> {
        self.record(args).is_none().then(|| self.no_patch())
    }

    fn must_ask(&self, args: &Value, ctx: &ToolContext) -> Option<String> {
        let record = self.record(args).filter(|record| !record.applied)?;
        made_elsewhere(&record, ctx).map(text::made_elsewhere)
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        match self.record(args) {
            Some(record) => format!("{}: {}", record.agent, record.files.join(", ")),
            None => NAME.to_owned(),
        }
    }

    fn preview(&self, args: &Value, _ctx: &ToolContext) -> Option<String> {
        let record = self.record(args).filter(|record| !record.applied)?;
        let diff = std::fs::read(&record.patch).ok()?;
        Some(crate::patch_text::decode(&diff))
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let active = match self.1.start() {
            Ok(active) => active,
            Err(refusal) => return refusal,
        };
        let Some(record) = self.record(&args) else {
            return self.no_patch();
        };
        if record.applied {
            return ToolOutput::error(model_text::ALREADY_APPLIED)
                .with_display(text::ALREADY_APPLIED);
        }
        if let Some(refusal) = denied(&record, ctx) {
            return refusal;
        }
        let bytes = match record.checked_bytes() {
            Ok(bytes) => bytes,
            Err(refusal) => return refusal,
        };
        let (store, root, top) = (Arc::clone(&self.0), ctx.project_root.clone(), target(ctx));
        let files = record.files.join(", ");
        let delivery = Delivery {
            event: None,
            always_warn: false,
            ctx: ctx.clone(),
            patches: Arc::clone(&self.1),
            active,
        };
        // A task of its own: an interrupt must not stop git halfway through the files.
        let task = tokio::spawn(async move {
            let apply = put(&store, &record, &root, &top, &bytes);
            #[cfg(test)]
            let apply = delivery.patches.controlled(apply);
            let result = apply.await;
            let output = match result {
                Ok(()) => done(&record),
                Err(Error::OtherTop(found)) => {
                    ToolOutput::error(model_text::other_top(&top, &found))
                        .with_display(text::other_top(&top, &found))
                }
                Err(error) => return delivery.failed(&record.agent, error, &record.files),
            };
            delivery.finish(&record.agent, output)
        });
        let mut pending = Pending { task, ctx };
        match (&mut pending.task).await {
            Ok((output, mut delivered)) => {
                delivered.claim();
                output
            }
            Err(e) => unknown_state(&Error::Io(e.into()), &files),
        }
    }
}

#[cfg(test)]
mod tests {
    use naparnik_tools::git_settings::SettingsError;

    use super::*;

    #[test]
    fn preview_of_a_saved_patch_keeps_windows_1251_letters_distinct() {
        use naparnik_core::sandbox::CommandSandbox;
        use naparnik_tools::worktree::{Change, Patch};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let sandbox = Arc::new(CommandSandbox::off());
        let store = Store::new(root, "session", root, root, sandbox);
        std::fs::create_dir_all(super::super::store::dir_of(root, "session")).unwrap();
        let patch = Patch {
            bytes: b"--- a/m.bsl\n+++ b/m.bsl\n@@ -1 +1 @@\n-// \xc0\r\n+// \xc1\r\n".to_vec(),
            files: vec![Change {
                path: "m.bsl".into(),
                added: None,
                removed: None,
            }],
            submodules: Vec::new(),
            litter: Default::default(),
            ignored: Default::default(),
        };
        let saved = store.save(&patch, false, root).unwrap();
        let tool = ApplyAgentPatch(Arc::new(store), Arc::default());
        let ctx = ToolContext::new(root.into(), root.into());
        let shown = tool.preview(&json!({"agent": saved.agent}), &ctx).unwrap();
        assert!(shown.ends_with("-// А\r\n+// Б\r\n"), "{shown}");
        assert_eq!(saved.checked_bytes().unwrap(), patch.bytes);
    }

    #[tokio::test]
    async fn concurrent_and_late_requests_are_refused_before_any_write() {
        let patches = Patches::default();
        let active = patches.start().unwrap();
        let busy = patches.start().unwrap_err();
        assert_eq!(busy.display.as_deref(), Some(text::BUSY));
        drop(active);
        assert!(patches.settled(|_| {}).await.is_none());
        let closing = patches.start().unwrap_err();
        assert_eq!(closing.display.as_deref(), Some(text::CLOSING));
    }

    #[tokio::test]
    async fn patch_delivery_refreshes_the_support_data() {
        use naparnik_core::onec::support::ObjectSupport;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        crate::agents::tests::support::write_dump(&root);
        let ctx = ToolContext::new(root.clone(), root.clone());
        let support = Arc::clone(&ctx.support);
        let file = root.join("Catalogs/Stores.xml");
        assert_eq!(support.object(&file), Some(ObjectSupport::Editable));
        let patches = Arc::new(Patches::default());
        let delivery = Delivery {
            event: None,
            always_warn: false,
            ctx,
            patches: Arc::clone(&patches),
            active: patches.start().unwrap(),
        };
        let path = root.join("Ext/ParentConfigurations.bin");
        let time = std::fs::metadata(&path).unwrap().modified().unwrap();
        let original = std::fs::read_to_string(&path).unwrap();
        let updated = original.replace(",1,0,00000000-", ",0,0,00000000-");
        assert_eq!(updated.len(), original.len());
        std::fs::write(&path, updated).unwrap();
        let opened = std::fs::File::options().write(true).open(&path).unwrap();
        opened.set_modified(time).unwrap();
        drop(opened);
        drop(delivery.finish("agent-7", ToolOutput::ok("applied")));
        assert_eq!(support.object(&file), Some(ObjectSupport::Locked));
    }

    #[tokio::test]
    async fn a_partial_result_survives_a_closed_engine_as_a_warning() {
        let patches = Arc::new(Patches::default());
        let mut ctx = ToolContext::new(PathBuf::new(), PathBuf::new());
        let (send, recv) = tokio::sync::mpsc::unbounded_channel();
        ctx.events = Some(send);
        drop(recv);
        let delivery = Delivery {
            event: None,
            always_warn: false,
            ctx,
            patches: Arc::clone(&patches),
            active: patches.start().unwrap(),
        };
        drop(delivery.failed("agent-7", Error::Partial("file.rs".into()), &[]));
        let event = patches.settled(|_| {}).await;
        assert!(matches!(event, Some(Event::Warning { message })
            if message.contains("agent-7") && message.contains("применён не полностью")
                && message.contains("file.rs")));
        assert!(patches.settled(|_| {}).await.is_none());
    }

    #[test]
    fn a_timeout_leaves_the_project_in_doubt_only_during_the_write() {
        let timeout = || Error::Timeout(std::time::Duration::from_secs(120));
        let check = git_failed(timeout(), &[]);
        assert!(check.text.contains("the patch was not applied"));
        let shown = check.display.unwrap();
        assert!(shown.contains("патч не применён"), "{shown}");
        let limit = "git не завершил работу за 120 с";
        assert!(shown.contains(limit), "{shown}");

        let write = git_failed(Error::ApplyFailed(Box::new(timeout())), &["a".into()]);
        assert!(write.text.contains("git timed out"));
        assert!(write.text.contains("may have written"));
        assert!(write.text.contains("not verified"));
        let shown = write.display.unwrap();
        assert!(
            shown.contains("Время на применение патча истекло"),
            "{shown}"
        );
        assert!(shown.contains("состояние проекта неизвестно"), "{shown}");
        assert!(!shown.contains("не применён"), "{shown}");
    }

    /// Its files are in the project: nothing says that the patch was not applied.
    #[test]
    fn a_patch_that_was_not_verified_is_said_to_be_in_the_project() {
        let why = SettingsError::Filter("filter.mark".to_owned());
        let answer = git_failed(Error::Unverified(Box::new(why.into())), &[]);
        let shown = answer.display.unwrap();
        for part in ["уже в проекте", "не проверил", "filter.mark"] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        assert!(!shown.contains("не применён"), "{shown}");
        let text = answer.text;
        assert!(text.contains("Do not apply it again"), "{text}");
    }
}
