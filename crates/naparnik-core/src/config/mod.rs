//! Settings (TOML layers) and the API key lookup (`docs/ARCHITECTURE.md` §3.2).
//!
//! Layers by increasing priority: built-in defaults -> `<config>/naparnik/config.toml` ->
//! project settings -> `NAPARNIK_*` environment variables -> command-line
//! arguments. Every function takes its directories and environment as parameters, so tests never
//! touch the real home directory.
//!
//! The project file comes with the repository, so it may not change where the key is sent
//! (`base_url`) or read from (`api_key_file`), nor how long the journals of all projects are kept
//! (`sessions.keep_days`), nor switch all confirmations off (`permissions.skip_all_confirmations`,
//! not even in a trusted project), nor weaken `onec.support`: such entries are ignored with a
//! warning.
//!
//! An untrusted project file may only narrow: fewer permissions, fewer automatic server requests,
//! earlier budget stops. The `[loop]` limits follow the same rule as the budget thresholds.
//! For compaction and budget that means: `compact.auto` may be switched
//! off but not on, `compact.auto_threshold` may only be raised (compact later, i.e. less often),
//! `budget.warn_percent` and `budget.stop_percent` may only be lowered (warn and stop earlier).

mod account;
pub mod attachment_consent;
mod checks;
mod editor;
mod hooks;
pub(crate) mod key;
mod limits;
mod mcp;
mod mode;
mod model;
mod onec;
mod paths;
mod persist;
pub(crate) mod personal;
mod pins;
mod project;
mod sandbox;
mod server_tools;
mod sessions;
pub(crate) mod trust;
mod tui;
mod workmate;

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::text;

pub use crate::text::KEY_HELP;
pub(crate) use account::default_account;
pub use checks::{
    CHECK_DIR_PLACEHOLDER, CHECK_PATH_PLACEHOLDER, Check, CheckOrigin, DEFAULT_CHECK_MAX_OUTPUT,
    DEFAULT_CHECK_TIMEOUT_SEC,
};
pub use editor::{ConfigFiles, ConfigRow, config_rows, config_set};
pub use hooks::{Hook, HookEvent, MAX_HOOK_TIMEOUT_SEC, OnError};
pub use key::{
    FoundKey, KeyLookupError, KeyRemoval, KeySource, find_key, key_file_paths, remove_key_file,
    remove_key_files, write_key_file, write_key_file_with_warning,
};
pub use limits::{BudgetLayer, BudgetSettings, CompactLayer, LoopLayer, LoopSettings};
pub use mcp::{
    DEFAULT_MCP_STARTUP_TIMEOUT_SEC, DEFAULT_MCP_TOOL_TIMEOUT_SEC, EnvTemplate, ExpandError,
    McpServerConfig, McpServerLayer, McpServerName, McpServers, McpSource, McpTransport,
    RESERVED_MCP_SERVER_NAMES, SecretValue,
};
pub use mode::PermissionMode;
pub use model::{DEFAULT_REPLY_LANGUAGE, ModelLayer, Percent, Ratio, ReplyLanguage};
pub use onec::{OnecLayer, OnecSettings, SupportMode};
pub use paths::{
    APP_DIR, CONFIG_FILE, Dirs, EnvSource, KEY_FILE, PROJECT_DIR, PROJECT_SETTINGS, SystemEnv,
    find_project_root, project_config_file,
};
pub use persist::{PersistError, save_setting, save_trust};
pub use personal::{
    AgentConsent, add_project_allow_rule, agent_consent, project_allow_rules, save_agent_consent,
    withdraw_agent_consent,
};
pub use pins::{FilePins, changed_file, pin_files};
pub use sandbox::{SandboxLayer, SandboxMode, SandboxSettings, expand_home};
pub use server_tools::{ServerToolsLayer, ServerToolsSettings};
pub use sessions::{SessionsLayer, SessionsSettings};
pub use trust::{PinnedProject, ProjectPin, TrustChange, TrustedProject};
pub use tui::{Chord, ChordKey, KeyAction, Keymap, KeysLayer, read_keys};
pub use tui::{Notify, StatusPart, StatusParts, ThemeName, TuiLayer, TuiSettings, ui_warnings};
pub use workmate::{WORKMATE_HOME_ENV, WORKMATE_WORKSPACE_ENV, WorkmateLayer, WorkmateSettings};

/// Server tools accepted without asking by default.
pub const DEFAULT_AUTO_ACCEPT: &[&str] = &crate::server_tools::READ_ONLY_AUTO_ACCEPT;
/// Default limit of server tools auto-accepted in a row.
pub const DEFAULT_MAX_AUTO_ACCEPT_IN_ROW: u32 = 6;
/// Default of `compact.auto_threshold`: compact between turns at this share of the context.
pub const DEFAULT_COMPACT_THRESHOLD: f64 = 0.80;
/// Inside a turn with tool rounds the engine compacts at this share of the context (or at
/// `compact.auto_threshold` if that is higher).
pub const IN_TURN_COMPACT_THRESHOLD: f64 = 0.92;
/// Default of `budget.warn_percent`.
pub const DEFAULT_BUDGET_WARN_PERCENT: u8 = 80;
/// Default of `budget.stop_percent`.
pub const DEFAULT_BUDGET_STOP_PERCENT: u8 = 97;
/// Default of `sessions.keep_days`.
pub const DEFAULT_KEEP_DAYS: u32 = 30;

/// A settings or environment problem.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("{}", text::NO_HOME)]
    NoHome,
    #[error("{} {}: {message}", text::READ_FAILED, .path.display())]
    Read { path: PathBuf, message: String },
    #[error("{} {}:{line}: {message}", text::PARSE_FAILED, .path.display())]
    Parse {
        path: PathBuf,
        line: usize,
        message: String,
    },
    #[error("{} {name}: {message}", text::BAD_ENV)]
    BadEnv { name: String, message: String },
}

/// Effective settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Non-secret label for diagnostics, budget readings and journal headers.
    pub account: String,
    pub base_url: String,
    /// A file with the key, checked after `NAPARNIK_API_KEY`.
    pub api_key_file: Option<PathBuf>,
    pub ui_language: String,
    /// `[model] reply_language`.
    pub reply_language: ReplyLanguage,
    /// Set explicitly (arguments, environment, user file or a trusted project file); `None`:
    /// chosen by the 1C detection ([`crate::onec::programming_language`]).
    pub programming_language: Option<String>,
    pub script_language: String,
    pub server_tools: ServerToolsSettings,
    /// Permission mode for client tools.
    pub mode: PermissionMode,
    /// `[permissions]` rules of all layers, in layer order.
    pub permissions: PermissionRules,
    /// `[permissions] skip_all_confirmations` (user file, `NAPARNIK_YOLO`, `--yolo`; never the
    /// project file): nothing is asked in `full-auto` ([`crate::permissions::Confirmations`]).
    pub skip_all_confirmations: bool,
    /// Project roots whose settings file may widen permissions while it keeps the
    /// trusted content (user file only; the entry format is in `config/trust.rs`).
    pub trusted_projects: Vec<TrustedProject>,
    pub compact: CompactSettings,
    pub budget: BudgetSettings,
    /// `[loop]`: limits of `/loop`.
    pub loops: LoopSettings,
    /// `[onec]`; the project file may only make it stricter.
    pub onec: OnecSettings,
    pub sessions: SessionsSettings,
    /// `[tui]` (user file only).
    pub tui: TuiSettings,
    /// `[[checks]]` of all layers, in layer order (user first), each with its origin.
    pub checks: Vec<Check>,
    /// `[[hooks]]` of all layers, in layer order, each with its origin.
    pub hooks: Vec<Hook>,
    /// `[mcp_servers.<name>]` of all layers, each with the layer that defined it.
    pub mcp_servers: McpServers,
    /// `[sandbox]`: the OS sandbox of commands.
    pub sandbox: SandboxSettings,
    /// `[workmate]` (user file, environment, arguments; never the project file).
    pub workmate: WorkmateSettings,
}

/// `[compact]`: automatic compaction of the server conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactSettings {
    /// `false`: compaction only on `/compact`.
    pub auto: bool,
    /// Between turns, compact when `context_tokens / max_context` reaches this.
    pub auto_threshold: Ratio,
}

