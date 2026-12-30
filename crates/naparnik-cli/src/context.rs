//! What every command needs: directories, settings, the key and the client.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::bail;
use naparnik_api::{ApiKey, BuildError, Client, ClientBuilder, RetryPolicy};
use naparnik_core::budget_file::{BudgetFile, BudgetWrites};
use naparnik_core::config::{
    self, Dirs, FoundKey, LoadOptions, LoadedConfig, SettingsLayer, SystemEnv, WorkmateLayer,
};
use naparnik_core::proxy::ProxyChoice;
use naparnik_core::session::SessionLock;

use crate::cli::Cli;
use crate::keypipe::{PipedKey, ProgramEnv};
use crate::{proxy, text};

pub struct Context {
    /// The startup decision, independent of all configuration layers.
    pub(crate) child_command: bool,
    pub(crate) marker_warning: Arc<naparnik_core::sandbox::MarkerWarning>,
    pub dirs: Dirs,
    pub config: LoadedConfig,
    /// The working directory of the run (`--cwd` or the current one), absolute.
    pub cwd: PathBuf,
    base_url: Option<String>,
    /// `--workmate-workspace`.
    workmate_workspace: Option<PathBuf>,
    trust_project: bool,
    /// `--add-dir`, absolute: added to the project of every session of this run.
    pub(crate) add_dirs: Vec<PathBuf>,
    /// Chosen at the start of the program.
    pub(crate) proxy: Arc<ProxyChoice>,
    /// [`Cli::renewals`].
    pub(crate) renewals: naparnik_mcp::Renewals,
    budget_writes: Arc<BudgetWrites>,
    /// The key from the pipe of the restart (`keypipe.rs`).
    piped_key: PipedKey,
    /// For a session in a copy of `--worktree`.
    _copy: Option<SessionLock>,
    pub(crate) copy_roots: Option<crate::copy::Roots>,
    #[cfg(test)]
    pub(crate) key_reads: std::sync::atomic::AtomicUsize,
}

impl Context {
    #[cfg(test)]
    pub(crate) fn fixture(root: &Path, base: &str, key: &str) -> anyhow::Result<Self> {
        let dirs = Dirs::from_bases(&root.join("settings"), &root.join("data"));
        let cwd = root.join("project");
        std::fs::create_dir_all(cwd.join(".git"))?;
        let mut config = config::load(LoadOptions {
            dirs: &dirs,
            cwd: &cwd,
            env: &std::collections::HashMap::new(),
            args: &args_layer(Some(base.to_owned()), None),
            trust_project: false,
        })?;
        config.settings.workmate.home = Some(root.join("user"));
        Ok(Self {
            dirs,
            config,
            cwd,
            base_url: Some(base.to_owned()),
            workmate_workspace: None,
            trust_project: false,
            add_dirs: Vec::new(),
            proxy: Arc::default(),
            renewals: naparnik_mcp::Renewals::default(),
            budget_writes: Arc::default(),
            piped_key: PipedKey::fixture(key),
            _copy: None,
            copy_roots: None,
            child_command: false,
            marker_warning: Arc::default(),
            key_reads: Default::default(),
        })
    }

    /// Loads directories and settings for the current directory; prints settings warnings to
    /// stderr.
    pub fn load(cli: &Cli) -> anyhow::Result<Self> {
        Self::load_for(cli, None, false)
    }

    /// Like [`Context::load`], for `cwd` (relative to the current directory) and with the
    /// project file trusted when `trust_project`.
    pub fn load_for(cli: &Cli, cwd: Option<&Path>, trust_project: bool) -> anyhow::Result<Self> {
        let current = std::env::current_dir()?;
        let add_dirs = cli.add_dirs().iter().map(|dir| current.join(dir)).collect();
        let cwd = match cwd {
            Some(dir) => current.join(dir),
            None => current,
        };
        if !cwd.is_dir() {
            bail!("{}: {}", text::CWD_NOT_A_DIR, cwd.display());
        }
        let dirs = Dirs::system(&SystemEnv)?;
        let args = args_layer(cli.base_url.clone(), cli.workmate_workspace.as_deref());
        let config = load_config(&dirs, &cwd, &args, trust_project)?;
        let copy = if cli.has_session() && cli.copy_roots.is_none() {
            crate::copy::hold(&dirs, &config.project_root)?
        } else {
            None
        };
        let ctx = Self {
            child_command: cli.child_command,
            marker_warning: Arc::clone(&cli.marker_warning),
            config,
            _copy: copy,
            copy_roots: cli.copy_roots.clone(),
            dirs,
            cwd,
            base_url: cli.base_url.clone(),
            workmate_workspace: cli.workmate_workspace.clone(),
            trust_project,
            add_dirs,
            proxy: Arc::clone(&cli.proxy),
            renewals: cli.renewals.clone(),
            budget_writes: Arc::clone(&cli.budget_writes),
            piped_key: cli.piped_key.clone(),
            #[cfg(test)]
            key_reads: Default::default(),
        };
        if !matches!(cli.command, None | Some(crate::cli::Command::Resume { .. })) {
            ctx.print_warnings();
        }
        // Before the first request goes there; `doctor` says more itself.
        if !matches!(cli.command, Some(crate::cli::Command::Doctor { .. }))
            && let Some(line) = proxy::start_line(&ctx.proxy, &ctx.config.settings.base_url)
        {
            eprintln!("{line}");
        }
        Ok(ctx)
    }

