//! Starting the engine for `exec` and the dialogue: client, tools, permission policy, preamble.

pub(crate) mod consent;
mod isolation;
mod mode;
pub(crate) mod shutdown;
mod tools;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use anyhow::Context as _;
use naparnik_api::{Client, ConversationParams};
use naparnik_core::background::Background;
use naparnik_core::config::{CheckOrigin, Dirs, PermissionMode, add_project_allow_rule, find_key};
use naparnik_core::context_report::ContextSources;
use naparnik_core::display::sanitize;
use naparnik_core::engine::{Engine, EngineConfig, EngineHandle, PersistRuleFn, PreambleSource};
use naparnik_core::loops::LoopPace;
use naparnik_core::onec::{self, DetectionReport};
use naparnik_core::permissions::{Confirmations, PermissionPolicy, RootRefusal};
use naparnik_core::preamble::PreambleFacts;
use naparnik_core::rewind::Backups;
use naparnik_core::rules::Rules;
use naparnik_core::sandbox::{self, CommandSandbox};
use naparnik_core::session::{
    Journal, JournalSink, JournalWriter, LockError, SessionLock, SessionMeta, create_private_dir,
    journal_path, new_session_id,
};
use naparnik_core::tool::ToolRegistry;
use naparnik_core::workmate::{Catalog, SkillTool};
use naparnik_mcp::McpManager;
use naparnik_tools::Checks;

use crate::agents::{self, Agents};
use crate::context::Context;
use crate::history::Locked;
use crate::mcp::{self, Starting, StartingServers};
use crate::text;
pub(crate) use isolation::{
    close_original, command_sandbox, protected_files, sandbox_policy, server_sandbox,
};
pub(crate) use mode::confirmations;
use mode::session_mode;
use tools::{background_of, builtin_tools, dialog_tools, loop_tools};

/// How long `exec` waits for the conversation to be deleted on exit.
pub const DELETE_TIMEOUT: Duration = Duration::from_secs(10);

/// What differs between `exec` and the dialogue.
#[derive(Debug, Clone, Copy)]
#[expect(clippy::struct_excessive_bools)] // gates: existing offender
pub struct Setup {
    /// `--mode` or the mode carried over by a fork (see [`session_mode`]).
    pub mode: Option<PermissionMode>,
    pub max_rounds: Option<u32>,
    /// `exec`: every `Ask` is refused.
    pub non_interactive: bool,
    /// "Allow always" writes the rule to the project file.
    pub persist_rules: bool,
    /// No stop at `budget.stop_percent` (`exec --ignore-budget`).
    pub ignore_budget: bool,
    /// Fetch the budget before the first turn (`exec`: its only turn must see the stop too).
    pub prefetch_budget: bool,
    /// `--yolo`: confirmations off (see [`confirmations`]).
    pub yolo: bool,
}

/// Which session the engine runs.
pub enum Source {
    /// A new session; `journal: false` writes no journal (`exec --no-session`).
    New { journal: bool },
    /// Continue this session (locked before its journal was read, see [`crate::history::open`]):
    /// append to the journal and resume its conversation.
    Resume(Box<Locked>),
}