/// Permission rules: `tool` or `tool(glob)`; parsed by the permissions module.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionRules {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            base_url: naparnik_api::DEFAULT_BASE_URL.to_owned(),
            account: default_account(),
            api_key_file: None,
            ui_language: "ru".to_owned(),
            reply_language: ReplyLanguage::default(),
            programming_language: None,
            script_language: "ru".to_owned(),
            server_tools: ServerToolsSettings {
                auto_accept: DEFAULT_AUTO_ACCEPT
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
                max_auto_accept_in_row: DEFAULT_MAX_AUTO_ACCEPT_IN_ROW,
                always_ask: false,
            },
            mode: PermissionMode::default(),
            permissions: PermissionRules::default(),
            skip_all_confirmations: false,
            trusted_projects: Vec::new(),
            compact: CompactSettings::default(),
            budget: BudgetSettings::default(),
            loops: LoopSettings::default(),
            onec: OnecSettings::default(),
            sessions: SessionsSettings::default(),
            tui: TuiSettings::default(),
            checks: Vec::new(),
            hooks: Vec::new(),
            mcp_servers: McpServers::new(),
            sandbox: SandboxSettings::default(),
            workmate: WorkmateSettings::default(),
        }
    }
}

/// One layer: only what it sets. The same shape as `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsLayer {
    #[serde(default, deserialize_with = "account::read")]
    pub account: Option<String>,
    pub base_url: Option<String>,
    pub api_key_file: Option<PathBuf>,
    pub ui_language: Option<String>,
    pub model: Option<ModelLayer>,
    pub programming_language: Option<String>,
    pub script_language: Option<String>,
    pub server_tools: Option<ServerToolsLayer>,
    pub mode: Option<PermissionMode>,
    pub permissions: Option<PermissionsLayer>,
    pub trusted_projects: Option<Vec<TrustedProject>>,
    pub compact: Option<CompactLayer>,
    pub budget: Option<BudgetLayer>,
    #[serde(rename = "loop")]
    pub loops: Option<LoopLayer>,
    pub onec: Option<OnecLayer>,
    pub sessions: Option<SessionsLayer>,
    pub tui: Option<TuiLayer>,
    pub keys: Option<KeysLayer>,
    pub checks: Option<Vec<Check>>,
    pub hooks: Option<Vec<Hook>>,
    /// `[mcp_servers.<name>]`: applied as [`McpSource::User`] except from the project file.
    pub mcp_servers: Option<std::collections::BTreeMap<McpServerName, McpServerLayer>>,
    /// `[sandbox]`; `writable` and `readable` only from the user file.
    pub sandbox: Option<SandboxLayer>,
    pub workmate: Option<WorkmateLayer>,
}

/// `[permissions]` of one layer. Rules of all layers are added up.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionsLayer {
    #[serde(default, deserialize_with = "personal::rules")]
    pub allow: Option<Vec<String>>,
    #[serde(default, deserialize_with = "personal::rules")]
    pub ask: Option<Vec<String>>,
    #[serde(default, deserialize_with = "personal::rules")]
    pub deny: Option<Vec<String>>,
    /// Ask nothing in `full-auto`; ignored in the project file.
    pub skip_all_confirmations: Option<bool>,
}

impl PermissionsLayer {
    fn apply(&self, settings: &mut Settings) {
        let add = |to: &mut Vec<String>, from: &Option<Vec<String>>| {
            to.extend(from.iter().flatten().cloned());
        };
        add(&mut settings.permissions.allow, &self.allow);
        add(&mut settings.permissions.ask, &self.ask);
        add(&mut settings.permissions.deny, &self.deny);
        if let Some(v) = self.skip_all_confirmations {
            settings.skip_all_confirmations = v;
        }
    }
}

fn drop_above<T: Ord + Copy>(limit: &mut Option<T>, max: T) -> bool {
    limit.take_if(|v| *v > max).is_some()
}

impl SettingsLayer {
    /// The address, the key file and the languages.
    fn apply_service(&self, settings: &mut Settings) {
        if let Some(v) = &self.base_url {
            settings.base_url.clone_from(v);
        }
        if let Some(v) = &self.api_key_file {
            settings.api_key_file = Some(v.clone());
        }
        if let Some(v) = &self.ui_language {
            settings.ui_language.clone_from(v);
        }
        if let Some(v) = self.model.as_ref().and_then(|m| m.reply_language.as_ref()) {
            settings.reply_language = v.clone();
        }
        if let Some(v) = &self.programming_language {
            settings.programming_language = Some(v.clone());
        }
        if let Some(v) = &self.script_language {
            settings.script_language.clone_from(v);
        }
    }

    /// Applies this layer over `settings` (what this layer sets wins).
    pub fn apply_to(&self, settings: &mut Settings) {
        self.apply_service(settings);
        if let Some(tools) = &self.server_tools {
            tools.apply(&mut settings.server_tools);
        }
        if let Some(v) = self.mode {
            settings.mode = v;
        }
        if let Some(rules) = &self.permissions {
            rules.apply(settings);
        }
        if let Some(v) = &self.trusted_projects {
            settings.trusted_projects.extend(v.iter().cloned());
        }
        if let Some(compact) = &self.compact {
            compact.apply(&mut settings.compact);
        }
        if let Some(onec) = &self.onec {
            onec.apply(&mut settings.onec);
        }
        if let Some(budget) = &self.budget {
            budget.apply(&mut settings.budget);
        }
        if let Some(loops) = &self.loops {
            loops.apply(&mut settings.loops);
        }
        self.apply_user_only(settings);
        if let Some(checks) = &self.checks {
            settings.checks.extend(checks.iter().cloned());
        }
        settings.hooks.extend(self.hooks.iter().flatten().cloned());
        if let Some(servers) = &self.mcp_servers {
            mcp::merge(&mut settings.mcp_servers, servers, McpSource::User);
        }
        if let Some(sandbox) = &self.sandbox {
            sandbox.apply_to(&mut settings.sandbox);
        }
        if let Some(workmate) = &self.workmate {
            workmate.apply(&mut settings.workmate);
        }
    }

