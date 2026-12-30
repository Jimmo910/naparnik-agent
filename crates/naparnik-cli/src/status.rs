//! `/status`: one builder for the TUI and the line dialogue. The front end gives what only it
//! knows ([`StatusSnapshot`]); [`StatusFacts`] holds what the session knows, and
//! [`Screen`] turns both into sections and rows ([`layout`]): the short screen, or
//! `/status all` with everything.

mod layout;
pub(crate) mod text;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::tz::TimeZone;
use naparnik_api::{Budget, BudgetLimit, Client};
use naparnik_core::config::SandboxMode;
use naparnik_core::display::sanitize;
use naparnik_core::onec::support::SupportLock;
use naparnik_core::onec::{DetectionReport, RootKind};
use naparnik_core::permissions::{Confirmations, PermissionPolicy, mode_label, shown_root};
use naparnik_core::preamble::InstructionFile;
use naparnik_core::rules::Rules;
use naparnik_core::sandbox::{CommandSandbox, SandboxState};
use naparnik_core::workmate::{Catalog, RowKind, StatusRow, status_rows};
use naparnik_tui::host::StatusSnapshot;
use tokio::sync::watch;

use crate::commands::budget::{RESET_FETCH_TIMEOUT, reset_text};
use crate::context::Context;
use crate::errors::describe_api_error_at;
use crate::render::percent;
use crate::session::Session;
use crate::session::consent::{ConsentStatus, Free};
use crate::text as common;
use layout::Section;

/// What a session tells about itself.
pub(crate) struct StatusFacts {
    client: Arc<Client>,
    consent: ConsentStatus,
    rules: Arc<Rules>,
    policy: watch::Receiver<PermissionPolicy>,
    support: Arc<SupportLock>,
    journal_failed: Arc<AtomicBool>,
    about: About,
}

#[derive(Clone, Copy)]
enum JournalStatus {
    Off,
    Recording,
    Interrupted,
}

/// The session with the current journal status, rule files and added directories.
#[derive(Clone)]
struct About {
    version: &'static str,
    account: String,
    session_id: String,
    journal: JournalStatus,
    confirmations: Confirmations,
    root: PathBuf,
    /// The root is a copy for `--worktree`: its original and its branch.
    copy: Option<String>,
    trusted: bool,
    /// The settings an untrusted project does not get.
    ignored: Vec<String>,
    sandbox: Arc<CommandSandbox>,
    onec: DetectionReport,
    /// The vendor support of the configurations, for `/status all`.
    support: Vec<String>,
    workmate: Arc<Catalog>,
    instructions: Vec<InstructionFile>,
    /// Added to the project for this session.
    added: Vec<String>,
}

impl StatusFacts {
    pub(crate) fn new(ctx: &Context, session: &Session) -> Self {
        let config = &ctx.config;
        Self {
            client: Arc::clone(&session.client),
            consent: session.consent.clone(),
            rules: Arc::clone(&session.rules),
            policy: session.handle.policy.clone(),
            support: Arc::clone(&session.support),
            journal_failed: Arc::clone(&session.journal_failed),
            about: About {
                version: naparnik_core::VERSION,
                account: session.account.clone(),
                session_id: session.session_id.clone(),
                journal: if session.journal_path.is_some() {
                    JournalStatus::Recording
                } else {
                    JournalStatus::Off
                },
                confirmations: session.confirmations,
                root: config.project_root.clone(),
                copy: crate::copy::about(&ctx.dirs, &config.project_root)
                    .map(|(original, copy)| text::copy_of(&copy, &original.display().to_string())),
                trusted: config.project_trusted,
                ignored: config.untrusted_ignored.clone(),
                sandbox: Arc::clone(&session.sandbox),
                onec: session.onec.clone(),
                support: Vec::new(),
                workmate: Arc::clone(&session.workmate),
                instructions: Vec::new(),
                added: Vec::new(),
            },
        }
    }

    /// `/status [all]` and the reading for the engine's next budget check.
    pub(crate) async fn report(&self, now: &StatusSnapshot) -> (String, Option<Budget>) {
        let limits = match tokio::time::timeout(RESET_FETCH_TIMEOUT, self.client.budget()).await {
            Ok(Ok(budget)) => Ok(budget),
            Ok(Err(e)) => Err(describe_api_error_at(&e, self.client.base_url())),
            Err(_) => Err(common::EXEC_DELETE_TIMEOUT.to_owned()),
        };
        let mut about = self.now();
        if now.all {
            about.support = self.support().await;
        }
        if self.journal_failed.load(Ordering::Relaxed) {
            about.journal = JournalStatus::Interrupted;
        }
        let screen = Screen {
            about: &about,
            now,
            limits,
            agents: self.consent.now(),
            tz: TimeZone::system(),
        };
        (screen.render(), screen.limits.ok())
    }