/// A running engine with what the front end still needs.
pub struct Session {
    pub handle: EngineHandle,
    pub client: Arc<Client>,
    pub uploads: Arc<tokio::sync::Mutex<crate::attachments::Uploads>>,
    /// Names of the client tools offered to the model from the start.
    pub tools: Vec<String>,
    pub session_id: String,
    pub account: String,
    /// The file opened at startup. It may no longer be up to date.
    pub journal_path: Option<PathBuf>,
    /// Set as soon as the engine's journal write fails.
    pub journal_failed: Arc<AtomicBool>,
    /// The permission mode the session started with.
    pub mode: PermissionMode,
    /// The journal was in plan mode and the session is continuing in it.
    pub resumed_plan: bool,
    /// The confirmations switch of the session's policy (in effect while the mode is
    /// `full-auto`).
    pub confirmations: Confirmations,
    /// The saved conversation a resume asked the engine to continue (the engine checks it before
    /// `SessionStarted`; when it is gone, `SessionStarted` has no conversation and
    /// `Event::ResumeFailed` follows).
    pub resumed_conversation: Option<String>,
    /// The session lock (`<id>.lock`), held while this session runs; dropping it releases it.
    pub lock: Option<SessionLock>,
    /// The MCP servers whose tools the engine has; shared with the session a `/resume` switches
    /// to. Every exit path calls [`McpManager::shutdown`]; dropping the last reference kills
    /// what is left (process trees).
    pub mcp: Arc<McpManager>,
    /// The user's commands on events (also for `/hooks`).
    pub hooks: Arc<naparnik_tools::Hooks>,
    /// The command sandbox of the session (also for `/status`).
    pub sandbox: Arc<CommandSandbox>,
    /// Closes [`Session::sandbox`] when the session is dropped.
    _sandbox_end: SandboxEnd,
    /// The 1C roots found in the project at the start.
    pub onec: DetectionReport,
    /// The guard of the objects on vendor support (also for `/status all`).
    pub support: Arc<onec::support::SupportLock>,
    /// The handle of the session's `loop_next` / `loop_stop` tools (`/loop` without an interval).
    pub loop_pace: LoopPace,
    /// The commands left running in the background (`/ps`); always empty in `exec`.
    pub background: Background,
    /// The commands and skills of the `.workmate` directories, read at the start.
    pub workmate: Arc<Catalog>,
    /// The live rule files (for `/memory` and `/status`).
    pub rules: Arc<Rules>,
    /// What `/context` measures: the preamble's parts and the tools offered.
    pub context: ContextSources,
    /// The agents started with `run_agent`.
    pub(crate) agents: Agents,
    /// Whether the agents work without questions.
    pub consent: consent::ConsentStatus,
}

impl Session {
    /// Add the hint only after the mode for this run is known.
    pub fn terminal_recap(&self, mut recap: String) -> String {
        if self.resumed_plan {
            recap.push_str(text::RESUMED_PLAN);
            recap.push('\n');
        }
        recap
    }

    /// The names of all client tools offered to the model now.
    pub fn tool_names(&self) -> Vec<String> {
        self.context.tool_names(&self.tools)
    }
}

/// The MCP servers of a session.
pub enum Mcp {
    /// Start the servers of the settings, in parallel with the rest of the setup.
    Start,
    /// Start while the line editor is active. Display key warnings through the engine.
    StartLine(mcp::StartupNotice),
    /// [`Mcp::Start`] with the servers within reach while the session still starts (`acp`).
    StartInto(StartingServers),
    /// Keep the servers of the session this one replaces (`/resume` in the same project).
    Reuse(Arc<McpManager>),
}

impl Mcp {
    /// The servers to keep, or their start, already under way on the current runtime.
    fn begin(
        self,
        ctx: &Context,
        non_interactive: bool,
    ) -> Result<Arc<McpManager>, Starting<Arc<McpManager>>> {
        match self {
            Self::Reuse(manager) => Ok(manager),
            Self::Start if non_interactive => Err(mcp::spawn_for_exec(ctx)),
            Self::Start => Err(mcp::spawn_into(ctx, StartingServers::default())),
            Self::StartLine(notice) => Err(mcp::spawn_with_notice(ctx, Default::default(), notice)),
            Self::StartInto(reach) => Err(mcp::spawn_into(ctx, reach)),
        }
    }
}

/// What the path guard of a session denies besides the secret file names: [`protected_files`],
/// the home secrets the sandbox hides and, on Windows, those under AppData. One
/// list for the file tools, the `@` completion and the loader of rules.
pub(crate) fn guarded_paths(ctx: &Context) -> Vec<PathBuf> {
    let home = sandbox::home_dir();
    let files = protected_files(ctx);
    let mut paths = sandbox::policy::protected_with_home_secrets(&files, home.as_deref());
    if let Some(dirs) = sandbox::windows_dirs() {
        paths.extend(dirs.secrets());
    }
    paths
}

/// Closes the session's command sandbox when the session is dropped (its temp directory
/// goes with the session, not with the last reference a task may still hold).
pub struct SandboxEnd {
    sandbox: Arc<CommandSandbox>,
    copy_roots: Option<crate::copy::Roots>,
}

