//! One launch path for all Git commands. Only explicit environment entries reach Git.
mod settings;

use super::{Closed, Error, Result, utf8};
use crate::command::git_output;
use crate::git_dirs::{Refusal, WorktreeSettings};
use crate::git_include::{Includes, Repository, TIME_LIMIT};
use crate::git_settings::{LIST_SETTINGS, NO_FETCH_ENV, SettingsError};
use crate::{git_dirs, git_place, git_program};
use naparnik_core::config::{EnvSource, SystemEnv, find_project_root};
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
    /// From [`program`].
    pub program: Program,
    /// For `-c`, after [`settings::fixed`]. Taken from the first listing.
    settings: Option<Vec<String>>,
    /// From [`Self::check_place`]. Without them Git looks for the repository itself, and checks whose
    /// it is.
    dirs: Option<Dirs>,
    cancel: &'a CancellationToken,
}

/// The directories of the repository of a [`Git`], as Git has named them.
#[derive(Clone)]
struct Dirs {
    /// Absolute.
    common: PathBuf,
    own: PathBuf,
}

/// The Git to start, with the directories that neither it nor the settings of a repository may be
/// taken from: the project and those closed to [`program`].
#[derive(Debug, Clone)]
pub(super) struct Program {
    path: PathBuf,
    closed: Vec<PathBuf>,
    /// The project and what it is a copy of, for [`git_place::check`].
    projects: Vec<PathBuf>,
    /// What [`program`] was given, for the files that the settings include.
    given: Closed,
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

/// The Git for `project` and all its copies, by the rule of `/diff` ([`git_program::find`]): one in the
/// project or in `closed` is an error. For a copy too it is looked for from the original: a program
/// of the project is outside of the copy.
pub(super) fn program(project: &Path, closed: &Closed) -> Result<Program> {
    program_on(&SystemEnv.var("PATH").unwrap_or_default(), project, closed)
}

pub(super) fn program_on(path: &str, project: &Path, closed: &Closed) -> Result<Program> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| project.to_owned());
    let project = find_project_root(project);
    let mut projects = vec![project.clone()];
    projects.extend(closed.original.clone());
    let given = closed.clone();
    let closed = [closed.roots(), projects.clone()].concat();
    let excluded = git_program::excluded(&closed, &given.data);
    let path = git_program::find(Some(path.as_ref()), &cwd, &project, &excluded)?;
    Ok(Program {
        path,
        closed,
        projects,
        given,
    })
}

/// `paths` of the repository as the input of a command with `-z --stdin`. With `./` in front, which
/// Git drops, each is a path for Git and nothing else, whatever its name begins with.
pub(super) fn names<'p>(paths: impl IntoIterator<Item = &'p str>) -> Vec<u8> {
    let paths: Vec<String> = paths.into_iter().map(|it| format!("./{it}")).collect();
    paths.join("\0").into_bytes()
}

impl<'a> Git<'a> {
    /// Checks the settings that hold in `project`, and that they lie where no command changes them.
    /// They hold for this Git alone as long as nothing has written files since: after a patch or a
    /// command it has to be opened again. Until then it takes the settings, the index and the objects
    /// from the directories checked here ([`git_dirs`]).
    pub async fn open(
        program: &Program,
        project: &Path,
        cancel: &'a CancellationToken,
    ) -> Result<Self> {
        let found = Self::find(program, project, cancel).await?;
        Self::checked(found, false).await
    }

    /// [`Self::open`] for the copy at `root` right after the `worktree add` of the program, and for no
    /// other repository around it. Git before 2.36 does not carry `config.worktree` into a new copy:
    /// an empty one is made there when Git is to read it.
    pub async fn open_new(
        program: &Program,
        root: &Path,
        cancel: &'a CancellationToken,
    ) -> Result<Self> {
        let found = Self::find(program, root, cancel).await?;
        if found.0.root.canonicalize()? != root.canonicalize()? {
            return Err(Error::Ownership);
        }
        Self::checked(found, true).await
    }