    /// Reads the support files off the async threads: they may be large.
    async fn support(&self) -> Vec<String> {
        let (support, onec) = (Arc::clone(&self.support), self.about.onec.clone());
        let root = self.about.root.clone();
        tokio::task::spawn_blocking(move || support.status(&root, onec.detection.roots()))
            .await
            .unwrap_or_default()
    }

    fn now(&self) -> About {
        let policy = self.policy.borrow();
        let added = policy.guard().extra_roots();
        About {
            instructions: self.rules.loaded().files,
            added: added.iter().map(|dir| shown_root(dir)).collect(),
            ..self.about.clone()
        }
    }

    /// `/agents`.
    pub(crate) fn agents(&self) -> String {
        let mut lines = vec![self.consent.report().to_owned()];
        lines.extend(self.about.workmate.agent_lines());
        lines.join("\n")
    }
}

/// Everything `/status` shows, as data.
struct Screen<'a> {
    about: &'a About,
    now: &'a StatusSnapshot,
    limits: Result<Budget, String>,
    /// `None`: the agents ask.
    agents: Option<Free>,
    tz: TimeZone,
}

impl Screen<'_> {
    fn render(&self) -> String {
        let width = usize::from(self.now.width);
        if self.now.all {
            return layout::render(&self.all(), width);
        }
        format!(
            "{}\n\n{}",
            layout::render(&[self.short()], width),
            text::MORE
        )
    }

    fn mode(&self) -> String {
        mode_label(self.now.mode, self.about.confirmations)
    }

    fn journal_row(&self, out: &mut Section) {
        let value = match self.about.journal {
            JournalStatus::Recording if !self.now.all => return,
            JournalStatus::Recording => text::JOURNAL_ON,
            JournalStatus::Off if !self.now.all => text::JOURNAL_OFF_SHORT,
            JournalStatus::Off => text::JOURNAL_OFF,
            JournalStatus::Interrupted => text::JOURNAL_INTERRUPTED,
        };
        out.row(text::JOURNAL, value);
    }

    // ---- the short screen: only rows that say something, and always what matters

    fn short(&self) -> Section {
        let mut out = Section::new("");
        out.row(text::VERSION, self.about.version);
        out.row(text::MODE, self.mode());
        if let Some(context) = self.now.context_percent {
            out.row(text::CONTEXT, format!("{} %", rounded(context)));
        }
        out.row(common::ACCOUNT, &self.about.account);
        out.row(text::LIMITS, self.limits_short());
        if let Some(loops) = &self.now.loops {
            out.values(text::GOAL, loops.goal.iter().map(|g| g.0.clone()).collect());
            out.values(text::LOOPS, loops.brief.iter().cloned().collect());
        }
        self.journal_row(&mut out);
        out.values(text::PROJECT, self.project_short());
        out.row(text::SANDBOX, sandbox_short(&self.about.sandbox));
        if let Some(free) = &self.agents {
            let how = if free.holds() {
                text::AGENTS_FREE
            } else {
                text::AGENTS_FREE_IN_SANDBOX
            };
            out.row(text::AGENTS, how);
        }
        if self.about.onec.detection.has_roots() {
            out.row(text::ONEC, onec_short(&self.about.onec));
        }
        out.values(
            text::RULES,
            joined(rules_short(&self.about.instructions), ", "),
        );
        out.values(
            text::ATTENTION,
            joined(warnings_short(&self.about.workmate), "; "),
        );
        out
    }

    fn limits_short(&self) -> String {
        let budget = match &self.limits {
            Ok(budget) => budget,
            Err(e) => return format!("{} {e}", text::LIMITS_FAILED),
        };
        let part = |name: &str, limit: Option<&BudgetLimit>| match limit {
            Some(limit) => format!("{name} {} %", rounded(limit.used_percent)),
            None => format!("{name} {}", common::BUDGET_UNKNOWN),
        };
        format!(
            "{}, {}",
            part(common::BUDGET_5H, budget.limits.sliding_5h.as_ref()),
            part(common::BUDGET_WEEK, budget.limits.weekly.as_ref())
        )
    }

    fn project_short(&self) -> Vec<String> {
        let mut out = vec![format!("{}, {}", self.about.root.display(), self.trust())];
        out.extend(self.about.copy.clone());
        if !self.about.trusted && !self.about.ignored.is_empty() {
            out.push(format!(
                "{} {}",
                text::IGNORED,
                self.about.ignored.join(", ")
            ));
        }
        if !self.about.added.is_empty() {
            out.push(format!("{} {}", text::ADDED, self.about.added.join(", ")));
        }
        out
    }

    fn trust(&self) -> &'static str {
        if self.about.trusted {
            common::PROJECT_TRUSTED
        } else {
            common::PROJECT_NOT_TRUSTED
        }
    }

    // ---- `/status all`

    fn all(&self) -> [Section; 5] {
        [
            self.session(),
            self.project(),
            onec(&self.about.onec, &self.about.support),
            rules(&self.about.workmate, &self.about.instructions),
            self.agents(),
        ]
    }

    fn session(&self) -> Section {
        let now = self.now;
        let mut out = Section::new(text::SECTION_SESSION);
        out.row(text::VERSION, self.about.version);
        let id = now.session_id.as_ref().unwrap_or(&self.about.session_id);
        out.row(text::ID, id);
        let conversation = now.conversation.as_deref();
        out.row(
            text::CONVERSATION,
            conversation.unwrap_or(text::NO_CONVERSATION),
        );
        self.journal_row(&mut out);
        out.row(text::MODE, self.mode());
        let context = now.context_percent;
        out.row(
            text::CONTEXT,
            context.map_or_else(
                || text::CONTEXT_UNKNOWN.to_owned(),
                |p| format!("{} %", exact(p)),
            ),
        );
        out.row(common::ACCOUNT, &self.about.account);
        out.values(text::LIMITS, self.limits());
        if let Some(loops) = &now.loops {
            out.values(text::GOAL, loops.goal.iter().map(|g| g.1.clone()).collect());
            out.values(text::LOOPS, loops.rows.clone());
        }
        out
    }

    fn limits(&self) -> Vec<String> {
        let budget = match &self.limits {
            Ok(budget) => budget,
            Err(e) => return vec![format!("{} {e}", text::LIMITS_FAILED)],
        };
        let part = |name: &str, limit: Option<&BudgetLimit>| match limit {
            Some(limit) => {
                let reset = reset_text(limit, &self.tz);
                format!("{name} {} % ({reset})", exact(limit.used_percent))
            }
            None => format!("{name} {}", common::BUDGET_UNKNOWN),
        };
        vec![
            part(common::BUDGET_5H, budget.limits.sliding_5h.as_ref()),
            part(common::BUDGET_WEEK, budget.limits.weekly.as_ref()),
        ]
    }

    fn project(&self) -> Section {
        let mut out = Section::new(text::PROJECT);
        out.row(text::ROOT, self.about.root.display().to_string());
        out.values(text::COPY, self.about.copy.iter().cloned().collect());
        out.values(text::ADDED_DIRS, self.about.added.clone());
        out.row(text::TRUST, self.trust());
        if !self.about.trusted {
            out.values(text::NOT_APPLIED, joined(self.about.ignored.clone(), ", "));
        }
        out.row(text::SANDBOX, self.about.sandbox.status());
        let sandbox = &self.about.sandbox;
        let more = sandbox.detail().into_iter().chain(sandbox.visible());
        let more = more.chain(sandbox.problem());
        out.values(
            text::SANDBOX,
            more.chain(sandbox.readable_warnings()).collect(),
        );
        out
    }

    fn agents(&self) -> Section {
        let mut out = Section::new(text::AGENTS);
        let Some(free) = &self.agents else {
            out.row(text::QUESTIONS, text::QUESTIONS_ASKED);
            return out;
        };
        out.row(text::QUESTIONS, questions(free));
        out.row(text::QUESTIONS_BACK, text::QUESTIONS_BACK_HOW);
        out.row(
            text::SAVED,
            free.file.as_deref().map_or_else(
                || text::SAVED_NOT.to_owned(),
                |file| text::saved_in(&file.display().to_string()),
            ),
        );
        out
    }
}