impl SandboxEnd {
    pub(crate) fn new(
        sandbox: Arc<CommandSandbox>,
        copy_roots: Option<crate::copy::Roots>,
    ) -> Self {
        Self {
            sandbox,
            copy_roots,
        }
    }
}

impl Drop for SandboxEnd {
    fn drop(&mut self) {
        if let Some(roots) = &self.copy_roots {
            roots.remember(&self.sandbox.policy().write_roots);
        }
        self.sandbox.close();
    }
}

/// The 1C lines of `naparnik doctor`: `1С: <root>` per root, or one line saying
/// what was found. Names in them are already made terminal-safe by `naparnik_core::onec`.
pub fn onec_status(report: &DetectionReport) -> Vec<String> {
    report
        .lines()
        .into_iter()
        .map(|line| format!("{} {line}", text::ONEC_STATUS))
        .collect()
}

/// The journal side of a session start.
#[derive(Default)]
struct Opened {
    sink: Option<Box<dyn JournalSink>>,
    failed: Arc<AtomicBool>,
    path: Option<PathBuf>,
    session_id: String,
    resume: Option<Journal>,
    saved_mode: Option<PermissionMode>,
    lock: Option<SessionLock>,
    /// For [`EngineConfig::start_warnings`].
    warnings: Vec<String>,
}

impl Opened {
    fn sandbox_warnings(&mut self, root: &Path, sandbox: &CommandSandbox) {
        if let Some(home) = sandbox::home_dir()
            && sandbox::root_covers_home(root, &home)
        {
            self.warnings.push(text::HOME_ROOT_WARNING.to_owned());
        }
        self.warnings.extend(sandbox.start_warnings());
        self.warnings.extend(sandbox.readable_warnings());
    }

    fn install_journal(&mut self, config: &mut EngineConfig) -> Option<String> {
        config.journal = self.sink.take();
        config.backups = self.path.as_deref().map(Backups::beside).map(Arc::new);
        config.resume_journal(&self.resume.take()?);
        config.resume.as_ref().map(|r| r.conversation_uuid.clone())
    }

    fn attach(mut self, writer: io::Result<JournalWriter>) -> Self {
        match writer {
            Ok(inner) => {
                self.path = inner.path().map(Path::to_path_buf);
                self.sink = Some(crate::journal_commands::track(inner, &self.failed));
            }
            Err(e) => self.warnings.push(format!("{}: {e}", text::JOURNAL_OFF)),
        }
        self
    }