    /// Loads the settings again (after the user settings changed).
    pub fn reload(&mut self) -> anyhow::Result<()> {
        let args = args_layer(self.base_url.clone(), self.workmate_workspace.as_deref());
        self.config = load_config(&self.dirs, &self.cwd, &args, self.trust_project)?;
        Ok(())
    }

    pub(crate) fn print_warnings(&self) {
        let _ = self.write_warnings(std::io::stderr());
    }

    pub(crate) fn write_warnings(&self, mut out: impl std::io::Write) -> std::io::Result<()> {
        for warning in &self.config.warnings {
            writeln!(
                out,
                "{}: {}",
                text::WARNING,
                naparnik_core::display::sanitize(warning)
            )?;
        }
        Ok(())
    }

    /// Advice for errors from the engine, which carry no destination address.
    pub fn network_hint(&self) -> String {
        crate::proxy::advice(&self.env(), Some(&self.config.settings.base_url))
    }

    /// The environment for the key: `NAPARNIK_API_KEY` is the one the program started with, also
    /// after the restart without it.
    pub fn env(&self) -> ProgramEnv<'_> {
        ProgramEnv {
            piped: &self.piped_key,
            #[cfg(test)]
            key_reads: Some(&self.key_reads),
        }
    }

    /// Finds the key (warnings go to stderr).
    pub fn key(&self) -> Result<FoundKey, config::KeyLookupError> {
        let found = config::find_key(&self.config.settings, &self.dirs, &self.env())?;
        for warning in &found.warnings {
            eprintln!(
                "{}: {}",
                text::WARNING,
                naparnik_core::display::sanitize(warning)
            );
        }
        Ok(found)
    }

    /// A client for the configured server with the found key.
    pub fn client(&self) -> anyhow::Result<Client> {
        let found = self.key()?;
        self.client_with(found)
    }

    pub fn client_with(&self, found: FoundKey) -> anyhow::Result<Client> {
        let builder = ClientBuilder::new(found.key).base_url(self.config.settings.base_url.clone());
        Ok(self.observe(proxy::through(builder, &self.proxy).build()?))
    }

    /// One request for `login` and `budget --json`, including the response body.
    pub fn budget_probe(&self, key: ApiKey) -> Result<Client, BuildError> {
        use std::time::Duration;

        let once = RetryPolicy {
            network_retries: 0,
            server_error_retries: 0,
            rate_limit_attempts: 1,
            ..RetryPolicy::default()
        };
        let builder = ClientBuilder::new(key)
            .base_url(&self.config.settings.base_url)
            .connect_timeout(Duration::from_secs(5))
            .request_timeout(Duration::from_secs(10))
            .retry_policy(once);
        proxy::through(builder, &self.proxy).build()
    }

    pub fn budget_file(&self) -> BudgetFile {
        BudgetFile::with_writes(
            &self.dirs,
            &self.config.settings.account,
            Arc::clone(&self.budget_writes),
        )
    }

    pub fn observe(&self, client: Client) -> Client {
        let file = self.budget_file();
        client.on_budget(move |budget| {
            let _ = file.record(budget);
        })
    }
}

/// The settings layer of the command line.
fn args_layer(base_url: Option<String>, workmate_workspace: Option<&Path>) -> SettingsLayer {
    SettingsLayer {
        base_url,
        workmate: workmate_workspace.map(WorkmateLayer::workspace),
        ..SettingsLayer::default()
    }
}

pub(crate) fn load_config(
    dirs: &Dirs,
    cwd: &Path,
    args: &SettingsLayer,
    trust_project: bool,
) -> anyhow::Result<LoadedConfig> {
    Ok(config::load(LoadOptions {
        dirs,
        cwd,
        env: &SystemEnv,
        args,
        trust_project,
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::testing::RefusingProxy;

    #[test]
    fn network_hint_uses_the_session_address() {
        // Give only this test its own proxy environment.
        const CHILD: &str = "NAPARNIK_TEST_PROXY_CONTEXT";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "context::tests::network_hint_uses_the_session_address",
                ])
                .env(CHILD, "1")
                .env("HTTP_PROXY", "http://proxy.example.com:3128")
                .env("HTTPS_PROXY", "http://other.example.com:3128")
                .env("NO_PROXY", "localhost")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(
                result.status.success() && stdout.contains("1 passed"),
                "{result:?}"
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(dir.path(), "http://127.0.0.1:9", "fake-key").unwrap();
        let hint = ctx.network_hint();
        assert!(
            hint.contains("HTTP_PROXY=http://proxy.example.com:3128"),
            "{hint}"
        );
        ctx.config.settings.base_url = "http://localhost:9".to_owned();
        let hint = ctx.network_hint();
        assert!(hint.contains("напрямую, без прокси"), "{hint}");
    }

    #[tokio::test]
    async fn the_client_goes_through_the_proxy_of_the_system() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(dir.path(), "https://api.example.com", "fake-key").unwrap();
        let proxy = RefusingProxy::start();
        ctx.proxy = proxy.choice();
        assert!(ctx.client().unwrap().budget().await.is_err());
        let first = proxy.first_line();
        assert_eq!(first, "CONNECT api.example.com:443 HTTP/1.1");
    }
}