/// `5`, `0,7`: one decimal at most.
fn rounded(value: f64) -> String {
    if value > 0.0 && value < 0.05 {
        text::LESS_THAN_TENTH.to_owned()
    } else {
        exact((value * 10.0).round() / 10.0)
    }
}

/// `0,07`: two decimals at most.
fn exact(value: f64) -> String {
    percent(value).replace('.', ",")
}

/// One value out of `parts`, or none.
fn joined(parts: Vec<String>, separator: &str) -> Vec<String> {
    if parts.is_empty() {
        parts
    } else {
        vec![parts.join(separator)]
    }
}

fn sandbox_short(sandbox: &CommandSandbox) -> &'static str {
    match sandbox.state() {
        SandboxState::Active if sandbox.problem().is_some() => text::SANDBOX_REFUSES,
        SandboxState::Active if sandbox.writes_only() => text::SANDBOX_WRITES_ONLY,
        SandboxState::Active if sandbox.policy().network => text::SANDBOX_NETWORK_ON,
        SandboxState::Active => text::SANDBOX_NETWORK_OFF,
        SandboxState::Unavailable(_) if sandbox.mode() == SandboxMode::Required => {
            text::SANDBOX_REFUSES
        }
        SandboxState::Unavailable(_) | SandboxState::Off => text::SANDBOX_NONE,
    }
}