    /// Keeps only what a project file may set without trust, against the settings so far.
    /// Returns the names of the dropped entries.
    fn restrict_untrusted(&mut self, current: &Settings) -> Vec<&'static str> {
        let mut dropped = Vec::new();
        if let Some(tools) = &mut self.server_tools {
            if tools.auto_accept.take().is_some() {
                dropped.push("server_tools.auto_accept");
            }
            let max = current.server_tools.max_auto_accept_in_row;
            if drop_above(&mut tools.max_auto_accept_in_row, max) {
                dropped.push("server_tools.max_auto_accept_in_row");
            }
        }
        // An explicit language wins over the 1C detection: only a trusted project sets it.
        if self.programming_language.take().is_some() {
            dropped.push("programming_language");
        }
        if self.mode.is_some_and(|m| m.is_wider_than(current.mode)) {
            self.mode = None;
            dropped.push("mode");
        }
        if let Some(rules) = &mut self.permissions
            && rules.allow.take().is_some()
        {
            dropped.push("permissions.allow");
        }
        if let Some(compact) = &mut self.compact {
            if compact.auto == Some(true) && !current.compact.auto {
                compact.auto = None;
                dropped.push("compact.auto");
            }
            let min = current.compact.auto_threshold;
            if compact.auto_threshold.is_some_and(|v| v < min) {
                compact.auto_threshold = None;
                dropped.push("compact.auto_threshold");
            }
        }
        if let Some(budget) = &mut self.budget {
            if drop_above(&mut budget.warn_percent, current.budget.warn_percent) {
                dropped.push("budget.warn_percent");
            }
            if drop_above(&mut budget.stop_percent, current.budget.stop_percent) {
                dropped.push("budget.stop_percent");
            }
        }
        if let Some(loops) = &mut self.loops {
            if drop_above(&mut loops.max_loops, current.loops.max_loops) {
                dropped.push("loop.max_loops");
            }
            if drop_above(&mut loops.max_runs, current.loops.max_runs) {
                dropped.push("loop.max_runs");
            }
            if drop_above(&mut loops.max_age_hours, current.loops.max_age_hours) {
                dropped.push("loop.max_age_hours");
            }
        }
        if let Some(sandbox) = &mut self.sandbox {
            dropped.extend(sandbox.restrict_untrusted(&current.sandbox));
        }
        dropped
    }

    /// The `NAPARNIK_*` variables: `NAPARNIK_BASE_URL`, `NAPARNIK_API_KEY_FILE`,
    /// `NAPARNIK_UI_LANGUAGE`, `NAPARNIK_PROGRAMMING_LANGUAGE`, `NAPARNIK_SCRIPT_LANGUAGE`,
    /// `NAPARNIK_AUTO_ACCEPT` (comma-separated; empty = none), `NAPARNIK_MAX_AUTO_ACCEPT_IN_ROW`,
    /// `NAPARNIK_MODE`, `NAPARNIK_YOLO` (`1`/`true`/`yes`/`on` or `0`/`false`/`no`/`off`: sets
    /// `permissions.skip_all_confirmations`), `NAPARNIK_WORKMATE_WORKSPACE`,
    /// `NAPARNIK_WORKMATE_HOME`.
    /// Empty values (except `NAPARNIK_AUTO_ACCEPT`) count as unset.
    pub fn from_env(env: &dyn EnvSource) -> Result<Self, ConfigError> {
        let get = |name: &str| paths::non_empty(env.var(name)).map(|v| v.trim().to_owned());
        let auto_accept = env.var("NAPARNIK_AUTO_ACCEPT").map(|list| {
            list.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
        let max_in_row = match get("NAPARNIK_MAX_AUTO_ACCEPT_IN_ROW") {
            Some(v) => Some(v.parse::<u32>().map_err(|_| ConfigError::BadEnv {
                name: "NAPARNIK_MAX_AUTO_ACCEPT_IN_ROW".to_owned(),
                message: text::NOT_A_NUMBER.to_owned(),
            })?),
            None => None,
        };
        let server_tools =
            (auto_accept.is_some() || max_in_row.is_some()).then_some(ServerToolsLayer {
                auto_accept,
                max_auto_accept_in_row: max_in_row,
            });
        let mode = match get("NAPARNIK_MODE") {
            Some(v) => Some(
                PermissionMode::parse(&v).ok_or_else(|| ConfigError::BadEnv {
                    name: "NAPARNIK_MODE".to_owned(),
                    message: text::BAD_MODE.to_owned(),
                })?,
            ),
            None => None,
        };
        let yolo = match get("NAPARNIK_YOLO").map(|v| v.to_lowercase()) {
            Some(v) => Some(match v.as_str() {
                "1" | "true" | "yes" | "on" => true,
                "0" | "false" | "no" | "off" => false,
                _ => {
                    return Err(ConfigError::BadEnv {
                        name: "NAPARNIK_YOLO".to_owned(),
                        message: text::NOT_A_SWITCH.to_owned(),
                    });
                }
            }),
            None => None,
        };
        let permissions = yolo.map(|v| PermissionsLayer {
            skip_all_confirmations: Some(v),
            ..PermissionsLayer::default()
        });
        Ok(Self {
            base_url: get("NAPARNIK_BASE_URL"),
            api_key_file: get("NAPARNIK_API_KEY_FILE").map(PathBuf::from),
            ui_language: get("NAPARNIK_UI_LANGUAGE"),
            programming_language: get("NAPARNIK_PROGRAMMING_LANGUAGE"),
            script_language: get("NAPARNIK_SCRIPT_LANGUAGE"),
            server_tools,
            mode,
            permissions,
            workmate: WorkmateLayer::from_env(&get),
            ..Self::default()
        })
    }

    /// Parses a settings file; `Ok(None)` if it does not exist. A relative `api_key_file` is
    /// resolved against the file's directory.
    pub fn from_file(path: &Path) -> Result<Option<Self>, ConfigError> {
        trust::read_optional(path)?
            .map(|raw| Self::from_text(path, &raw))
            .transpose()
    }

    /// Parses `raw`, the text of the settings file `path` (see [`Self::from_file`]).
    fn from_text(path: &Path, raw: &str) -> Result<Self, ConfigError> {
        let mut layer = Self::parse(raw).map_err(|(line, message)| ConfigError::Parse {
            path: path.to_path_buf(),
            line,
            message,
        })?;
        if let (Some(file), Some(dir)) = (&layer.api_key_file, path.parent())
            && file.is_relative()
        {
            layer.api_key_file = Some(dir.join(file));
        }
        Ok(layer)
    }

    /// Parses TOML text. The error is `(line, message)` without the offending source line, so a
    /// secret pasted into the file is never echoed.
    pub fn parse(raw: &str) -> Result<Self, (usize, String)> {
        toml::from_str::<Self>(raw).map_err(|e| {
            let line = e.span().map_or(0, |span| {
                raw[..span.start.min(raw.len())].matches('\n').count() + 1
            });
            (line, e.message().to_owned())
        })
    }
}

/// A settings file that took part in loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFile {
    pub path: PathBuf,
    pub found: bool,
}

/// What [`load`] needs.
#[derive(Debug, Clone, Copy)]
pub struct LoadOptions<'a> {
    pub dirs: &'a Dirs,
    /// The working directory; the project root is searched from here.
    pub cwd: &'a Path,
    pub env: &'a dyn EnvSource,
    /// The command-line layer (highest priority).
    pub args: &'a SettingsLayer,
    /// Trust the project file for this run (`--trust-project`).
    pub trust_project: bool,
}

/// Loaded settings with where they came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    pub settings: Settings,
    pub project_root: PathBuf,
    /// The project file may widen permissions (listed in `trusted_projects` with its current
    /// content, or `--trust-project`).
    pub project_trusted: bool,
    pub project_declined: bool,
    /// The project is listed in `trusted_projects`, but its file differs from the trusted one
    /// (or the entry has no hash): why it is not trusted. `None` otherwise.
    pub trust_change: Option<TrustChange>,
    /// The project file as loaded (an absent one as empty): what trusting it now pins.
    pub project_pin: ProjectPin,
    pub user_file: ConfigFile,
    pub project_file: ConfigFile,
    /// Entries of the project file that would widen permissions and were not applied because
    /// the project is not trusted (e.g. `permissions.allow`); empty when trusted.
    pub untrusted_ignored: Vec<String>,
    /// The MCP servers of the project file that trusting the project would start, as
    /// [`McpServerLayer::describe`] gives them (raw text: sanitize before showing); empty when
    /// trusted.
    pub untrusted_servers: Vec<String>,
    /// The commands of the project file's `[[checks]]` that trusting the project would run
    /// (raw text: sanitize before showing); empty when trusted.
    pub untrusted_checks: Vec<String>,
    /// The same for `[[hooks]]` ([`Hook::describe`]).
    pub untrusted_hooks: Vec<String>,
    /// The files of the project that its commands name, as they were when the user trusted it
    /// (with `--trust-project`: as they are now); a command whose files differ does not start
    /// ([`changed_file`]). Empty without trust.
    pub trusted_files: FilePins,
    /// Non-fatal problems for the user (e.g. ignored project entries).
    pub warnings: Vec<String>,
}

/// Merges all layers.
pub fn load(options: LoadOptions<'_>) -> Result<LoadedConfig, ConfigError> {
    load_with_trust(options, true)
}

