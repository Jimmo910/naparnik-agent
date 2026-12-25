//! One launch path for all Git commands. Only explicit environment entries reach Git.
use super::{Error, Result, fields, utf8};
#[cfg(windows)]
use crate::command::own_console_and_job;
use naparnik_core::config::{EnvSource, SystemEnv};
#[cfg(windows)]
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub(super) struct Git<'a> {
    pub root: PathBuf,
    pub index: Option<PathBuf>,
    /// For each command.
    pub timeout: Duration,
    program: PathBuf,
    settings: Option<Vec<String>>,
    cancel: &'a CancellationToken,
}

/// What [`Git::patch`] does with a patch.
#[derive(Clone, Copy)]
pub(super) enum Step {
    /// Whether it fits. Changes nothing.
    Check,
    Apply,
    /// Whether all of it is there, that is, could be taken back: Git only warns about a file it
    /// cannot delete. Changes nothing.
    Verify,
}

pub(super) fn executable(path: &str, project: &Path) -> Result<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(if cfg!(windows) { "git.exe" } else { "git" }))
        .find(|file| file.is_file() && file.canonicalize().is_ok_and(|p| !p.starts_with(project)))
        .ok_or(Error::MissingGit)
}

impl<'a> Git<'a> {
    pub async fn open(project: &Path, cancel: &'a CancellationToken) -> Result<Self> {
        let path = SystemEnv.var("PATH").unwrap_or_default();
        let mut git = Self {
            root: project.to_owned(),
            index: None,
            timeout: Duration::from_secs(120),
            settings: None,
            program: executable(&path, &project.canonicalize()?)?,
            cancel,
        };
        git.settings = Some(git.preferences().await?);
        match git.line(&["rev-parse", "--is-bare-repository"]).await {
            Ok(value) if value == "true" => return Err(Error::Bare),
            Err(Error::Git(_)) => return Err(Error::NotRepository),
            result => {
                result?;
            }
        }
        git.root = git.line(&["rev-parse", "--show-toplevel"]).await?.into();
        // Checkout and staging can run repository-defined filter drivers.
        let keys = git
            .run(&["config", "--null", "--name-only", "--list"])
            .await?;
        if fields(&keys).any(|key| key.starts_with(b"filter.")) {
            return Err(Error::Git("unsupported repository filter driver".into()));
        }
        Ok(git)
    }

    // Read only data settings. Preserve Git's precedence without promoting a
    // repository's own safe.directory to a trusted command-line setting.
    async fn preferences(&self) -> Result<Vec<String>> {
        let keys = r"^(core\.(autocrlf|eol|safecrlf|excludesfile|attributesfile|longpaths)|safe\.directory)$";
        let bytes = self
            .run(&["config", "--null", "--show-scope", "--get-regexp", keys])
            .await?;
        let mut items = fields(&bytes);
        let mut settings = Vec::new();
        while let Some(scope) = items.next() {
            let entry = utf8(
                items
                    .next()
                    .ok_or_else(|| Error::Git("missing config entry".into()))?,
            )?;
            let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
            if key != "safe.directory" || matches!(scope, b"system" | b"global") {
                settings.push(format!("{key}={value}"));
            }
        }
        Ok(settings)
    }

    pub async fn line(&self, args: &[&str]) -> Result<String> {
        let bytes = self.run(args).await?;
        Ok(utf8(bytes.strip_suffix(b"\n").unwrap_or(&bytes))?.to_owned())
    }