    /// [`Self::open`] for files that belong into `top`: an error when Git has another top. By the
    /// settings of the repository that may be any directory, also one without a repository.
    pub async fn open_at(
        program: &Program,
        project: &Path,
        top: &Path,
        cancel: &'a CancellationToken,
    ) -> Result<Self> {
        let found = Self::find(program, project, cancel).await?;
        let own = found.0.root.canonicalize()?;
        if own != top.canonicalize()? {
            return Err(Error::OtherTop(own));
        }
        Self::checked(found, false).await
    }

    /// The Git of [`Self::find`] after the checks of [`Self::open`]. `is_new` is for
    /// [`Self::open_new`].
    async fn checked((mut git, mut own): (Self, Vec<String>), is_new: bool) -> Result<Self> {
        let (dirs, mut of_worktree, mounts) = git.check_place().await?;
        // From here on Git does not look for the repository again.
        git.dirs = Some(dirs.clone());
        // The list of the settings in the places just checked. Only now something is done with the
        // files.
        let mut listed = git.run(&LIST_SETTINGS).await?;
        if is_new {
            of_worktree.make_missing(&listed)?;
        }
        of_worktree.check(&listed)?;
        if let Some(includes) = git.includes(&listed, &dirs, mounts).await? {
            settings::add(&mut own, includes.settings())?;
            git.settings = Some(own.clone());
            listed = git.run(&LIST_SETTINGS).await?;
            includes.check(&listed)?;
        }
        settings::check(&listed, &own)?;
        Ok(git)
    }

    /// The files that the settings `listed` of the repository include, all looked at; `dirs` are those
    /// of [`Self::check_place`].
    async fn includes(
        &self,
        listed: &[u8],
        dirs: &Dirs,
        mounts: git_place::Mounts,
    ) -> Result<Option<Includes>> {
        let repository = Repository {
            top: &self.root,
            common_dir: &dirs.common,
            git_dir: &dirs.own,
            closed: &self.program.given,
            projects: &self.program.projects,
            is_copied: true,
        };
        let Some(mut includes) = Includes::find(listed, repository, mounts)? else {
            return Ok(None);
        };
        let answers = async {
            while let Some(question) = includes.question() {
                let args: Vec<&str> = question.iter().map(String::as_str).collect();
                includes.answer(&self.run(&args).await?)?;
            }
            Ok::<_, Error>(Some(includes))
        };
        let answers = tokio::time::timeout(TIME_LIMIT, answers).await;
        answers.map_err(|_| Error::IncludeTimeout(TIME_LIMIT))?
    }

    /// The Git at the top, not checked yet, and its `-c` settings. Git only answers here.
    async fn find(
        program: &Program,
        project: &Path,
        cancel: &'a CancellationToken,
    ) -> Result<(Self, Vec<String>)> {
        let mut git = Self {
            root: project.to_owned(),
            index: None,
            timeout: Duration::from_secs(120),
            settings: None,
            dirs: None,
            program: program.clone(),
            cancel,
        };
        let own = settings::of(&git.run(&LIST_SETTINGS).await?)?;
        git.settings = Some(own.clone());
        match git.line(&["rev-parse", "--is-bare-repository"]).await {
            Ok(value) if value == "true" => return Err(Error::Bare),
            Err(Error::Git(_)) => return Err(Error::NotRepository),
            result => {
                result?;
            }
        }
        git.root = git.line(&["rev-parse", "--show-toplevel"]).await?.into();
        Ok((git, own))
    }

    /// The directories of the repository, and whether the work tree has settings of its own. All of
    /// them have to lie where they may ([`git_place::check`]).
    async fn check_place(&self) -> Result<(Dirs, WorktreeSettings, git_place::Mounts)> {
        let args = ["rev-parse", "--git-common-dir", "--absolute-git-dir"];
        let dirs = self.line(&args).await.map_err(|error| match error {
            Error::Git(_) => Error::NotRepository,
            other => other,
        })?;
        let two = dirs.split_once('\n').filter(|(_, own)| !own.contains('\n'));
        // A line feed in a name.
        let (common, own) = two.ok_or_else(|| SettingsError::Elsewhere(dirs.as_str().into()))?;
        let [common, own] = [common, own].map(|dir| self.root.join(dir));
        let Program {
            closed,
            projects,
            given,
            ..
        } = &self.program;
        let of_worktree = WorktreeSettings::of(&own);
        let mounts = git_place::check(&self.root, &own, &common, closed, projects)?;
        git_place::check_temp(&common, &given.writable, &given.earlier, projects)?;
        // Git compares the two as text, and the joined one may be written in another way.
        let is_one = common.canonicalize()? == own.canonicalize()?;
        let common = if is_one { own.clone() } else { common };
        Ok((Dirs { common, own }, of_worktree, mounts))
    }