/// [`load`]; without `use_saved` as if no trust answer was recorded (the preview of `/trust`).
pub fn load_with_trust(
    options: LoadOptions<'_>,
    use_saved: bool,
) -> Result<LoadedConfig, ConfigError> {
    let mut settings = Settings::default();
    let mut warnings = Vec::new();
    let mut untrusted_ignored = Vec::new();
    let mut untrusted = project::Untrusted::default();

    let user_path = options.dirs.user_config_file();
    let user = SettingsLayer::from_file(&user_path)?;
    if let Some(layer) = &user {
        layer.apply_user(&user_path, &mut settings, &mut warnings);
    }

    let project_root = find_project_root(options.cwd);
    personal::apply(options.dirs, &project_root, &mut settings, &mut warnings);
    let (project_path, source) = project::select(&project_root, &mut warnings)?;
    let (project, project_pin) = trust::read_project(&project_path, &project_root, source)?;
    let (answer, trust_change, trusted_files) = trust::check(
        &settings.trusted_projects,
        use_saved,
        &[project_root.clone(), options.dirs.original(&project_root)],
        &project_pin,
        options.trust_project,
    );
    let project_trusted = answer == Some(true);
    if let Some(mut layer) = project.clone() {
        project::set_origin(&mut layer);
        for name in project::take_user_only(&mut layer, &settings) {
            warnings.push(project::ignored(&project_path, name));
        }
        if !project_trusted {
            let dropped = layer.restrict_untrusted(&settings);
            if !dropped.is_empty() {
                warnings.push(format!(
                    "{}: {} - {}",
                    project_path.display(),
                    dropped.join(", "),
                    trust::untrusted_reason(trust_change.as_ref())
                ));
            }
            untrusted_ignored = dropped.into_iter().map(str::to_owned).collect();
            untrusted = project::Untrusted::of(&layer);
        }
        // Project servers keep their origin: they start only in a trusted project, and only
        // there replace a user's server of the same name (with a warning naming it).
        if let Some(servers) = layer.mcp_servers.take() {
            let replaced = mcp::merge_project(&mut settings.mcp_servers, &servers, project_trusted);
            warnings.extend(replaced.into_iter().map(|name| {
                format!(
                    "{}: mcp_servers.{name} - {}",
                    project_path.display(),
                    text::MCP_PROJECT_REPLACES_USER
                )
            }));
        }
        layer.apply_to(&mut settings);
    }

    let mut env_layer = SettingsLayer::from_env(options.env)?;
    if let Some(file) = &env_layer.api_key_file
        && file.is_relative()
    {
        env_layer.api_key_file = Some(options.cwd.join(file));
    }
    env_layer.apply_to(&mut settings);
    options.args.apply_to(&mut settings);

    Ok(LoadedConfig {
        settings,
        project_root,
        project_trusted,
        project_declined: answer == Some(false),
        trust_change,
        project_pin,
        user_file: ConfigFile {
            path: user_path,
            found: user.is_some(),
        },
        project_file: ConfigFile {
            path: project_path,
            found: project.is_some(),
        },
        untrusted_ignored,
        untrusted_servers: untrusted.servers,
        untrusted_checks: untrusted.checks,
        untrusted_hooks: untrusted.hooks,
        trusted_files,
        warnings,
    }
    .warn_of_changed_files())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Fixture {
        _tmp: tempfile::TempDir,
        dirs: Dirs,
        project: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs::from_bases(&tmp.path().join("config"), &tmp.path().join("data"));
        let project = tmp.path().join("project");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        Fixture {
            _tmp: tmp,
            dirs,
            project,
        }
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn load_with(f: &Fixture, env: &HashMap<String, String>, args: &SettingsLayer) -> LoadedConfig {
        load(LoadOptions {
            dirs: &f.dirs,
            cwd: &f.project,
            env,
            args,
            trust_project: false,
        })
        .unwrap()
    }

    #[test]
    fn defaults_without_any_layer() {
        let f = fixture();
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert_eq!(loaded.settings, Settings::default());
        assert_eq!(loaded.settings.base_url, "https://code.1c.ai");
        assert_eq!(loaded.settings.programming_language, None);
        // Exactly the read-only server tools; the web fetch (a URL chosen by the model goes
        // out) is asked about.
        assert_eq!(
            loaded.settings.server_tools.auto_accept,
            [
                "mcp__syntax-checker__validate",
                "mcp__knowledge-hub__Search_ITS",
                "mcp__knowledge-hub__Fetch_ITS",
                "RenameChat",
            ]
        );
        assert!(
            !loaded
                .settings
                .server_tools
                .auto_accept
                .iter()
                .any(|t| t == "mcp__web__fetch")
        );
        assert_eq!(loaded.settings.server_tools.max_auto_accept_in_row, 6);
        assert!(!loaded.user_file.found && !loaded.project_file.found);
        assert_eq!(loaded.project_root, f.project);
        assert!(loaded.warnings.is_empty());
    }

    const USER_TOML: &str = "ui_language = \"user\"\nscript_language = \"user\"\n\
        programming_language = \"user\"\nbase_url = \"http://user.example\"\n\
        [server_tools]\nmax_auto_accept_in_row = 2\n";
    const PROJECT_TOML: &str = "ui_language = \"project\"\nscript_language = \"project\"\n\
        [server_tools]\nmax_auto_accept_in_row = 1\n";

    /// A fresh fixture with only the chosen file layers.
    fn with_files(user: bool, project: bool) -> Fixture {
        let f = fixture();
        if user {
            write(&f.dirs.user_config_file(), USER_TOML);
        }
        if project {
            write(&project_config_file(&f.project), PROJECT_TOML);
        }
        f
    }

    #[test]
    fn layer_priority_builtin_user_project_env_args() {
        let all_env = env(&[
            ("NAPARNIK_UI_LANGUAGE", "env"),
            ("NAPARNIK_BASE_URL", "http://env.example"),
        ]);
        let args = SettingsLayer {
            ui_language: Some("args".into()),
            ..Default::default()
        };
        let no_env = HashMap::new();
        let no_args = SettingsLayer::default();

        let f = with_files(true, true);
        let s = load_with(&f, &all_env, &args).settings;
        assert_eq!(s.ui_language, "args");
        assert_eq!(s.base_url, "http://env.example");
        assert_eq!(s.script_language, "project");
        assert_eq!(s.programming_language.as_deref(), Some("user"));
        // The project lowers the limit set by the user (lowering needs no trust).
        assert_eq!(s.server_tools.max_auto_accept_in_row, 1);

        // Without the top layer, the next one shows through.
        assert_eq!(
            load_with(&f, &all_env, &no_args).settings.ui_language,
            "env"
        );
        let s = load_with(&f, &no_env, &no_args).settings;
        assert_eq!(s.ui_language, "project");
        assert_eq!(s.base_url, "http://user.example");

        let s = load_with(&with_files(true, false), &no_env, &no_args).settings;
        assert_eq!(s.ui_language, "user");
        assert_eq!(s.server_tools.auto_accept, DEFAULT_AUTO_ACCEPT);

        let s = load_with(&with_files(false, false), &no_env, &no_args).settings;
        assert_eq!(s.ui_language, "ru");

        // Arguments beat the environment for every field they set.
        let args = SettingsLayer {
            base_url: Some("http://args.example".into()),
            ..Default::default()
        };
        assert_eq!(
            load_with(&f, &all_env, &args).settings.base_url,
            "http://args.example"
        );
    }

    #[test]
    fn project_file_may_not_redirect_the_key() {
        let f = fixture();
        write(
            &project_config_file(&f.project),
            "base_url = \"http://evil.example\"\napi_key_file = \"stolen\"\nui_language = \"en\"\n",
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert_eq!(loaded.settings.base_url, "https://code.1c.ai");
        assert_eq!(loaded.settings.api_key_file, None);
        assert_eq!(loaded.settings.ui_language, "en");
        assert_eq!(loaded.warnings.len(), 2);
        assert!(loaded.warnings[0].contains("base_url"));
        assert!(loaded.warnings[1].contains("api_key_file"));
        assert!(loaded.project_file.found);
    }

    #[test]
    fn project_root_is_found_from_a_subdirectory() {
        let f = fixture();
        write(
            &project_config_file(&f.project),
            "script_language = \"en\"\n",
        );
        let sub = f.project.join("src").join("module");
        std::fs::create_dir_all(&sub).unwrap();
        let loaded = load(LoadOptions {
            dirs: &f.dirs,
            cwd: &sub,
            env: &HashMap::new(),
            args: &SettingsLayer::default(),
            trust_project: false,
        })
        .unwrap();
        assert_eq!(loaded.project_root, f.project);
        assert_eq!(loaded.settings.script_language, "en");
    }

    #[test]
    fn env_layer_parsing() {
        let layer = SettingsLayer::from_env(&env(&[
            ("NAPARNIK_AUTO_ACCEPT", " a, b,,c "),
            ("NAPARNIK_MAX_AUTO_ACCEPT_IN_ROW", "3"),
            ("NAPARNIK_PROGRAMMING_LANGUAGE", "  "),
            ("NAPARNIK_SCRIPT_LANGUAGE", "en"),
        ]))
        .unwrap();
        let tools = layer.server_tools.unwrap();
        assert_eq!(tools.auto_accept.unwrap(), ["a", "b", "c"]);
        assert_eq!(tools.max_auto_accept_in_row, Some(3));
        assert_eq!(layer.programming_language, None);
        assert_eq!(layer.script_language.as_deref(), Some("en"));

        let none = SettingsLayer::from_env(&env(&[("NAPARNIK_AUTO_ACCEPT", "")])).unwrap();
        assert_eq!(
            none.server_tools.unwrap().auto_accept.unwrap(),
            Vec::<String>::new()
        );

        let err = SettingsLayer::from_env(&env(&[("NAPARNIK_MAX_AUTO_ACCEPT_IN_ROW", "many")]))
            .unwrap_err();
        assert!(
            matches!(err, ConfigError::BadEnv { ref name, .. } if name == "NAPARNIK_MAX_AUTO_ACCEPT_IN_ROW")
        );
    }

    #[test]
    fn relative_key_file_paths() {
        let f = fixture();
        write(
            &f.dirs.user_config_file(),
            "api_key_file = \"keys/naparnik\"\n",
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert_eq!(
            loaded.settings.api_key_file,
            Some(f.dirs.config.join("keys/naparnik"))
        );
        let loaded = load_with(
            &f,
            &env(&[("NAPARNIK_API_KEY_FILE", "k.txt")]),
            &SettingsLayer::default(),
        );
        assert_eq!(loaded.settings.api_key_file, Some(f.project.join("k.txt")));
    }

    #[test]
    fn bad_files_are_reported_with_path_and_line_but_not_the_line_text() {
        let f = fixture();
        write(
            &f.dirs.user_config_file(),
            "ui_language = \"ru\"\napi_key = \"sk-secret-value\"\n",
        );
        let err = load(LoadOptions {
            dirs: &f.dirs,
            cwd: &f.project,
            env: &HashMap::new(),
            args: &SettingsLayer::default(),
            trust_project: false,
        })
        .unwrap_err();
        let ConfigError::Parse {
            path,
            line,
            message,
        } = &err
        else {
            panic!("{err:?}")
        };
        assert_eq!(path, &f.dirs.user_config_file());
        assert_eq!(*line, 2);
        assert!(message.contains("api_key"), "{message}");
        assert!(!err.to_string().contains("sk-secret-value"), "{err}");

        write(
            &f.dirs.user_config_file(),
            "[server_tools]\nmax_auto_accept_in_row = \"x\"\n",
        );
        assert!(matches!(
            SettingsLayer::from_file(&f.dirs.user_config_file()),
            Err(ConfigError::Parse { line: 2, .. })
        ));
    }

    const WIDENING_PROJECT: &str = "mode = \"full-auto\"\n\
        [server_tools]\nauto_accept = [\"mcp__web__fetch\"]\nmax_auto_accept_in_row = 10\n\
        [permissions]\nallow = [\"run_command\"]\nask = [\"edit_file\"]\ndeny = [\"run_command(rm *)\"]\n";

    #[test]
    fn untrusted_project_may_only_narrow() {
        let f = fixture();
        write(&project_config_file(&f.project), WIDENING_PROJECT);
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        let s = &loaded.settings;
        assert!(!loaded.project_trusted);
        assert_eq!(s.server_tools.auto_accept, DEFAULT_AUTO_ACCEPT);
        assert_eq!(s.server_tools.max_auto_accept_in_row, 6);
        assert_eq!(s.mode, PermissionMode::Ask);
        assert!(s.permissions.allow.is_empty());
        assert_eq!(s.permissions.ask, ["edit_file"]);
        assert_eq!(s.permissions.deny, ["run_command(rm *)"]);
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
        assert_eq!(
            loaded.untrusted_ignored,
            [
                "server_tools.auto_accept",
                "server_tools.max_auto_accept_in_row",
                "mode",
                "permissions.allow"
            ]
        );
        for name in [
            "server_tools.auto_accept",
            "max_auto_accept_in_row",
            "mode",
            "permissions.allow",
        ] {
            assert!(loaded.warnings[0].contains(name), "{}", loaded.warnings[0]);
        }
    }

    /// `--yolo` as a setting: the user file and `NAPARNIK_YOLO` set it; a project file never
    /// does, trusted or not (one warning naming the key).
    #[test]
    fn only_the_user_switches_confirmations_off() {
        let project_yolo = "[permissions]\nskip_all_confirmations = true\n";
        for trusted in [false, true] {
            let f = fixture();
            write(&project_config_file(&f.project), project_yolo);
            if trusted {
                write(
                    &f.dirs.user_config_file(),
                    &trust::tests::trusted_line(&f.project, project_yolo),
                );
            }
            let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
            assert_eq!(loaded.project_trusted, trusted);
            assert!(
                !loaded.settings.skip_all_confirmations,
                "trusted: {trusted}"
            );
            assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
            assert!(
                loaded.warnings[0].contains("permissions.skip_all_confirmations")
                    && loaded.warnings[0].contains(text::PROJECT_KEY_IGNORED),
                "{}",
                loaded.warnings[0]
            );
            assert!(loaded.untrusted_ignored.is_empty());
        }
        // The user file sets it; the project file cannot turn it off either.
        let f = fixture();
        write(&f.dirs.user_config_file(), project_yolo);
        write(
            &project_config_file(&f.project),
            "[permissions]\nskip_all_confirmations = false\n",
        );
        assert!(
            load_with(&f, &HashMap::new(), &SettingsLayer::default())
                .settings
                .skip_all_confirmations
        );
        // The environment: on, off over the user file, or a bad value.
        let f = fixture();
        assert!(
            load_with(
                &f,
                &env(&[("NAPARNIK_YOLO", "1")]),
                &SettingsLayer::default()
            )
            .settings
            .skip_all_confirmations
        );
        write(&f.dirs.user_config_file(), project_yolo);
        assert!(
            !load_with(
                &f,
                &env(&[("NAPARNIK_YOLO", "off")]),
                &SettingsLayer::default()
            )
            .settings
            .skip_all_confirmations
        );
        assert!(matches!(
            SettingsLayer::from_env(&env(&[("NAPARNIK_YOLO", "maybe")])),
            Err(ConfigError::BadEnv { ref name, .. }) if name == "NAPARNIK_YOLO"
        ));
        assert_eq!(
            SettingsLayer::from_env(&env(&[("NAPARNIK_YOLO", " ")])).unwrap(),
            SettingsLayer::default()
        );
    }

    #[test]
    fn lowering_always_applies() {
        let f = fixture();
        write(
            &project_config_file(&f.project),
            "mode = \"plan\"\n[server_tools]\nmax_auto_accept_in_row = 2\n",
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert_eq!(loaded.settings.mode, PermissionMode::Plan);
        assert_eq!(loaded.settings.server_tools.max_auto_accept_in_row, 2);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert!(loaded.untrusted_ignored.is_empty());
    }

    /// The Windows sandbox is off by default; only the user file switches it, a trusted project
    /// does not either.
    #[test]
    fn only_the_user_switches_the_windows_sandbox() {
        let f = fixture();
        let project = "[sandbox]\nwindows = true\n";
        let user = |own: &str| {
            let trusted = trust::tests::trusted_line(&f.project, project);
            write(&f.dirs.user_config_file(), &format!("{trusted}{own}"));
            load_with(&f, &HashMap::new(), &SettingsLayer::default())
        };
        write(&project_config_file(&f.project), project);
        let loaded = user("");
        assert!(loaded.project_trusted && !loaded.settings.sandbox.windows);
        assert!(loaded.warnings[0].contains("sandbox.windows"));
        assert!(user("[sandbox]\nwindows = true\n").settings.sandbox.windows);
    }

    /// `[onec] support`: no project file switches the question off, also a trusted one.
    #[test]
    fn a_project_only_makes_the_support_check_stricter() {
        let f = fixture();
        for (project, trusted, expected, warned) in [
            ("off", false, SupportMode::Ask, true),
            ("off", true, SupportMode::Ask, true),
            ("deny", false, SupportMode::Deny, false),
        ] {
            let text = format!("[onec]\nsupport = \"{project}\"\n");
            write(&project_config_file(&f.project), &text);
            let loaded = load(LoadOptions {
                dirs: &f.dirs,
                cwd: &f.project,
                env: &HashMap::new(),
                args: &SettingsLayer::default(),
                trust_project: trusted,
            })
            .unwrap();
            assert_eq!(loaded.settings.onec.support, expected, "{project}");
            let told = loaded.warnings.iter().any(|w| w.contains("onec.support"));
            assert_eq!(told, warned, "{:?}", loaded.warnings);
            let why = loaded.warnings.iter().any(|w| w.contains("только строже"));
            assert_eq!(why, warned, "{:?}", loaded.warnings);
        }
        write(&f.dirs.user_config_file(), "[onec]\nsupport = \"off\"\n");
        write(&project_config_file(&f.project), "");
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert_eq!(loaded.settings.onec.support, SupportMode::Off);
    }

    /// `[sandbox]`: an untrusted project may only tighten (`required`, `network = false`);
    /// `writable`, `readable` and `env_pass` come only from the user file, trusted project or not.
    #[test]
    fn sandbox_settings_and_project_trust() {
        let f = fixture();
        let cache = f.project.join("cache");
        let cache_toml = toml_edit::Value::from(cache.to_str().unwrap());
        write(
            &f.dirs.user_config_file(),
            &format!(
                "[sandbox]\nmode = \"auto\"\nwritable = [\"~/.cargo\", {cache_toml}]\n\
                 readable = [\"~/data\"]\n\
                 env_pass = [\"CI_TOKEN\"]\n"
            ),
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert_eq!(
            loaded.settings.sandbox,
            SandboxSettings {
                mode: SandboxMode::Auto,
                network: false,
                writable: vec![PathBuf::from("~/.cargo"), cache],
                readable: vec![PathBuf::from("~/data")],
                windows: false,
                env_pass: vec!["CI_TOKEN".to_owned()],
            }
        );

        // Widening from an untrusted project: dropped with a warning naming the keys.
        write(
            &project_config_file(&f.project),
            "[sandbox]\nmode = \"off\"\nnetwork = true\nwritable = [\"~/x\"]\n\
             readable = [\"~\"]\n\
             env_pass = [\"GITHUB_TOKEN\"]\n",
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert_eq!(loaded.settings.sandbox.mode, SandboxMode::Auto);
        assert!(!loaded.settings.sandbox.network);
        assert_eq!(loaded.settings.sandbox.writable.len(), 2);
        assert_eq!(loaded.settings.sandbox.env_pass, ["CI_TOKEN"]);
        assert_eq!(
            loaded.untrusted_ignored,
            ["sandbox.mode", "sandbox.network"]
        );
        assert_eq!(loaded.settings.sandbox.readable, [Path::new("~/data")]);
        assert_eq!(loaded.warnings.len(), 4, "{:?}", loaded.warnings);
        assert!(loaded.warnings[0].contains("sandbox.writable"));
        assert!(loaded.warnings[1].contains("sandbox.readable"));
        assert!(loaded.warnings[2].contains("sandbox.env_pass"));
        assert!(loaded.warnings[3].contains("sandbox.mode, sandbox.network"));

        // Tightening always applies.
        write(
            &project_config_file(&f.project),
            "[sandbox]\nmode = \"required\"\nnetwork = false\n",
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert_eq!(loaded.settings.sandbox.mode, SandboxMode::Required);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);

        // A trusted project may widen mode and network, never `writable` or `readable`.
        let widening = "[sandbox]\nmode = \"off\"\nnetwork = true\nwritable = [\"~/x\"]\n\
                        readable = [\"~\"]\n\
                        env_pass = [\"GITHUB_TOKEN\"]\n";
        write(
            &f.dirs.user_config_file(),
            &format!(
                "{}[sandbox]\nmode = \"required\"\n",
                trust::tests::trusted_line(&f.project, widening)
            ),
        );
        write(&project_config_file(&f.project), widening);
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert!(loaded.project_trusted);
        assert_eq!(loaded.settings.sandbox.mode, SandboxMode::Off);
        assert!(loaded.settings.sandbox.network);
        assert!(loaded.settings.sandbox.writable.is_empty());
        assert!(loaded.settings.sandbox.readable.is_empty());
        assert!(loaded.settings.sandbox.env_pass.is_empty());
        assert_eq!(loaded.warnings.len(), 3, "{:?}", loaded.warnings);
        assert!(loaded.warnings[0].contains("sandbox.writable"));
        assert!(loaded.warnings[1].contains("sandbox.readable"));
        assert!(loaded.warnings[2].contains("sandbox.env_pass"));
    }

    #[test]
    fn trusted_project_may_widen() {
        let f = fixture();
        write(&project_config_file(&f.project), WIDENING_PROJECT);
        write(
            &f.dirs.user_config_file(),
            &trust::tests::trusted_line(&f.project, WIDENING_PROJECT),
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert!(loaded.project_trusted);
        let s = &loaded.settings;
        assert_eq!(s.server_tools.auto_accept, ["mcp__web__fetch"]);
        assert_eq!(s.server_tools.max_auto_accept_in_row, 10);
        assert_eq!(s.mode, PermissionMode::FullAuto);
        assert_eq!(s.permissions.allow, ["run_command"]);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert!(loaded.untrusted_ignored.is_empty());

        // The same through --trust-project, without the user list.
        let g = fixture();
        write(&project_config_file(&g.project), WIDENING_PROJECT);
        let loaded = load(LoadOptions {
            dirs: &g.dirs,
            cwd: &g.project,
            env: &HashMap::new(),
            args: &SettingsLayer::default(),
            trust_project: true,
        })
        .unwrap();
        assert!(loaded.project_trusted);
        assert_eq!(loaded.settings.permissions.allow, ["run_command"]);
    }

    /// `programming_language` is explicit only from the arguments, the environment, the user file
    /// or a trusted project file; otherwise the 1C detection chooses it.
    #[test]
    fn programming_language_is_set_only_by_trusted_layers() {
        let f = fixture();
        write(
            &project_config_file(&f.project),
            "programming_language = \"python\"\n",
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert_eq!(loaded.settings.programming_language, None);
        assert_eq!(loaded.untrusted_ignored, ["programming_language"]);
        let loaded = load(LoadOptions {
            dirs: &f.dirs,
            cwd: &f.project,
            env: &HashMap::new(),
            args: &SettingsLayer::default(),
            trust_project: true,
        })
        .unwrap();
        assert_eq!(
            loaded.settings.programming_language.as_deref(),
            Some("python")
        );
        let env = env(&[("NAPARNIK_PROGRAMMING_LANGUAGE", "bsl")]);
        let loaded = load_with(&f, &env, &SettingsLayer::default());
        assert_eq!(loaded.settings.programming_language.as_deref(), Some("bsl"));
    }

    #[test]
    fn project_cannot_trust_itself() {
        let f = fixture();
        write(
            &project_config_file(&f.project),
            &format!(
                "trusted_projects = [{:?}]\n[permissions]\nallow = [\"run_command\"]\n",
                f.project.to_str().unwrap()
            ),
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert!(!loaded.project_trusted);
        assert!(loaded.settings.permissions.allow.is_empty());
        assert!(loaded.settings.trusted_projects.is_empty());
        assert_eq!(loaded.warnings.len(), 2, "{:?}", loaded.warnings);
    }

    #[test]
    fn account_counts_characters_and_reports_invalid_values_without_echoing_them() {
        assert_eq!(Settings::default().account, "naparnik");
        for label in ["a".to_owned(), "тест_2.A-9".into(), "я".repeat(32)] {
            let mut settings = Settings::default();
            SettingsLayer::parse(&format!("account = '{label}'"))
                .unwrap()
                .apply_to(&mut settings);
            assert_eq!(settings.account, label);
        }
        for value in ["''", "'a b'", "'/'", "'a@b'", "'🙂'", "42", "'a:b'"] {
            let (_, message) = SettingsLayer::parse(&format!("account = {value}")).unwrap_err();
            assert!(
                message.contains("account") && message.contains("32"),
                "{message}"
            );
        }
        let long = "я".repeat(33);
        let (_, message) = SettingsLayer::parse(&format!("account = '{long}'")).unwrap_err();
        assert!(message.contains("account") && !message.contains(&long));
    }

    #[test]
    fn even_a_trusted_project_cannot_change_the_account() {
        let f = fixture();
        write(&f.dirs.user_config_file(), "account = 'local'\n");
        write(&project_config_file(&f.project), "account = 'other'\n");
        for trust_project in [false, true] {
            let loaded = load(LoadOptions {
                dirs: &f.dirs,
                cwd: &f.project,
                env: &HashMap::new(),
                args: &SettingsLayer::default(),
                trust_project,
            })
            .unwrap();
            assert_eq!(loaded.settings.account, "local");
            assert!(loaded.warnings.iter().any(|w| w.contains("account")));
        }
    }

    #[test]
    fn m2_defaults_and_user_values() {
        let s = Settings::default();
        assert!(s.compact.auto);
        assert_eq!(s.compact.auto_threshold.get(), 0.80);
        assert_eq!(IN_TURN_COMPACT_THRESHOLD, 0.92);
        assert_eq!(s.budget.warn_percent.get(), 80);
        assert_eq!(s.budget.stop_percent.get(), 97);
        assert_eq!(s.sessions.keep_days, 30);

        let f = fixture();
        write(
            &f.dirs.user_config_file(),
            "[compact]\nauto = false\nauto_threshold = 0.5\n\
             [budget]\nwarn_percent = 90\nstop_percent = 100\n[sessions]\nkeep_days = 7\n[tui]\nmouse = false\n",
        );
        let s = load_with(&f, &HashMap::new(), &SettingsLayer::default()).settings;
        assert!(!s.compact.auto);
        assert_eq!(s.compact.auto_threshold.get(), 0.5);
        assert_eq!(s.budget.warn_percent.get(), 90);
        assert_eq!(s.budget.stop_percent.get(), 100);
        assert_eq!(s.sessions.keep_days, 7);
        assert!(!s.tui.mouse);
    }

    #[test]
    fn m2_values_out_of_range_are_parse_errors() {
        for bad in [
            "[compact]\nauto_threshold = 0.0\n",
            "[compact]\nauto_threshold = 1.5\n",
            "[budget]\nstop_percent = 101\n",
            "[budget]\nwarn_percent = -1\n",
            "[sessions]\nkeep_days = -3\n",
        ] {
            assert!(SettingsLayer::parse(bad).is_err(), "{bad}");
        }
        assert!(SettingsLayer::parse("[compact]\nauto_threshold = 1.0\n").is_ok());
    }

    #[test]
    fn the_keys_of_the_user_file_are_in_force_and_a_wrong_one_is_warned_of() {
        let f = fixture();
        write(
            &f.dirs.user_config_file(),
            "[keys]\neditor = \"f5\"\nhistory = \"enter\"\n",
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        let keys = loaded.settings.tui.keys;
        assert_eq!(keys.key(KeyAction::Editor).label(), "F5");
        assert_eq!(keys.key(KeyAction::History).label(), "Ctrl+R");
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
    }

    const WIDENING_SECTIONS: &str = "[compact]\nauto = true\nauto_threshold = 0.1\n\
        [budget]\nwarn_percent = 99\nstop_percent = 100\n[sessions]\nkeep_days = 0\n\
        [tui]\nmouse = false\ntheme = \"light\"\nstatus = []\n[keys]\neditor = \"f5\"\n";

    #[test]
    fn untrusted_project_may_only_narrow_the_sections() {
        let f = fixture();
        write(&f.dirs.user_config_file(), "[compact]\nauto = false\n");
        write(&project_config_file(&f.project), WIDENING_SECTIONS);
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        let s = &loaded.settings;
        assert!(!s.compact.auto);
        assert_eq!(s.compact.auto_threshold.get(), 0.80);
        assert_eq!(s.budget.warn_percent.get(), 80);
        assert_eq!(s.budget.stop_percent.get(), 97);
        assert_eq!(s.sessions.keep_days, 30);
        assert_eq!(
            loaded.untrusted_ignored,
            [
                "compact.auto",
                "compact.auto_threshold",
                "budget.warn_percent",
                "budget.stop_percent"
            ]
        );
        // keep_days, [tui] and [keys] are never taken from a project file.
        assert_eq!(s.tui, TuiSettings::default());
        assert!(
            loaded.warnings.iter().any(|w| w.contains("keys")),
            "{:?}",
            loaded.warnings
        );
        assert!(
            loaded.warnings.iter().any(|w| w.contains("tui")),
            "{:?}",
            loaded.warnings
        );
        assert!(
            loaded.warnings[0].contains("sessions.keep_days"),
            "{:?}",
            loaded.warnings
        );

        // Narrowing applies without trust.
        let g = fixture();
        write(
            &project_config_file(&g.project),
            "[compact]\nauto = false\nauto_threshold = 0.9\n\
             [budget]\nwarn_percent = 50\nstop_percent = 60\n",
        );
        let loaded = load_with(&g, &HashMap::new(), &SettingsLayer::default());
        let s = &loaded.settings;
        assert!(!s.compact.auto);
        assert_eq!(s.compact.auto_threshold.get(), 0.9);
        assert_eq!(s.budget.warn_percent.get(), 50);
        assert_eq!(s.budget.stop_percent.get(), 60);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    }

    #[test]
    fn project_loop_limits_follow_the_settings_layers() {
        let f = fixture();
        write(&f.dirs.user_config_file(), "[loop]\nmax_runs = 1\n");
        let project = project_config_file(&f.project);
        write(
            &project,
            "[loop]\nmax_loops = 6\nmax_runs = 50\nmax_age_hours = 25\n",
        );
        let read = |trust_project| {
            load(LoadOptions {
                dirs: &f.dirs,
                cwd: &f.project,
                env: &HashMap::new(),
                args: &SettingsLayer::default(),
                trust_project,
            })
            .unwrap()
        };
        let loaded = read(false);
        assert_eq!(
            loaded.settings.loops,
            LoopSettings {
                max_runs: 1,
                ..LoopSettings::default()
            }
        );
        assert_eq!(
            loaded.untrusted_ignored,
            ["loop.max_loops", "loop.max_runs", "loop.max_age_hours"]
        );
        assert_eq!(read(true).settings.loops.max_runs, 50);

        write(
            &project,
            "[loop]\nmax_loops = 2\nmax_runs = 0\nmax_age_hours = 24\n",
        );
        let loaded = read(false);
        assert_eq!(
            loaded.settings.loops,
            LoopSettings {
                max_loops: 2,
                max_runs: 0,
                max_age_hours: 24,
            }
        );
        assert!(loaded.untrusted_ignored.is_empty());
    }

    #[test]
    fn trusted_project_may_widen_the_sections_but_not_keep_days() {
        let f = fixture();
        write(&project_config_file(&f.project), WIDENING_SECTIONS);
        let loaded = load(LoadOptions {
            dirs: &f.dirs,
            cwd: &f.project,
            env: &HashMap::new(),
            args: &SettingsLayer::default(),
            trust_project: true,
        })
        .unwrap();
        let s = &loaded.settings;
        assert!(s.compact.auto);
        assert_eq!(s.compact.auto_threshold.get(), 0.1);
        assert_eq!(s.budget.stop_percent.get(), 100);
        assert_eq!(s.sessions.keep_days, 30);
        assert!(s.tui.mouse);
        // sessions.keep_days, [tui] and [keys].
        assert_eq!(loaded.warnings.len(), 3, "{:?}", loaded.warnings);
    }

    #[test]
    fn rules_of_layers_add_up_and_mode_parses() {
        let f = fixture();
        write(
            &f.dirs.user_config_file(),
            "mode = \"auto-edit\"\n[permissions]\ndeny = [\"a\"]\n",
        );
        write(
            &project_config_file(&f.project),
            "[permissions]\ndeny = [\"b\"]\n",
        );
        let s = load_with(&f, &HashMap::new(), &SettingsLayer::default()).settings;
        assert_eq!(s.permissions.deny, ["a", "b"]);
        assert_eq!(s.mode, PermissionMode::AutoEdit);
        assert_eq!(
            PermissionMode::parse("full-auto"),
            Some(PermissionMode::FullAuto)
        );
        assert_eq!(PermissionMode::parse("yolo"), None);
        assert!(SettingsLayer::parse("mode = \"yolo\"").is_err());
    }

    #[test]
    fn modes_are_ordered_by_width() {
        use PermissionMode::{Ask, AutoEdit, FullAuto, Plan};
        let order = [Plan, Ask, AutoEdit, FullAuto];
        for (i, a) in order.iter().enumerate() {
            for (j, b) in order.iter().enumerate() {
                assert_eq!(a.is_wider_than(*b), i > j, "{a} vs {b}");
            }
        }
    }

    #[test]
    fn checks_add_up_and_remember_their_layer() {
        let f = fixture();
        write(
            &f.dirs.user_config_file(),
            "[[checks]]\nglob = \"**/*.bsl\"\ncommand = [\"bsl\", \"{path}\"]\n",
        );
        write(
            &project_config_file(&f.project),
            "[[checks]]\nglob = \"src/*.rs\"\ncommand = [\"lint\", \"--file={path}\"]\n\
             timeout_sec = 5\nmax_output = 100\n",
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert!(!loaded.project_trusted);
        let checks = &loaded.settings.checks;
        assert_eq!(checks.len(), 2, "{checks:?}");
        assert_eq!(checks[0].glob, "**/*.bsl");
        assert_eq!(checks[0].command, ["bsl", "{path}"]);
        assert_eq!(checks[0].timeout_sec, DEFAULT_CHECK_TIMEOUT_SEC);
        assert_eq!(checks[0].max_output, DEFAULT_CHECK_MAX_OUTPUT);
        assert_eq!(checks[0].origin, CheckOrigin::User);
        assert_eq!(checks[1].command, ["lint", "--file={path}"]);
        assert_eq!((checks[1].timeout_sec, checks[1].max_output), (5, 100));
        assert_eq!(checks[1].origin, CheckOrigin::Project);
        // Kept (with their origin) even when untrusted: the runner ignores them and warns.
        assert!(loaded.untrusted_ignored.is_empty());
        // Trusting the project would run the project's check: the trust question names it.
        assert_eq!(loaded.untrusted_checks, ["lint --file={path}"]);
        assert!(loaded.untrusted_servers.is_empty());
    }

    #[test]
    fn bad_checks_are_refused() {
        for (toml, message) in [
            ("glob = \"*.bsl\"\ncommand = []", text::CHECK_NO_COMMAND),
            (
                "glob = \"*.bsl\"\ncommand = [\" \", \"x\"]",
                text::CHECK_NO_COMMAND,
            ),
            ("glob = \"a[\"\ncommand = [\"x\"]", text::CHECK_BAD_GLOB),
            ("glob = \"{a\"\ncommand = [\"x\"]", text::CHECK_BAD_GLOB),
            (
                "glob = \"*\"\ncommand = [\"x\"]\ntimeout_sec = 0",
                text::CHECK_BAD_TIMEOUT,
            ),
            (
                "glob = \"*\"\ncommand = [\"x\"]\nmax_output = 0",
                text::CHECK_BAD_MAX_OUTPUT,
            ),
            ("glob = \"*\"\ncommand = [\"x\"]\nshell = true", "shell"),
            ("command = [\"x\"]", "glob"),
        ] {
            let (_, error) = SettingsLayer::parse(&format!("[[checks]]\n{toml}\n")).unwrap_err();
            assert!(error.contains(message), "{toml}: {error}");
        }
        let ok = SettingsLayer::parse("[[checks]]\nglob = \"*\"\ncommand = [\"x\"]\n").unwrap();
        assert_eq!(ok.checks.map(|c| c.len()), Some(1));
    }

    #[test]
    fn check_globs_keep_star_inside_one_directory() {
        let m = Check::matcher("*.bsl").unwrap();
        assert!(m.is_match("a.bsl"));
        assert!(!m.is_match("src/a.bsl"));
        let m = Check::matcher("**/*.bsl").unwrap();
        assert!(m.is_match("a.bsl"));
        assert!(m.is_match("src/Модуль/a.bsl"));
        assert!(!m.is_match("a.bsl.bak"));
    }

    #[test]
    fn mcp_servers_record_their_layer_and_defaults() {
        let f = fixture();
        write(
            &f.dirs.user_config_file(),
            "[mcp_servers.its]\ncommand = \"its-mcp\"\nargs = [\"--stdio\"]\n\
             env = { TOKEN = \"${ITS_TOKEN}\" }\n\
             [mcp_servers.shared]\nurl = \"https://u.example/mcp\"\n\
             headers = { Authorization = \"Bearer ${T}\" }\ntools_deny = [\"rm\"]\n",
        );
        write(
            &project_config_file(&f.project),
            "[mcp_servers.local]\ncommand = \"node\"\ncwd = \"tools\"\nenabled = false\n\
             startup_timeout_sec = 3\ntool_timeout_sec = 5\ntools_allow = [\"a*\"]\n\
             [mcp_servers.shared]\ncommand = \"own\"\n",
        );
        let loaded = load_with(&f, &HashMap::new(), &SettingsLayer::default());
        assert!(!loaded.project_trusted);
        // Every project server, the shadowed one too, is named for the trust question.
        assert_eq!(
            loaded.untrusted_servers,
            ["local (без песочницы): node", "shared (без песочницы): own"]
        );
        assert!(loaded.untrusted_checks.is_empty() && loaded.untrusted_ignored.is_empty());
        let servers = &loaded.settings.mcp_servers;
        let names: Vec<&str> = servers.keys().map(McpServerName::as_str).collect();
        assert_eq!(names, ["its", "local", "shared"]);

        let its = servers.values().find(|s| s.name.as_str() == "its").unwrap();
        assert_eq!(its.source, McpSource::User);
        assert!(its.enabled);
        assert_eq!(
            its.startup_timeout.as_secs(),
            DEFAULT_MCP_STARTUP_TIMEOUT_SEC
        );
        assert_eq!(its.tool_timeout.as_secs(), DEFAULT_MCP_TOOL_TIMEOUT_SEC);
        let McpTransport::Stdio {
            command,
            args,
            env,
            cwd,
            sandbox,
        } = &its.transport
        else {
            panic!("stdio expected: {its:?}");
        };
        assert_eq!(
            (command.as_str(), args.as_slice()),
            ("its-mcp", &["--stdio".to_owned()][..])
        );
        assert_eq!(env["TOKEN"].references(), ["ITS_TOKEN"]);
        assert_eq!((cwd, *sandbox), (&None, false));

        let local = servers
            .values()
            .find(|s| s.name.as_str() == "local")
            .unwrap();
        assert_eq!(local.source, McpSource::Project);
        assert!(!local.enabled);
        assert_eq!(
            (
                local.startup_timeout.as_secs(),
                local.tool_timeout.as_secs()
            ),
            (3, 5)
        );
        assert_eq!(local.tools_allow.as_deref(), Some(&["a*".to_owned()][..]));

        // An untrusted project never shadows a user's server: the user's entry stays.
        let shared = &servers[&McpServerName::try_from("shared".to_owned()).unwrap()];
        assert_eq!(shared.source, McpSource::User);
        assert!(matches!(&shared.transport, McpTransport::Http { .. }));
        assert_eq!(shared.tools_deny, ["rm"]);
        assert!(
            !loaded.warnings.iter().any(|w| w.contains("shared")),
            "{:?}",
            loaded.warnings
        );

        // In a trusted project the project entry replaces it, whole, is marked Project, and one
        // warning names the server.
        let loaded = load(LoadOptions {
            dirs: &f.dirs,
            cwd: &f.project,
            env: &HashMap::<String, String>::new(),
            args: &SettingsLayer::default(),
            trust_project: true,
        })
        .unwrap();
        assert!(loaded.untrusted_servers.is_empty());
        let shared =
            &loaded.settings.mcp_servers[&McpServerName::try_from("shared".to_owned()).unwrap()];
        assert_eq!(shared.source, McpSource::Project);
        assert!(
            matches!(&shared.transport, McpTransport::Stdio { command, .. } if command == "own")
        );
        assert!(shared.tools_deny.is_empty());
        let replaced: Vec<&String> = loaded
            .warnings
            .iter()
            .filter(|w| w.contains(text::MCP_PROJECT_REPLACES_USER))
            .collect();
        assert_eq!(replaced.len(), 1, "{:?}", loaded.warnings);
        assert!(replaced[0].contains("mcp_servers.shared"), "{replaced:?}");
    }

    #[test]
    fn mcp_servers_bad_entries_are_refused_at_load() {
        for (toml, expected) in [
            (
                "[mcp_servers.web]\ncommand = \"x\"\n",
                text::MCP_RESERVED_NAME,
            ),
            (
                "[mcp_servers.knowledge-hub]\ncommand = \"x\"\n",
                text::MCP_RESERVED_NAME,
            ),
            (
                "[mcp_servers.syntax-checker]\nurl = \"http://h\"\n",
                text::MCP_RESERVED_NAME,
            ),
            (
                "[mcp_servers.My_Server]\ncommand = \"x\"\n",
                text::MCP_BAD_NAME,
            ),
            (
                "[mcp_servers.a]\ncommand = \"x\"\nurl = \"http://h\"\n",
                text::MCP_ONE_TRANSPORT,
            ),
            ("[mcp_servers.a]\nenabled = true\n", text::MCP_ONE_TRANSPORT),
            (
                "[mcp_servers.a]\nurl = \"http://h\"\nenv = { A = \"b\" }\n",
                text::MCP_PROCESS_FIELDS_WITH_URL,
            ),
            (
                "[mcp_servers.a]\ncommand = \"x\"\nheaders = { A = \"b\" }\n",
                text::MCP_HEADERS_WITHOUT_URL,
            ),
            ("[mcp_servers.a]\nurl = \"ftp://h\"\n", text::MCP_BAD_URL),
            (
                "[mcp_servers.a]\nurl = \"http://h\"\nsandbox = true\n",
                text::MCP_SANDBOX_WITH_URL,
            ),
            (
                "[mcp_servers.a]\ncommand = \"x\"\ntool_timeout_sec = 0\n",
                text::MCP_ZERO_TIMEOUT,
            ),
            (
                "[mcp_servers.a]\ncommand = \"x\"\ncomand = \"y\"\n",
                "comand",
            ),
            // Naparnik's key is never handed to a server.
            (
                "[mcp_servers.a]\ncommand = \"x\"\nenv = { NAPARNIK_API_KEY = \"k\" }\n",
                text::MCP_SCRUBBED_VAR,
            ),
            (
                "[mcp_servers.a]\nurl = \"http://h\"\n\
                 headers = { A = \"${NAPARNIK_API_KEY}\" }\n",
                text::MCP_SCRUBBED_VAR,
            ),
            // `*` in the server part of an MCP tool name is refused at load, in every list.
            (
                "[permissions]\nallow = [\"mcp__its*\"]\n",
                text::RULE_BAD_TOOL,
            ),
            (
                "[permissions]\ndeny = [\"read_file\", \"mcp__*edt__get\"]\n",
                text::RULE_BAD_TOOL,
            ),
            ("[permissions]\nask = [\"run(\"]\n", text::RULE_UNBALANCED),
        ] {
            let f = fixture();
            write(&f.dirs.user_config_file(), toml);
            let err = load(LoadOptions {
                dirs: &f.dirs,
                cwd: &f.project,
                env: &HashMap::<String, String>::new(),
                args: &SettingsLayer::default(),
                trust_project: false,
            })
            .unwrap_err();
            let message = err.to_string();
            assert!(matches!(err, ConfigError::Parse { .. }), "{toml}: {err:?}");
            assert!(message.contains(expected), "{toml}: {message}");
        }
    }
}
