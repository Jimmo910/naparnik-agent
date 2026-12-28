//! The host side of the TUI's slash commands (`naparnik_tui::host`): requests that need more than
//! the engine (the server's limits, the session list, `git diff`) are served here, on a task of
//! their own, so the TUI stays responsive meanwhile. The texts are the line REPL's.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use naparnik_api::Client;
use naparnik_core::config::SystemEnv;
use naparnik_core::permissions::PathGuard;
use naparnik_core::protocol::Op;
use naparnik_core::server_offers::PromptText;
use naparnik_core::session::list_sessions;
use naparnik_core::slash::CopyWhat;
use naparnik_core::workmate::{Catalog, ExpandError, Invocation};
use naparnik_tui::host::{
    HostReply, HostRequest, ResumeEntry, RewindEntry, RuleEntry, StatusSnapshot,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinSet;

mod files;

use crate::clipboard;
use crate::commands::{budget, diff, session_admin};
use crate::context::Context;
use crate::errors::describe_api_error_at;
use crate::history;
use crate::journal_commands::{self, Export};
use crate::rewind;
use crate::session::Session;
use crate::status::StatusFacts;
use crate::text;

/// `/diff` of both front ends gives up on a `git` that has not finished by then (it is killed): the
/// host answers one request at a time, and a hung `git` must not leave every later command
/// unanswered. A filter may wait for an answer in a console nobody sees.
pub(super) const DIFF_TIMEOUT: Duration = Duration::from_secs(20);

/// `/tools`: the client tools and the server tools accepted without a question (both front ends).
pub(super) fn tools_text(tools: &[String], server_auto_accept: &[String]) -> String {
    let mut out = format!("{}\n", text::REPL_TOOLS);
    for name in tools {
        out.push_str(&format!("  {name}\n"));
    }
    let server = if server_auto_accept.is_empty() {
        text::REPL_NONE.to_owned()
    } else {
        server_auto_accept.join(", ")
    };
    out.push_str(&format!("{} {server}", text::REPL_SERVER_TOOLS));
    out
}

/// What the requests of one session need.
pub(super) struct Host {
    client: Arc<Client>,
    ops: UnboundedSender<Op>,
    uploads: files::Worker,
    /// The server a session deleted from `/resume` must be of.
    base_url: String,
    tools: Vec<String>,
    mcp: Arc<naparnik_mcp::McpManager>,
    /// The screen is leaving. Only logout results are still needed.
    pub(super) closing: watch::Sender<bool>,
    /// Dropped, it ends the sign-in to an MCP server that waits for the browser.
    sign_in: Option<oneshot::Sender<()>>,
    /// From before the app looks at the offers for the first time ([`tell_of_offers`]).
    offers_changes: watch::Receiver<()>,
    /// The lists of `/mcp` under way; they end with the host.
    mcp_lists: JoinSet<()>,
    /// One message in preparation, either an MCP prompt or a skill with tool calls.
    prompts: JoinSet<()>,
    /// The commands of the session's files and servers.
    commands: Arc<Catalog>,
    hooks: Arc<naparnik_tools::Hooks>,
    server_auto_accept: Vec<String>,
    data: PathBuf,
    /// The user's settings file (`/theme` writes it).
    user_file: PathBuf,
    /// What `/config` reads and writes.
    config_files: super::config_list::Files,
    cwd: PathBuf,
    project_root: PathBuf,
    session_id: String,
    /// The journal of the session (`/rewind`, `/fork`, `/export`, `/copy` read it).
    journal: journal_commands::Current,
    /// Where `/export` must not write.
    guard: PathGuard,
    trust_command: super::trust::TrustCommand,
    /// What `/status` tells about the session.
    status: StatusFacts,
    /// The session's command sandbox (`/diff` runs git under it when it is active).
    command_sandbox: Arc<naparnik_core::sandbox::CommandSandbox>,
    /// Runs the `!tool(...)` calls of skills (in the engine, with its live policy).
    skill_tools: naparnik_core::engine::SkillTools,
    /// `git`, resolved at the first `/diff`.
    git: Option<PathBuf>,
    context: naparnik_core::context_report::ContextSources,
    rules: Arc<naparnik_core::rules::Rules>,
}

/// The text of the server for the prompt `call`.
async fn prompt_text(commands: &Catalog, call: &Invocation) -> Result<PromptText, String> {
    match commands.offers() {
        Some(offers) => offers.prompt(call).await,
        None => Err(ExpandError::Unknown(call.name.clone()).to_string()),
    }
}

/// Tells the app each time the servers may offer something else, whoever connected them: it completes what
/// they offer.
async fn tell_of_offers(mut changes: watch::Receiver<()>, replies: UnboundedSender<HostReply>) {
    while changes.changed().await.is_ok() {
        if replies.send(HostReply::OffersChanged).is_err() {
            return;
        }
    }
}

fn rewind_entry(point: &naparnik_core::rewind::Point) -> RewindEntry {
    RewindEntry {
        message: point.message,
        label: rewind::label(point),
    }
}

impl Host {
    pub(super) fn new(ctx: &Context, session: &Session) -> Self {
        let config = &ctx.config;
        Self {
            client: Arc::clone(&session.client),
            ops: session.handle.ops.clone(),
            uploads: files::Worker::new(ctx, session),
            base_url: config.settings.base_url.clone(),
            tools: session.tools.clone(),
            mcp: Arc::clone(&session.mcp),
            closing: watch::Sender::default(),
            sign_in: None,
            offers_changes: session.mcp.offers_changes(),
            mcp_lists: JoinSet::new(),
            prompts: JoinSet::new(),
            commands: Arc::clone(&session.workmate),
            hooks: Arc::clone(&session.hooks),
            server_auto_accept: config.settings.server_tools.auto_accept.clone(),
            data: ctx.dirs.data.clone(),
            user_file: config.user_file.path.clone(),
            config_files: super::config_list::Files::of(config),
            cwd: ctx.cwd.clone(),
            project_root: config.project_root.clone(),
            session_id: session.session_id.clone(),
            journal: session.journal(),
            guard: session.handle.policy.borrow().guard().clone(),
            trust_command: super::trust::TrustCommand::new(ctx),
            status: StatusFacts::new(ctx, session),
            command_sandbox: Arc::clone(&session.sandbox),
            skill_tools: session.handle.skill_tools.clone(),
            git: None,
            context: session.context.clone(),
            rules: Arc::clone(&session.rules),
        }
    }

    /// Serve the screen until it closes, then finish all requested logouts.
    pub(super) async fn serve(
        mut self,
        mut requests: UnboundedReceiver<HostRequest>,
        replies: UnboundedSender<HostReply>,
    ) {
        // One at a time and in order: the last selection is the one that stays.
        let (copies, mut selected) = tokio::sync::mpsc::unbounded_channel();
        let copied = replies.clone();
        tokio::spawn(async move {
            while let Some(text) = selected.recv().await {
                let end = clipboard::copy(&SystemEnv, text).await;
                let _ = copied.send(HostReply::Copied(end));
            }
        });
        let files = self.uploads.start(&replies);
        let mut offers = JoinSet::new();
        offers.spawn(tell_of_offers(self.offers_changes.clone(), replies.clone()));
        // A closed channel means all preceding logouts have finished.
        let mut signed_out = watch::channel(()).1;
        let mut closing = self.closing.subscribe();
        loop {
            let request = tokio::select! {
                _ = closing.wait_for(|&leaving| leaving), if !requests.is_closed() => {
                    requests.close();
                    continue;
                }
                request = requests.recv() => request,
            };
            let Some(request) = request else { break };
            if let HostRequest::McpLogout(server) = request {
                signed_out = self.start_logout(server, replies.clone(), signed_out);
                continue;
            }
            if replies.is_closed() || *closing.borrow() {
                continue;
            }
            if let HostRequest::Copy(text) = request {
                let _ = copies.send(text);
                continue;
            }
            if let HostRequest::SkillTools { id, expansion } = request {
                // The engine serves it between turns: on a task of its own, so the other
                // requests are not held up meanwhile.
                self.stop_prompt();
                let skill_tools = self.skill_tools.clone();
                let replies = replies.clone();
                self.prompts.spawn(async move {
                    let (results, warnings) =
                        crate::workmate::tool_results(&skill_tools, &expansion).await;
                    let _ = replies.send(HostReply::SkillResults {
                        id,
                        results,
                        warnings,
                    });
                });
                continue;
            }
            if request == HostRequest::Mcp {
                self.start_mcp_list(replies.clone());
                continue;
            }
            let Some(request) = self.prompt_request(request, &replies) else {
                continue;
            };
            if let HostRequest::McpLogin(server) = request {
                self.start_sign_in(server, replies.clone(), signed_out.clone());
                continue;
            }
            if request == HostRequest::McpLoginStop {
                self.sign_in = None;
                continue;
            }
            if let HostRequest::FilesForMessage(action) = request {
                files.request(action);
                continue;
            }
            tokio::select! {
                () = replies.closed() => {},
                _ = closing.wait_for(|&leaving| leaving) => {},
                reply = self.answer(request) => { let _ = replies.send(reply); }
            }
        }
        // Release connections held by list and prompt requests before waiting for logout.
        drop(self);
        let _ = signed_out.changed().await;
    }

    /// `/mcp`, on a task of its own: it may connect a server first, which takes up to its start timeout,
    /// and waits for a sign-in that connects one.
    fn start_mcp_list(&mut self, replies: UnboundedSender<HostReply>) {
        while self.mcp_lists.try_join_next().is_some() {}
        let mcp = Arc::clone(&self.mcp);
        let commands = Arc::clone(&self.commands);
        self.mcp_lists.spawn(async move {
            let list = crate::mcp::session_text(&mcp, &commands).await;
            let _ = replies.send(HostReply::Text(list.trim_end().to_owned()));
        });
    }

    /// Serves a request about a prompt of a server; any other comes back.
    fn prompt_request(
        &mut self,
        request: HostRequest,
        replies: &UnboundedSender<HostReply>,
    ) -> Option<HostRequest> {
        match request {
            HostRequest::Prompt { id, call } => self.start_prompt(id, call, replies.clone()),
            HostRequest::PromptStop => self.stop_prompt(),
            other => return Some(other),
        }
        None
    }

    /// `/server:prompt`, on a task of its own: the server has the time of a tool call to answer.
    fn start_prompt(&mut self, id: u64, call: Invocation, replies: UnboundedSender<HostReply>) {
        self.stop_prompt();
        let commands = Arc::clone(&self.commands);
        self.prompts.spawn(async move {
            let end = prompt_text(&commands, &call).await;
            let _ = replies.send(HostReply::Prompt { id, end });
        });
    }

    /// Drops the request to the server or the receiver of the engine's skill results.
    fn stop_prompt(&mut self) {
        self.prompts.abort_all();
        while self.prompts.try_join_next().is_some() {}
    }

    /// Keep the logout running even if the host is aborted while the sign-in file is locked.
    fn start_logout(
        &self,
        server: String,
        replies: UnboundedSender<HostReply>,
        mut previous: watch::Receiver<()>,
    ) -> watch::Receiver<()> {
        let (done, wait) = watch::channel(());
        let mcp = Arc::clone(&self.mcp);
        tokio::spawn(async move {
            let _ = previous.changed().await;
            let end = crate::mcp::logout(&mcp, &server).await;
            let _ = replies.send(HostReply::SignOutEnded { server, end });
            drop(done);
        });
        wait
    }

    /// `/mcp login`, on a task of its own: the user is in the browser for minutes. It ends with one
    /// reply, also when it is given up; with the host it ends without one.
    fn start_sign_in(
        &mut self,
        server: String,
        replies: UnboundedSender<HostReply>,
        mut signed_out: watch::Receiver<()>,
    ) {
        let (stop, stopped) = oneshot::channel();
        self.sign_in = Some(stop);
        let mcp = Arc::clone(&self.mcp);
        tokio::spawn(async move {
            // A logout cancels any sign-in already under way at the same address.
            let _ = signed_out.changed().await;
            if replies.is_closed() {
                return;
            }
            let way = crate::mcp::Way {
                with_browser: true,
                in_session: true,
            };
            let say = |address: String| _ = replies.send(HostReply::Text(address));
            let cancel = async { _ = stopped.await };
            let end = crate::mcp::login(&mcp, &server, way, say, cancel).await;
            let _ = replies.send(HostReply::SignInEnded(end.map_err(|end| end.why)));
        });
    }

    async fn answer(&mut self, request: HostRequest) -> HostReply {
        match request {
            HostRequest::Budget => self.budget().await,
            HostRequest::Tools => {
                let tools = self.context.tool_names(&self.tools);
                HostReply::Text(tools_text(&tools, &self.server_auto_accept))
            }
            // These are served before this, on tasks of their own.
            HostRequest::Mcp
            | HostRequest::McpLogin(_)
            | HostRequest::McpLogout(_)
            | HostRequest::McpLoginStop
            | HostRequest::PromptStop => HostReply::Text(crate::mcp::manager_text(&self.mcp)),
            HostRequest::Prompt { id, call } => {
                let end = prompt_text(&self.commands, &call).await;
                HostReply::Prompt { id, end }
            }
            HostRequest::McpResources(server) => {
                let list = crate::mcp::resources_text(&self.mcp, server.as_deref());
                list.map_or_else(HostReply::Error, HostReply::Text)
            }
            HostRequest::Hooks => HostReply::Text(crate::hooks::status_text(&self.hooks)),
            HostRequest::SaveTheme(theme) => super::look::reply(&self.user_file, theme),
            HostRequest::Config { set, list } => self.config_files.reply(set, list),
            HostRequest::Sessions => match self.sessions().await {
                Ok(sessions) if sessions.is_empty() => {
                    HostReply::Text(text::SESSIONS_NONE.to_owned())
                }
                Ok(sessions) => HostReply::Text(history::table(&sessions)),
                Err(e) => HostReply::Error(e),
            },
            HostRequest::Status(snapshot) => self.status_reply(&snapshot).await,
            HostRequest::Agents => HostReply::Text(self.status.agents()),
            HostRequest::Memory(words) => self.memory(&words),
            HostRequest::Trust(arg) => HostReply::Text(self.trust_command.run(&arg)),
            HostRequest::TrustQuestion => self.trust_command.question(),
            HostRequest::TrustAnswer(yes) => self.trust_command.answer(yes),
            HostRequest::Diff => self.diff(false).await,
            HostRequest::DiffFiles => self.diff(true).await,
            HostRequest::Fork => self.fork().await,
            HostRequest::Export(file) => self.export(&file).await,
            HostRequest::CopyLast(what) => self.copy_last(what).await,
            HostRequest::Context { all, usage } => {
                HostReply::Text(self.context.report(usage, all).await)
            }
            HostRequest::SkillTools { id, expansion } => {
                let (results, warnings) =
                    crate::workmate::tool_results(&self.skill_tools, &expansion).await;
                HostReply::SkillResults {
                    id,
                    results,
                    warnings,
                }
            }
            HostRequest::Copy(text) => HostReply::Copied(clipboard::copy(&SystemEnv, text).await),
            // Served on the dedicated file channel above.
            HostRequest::FilesForMessage(_) => {
                HostReply::Error(crate::attachments::text::FAILED.to_owned())
            }
            HostRequest::RewindList => match rewind::list(self.journal.path.as_deref()).await {
                Ok(points) => HostReply::RewindList(points.iter().map(rewind_entry).collect()),
                Err(e) => HostReply::Error(e),
            },
            HostRequest::RewindOffer(message) => {
                let path = self.journal.path.as_deref();
                match rewind::offer(path, message, &self.project_root).await {
                    Ok(offer) => HostReply::RewindOffer(Box::new(offer)),
                    Err(e) => HostReply::Error(e),
                }
            }
            HostRequest::ResumeList => match self.sessions().await {
                Ok(sessions) => HostReply::ResumeList(
                    history::of_project(sessions, &self.project_root, &self.session_id)
                        .iter()
                        .map(|s| ResumeEntry {
                            session_id: s.session_id.clone(),
                            path: s.path.clone(),
                            label: history::label(s),
                            search: history::search_text(s),
                        })
                        .collect(),
                ),
                Err(e) => HostReply::Error(e),
            },
            HostRequest::DeleteSession(path) => {
                let server = self.client.as_ref();
                let roots = &self.command_sandbox.policy().write_roots;
                session_admin::delete_listed(&self.data, &self.base_url, server, path, roots).await
            }
            HostRequest::ArchiveSession(path) => session_admin::archive_listed(&self.data, path),
        }
    }

    async fn budget(&self) -> HostReply {
        match self.client.budget().await {
            Ok(b) => {
                let text = budget::render(&b);
                let _ = self.ops.send(Op::BudgetRead(b));
                HostReply::Text(text)
            }
            Err(e) => HostReply::Error(describe_api_error_at(&e, self.client.base_url())),
        }
    }

    async fn status_reply(&self, snapshot: &StatusSnapshot) -> HostReply {
        let (report, reading) = self.status.report(snapshot).await;
        if let Some(budget) = reading {
            let _ = self.ops.send(Op::BudgetRead(budget));
        }
        HostReply::Text(report)
    }

    /// `/memory`: the files to choose from; with words, a line for the user's own file.
    fn memory(&self, words: &str) -> HostReply {
        if !words.is_empty() {
            let answer = self.rules.remember(words);
            return answer.map_or_else(HostReply::Error, HostReply::Text);
        }
        let found = self.rules.files();
        let entry = |(label, path)| RuleEntry { label, path };
        HostReply::RuleFiles {
            report: found.report,
            files: found.files.into_iter().map(entry).collect(),
        }
    }

    async fn sessions(&self) -> Result<Vec<naparnik_core::session::JournalSummary>, String> {
        let data = self.data.clone();
        tokio::task::spawn_blocking(move || list_sessions(&data))
            .await
            .map_err(|e| e.to_string())
    }

    /// `/diff`: `git diff --stat` of the project, or with `files` the patch and the untracked
    /// files (see [`diff`] for the hardening).
    async fn diff(&mut self, files: bool) -> HostReply {
        let path = std::env::var_os("PATH");
        let of = diff::Project {
            path: path.as_deref(),
            cwd: &self.cwd,
            root: &self.project_root,
            sandbox: &self.command_sandbox,
            limit: DIFF_TIMEOUT,
        };
        let git = &mut self.git;
        let reply = if files {
            diff::changes(git, &of)
                .await
                .map(|changes| HostReply::Diff {
                    patch: changes.patch,
                    untracked: changes.untracked,
                })
        } else {
            diff::stat(git, &of).await.map(HostReply::Text)
        };
        reply.unwrap_or_else(|refused| match refused {
            diff::Refused::NotGit => HostReply::Text(text::REPL_DIFF_NOT_GIT.to_owned()),
            diff::Refused::Error(message) => HostReply::Error(message),
        })
    }

    async fn fork(&self) -> HostReply {
        match journal_commands::fork(&self.data, &self.journal).await {
            Ok(forked) => HostReply::Forked {
                entry: ResumeEntry {
                    session_id: forked.session_id,
                    path: forked.path,
                    label: String::new(),
                    search: String::new(),
                },
                note: forked.note,
            },
            Err(e) => HostReply::Error(e),
        }
    }

    async fn export(&self, file: &str) -> HostReply {
        let what = Export {
            file,
            cwd: &self.cwd,
            project_root: &self.project_root,
        };
        match journal_commands::export(&self.journal, what, &self.guard).await {
            Ok(line) => HostReply::Text(line),
            Err(e) => HostReply::Error(e),
        }
    }

    async fn copy_last(&self, what: CopyWhat) -> HostReply {
        match journal_commands::copy_text(&self.journal, what).await {
            Ok((content, warning)) => HostReply::CopiedLast {
                copied: clipboard::copy(&SystemEnv, content).await,
                warning,
            },
            Err(e) => HostReply::Text(e),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use naparnik_core::server_offers::{Attached, PromptCommand, ResourceHint, ServerOffers};
    use naparnik_core::session::{JournalWriter, SessionMeta, journal_path};
    use naparnik_testkit::leave_copy;
    use naparnik_testkit::mcp::McpScript;
    use naparnik_testkit::oauth::{Answers, OAuthMcpServer, OAuthScript, browse};
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::session::{self, Mcp, Setup, Source};

    async fn session_of(ctx: &Context) -> anyhow::Result<Session> {
        start_session(ctx, false).await
    }

    async fn start_session(ctx: &Context, journal: bool) -> anyhow::Result<Session> {
        let setup = Setup {
            mode: None,
            max_rounds: None,
            non_interactive: false,
            persist_rules: false,
            ignore_budget: true,
            prefetch_budget: false,
            yolo: false,
        };
        let new = Source::New { journal };
        session::start(ctx, setup, new, Mcp::Start).await
    }

    #[tokio::test]
    async fn nested_terminal_cannot_select_local_files_or_the_clipboard() -> anyhow::Result<()> {
        use naparnik_core::slash::FileCommand;
        use naparnik_tui::host::{FileReply, FileRequest};

        let tmp = tempfile::tempdir()?;
        let server = naparnik_testkit::MockServer::start();
        let mut ctx = Context::fixture(tmp.path(), &server.url(), "fake-key")?;
        ctx.child_command = true;
        let mut session = session_of(&ctx).await?;
        let (tx, mut rx) = unbounded_channel();
        let channel = files::Worker::new(&ctx, &session).start(&tx);
        for cmd in [FileCommand::Add("map.png".into()), FileCommand::Clipboard] {
            channel.request(FileRequest::Command(cmd));
            assert!(matches!(rx.recv().await, Some(HostReply::FilesForMessage(
                FileReply::Draft { report: Err(reason), marks }
            )) if marks.is_empty() && reason.contains("дочерней команде")));
        }
        drop(channel);
        session.close().await;
        assert!(server.received().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn checking_a_paste_never_submits_a_draft_with_saved_consent() -> anyhow::Result<()> {
        use naparnik_core::config::attachment_consent::Choice;
        use naparnik_core::permissions::attachments::CheckedAttachment;
        use naparnik_core::slash::FileCommand;
        use naparnik_tui::host::{FileReply, FileRequest};

        let tmp = tempfile::tempdir()?;
        let server = naparnik_testkit::MockServer::start();
        let ctx = Context::fixture(tmp.path(), &server.url(), "fake-key")?;
        let mut session = session_of(&ctx).await?;
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03\x08\x02\0\0\0";
        std::fs::write(ctx.cwd.join("local.png"), png)?;
        let (_, consent) = crate::attachments::client_with_consent(&ctx, ctx.key()?)?;
        let file = CheckedAttachment::picture("local.png", png.to_vec()).unwrap();
        assert!(
            consent
                .question(&[Arc::new(file)])
                .unwrap()
                .answer(Choice::Allow)?
        );
        let (tx, mut rx) = unbounded_channel();
        let channel = files::Worker::new(&ctx, &session).start(&tx);
        channel.request(FileRequest::Command(FileCommand::Add("local.png".into())));
        assert!(matches!(rx.recv().await, Some(HostReply::FilesForMessage(
            FileReply::Draft { report: Ok(None), marks }
        )) if marks.len() == 1));

        // Neither a blocked draft operation nor an inspection may wait for the other.
        let draft = session.uploads.lock().await;
        for (name, exists) in [("local.png", true), ("absent.png", false)] {
            let path = format!("'{}'", ctx.cwd.join(name).display());
            channel.request(FileRequest::Inspect { id: 7, path });
            let reply = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await?;
            assert!(matches!(reply, Some(HostReply::FilesForMessage(
                FileReply::Inspected { id: 7, result }
            )) if result.as_deref().ok() == exists.then_some(name)));
        }
        assert_eq!(draft.marks().len(), 1);
        drop(draft);
        assert!(server.received().is_empty());
        drop(channel);
        session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_earlier_answer_cannot_grant_consent_to_the_next_question() {
        use naparnik_core::slash::FileCommand;
        use naparnik_tui::host::{FileReply, FileRequest};

        let tmp = tempfile::tempdir().unwrap();
        let server = naparnik_testkit::MockServer::start();
        let ctx = Context::fixture(tmp.path(), &server.url(), "fake-key").unwrap();
        let mut session = session_of(&ctx).await.unwrap();
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03\x08\x02\0\0\0";
        std::fs::write(ctx.cwd.join("local.png"), png).unwrap();
        let (tx, mut rx) = unbounded_channel();
        let channel = files::Worker::new(&ctx, &session).start(&tx);
        let add = FileCommand::Add("local.png".to_owned());
        channel.request(FileRequest::Command(add));
        assert!(matches!(rx.recv().await, Some(HostReply::FilesForMessage(
            FileReply::Draft { report: Ok(None), marks }
        )) if marks.len() == 1));
        channel.request(FileRequest::Answer(true));
        channel.request(FileRequest::Send {
            message: "check".into(),
            typed: None,
        });
        assert!(matches!(rx.recv().await, Some(HostReply::FilesForMessage(
            FileReply::Question(body)
        )) if body.contains("бессрочно")));
        channel.request(FileRequest::Answer(false));
        let reply = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .unwrap();
        assert!(matches!(reply, Some(HostReply::FilesForMessage(
            FileReply::Draft { report: Err(_), marks }
        )) if marks.len() == 1));
        assert!(server.received().is_empty());
        drop(channel);
        session.close().await;
    }

    #[tokio::test]
    async fn status_observes_a_late_journal_failure_and_sends_only_successful_readings() {
        use std::sync::atomic::Ordering;

        use naparnik_testkit::{Expectation, MockResponse, MockServer};

        let tmp = tempfile::tempdir().unwrap();
        let server = MockServer::start();
        let ctx = Context::fixture(tmp.path(), &server.url(), "fake-key").unwrap();
        let session = start_session(&ctx, true).await.unwrap();
        assert!(session.journal_path.is_some());
        let mut host = Host::new(&ctx, &session);
        let (ops, mut received) = unbounded_channel();
        host.ops = ops;
        let request = |all| {
            HostRequest::Status(StatusSnapshot {
                session_id: None,
                conversation: None,
                context_percent: None,
                mode: session.mode,
                loops: None,
                all,
                width: 120,
            })
        };
        let limit = serde_json::json!({"used_percent": 98.0, "resets_at": null});
        let body = serde_json::json!({"limits": {"sliding_5h": limit, "weekly": null}});
        for (failed, all) in [(false, false), (true, false), (true, true)] {
            if failed {
                session.journal_failed.store(true, Ordering::Relaxed);
            }
            server.expect_request(
                Expectation::get("/public/v1/budget").respond(MockResponse::json(200, &body)),
            );
            let HostReply::Text(report) = host.answer(request(all)).await else {
                panic!("expected a report");
            };
            assert!(report.contains("98 %"), "{report}");
            let interrupted =
                "запись прервана из-за ошибки. Диалог до сбоя сохранился. Его можно продолжить.";
            assert_eq!(report.contains(interrupted), failed, "{report}");
            assert!(
                !report.contains("продолжить этот сеанс потом будет нельзя"),
                "{report}"
            );
            let Op::BudgetRead(reading) = received.try_recv().unwrap() else {
                panic!("expected budget");
            };
            assert_eq!(reading.limits.sliding_5h.unwrap().used_percent, 98.0);
        }
        server.expect_request(
            Expectation::get("/public/v1/budget").respond(MockResponse::json(401, &body)),
        );
        let reply = host.answer(request(false)).await;
        assert!(matches!(reply, HostReply::Text(_)));
        assert!(received.try_recv().is_err());
        server.verify();
        session.mcp.shutdown().await;
    }

    #[tokio::test]
    async fn the_budget_reply_already_sent_the_same_reading_to_the_engine() {
        use naparnik_testkit::{Expectation, MockResponse, MockServer};

        let tmp = tempfile::tempdir().unwrap();
        let server = MockServer::start();
        let ctx = Context::fixture(tmp.path(), &server.url(), "fake-key").unwrap();
        let session = session_of(&ctx).await.unwrap();
        let mut host = Host::new(&ctx, &session);
        let (ops, mut received) = unbounded_channel();
        host.ops = ops;
        let limit = serde_json::json!({"used_percent": 98.0, "resets_at": null});
        let body = serde_json::json!({"limits": {"sliding_5h": limit, "weekly": null}});
        server.expect_request(
            Expectation::get("/public/v1/budget").respond(MockResponse::json(200, &body)),
        );
        let reply = host.answer(HostRequest::Budget).await;
        assert!(matches!(reply, HostReply::Text(text) if text.contains("98 %")));
        let Op::BudgetRead(reading) = received.try_recv().unwrap() else {
            panic!("expected budget");
        };
        assert_eq!(reading.limits.sliding_5h.unwrap().used_percent, 98.0);
        server.verify();
        session.mcp.shutdown().await;
    }

    /// The directory of an included file is opened as by `/add-dir`: the copy of the deleted session
    /// stays.
    #[tokio::test]
    async fn a_deletion_from_the_list_counts_the_directories_open_now() {
        const BASE: &str = "https://example.invalid";
        // The temporary directory is open to commands anyway.
        let shared = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let file = shared.path().join("shared.cfg");
        std::fs::write(&file, "[core]\n\tabbrev = 12\n").unwrap();
        for is_opened in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let ctx = Context::fixture(tmp.path(), BASE, "fake-key").unwrap();
            let data = &ctx.dirs.data;
            let meta = SessionMeta::new(ctx.cwd.clone(), ctx.cwd.clone(), BASE.to_owned());
            drop(JournalWriter::create(data, &meta).unwrap());
            let journal = journal_path(data, &meta.session_id).unwrap();
            let copy = leave_copy(&ctx.cwd, data, &meta.session_id, &file).unwrap();
            let session = session_of(&ctx).await.unwrap();
            if is_opened {
                session.sandbox.add_root(shared.path(), None).unwrap();
            }
            let mut host = Host::new(&ctx, &session);
            let reply = host.answer(HostRequest::DeleteSession(journal)).await;
            let is_gone = matches!(reply, HostReply::SessionGone { .. });
            assert!(is_gone, "{reply:?}");
            assert_eq!(copy.exists(), is_opened);
            session.mcp.shutdown().await;
        }
    }

    /// Never answers; says when it is asked and when nobody waits any more.
    #[derive(Debug)]
    struct Silent(UnboundedSender<&'static str>);

    struct Waits(UnboundedSender<&'static str>);

    impl Drop for Waits {
        fn drop(&mut self) {
            let _ = self.0.send("dropped");
        }
    }

    #[async_trait::async_trait]
    impl ServerOffers for Silent {
        fn prompts(&self) -> Vec<PromptCommand> {
            Vec::new()
        }

        fn resources(&self) -> Vec<ResourceHint> {
            Vec::new()
        }

        async fn prompt(&self, _: &Invocation) -> Result<PromptText, String> {
            let _waits = Waits(self.0.clone());
            let _ = self.0.send("asked");
            std::future::pending().await
        }

        async fn attach(&self, _: &str, _: usize) -> Attached {
            Attached::default()
        }
    }

    /// A prompt given up is dropped at once, and so is one the host ends with.
    #[tokio::test]
    async fn a_prompt_given_up_leaves_no_request() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let mut ctx = Context::fixture(&root, "https://example.invalid", "fake-key").unwrap();
        ctx.config.settings.workmate.home = Some(root.join("user"));
        let session = session_of(&ctx).await.unwrap();
        let (told, mut said) = unbounded_channel();
        let mut host = Host::new(&ctx, &session);
        host.commands = Arc::new(Catalog::default().with_offers(Arc::new(Silent(told))));
        let (requests, request_rx) = unbounded_channel();
        let (reply_tx, mut replies) = unbounded_channel();
        let host = tokio::spawn(host.serve(request_rx, reply_tx));
        let call = Invocation {
            name: "demo:slow".to_owned(),
            args: String::new(),
        };
        let mut next = async || {
            let limit = Duration::from_secs(30);
            tokio::time::timeout(limit, said.recv()).await.unwrap()
        };
        for id in [1, 2] {
            let call = call.clone();
            requests.send(HostRequest::Prompt { id, call }).unwrap();
            assert_eq!(next().await, Some("asked"));
            if id == 1 {
                requests.send(HostRequest::PromptStop).unwrap();
            } else {
                host.abort();
            }
            assert_eq!(next().await, Some("dropped"));
        }
        assert!(replies.recv().await.is_none(), "no answer comes");
        session.mcp.shutdown().await;
    }

    async fn slow_server(
        tmp: &tempfile::TempDir,
    ) -> anyhow::Result<(Session, Context, OAuthMcpServer)> {
        let root = tmp.path().canonicalize()?;
        let mut ctx = Context::fixture(&root, "https://example.invalid", "fake-key")?;
        let site = OAuthMcpServer::start(OAuthScript::default()).await?;
        let user = ctx.dirs.user_config_file();
        std::fs::create_dir_all(&ctx.dirs.config)?;
        let settings = format!(
            "[mcp_servers.t]\nurl = \"{}\"\nstartup_timeout_sec = 60\n",
            site.url
        );
        std::fs::write(&user, settings)?;
        ctx.reload()?;
        ctx.config.settings.workmate.home = Some(root.join("user"));
        let session = session_of(&ctx).await?;
        // The user signs in in a terminal; then the server is slow.
        let terminal = crate::mcp::spawn(&ctx).await?;
        let opened = |address: &str| {
            let address = address.to_owned();
            drop(tokio::spawn(async move { browse(&address).await }));
        };
        let signed_in = terminal.sign_in("t", opened, std::future::pending()).await;
        assert!(signed_in.is_ok_and(|login| login.connected.is_ok()));
        terminal.shutdown().await;
        site.script(|script| script.answers = Answers::Stalled);
        Ok((session, ctx, site))
    }

    /// `/mcp` connects a server that takes its time: the requests after it are answered meanwhile.
    #[tokio::test]
    async fn a_server_that_connects_slowly_holds_up_no_other_request() {
        let tmp = tempfile::tempdir().unwrap();
        let (session, ctx, site) = slow_server(&tmp).await.unwrap();
        let (requests, request_rx) = unbounded_channel();
        let (reply_tx, mut replies) = unbounded_channel();
        let host = tokio::spawn(Host::new(&ctx, &session).serve(request_rx, reply_tx));
        requests.send(HostRequest::Mcp).unwrap();
        requests.send(HostRequest::Hooks).unwrap();
        let limit = Duration::from_secs(30);
        let first = tokio::time::timeout(limit, replies.recv()).await.unwrap();
        let hooks = crate::hooks::status_text(&session.hooks);
        assert_eq!(first, Some(HostReply::Text(hooks)));
        site.script(|script| script.answers = Answers::Normally);
        let list = async {
            loop {
                match replies.recv().await {
                    Some(HostReply::OffersChanged) => {}
                    reply => break reply,
                }
            }
        };
        let list = tokio::time::timeout(limit, list).await.unwrap();
        assert!(
            matches!(&list, Some(HostReply::Text(list)) if list.contains("работает")),
            "{list:?}"
        );
        host.abort();
        session.mcp.shutdown().await;
    }

    /// A logout waits for the connection. Only a later login must wait for the logout.
    #[tokio::test]
    async fn hooks_are_answered_while_a_logout_waits() {
        let tmp = tempfile::tempdir().unwrap();
        let (session, ctx, site) = slow_server(&tmp).await.unwrap();
        let (requests, request_rx) = unbounded_channel();
        let (reply_tx, mut replies) = unbounded_channel();
        let host = tokio::spawn(Host::new(&ctx, &session).serve(request_rx, reply_tx));
        let before = site.log.lines().len();
        requests.send(HostRequest::Mcp).unwrap();
        let limit = Duration::from_secs(30);
        tokio::time::timeout(limit, async {
            while !site.log.lines()[before..]
                .iter()
                .any(|line| line.starts_with("mcp Bearer "))
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        requests.send(HostRequest::McpLogout("t".into())).unwrap();
        // An unknown server answers immediately and never opens a browser.
        requests
            .send(HostRequest::McpLogin("other".into()))
            .unwrap();
        requests.send(HostRequest::Hooks).unwrap();
        let mut next = async || {
            loop {
                match replies.recv().await.unwrap() {
                    HostReply::OffersChanged => {}
                    reply => break reply,
                }
            }
        };
        let hooks = crate::hooks::status_text(&session.hooks);
        let first = tokio::time::timeout(limit, next()).await.unwrap();
        assert_eq!(first, HostReply::Text(hooks));
        site.script(|script| script.answers = Answers::Normally);
        let mut removed = false;
        loop {
            match tokio::time::timeout(limit, next()).await.unwrap() {
                HostReply::Text(list) => assert!(list.contains("Серверы MCP"), "{list}"),
                HostReply::SignOutEnded {
                    server,
                    end: Ok(text),
                } => {
                    assert_eq!(server, "t");
                    removed |= text.contains("Вход на сервер t удалён");
                }
                HostReply::SignInEnded(Err(_)) => break,
                other => panic!("{other:?}"),
            }
        }
        assert!(removed);
        drop(requests);
        host.await.unwrap();
        session.mcp.shutdown().await;
    }

    fn locked_sign_in(ctx: &Context) -> anyhow::Result<(PathBuf, std::fs::File)> {
        let record = std::fs::read_dir(ctx.dirs.mcp_auth_dir())?
            .flatten()
            .map(|file| file.path())
            .find(|path| path.extension().is_some_and(|ext| ext == "json"))
            .ok_or_else(|| anyhow::anyhow!("missing sign-in"))?;
        let lock = std::fs::File::options()
            .write(true)
            .open(record.with_extension("lock"))?;
        lock.try_lock()?;
        Ok((record, lock))
    }

    #[tokio::test]
    async fn leaving_the_screen_waits_for_a_queued_logout() {
        let tmp = tempfile::tempdir().unwrap();
        let (session, ctx, _site) = slow_server(&tmp).await.unwrap();
        let (record, lock) = locked_sign_in(&ctx).unwrap();
        let (requests, request_rx) = unbounded_channel();
        let (reply_tx, replies) = unbounded_channel();
        requests.send(HostRequest::Hooks).unwrap();
        requests.send(HostRequest::McpLogout("t".into())).unwrap();
        let host = tokio::spawn(Host::new(&ctx, &session).serve(request_rx, reply_tx));
        // The screen closes before the host has taken either request.
        let closing = crate::commands::tui::finish_host(requests, replies, host);
        let mut closing = std::pin::pin!(closing);
        let early = tokio::time::timeout(Duration::from_millis(100), &mut closing).await;
        assert!(early.is_err());
        assert!(record.exists());
        drop(lock);
        tokio::time::timeout(Duration::from_secs(10), closing)
            .await
            .unwrap();
        assert!(!record.exists());
        session.mcp.shutdown().await;
    }

    #[tokio::test]
    async fn leaving_the_screen_names_a_logout_still_waiting_for_the_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let (session, ctx, _site) = slow_server(&tmp).await.unwrap();
        let (record, lock) = locked_sign_in(&ctx).unwrap();
        let (requests, request_rx) = unbounded_channel();
        let (reply_tx, replies) = unbounded_channel();
        requests.send(HostRequest::McpLogout("t".into())).unwrap();
        let service = Host::new(&ctx, &session);
        service.closing.send_replace(true);
        let mut host = tokio::spawn(service.serve(request_rx, reply_tx));
        let wait = crate::commands::tui::wait_logouts(
            vec!["t".into()],
            requests,
            replies,
            &mut host,
            Duration::from_millis(100),
            std::future::pending(),
        );
        let (lines, interrupted) = tokio::time::timeout(Duration::from_secs(2), wait)
            .await
            .unwrap();
        assert!(!interrupted);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("naparnik mcp logout t"))
        );
        assert!(record.exists());
        drop(lock);
        tokio::time::timeout(Duration::from_secs(10), host)
            .await
            .unwrap()
            .unwrap();
        assert!(!record.exists());
        session.mcp.shutdown().await;
    }

    #[tokio::test]
    async fn a_logout_waiting_for_the_file_lock_outlives_the_host() {
        let tmp = tempfile::tempdir().unwrap();
        let (session, ctx, _site) = slow_server(&tmp).await.unwrap();
        let (record, lock) = locked_sign_in(&ctx).unwrap();
        let (requests, request_rx) = unbounded_channel();
        let (reply_tx, mut replies) = unbounded_channel();
        let host = tokio::spawn(Host::new(&ctx, &session).serve(request_rx, reply_tx));
        requests.send(HostRequest::McpLogout("t".into())).unwrap();
        requests.send(HostRequest::Hooks).unwrap();
        let limit = Duration::from_secs(10);
        let first = tokio::time::timeout(limit, replies.recv()).await.unwrap();
        let hooks = crate::hooks::status_text(&session.hooks);
        assert_eq!(first, Some(HostReply::Text(hooks)));
        host.abort();
        let _ = host.await;
        assert!(record.exists());
        drop(lock);
        let end = tokio::time::timeout(limit, replies.recv()).await.unwrap();
        assert!(matches!(
            end,
            Some(HostReply::SignOutEnded { end: Ok(_), .. })
        ));
        assert!(!record.exists());
        session.mcp.shutdown().await;
    }

    /// Lists that end long after a sign-in, and after a call that has connected the server again, are told
    /// of without a request: so the app completes what is in them.
    #[tokio::test]
    async fn the_app_hears_of_the_offers_as_long_as_it_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let mut ctx = Context::fixture(&root, "https://example.invalid", "fake-key").unwrap();
        let script = OAuthScript {
            tools: McpScript {
                offers: Some(20),
                page_size: Some(2),
                page_delay: Duration::from_secs(1),
                ..McpScript::default()
            },
            ..OAuthScript::default()
        };
        let site = OAuthMcpServer::start(script).await.unwrap();
        let user = ctx.dirs.user_config_file();
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        let settings = format!("[mcp_servers.t]\nurl = \"{}\"\n", site.url);
        std::fs::write(&user, settings).unwrap();
        ctx.reload().unwrap();
        ctx.config.settings.workmate.home = Some(root.join("user"));
        let session = session_of(&ctx).await.unwrap();
        let offers = session.mcp.offers();

        let (_requests, request_rx) = unbounded_channel();
        let (reply_tx, mut replies) = unbounded_channel();
        let host = tokio::spawn(Host::new(&ctx, &session).serve(request_rx, reply_tx));
        // Until the app is told of so many prompts.
        let mut told = async |prompts: usize| {
            let told = async {
                loop {
                    assert_eq!(replies.recv().await, Some(HostReply::OffersChanged));
                    if offers.prompts().len() == prompts {
                        break;
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(40), told).await
        };
        let sign_in = async || {
            let opened = |address: &str| {
                let address = address.to_owned();
                drop(tokio::spawn(async move { browse(&address).await }));
            };
            let end = session.mcp.sign_in("t", opened, std::future::pending());
            assert!(end.await.unwrap().connected.is_ok());
        };
        sign_in().await;
        assert!(offers.prompts().is_empty(), "the list takes longer");
        told(26).await.unwrap();
        // The server waits for a sign-in again, and has less to offer after it.
        session.mcp.sign_out("t").await.unwrap();
        told(0).await.unwrap();
        site.script(|script| script.tools.offers = Some(18));
        sign_in().await;
        told(24).await.unwrap();
        host.abort();
        session.mcp.shutdown().await;
    }
}