    pub async fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        self.execute(args, Stdio::null()).await
    }

    /// [`Self::run`] with `bytes` as the input.
    pub async fn fed(&self, args: &[&str], bytes: &[u8]) -> Result<Vec<u8>> {
        self.execute(args, input(bytes)?).await
    }

    /// [`Self::fed`] for a command that ends with 1 when it has found nothing.
    pub async fn search(&self, args: &[&str], bytes: &[u8]) -> Result<Vec<u8>> {
        let output = self.launch(args, input(bytes)?).await?;
        match output.status.code() {
            Some(0 | 1) => Ok(output.stdout),
            _ => Err(failure(&output.stderr)),
        }
    }

    pub async fn patch(&self, bytes: &[u8], step: Step) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let options: &[&str] = match step {
            Step::Check => &["--check"],
            Step::Apply => &[],
            Step::Verify => &["--check", "--reverse"],
        };
        let mut args = vec!["apply", "--binary", "--whitespace=nowarn"];
        args.extend(options);
        self.fed(&args, bytes)
            .await
            .map(|_| ())
            .map_err(|err| match (err, step) {
                (Error::Git(message), Step::Check) => Error::Conflict(message),
                (Error::Git(message), Step::Verify) => Error::Partial(message),
                (other, _) => other,
            })
    }

    async fn execute(&self, args: &[&str], input: Stdio) -> Result<Vec<u8>> {
        let output = self.launch(args, input).await?;
        // config --get-regexp exits 1 when no preferences match.
        if output.status.success() || (self.settings.is_none() && output.status.code() == Some(1)) {
            Ok(output.stdout)
        } else {
            Err(failure(&output.stderr))
        }
    }

    async fn launch(&self, args: &[&str], input: Stdio) -> Result<Output> {
        let mut cmd = Command::new(&self.program);
        cmd.current_dir(&self.root)
            .env_clear()
            .stdin(input)
            .kill_on_drop(true);
        for key in [
            "PATH",
            "HOME",
            "USERPROFILE",
            "XDG_CONFIG_HOME",
            "SystemRoot",
            "TEMP",
            "TMP",
            "TMPDIR",
            "COMSPEC",
            "WINDIR",
        ] {
            if let Some(value) = SystemEnv.var(key) {
                cmd.env(key, value);
            }
        }
        if let Some(settings) = &self.settings {
            cmd.env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1");
            for setting in settings {
                cmd.args(["-c", setting]);
            }
        }
        cmd.envs([
            ("GIT_TERMINAL_PROMPT", "0"),
            // A partial clone would fetch missing objects by the settings of the project
            // (`core.sshCommand`), also before it is trusted. Git before 2.45 knows only the second.
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_ALLOW_PROTOCOL", "none"),
            ("GIT_EDITOR", "false"),
            ("LC_ALL", "C"),
            ("GIT_AUTHOR_NAME", "Naparnik"),
            ("GIT_AUTHOR_EMAIL", "agent@example.invalid"),
            ("GIT_COMMITTER_NAME", "Naparnik"),
            ("GIT_COMMITTER_EMAIL", "agent@example.invalid"),
        ]);
        if let Some(index) = &self.index {
            cmd.env("GIT_INDEX_FILE", index);
        }
        cmd.args(["--no-pager", "--no-optional-locks"]);
        for setting in [
            "core.hooksPath=/dev/null",
            "core.fsmonitor=false",
            // Otherwise Git takes the files of a new copy for unchanged for ever.
            "core.ignoreStat=false",
            "core.quotePath=false",
            "submodule.recurse=false",
            "maintenance.auto=false",
            "gc.auto=0",
            "apply.ignoreWhitespace=no",
        ] {
            cmd.args(["-c", setting]);
        }
        #[cfg(windows)]
        cmd.args(["-c", "core.longpaths=true"]);
        cmd.args(args);
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.timeout, output(cmd)) =>
                Ok(result.map_err(|_| Error::Timeout)??),
        }
    }
}

/// The finished `cmd`; dropped before that, it is stopped.
#[cfg(not(windows))]
async fn output(mut cmd: Command) -> std::io::Result<Output> {
    cmd.output().await
}

/// The finished `cmd`, with a console of its own: what Git starts cannot change the one of the
/// program. Ctrl+C of the terminal does not reach it there, and `git.exe` may only start the real
/// one, so dropped before the end, all of its job is stopped.
#[cfg(windows)]
async fn output(cmd: Command) -> std::io::Result<Output> {
    Box::into_pin(start(cmd)?.wait_with_output()).await
}

#[cfg(windows)]
fn start(mut cmd: Command) -> std::io::Result<Box<dyn ChildWrapper>> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut wrap = CommandWrap::from(cmd);
    own_console_and_job(&mut wrap);
    wrap.wrap(KillOnDrop);
    wrap.spawn()
}

/// `bytes` as the standard input of a child.
fn input(bytes: &[u8]) -> Result<Stdio> {
    let mut file = tempfile::tempfile()?;
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file.into())
}

fn failure(stderr: &[u8]) -> Error {
    let message = String::from_utf8_lossy(stderr);
    let lazy = ["from promisor remote", "lazy fetching disabled"];
    if lazy.iter().any(|sign| message.contains(sign)) {
        return Error::MissingObjects;
    }
    Error::Git(message.into_owned())
}

#[cfg(test)]
mod tests;