    pub async fn line(&self, args: &[&str]) -> Result<String> {
        let bytes = self.run(args).await?;
        Ok(utf8(bytes.strip_suffix(b"\n").unwrap_or(&bytes))?.to_owned())
    }

    pub async fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        self.execute(args, Stdio::null()).await
    }

    /// [`Self::run`] with `bytes` as the input. They must not be able to stand for anything but the
    /// input of this command: paths go through [`names`].
    pub async fn fed(&self, args: &[&str], bytes: &[u8]) -> Result<Vec<u8>> {
        self.execute(args, input(bytes)?).await
    }

    /// [`Self::fed`] for a command that ends with 1 when it has found nothing.
    pub async fn search(&self, args: &[&str], bytes: &[u8]) -> Result<Vec<u8>> {
        let output = self.launch(args, input(bytes)?).await?;
        match output.status.code() {
            Some(0 | 1) => Ok(output.stdout),
            _ => Err(self.failure(&output.stderr)),
        }
    }

    /// Only a negative answer from `exists` means there is no log. A failed probe
    /// must never allow cleanup of a checkout that may have commits of its own.
    pub(super) async fn reflog(&self, name: &str) -> Result<Vec<u8>> {
        let probe = self
            .launch(&["reflog", "exists", name], Stdio::null())
            .await?;
        if probe.status.code() == Some(1) && probe.stderr.is_empty() {
            return Err(Error::NoReflog);
        }
        self.stdout(probe)?;
        let args = ["reflog", "show", "--no-show-signature", "--format=%H", name];
        self.run(&args).await
    }

    /// The error of a Git that has said `stderr`. Only while it looks for the repository itself does it
    /// refuse one.
    fn failure(&self, stderr: &[u8]) -> Error {
        let looks = self.dirs.is_none();
        let refusal = looks.then(|| git_dirs::refusal(stderr, &self.root));
        match refusal.flatten() {
            Some(Refusal::NotRepository) => Error::NotRepository,
            Some(Refusal::Untrusted(directory)) => Error::Untrusted(directory),
            None => failure(stderr),
        }
    }

    pub async fn patch(&self, bytes: &[u8], step: Step) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let result = self.patch_command(bytes, step).await;
        match step {
            Step::Apply => result.map_err(|cause| Error::ApplyFailed(Box::new(cause))),
            _ => result,
        }
    }

    async fn patch_command(&self, bytes: &[u8], step: Step) -> Result<()> {
        let options: &[&str] = match step {
            Step::Check => &["--check"],
            Step::Apply => &[],
            Step::Verify => &["--check", "--reverse"],
        };
        let mut args = vec!["apply", "--binary", "--whitespace=nowarn"];
        args.extend(options);
        let output = self.launch(&args, input(bytes)?).await?;
        if output.status.success() {
            return Ok(());
        }
        // On Windows an external stop can also give exit code 1. A mismatch has a diagnostic.
        if output.stderr.is_empty() {
            return Err(Error::Git(output.status.to_string()));
        }
        let cause = self.failure(&output.stderr);
        Err(match (output.status.code(), step, cause) {
            (Some(1), Step::Check, Error::Git(message)) => Error::Conflict(message),
            (Some(1), Step::Verify, Error::Git(message)) => Error::Partial(message),
            (_, _, other) => other,
        })
    }

    /// A directory can disappear as Git walks the tree. Retry once with the same index
    /// and judge only the last attempt.
    pub(super) async fn walk_output(&self, args: &[&str]) -> Result<Output> {
        let output = self.launch(args, Stdio::null()).await?;
        if output.status.success() && super::staging::skipped_directory(&output.stderr) {
            return self.launch(args, Stdio::null()).await;
        }
        Ok(output)
    }

    /// A partial listing cannot establish that a copy is safe to remove.
    pub async fn walk(&self, args: &[&str]) -> Result<Vec<u8>> {
        let output = self.walk_output(args).await?;
        if super::staging::skipped_directory(&output.stderr) {
            let dirs = super::staging::unreadable(&output.stderr);
            if !output.status.success() {
                let mut cause = super::staging::walk_cause(&output.stderr);
                if cause.is_empty() {
                    cause = output.status.to_string();
                }
                return Err(Error::WalkFailed { dirs, cause });
            }
            return Err(Error::Unreadable(dirs));
        }
        if output.status.success()
            && args.contains(&"status")
            && let Some(error) = denied_file(&output.stderr)
        {
            return Err(error);
        }
        self.stdout(output)
    }

    pub async fn stage(&self) -> Result<()> {
        let args = ["add", "-A", "--ignore-errors", "--", "."];
        // Looking up names after a failure gets only the time left by add.
        let deadline = tokio::time::sleep(self.timeout);
        let output = self.walk_output(&args).await?;
        super::staging::check(self, &output, deadline).await
    }

    async fn execute(&self, args: &[&str], input: Stdio) -> Result<Vec<u8>> {
        let output = self.launch(args, input).await?;
        self.stdout(output)
    }

    fn stdout(&self, output: Output) -> Result<Vec<u8>> {
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(self.failure(&output.stderr))
        }
    }

    async fn launch(&self, args: &[&str], input: Stdio) -> Result<Output> {
        let mut cmd = Command::new(&self.program.path);
        cmd.current_dir(&self.root).env_clear().stdin(input);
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
        // A partial clone would fetch missing objects by the settings of the project
        // (`core.sshCommand`), also before it is trusted.
        cmd.envs(NO_FETCH_ENV).envs([
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_EDITOR", "false"),
            ("LC_ALL", "C"),
            ("GIT_AUTHOR_NAME", "Naparnik"),
            ("GIT_AUTHOR_EMAIL", "agent@example.invalid"),
            ("GIT_COMMITTER_NAME", "Naparnik"),
            ("GIT_COMMITTER_EMAIL", "agent@example.invalid"),
        ]);
        // Until check_place returns, Git needs its own protected configuration for safe.directory.
        // Once the directories are fixed, even the verifying listing runs without user settings.
        if let Some(dirs) = &self.dirs {
            cmd.envs(git_dirs::variables(&dirs.own, &dirs.common, &self.root));
            cmd.env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1");
        }
        if let Some(index) = &self.index {
            cmd.env("GIT_INDEX_FILE", index);
        }
        cmd.args(["--no-pager", "--no-optional-locks"]);
        for setting in settings::fixed() {
            cmd.args(["-c", setting]);
        }
        if let Some(settings) = &self.settings {
            for setting in settings {
                cmd.args(["-c", setting]);
            }
        }
        cmd.args(args);
        // On Windows this waits for all that Git has started, not for Git alone. Nothing of it goes on
        // after Git here: hooks, fsmonitor, maintenance and gc are off, no protocol is allowed, and
        // `open` refuses filter drivers. What Git starts has the same variables and settings, and
        // `open` has checked that Git takes them all. What is switched on above must end with Git too.
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.timeout, git_output(cmd)) =>
                Ok(result.map_err(|_| Error::Timeout(self.timeout))??),
        }
    }
}

/// `bytes` as the standard input of a child.
fn input(bytes: &[u8]) -> Result<Stdio> {
    let mut file = tempfile::tempfile()?;
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file.into())
}

/// Even on success, status can report a failed lstat with perror alone.
fn denied_file(stderr: &[u8]) -> Option<Error> {
    String::from_utf8_lossy(stderr)
        .lines()
        .find(|line| {
            line.ends_with(": Permission denied")
                && !line.starts_with("warning: unable to access '")
        })
        .map(|line| Error::Git(line.to_owned()))
}

pub(super) fn failure(stderr: &[u8]) -> Error {
    let message = String::from_utf8_lossy(stderr);
    // The last one is what `git fetch` says when Git does not know the variables against it.
    let lazy = [
        "from promisor remote",
        "lazy fetching disabled",
        "fetch.parallel cannot be negative",
    ];
    if lazy.iter().any(|sign| message.contains(sign)) {
        return Error::MissingObjects;
    }
    Error::Git(message.into_owned())
}

#[cfg(test)]
mod tests;