fn onec_short(report: &DetectionReport) -> String {
    let roots = report.detection.roots();
    let count = |kind| roots.iter().filter(|root| root.kind == kind).count();
    let found = text::roots([
        count(RootKind::Configuration),
        count(RootKind::Extension),
        count(RootKind::ExternalDataProcessor),
        count(RootKind::ExternalReport),
    ]);
    if report.truncated {
        format!(
            "{found}; {} {}",
            text::SEARCH.to_lowercase(),
            text::SEARCH_CUT
        )
    } else {
        found
    }
}

/// The names of the rule files, each once.
fn rules_short(files: &[InstructionFile]) -> Vec<String> {
    let mut names: BTreeMap<String, usize> = BTreeMap::new();
    for file in files {
        *names.entry(file_name(&file.path)).or_default() += 1;
    }
    names
        .iter()
        .map(|(name, n)| text::files(name, *n))
        .collect()
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

fn warnings_short(catalog: &Catalog) -> Vec<String> {
    let lacking: Vec<(String, Vec<&str>)> = catalog
        .skills()
        .map(|skill| {
            (
                sanitize(&skill.id).into_owned(),
                catalog.missing_tools(skill),
            )
        })
        .filter(|(_, tools)| !tools.is_empty())
        .collect();
    let mut out = Vec::new();
    match lacking.as_slice() {
        [] => {}
        [(skill, tools)] => out.push(text::skill_lacks(skill, tools)),
        several => {
            let names: Vec<String> = several.iter().map(|(skill, _)| skill.clone()).collect();
            out.push(text::skills_lack(&names));
        }
    }
    if !catalog.warnings.is_empty() {
        out.push(text::workmate_problems(catalog.warnings.len()));
    }
    out
}

fn onec(report: &DetectionReport, support: &[String]) -> Section {
    let mut out = Section::new(text::ONEC);
    let roots = report.detection.roots();
    if roots.is_empty() {
        out.values(text::SEARCH, report.lines());
        return out;
    }
    for root in roots {
        out.row(root.kind.describe(), root.details());
    }
    out.values(text::SUPPORT, support.to_vec());
    if report.truncated {
        out.row(text::SEARCH, text::SEARCH_CUT);
    }
    out
}

fn rules(catalog: &Catalog, files: &[InstructionFile]) -> Section {
    let mut out = Section::new(text::SECTION_RULES);
    for StatusRow { kind, value } in status_rows(catalog, files) {
        match kind {
            RowKind::Rules => out.row(text::RULES, value),
            RowKind::Disabled => out.row(text::WORKMATE, value),
            RowKind::Level(level) => {
                out.row(text::WORKMATE, format!("{}: {value}", level.label()));
            }
            RowKind::Commands => out.row(text::COMMANDS, value),
            RowKind::Skills | RowKind::OpenSkills => out.row(text::SKILLS, value),
            RowKind::Agents => out.row(text::AGENTS, value),
            RowKind::Note => out.row(text::ATTENTION, value),
        }
    }
    out.values(text::ATTENTION, catalog.warnings.clone());
    out
}

fn questions(free: &Free) -> &'static str {
    use naparnik_core::config::AgentConsent::{InSandbox, WithoutSandbox};
    match free.consent {
        WithoutSandbox => text::QUESTIONS_NONE,
        InSandbox if free.sandboxed => text::QUESTIONS_NONE_IN_SANDBOX,
        InSandbox => text::QUESTIONS_NEED_SANDBOX,
    }
}