    /// Lock before the header becomes visible to resume. On a file system without
    /// working locks a new session can still write its journal, with a warning.
    fn create(&mut self, data: &Path, meta: &SessionMeta) -> io::Result<JournalWriter> {
        let path = journal_path(data, &meta.session_id).ok_or(io::ErrorKind::InvalidInput)?;
        create_private_dir(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let lock = match SessionLock::acquire(&path) {
            Ok(lock) => Some(lock),
            Err(e @ LockError::Held { .. }) => return Err(io::Error::other(e)),
            Err(e @ LockError::Io { .. }) => {
                self.warnings.push(e.to_string());
                None
            }
        };
        let writer = JournalWriter::create(data, meta)?;
        self.lock = lock;
        Ok(writer)
    }
}

fn new_journal(data: &Path, meta: &SessionMeta) -> Opened {
    let mut opened = Opened {
        session_id: meta.session_id.clone(),
        ..Opened::default()
    };
    let writer = opened.create(data, meta);
    opened.attach(writer)
}

/// ACP already runs startup on a dedicated worker. In the terminal the worker owns
/// the journal lock even when the caller stops waiting for the disk.
async fn journal_io(
    on_worker: bool,
    open: impl FnOnce() -> Opened + Send + 'static,
) -> anyhow::Result<Opened> {
    if on_worker {
        return Ok(open());
    }
    Ok(tokio::task::spawn_blocking(open).await?)
}

/// A journal that cannot be written is a warning: the session runs without it.
async fn open_journal(ctx: &Context, source: Source, on_worker: bool) -> anyhow::Result<Opened> {
    match source {
        Source::New { journal: false } => Ok(Opened {
            session_id: new_session_id(),
            ..Opened::default()
        }),
        Source::New { journal: true } => {
            let mut meta = SessionMeta::new(
                ctx.cwd.clone(),
                ctx.config.project_root.clone(),
                ctx.config.settings.base_url.clone(),
            );
            meta.account.clone_from(&ctx.config.settings.account);
            let data = ctx.dirs.data.clone();
            journal_io(on_worker, move || new_journal(&data, &meta)).await
        }
        Source::Resume(locked) => {
            journal_io(on_worker, move || {
                let Locked { journal, lock } = *locked;
                let saved_mode = journal.last_state.as_ref().map(|s| s.mode);
                let writer = JournalWriter::append(&journal.path);
                Opened {
                    session_id: journal.meta.session_id.clone(),
                    resume: Some(journal),
                    saved_mode,
                    lock: Some(lock),
                    ..Opened::default()
                }
                .attach(writer)
            })
            .await
        }
    }
}

/// Starts the retention job for this session (see [`crate::retention`]).
pub fn start_retention(ctx: &Context, session: &Session) -> crate::retention::Retention {
    let backend: Arc<dyn naparnik_core::backend::Backend> = session.client.clone();
    crate::retention::Retention::spawn(
        crate::retention::Locations {
            data: ctx.dirs.data.clone(),
            writable: Arc::from(session.sandbox.policy().write_roots.as_slice()),
        },
        ctx.config.settings.sessions.keep_days,
        ctx.config.settings.base_url.clone(),
        backend,
        session.session_id.clone(),
        session.handle.tool_events.clone(),
    )
}

/// The MCP servers of the session (waiting for those still starting; their start warnings go to
/// `warnings`); `registry` offers from now on what they offer at the time.
async fn attach_mcp(
    starting: Result<Arc<McpManager>, Starting<Arc<McpManager>>>,
    registry: &mut ToolRegistry,
    warnings: &mut Vec<String>,
) -> anyhow::Result<Arc<McpManager>> {
    let mcp = match starting {
        Ok(manager) => manager,
        Err(handle) => {
            let manager = handle.await.context(text::MCP_START_FAILED)?;
            warnings.extend(manager.warnings().iter().cloned());
            warnings.extend(manager.definitions_warning());
            manager
        }
    };
    registry.share(mcp.shared_tools());
    Ok(mcp)
}

/// The checks after edits; project checks only in a trusted project (one warning otherwise).
pub(crate) fn checks(ctx: &Context) -> anyhow::Result<Arc<Checks>> {
    let checks = Checks::new(&ctx.config.settings.checks, ctx.config.project_trusted)
        .context(text::BAD_CHECKS)?
        .with_trust_changed(ctx.config.trust_change.is_some());
    Ok(Arc::new(checks))
}

/// Some check will run: the user's, or the project's in a trusted project.
pub(crate) fn checks_run(ctx: &Context) -> bool {
    let mut checks = ctx.config.settings.checks.iter();
    checks.any(|c| c.origin == CheckOrigin::User || ctx.config.project_trusted)
}

/// The languages of a new conversation of this project.
pub(crate) fn conversation_params(ctx: &Context, onec: &DetectionReport) -> ConversationParams {
    let settings = &ctx.config.settings;
    ConversationParams {
        ui_language: settings.ui_language.clone(),
        programming_language: onec::programming_language(
            &onec.detection,
            settings.programming_language.as_deref(),
        ),
        script_language: settings.script_language.clone(),
        title: None,
    }
}

/// The policy of the session with the directories of `--add-dir`; the [`guarded_paths`] are
/// protected like secrets.
fn permission_policy(
    ctx: &Context,
    mode: PermissionMode,
    confirmations: Confirmations,
) -> anyhow::Result<PermissionPolicy> {
    let home = sandbox::home_dir();
    let root = &ctx.config.project_root;
    let mut rules = ctx.config.settings.permissions.clone();
    // Sessions opened by `/resume` and `/fork` share the original settings.
    for rule in naparnik_core::config::project_allow_rules(&ctx.dirs, root).unwrap_or_default() {
        if !rules.allow.contains(&rule) {
            rules.allow.push(rule);
        }
    }
    let mut policy = PermissionPolicy::new(mode, &rules, root, guarded_paths(ctx))
        .context(text::BAD_RULES)?
        .with_confirmations(confirmations)
        .with_agents(consent::saved(ctx));
    for dir in &ctx.add_dirs {
        match policy.add_root(dir, home.as_deref(), std::slice::from_ref(&ctx.dirs.data)) {
            Ok(_) | Err(RootRefusal::Already) => {}
            Err(why) => anyhow::bail!("{}: {}: {why}", text::ADD_DIR_FAILED, dir.display()),
        }
    }
    Ok(policy)
}

/// `.workmate`: read once at the start (its warnings join `warnings`), the `skill` tool only
/// when a skill exists; with the rule files of the session. The prompts of the servers of `mcp` are
/// commands too.
fn add_workmate(
    ctx: &Context,
    registry: &mut ToolRegistry,
    warnings: &mut Vec<String>,
    mcp: &McpManager,
) -> anyhow::Result<(Arc<Catalog>, Arc<Rules>)> {
    let locations = crate::workmate::locations(ctx);
    let catalog = crate::workmate::load(ctx, &locations, registry.names());
    let catalog = Arc::new(catalog.with_offers(mcp.offers()));
    let (rules, files) = Rules::open(crate::workmate::rules_place(ctx, &locations));
    warnings.extend(crate::workmate::start_warnings(&catalog, &files));
    if catalog.has_skills() {
        registry.register(Arc::new(SkillTool::new(Arc::clone(&catalog))))?;
    }
    Ok((catalog, Arc::new(rules)))
}

/// Builds and spawns the engine (on the current tokio runtime) for `source`. Waits for the MCP
/// servers to start (at most the longest `startup_timeout`): their tools are offered from the
/// first message; a server that failed gives a start warning.
pub async fn start(
    ctx: &Context,
    setup: Setup,
    source: Source,
    mcp: Mcp,
) -> anyhow::Result<Session> {
    let on_worker = matches!(mcp, Mcp::StartInto(_));
    let editor_active = matches!(mcp, Mcp::StartLine(_) | Mcp::Reuse(_));
    let starting = mcp.begin(ctx, setup.non_interactive);
    let settings = &ctx.config.settings;
    let root = ctx.config.project_root.clone();
    let (client, consent, key_warnings) = session_client(ctx, editor_active)?;
    let background = background_of(&source);
    let mut opened = open_journal(ctx, source, on_worker).await?;
    opened.warnings.extend(key_warnings);
    let (mode, confirmations, resumed_plan) = session_mode(ctx, setup, &mut opened);

    let mut registry = builtin_tools(ctx, setup.non_interactive, &background)?;
    // 1C roots: the 1C tools (only then: a project without 1C does not pay for their
    // descriptions), the preamble section and the conversation's programming language.
    let onec = onec::detect(&root);
    if onec.detection.has_roots() {
        naparnik_tools::register_onec_tools(&mut registry, onec.detection.roots().to_vec())?;
    }
    let mcp = attach_mcp(starting, &mut registry, &mut opened.warnings).await?;
    let files = add_workmate(ctx, &mut registry, &mut opened.warnings, &mcp)?;
    let policy =
        permission_policy(ctx, mode, confirmations)?.with_skill_dirs(&files.0.user_skill_dirs());
    let sandbox = command_sandbox(ctx, policy.guard().extra_roots(), Vec::new());
    let sandbox_end = SandboxEnd::new(Arc::clone(&sandbox), ctx.copy_roots.clone());
    let id = (opened.session_id.as_str(), &sandbox);
    let agents = agents::setup(ctx, setup, id, &mut registry, &client, &onec, &files)?;
    let (workmate, rules) = files;
    let tools = dialog_tools(&mut registry, setup.non_interactive)?;
    let loop_pace = loop_tools(&mut registry, setup.non_interactive)?;

    opened.sandbox_warnings(&root, &sandbox);

    let mut config = EngineConfig::new(ctx.cwd.clone(), root.clone());
    config.session_id = opened.session_id.clone();
    config.conversation = conversation_params(ctx, &onec);
    config.server_tools = settings.server_tools.clone();
    config.max_rounds_per_turn = setup.max_rounds.unwrap_or(config.max_rounds_per_turn);
    let mut facts = PreambleFacts::detect(&ctx.cwd, &root, mode, tools.clone());
    facts.plan_tool = !setup.non_interactive;
    facts.onec_roots = onec.detection.roots().to_vec();
    facts.sandbox = sandbox.preamble();
    facts.checks = checks_run(ctx);
    facts.reply_language = settings.reply_language.clone();
    facts.workmate = workmate.preamble_section();
    let context = ContextSources::new(&facts, &[], registry.clone()).with_rules(Arc::clone(&rules));
    config.preamble = PreambleSource::Build {
        facts: Box::new(facts),
        files: Vec::new(),
    };
    config.rules = Some(Arc::clone(&rules));
    config.non_interactive = setup.non_interactive;
    if setup.persist_rules {
        config.persist_rule = Some(persist_to_project(ctx.dirs.clone(), root.clone()));
        config.persist_agents = Some(consent::persist(ctx.dirs.clone(), root.clone()));
    }
    config.compact = settings.compact;
    config.budget = settings.budget;
    config.ignore_budget = setup.ignore_budget;
    config.prefetch_budget = setup.prefetch_budget;
    let uploads =
        crate::attachments::Uploads::new(consent, opened.resume.as_ref(), ctx.child_command);
    let resumed_conversation = opened.install_journal(&mut config);
    config.start_warnings = opened.warnings;
    config.sandbox = Arc::clone(&sandbox);
    config.background = background.clone();
    let hooks = crate::hooks::of_session(ctx, &opened.session_id);
    config.hooks = Some(hooks.clone());
    config.offers = Some(mcp.offers());
    let support = Arc::new(onec::support::SupportLock::new(settings.onec.support));
    config.support = Arc::clone(&support);

    let handle = Engine::spawn(client.clone(), registry, policy, config);
    crate::mcp::follow_session(&mcp, ctx, &handle);
    Ok(Session {
        consent: consent::ConsentStatus::new(&handle, ctx, sandbox.is_isolating()),
        handle,
        client,
        uploads: Arc::new(tokio::sync::Mutex::new(uploads)),
        tools,
        session_id: opened.session_id,
        account: settings.account.clone(),
        journal_path: opened.path,
        journal_failed: opened.failed,
        mode,
        resumed_plan,
        confirmations,
        resumed_conversation,
        lock: opened.lock,
        mcp,
        hooks,
        _sandbox_end: sandbox_end,
        sandbox,
        onec,
        support,
        loop_pace,
        background,
        workmate,
        rules,
        context,
        agents,
    })
}

/// Route key-file warnings through the engine when a dialogue is on screen.
fn session_client(
    ctx: &Context,
    editor_active: bool,
) -> anyhow::Result<(
    Arc<Client>,
    naparnik_core::config::attachment_consent::Consent,
    Vec<String>,
)> {
    let (found, warnings) = if editor_active {
        let mut found = find_key(&ctx.config.settings, &ctx.dirs, &ctx.env())?;
        let warnings = std::mem::take(&mut found.warnings);
        (found, warnings)
    } else {
        (ctx.key()?, Vec::new())
    };
    let (client, consent) = crate::attachments::client_with_consent(ctx, found)?;
    Ok((Arc::new(client), consent, warnings))
}

/// Return a short, single-line notice, even for a multiline command.
fn persist_to_project(dirs: Dirs, root: std::path::PathBuf) -> PersistRuleFn {
    Arc::new(move |rule: &str| {
        add_project_allow_rule(&dirs, &root, rule).map_err(|e| e.to_string())?;
        Ok(text::rule_saved(rule))
    })
}

/// Deletes the conversation, waiting at most `timeout`; problems become a warning on stderr.
pub async fn delete_conversation(client: &Client, conversation: &str, timeout: Duration) {
    let problem =
        match tokio::time::timeout(timeout, client.delete_conversation(conversation)).await {
            Ok(Ok(())) => return,
            Ok(Err(e)) => e.to_string(),
            Err(_) => text::EXEC_DELETE_TIMEOUT.to_owned(),
        };
    eprintln!(
        "{}: {} {}: {}",
        text::WARNING,
        text::EXEC_DELETE_FAILED,
        sanitize(conversation),
        crate::errors::display_message(&problem)
    );
}

#[cfg(test)]
mod startup;

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::mode::effective_mode;
    use super::*;

    #[test]
    fn the_next_session_reads_rules_saved_since_startup() -> anyhow::Result<()> {
        use naparnik_core::permissions::PolicyDecision;
        use naparnik_core::protocol::Risk;

        let tmp = tempfile::tempdir()?;
        let ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake")?;
        let root = &ctx.config.project_root;
        let decide = || -> anyhow::Result<_> {
            let policy = permission_policy(&ctx, PermissionMode::Ask, Confirmations::Normal)?;
            Ok(policy.decide("run_command", Risk::Execute, "echo hello", &[], root))
        };
        assert!(matches!(decide()?, PolicyDecision::Ask { .. }));
        add_project_allow_rule(&ctx.dirs, root, "run_command(echo hello)")?;
        assert_eq!(decide()?, PolicyDecision::Allow);
        Ok(())
    }

    #[test]
    fn a_held_lock_prevents_even_the_header_of_a_new_journal() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let meta = SessionMeta::new(data.into(), data.into(), "https://example.invalid".into());
        let path = journal_path(data, &meta.session_id).unwrap();
        create_private_dir(path.parent().unwrap()).unwrap();
        let lock = SessionLock::acquire(&path).unwrap();
        let opened = new_journal(data, &meta);
        assert!(opened.sink.is_none() && opened.path.is_none());
        assert!(!path.exists());
        assert_eq!(opened.warnings.len(), 1);
        drop(lock);
        let opened = new_journal(data, &meta);
        assert!(opened.sink.is_some() && opened.lock.is_some());
        assert_eq!(opened.path.as_deref(), Some(path.as_path()));
        assert_eq!(Arc::strong_count(&opened.failed), 2);
    }

    #[test]
    fn a_lock_io_error_still_allows_a_new_journal_with_a_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let meta = SessionMeta::new(data.into(), data.into(), "https://example.invalid".into());
        let path = journal_path(data, &meta.session_id).unwrap();
        std::fs::create_dir_all(naparnik_core::session::lock_path(&path)).unwrap();
        let opened = new_journal(data, &meta);
        assert!(opened.sink.is_some() && opened.lock.is_none());
        assert_eq!(opened.path.as_deref(), Some(path.as_path()));
        assert_eq!(opened.warnings.len(), 1);
        assert_eq!(Arc::strong_count(&opened.failed), 2);
    }

    #[test]
    fn journal_setup_yields_while_the_disk_worker_is_busy() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        runtime.block_on(async {
            let (release, wait) = std::sync::mpsc::channel();
            let busy =
                tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(5)));
            let open = open_journal(&ctx, Source::New { journal: true }, false);
            tokio::pin!(open);
            tokio::select! {
                biased;
                _ = &mut open => panic!("opened on the dialogue thread"),
                () = std::future::ready(()) => {}
            }
            release.send(()).unwrap();
            busy.await.unwrap().unwrap();
            assert!(open.await.unwrap().lock.is_some());
        });
    }

    #[tokio::test]
    async fn a_resumed_writer_shares_a_fresh_failure_flag_with_the_session() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let opened = open_journal(&ctx, Source::New { journal: true }, false)
            .await
            .unwrap();
        let path = opened.path.clone().unwrap();
        opened.failed.store(true, Ordering::Relaxed);
        drop(opened);
        let locked = crate::history::open(&path).unwrap();
        let resumed = open_journal(&ctx, Source::Resume(Box::new(locked)), false)
            .await
            .unwrap();
        assert_eq!(resumed.path.as_deref(), Some(path.as_path()));
        assert!(!resumed.failed.load(Ordering::Relaxed));
        assert_eq!(Arc::strong_count(&resumed.failed), 2);
    }

    #[test]
    fn attach_reports_a_real_write_failure_after_the_sink_is_dropped() {
        use naparnik_core::protocol::Event;

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("journal");
        std::fs::write(&path, "saved").unwrap();
        let read_only = std::fs::File::open(&path).unwrap();
        let opened = Opened::default().attach(Ok(JournalWriter::from_writer(read_only)));
        let mut sink = opened.sink.unwrap();
        assert!(!opened.failed.load(Ordering::Relaxed));
        assert!(sink.event(&Event::TurnStarted).is_err());
        drop(sink);
        assert!(opened.failed.load(Ordering::Relaxed));
        assert_eq!(std::fs::read(path).unwrap(), b"saved");
    }

    #[cfg(unix)]
    #[test]
    fn tools_and_sandbox_protect_staging_beside_a_linked_key() {
        use naparnik_core::permissions::PathGuard;

        let tmp = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let root = &ctx.config.project_root;
        let target = root.join("personal.txt");
        let staged = root.join("personal.txt.naparnik-new");
        std::fs::create_dir_all(&ctx.dirs.config).unwrap();
        std::os::unix::fs::symlink(&target, ctx.dirs.default_key_file()).unwrap();
        std::fs::write(&staged, "fake-partial").unwrap();
        for saved in [false, true] {
            if saved {
                std::fs::write(&target, "fake-old").unwrap();
            }
            let guard = PathGuard::new(root, &guarded_paths(&ctx));
            assert!(guard.is_protected(&staged, root));
            let files = protected_files(&ctx);
            let policy = sandbox_policy(&ctx.dirs, &ctx.config.settings.sandbox, &files, root);
            assert!(policy.read_deny.contains(&staged.canonicalize().unwrap()));
        }
    }

    #[test]
    fn a_saved_mode_never_widens_the_configured_one_unless_mode_is_explicit() {
        use PermissionMode::{Ask, AutoEdit, FullAuto, Plan};
        let (mode, warning) = effective_mode(None, Some(FullAuto), Ask);
        assert_eq!(mode, Ask);
        assert_eq!(
            warning.as_deref(),
            Some("режим сеанса full-auto шире разрешённого настройками, используется ask")
        );
        assert_eq!(effective_mode(None, Some(Plan), Ask), (Plan, None));
        assert_eq!(
            effective_mode(None, Some(AutoEdit), AutoEdit),
            (AutoEdit, None)
        );
        assert_eq!(
            effective_mode(Some(FullAuto), Some(Plan), Ask),
            (FullAuto, None)
        );
        assert_eq!(effective_mode(Some(FullAuto), None, Ask), (FullAuto, None));
        assert_eq!(effective_mode(None, None, AutoEdit), (AutoEdit, None));
    }

    /// The sandbox's session directory goes when the session (its [`SandboxEnd`]) is
    /// dropped, though another reference to the sandbox (the engine task's) is still alive.
    // This fixture exercises BwrapBackend with a Unix-absolute program path.
    #[cfg(unix)]
    #[test]
    fn the_sandbox_directory_goes_with_the_session() {
        use naparnik_core::config::SandboxMode;
        use naparnik_core::sandbox::bwrap::BwrapBackend;
        use naparnik_core::sandbox::{Prepared, ProbeOutput, ProbeRunner};

        struct Passes;
        impl ProbeRunner for Passes {
            fn run(&self, _argv: &[String]) -> std::io::Result<ProbeOutput> {
                Ok(ProbeOutput {
                    success: true,
                    status: String::new(),
                    stderr: String::new(),
                })
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let backend = Arc::new(
            BwrapBackend::with_program(Some(PathBuf::from("/usr/bin/bwrap")))
                .with_tmp_base(base.clone()),
        );
        let policy = naparnik_core::sandbox::SandboxPolicy {
            write_roots: vec![base.clone()],
            project_root: base,
            ..Default::default()
        };
        let sandbox = Arc::new(CommandSandbox::new(
            SandboxMode::Required,
            policy,
            backend.clone(),
            &Passes,
        ));
        let end = SandboxEnd::new(Arc::clone(&sandbox), None);
        assert!(matches!(
            sandbox.prepare(&["true".to_owned()]),
            Prepared::Wrapped(_)
        ));
        let dir = backend.private_tmp_dir().unwrap();
        assert!(dir.is_dir());
        drop(end);
        assert!(!dir.exists());
    }
}
