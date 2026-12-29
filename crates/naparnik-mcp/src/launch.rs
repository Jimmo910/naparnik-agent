//! What decides whether the process of a stdio server may start, and how: the project files its
//! command names ([`check_files`]) and the sandbox ([`wrap`]). Asked before every start, restarts
//! included. Then the start itself ([`spawn`]).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use naparnik_core::config::{McpTransport, SecretValue};
use naparnik_core::sandbox::{CommandSandbox, Prepared, Refusal, SandboxNotice, SandboxState};
use naparnik_core::tool::SCRUBBED_ENV;
#[cfg(unix)]
use process_wrap::tokio::ProcessGroup;
use process_wrap::tokio::{CommandWrap, KillOnDrop};
#[cfg(windows)]
use process_wrap::tokio::{CreationFlags, JobObject};
use tokio::process::Command;

use crate::oauth::Failure;
use crate::server::{ChildGuard, Server, StartContext};
use crate::stderr::Stderr;
use crate::{model_text, text};

/// A console of its own without a window. In ours a server could read our keys and type into our input,
/// and the font and the code page it sets would stay after it. It talks to us through pipes only.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Why a server did not start: for the result of a call that wanted to restart it, and for the
/// screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    pub(crate) model: String,
    pub(crate) screen: String,
    /// The user has to sign in to the server first.
    pub(crate) sign_in: bool,
    /// The stored sign-in could not be checked or renewed for now: the next connection may be made with it.
    pub(crate) not_renewed: bool,
    /// The session would try the same settings again, so do not suggest a retry.
    pub(crate) needs_settings: bool,
}

impl Problem {
    fn new(model: String, screen: String) -> Self {
        Self {
            model,
            screen,
            sign_in: false,
            not_renewed: false,
            needs_settings: false,
        }
    }

    pub(crate) fn settings(message: String) -> Self {
        Self {
            needs_settings: true,
            ..Self::from(message)
        }
    }

    /// The start timeout of `secs` seconds is over.
    pub(crate) fn start_timeout(secs: u64) -> Self {
        Self::new(
            model_text::START_TIMEOUT.to_owned(),
            text::start_timeout(secs),
        )
    }

    /// The sign-in to `server` could not be checked or renewed because of `failure`, which may pass.
    pub(crate) fn not_renewed(server: &str, failure: &Failure) -> Self {
        Self {
            not_renewed: true,
            ..Self::new(failure.for_model(server), failure.for_screen(server))
        }
    }

    /// `server` wants a sign-in.
    pub(crate) fn sign_in(server: &str) -> Self {
        Self {
            model: model_text::needs_sign_in(server),
            screen: format!("{} {server}: {}", text::SERVER, text::needs_sign_in(server)),
            sign_in: true,
            not_renewed: false,
            needs_settings: false,
        }
    }
}

/// An error of the OS, of the settings or of the server itself: the same words for both.
impl From<String> for Problem {
    fn from(message: String) -> Self {
        Self::new(message.clone(), message)
    }
}

impl From<Refusal> for Problem {
    fn from(refusal: Refusal) -> Self {
        Self::new(refusal.model, refusal.screen)
    }
}

/// The files of the project that the command of a project server names are the ones the user
/// trusted.
pub(crate) fn check_files(server: &Server, context: &StartContext) -> Result<(), Problem> {
    let (root, trusted) = (&context.project_root, &context.trusted_files);
    match server.config.changed_file(root, trusted) {
        Some(file) => Err(Problem::new(
            model_text::file_changed(&file),
            text::file_changed(&file),
        )),
        None => Ok(()),
    }
}

/// The program and the arguments that run `program` with `args` in `sandbox`. Without a working
/// sandbox the server does not start: it was asked for by name. The sandbox is prepared off the async
/// threads: the one of Windows hands out rights to every file the first time. A start that is given up
/// does not wait for the end of that; the work goes on, and nothing is started after it.
pub(crate) async fn wrap(
    sandbox: &Arc<CommandSandbox>,
    program: &Path,
    args: &[String],
) -> Result<(PathBuf, Vec<String>), Problem> {
    let Some(name) = program.to_str() else {
        let message = format!("{}: {}", text::SANDBOX_BAD_PATH, program.display());
        return Err(Problem::from(message));
    };
    let mut argv = vec![name.to_owned()];
    argv.extend_from_slice(args);
    let preparing = Arc::clone(sandbox);
    let work = move || {
        // A restart must not hide only the secret files that were there at the start.
        preparing.files_changed();
        preparing.prepare(&argv)
    };
    let prepared = tokio::task::spawn_blocking(work).await;
    // A panic is an error of ours; nobody reads what the end of the program cuts short.
    let prepared = prepared.map_err(|_| {
        Problem::new(
            model_text::SANDBOX_BROKE.to_owned(),
            text::SANDBOX_BROKE.to_owned(),
        )
    })?;
    match prepared {
        Prepared::Wrapped(argv) => {
            let mut argv = argv.into_iter();
            let program = argv.next().unwrap_or_default();
            Ok((PathBuf::from(program), argv.collect()))
        }
        Prepared::Refused(refusal) => Err(refusal.into()),
        Prepared::Plain { .. } => Err(Problem::new(
            model_text::NO_SANDBOX.to_owned(),
            match sandbox.state() {
                SandboxState::Unavailable(why) => format!("{}: {why}", text::SANDBOX_UNAVAILABLE),
                _ => text::SANDBOX_OFF.to_owned(),
            },
        )),
    }
}

/// The server would start in `cwd`. bwrap would go to another directory without a word when that one
/// is not there in the sandbox.
fn check_dir(sandbox: &CommandSandbox, cwd: &Path) -> Result<(), Problem> {
    if sandbox.has_dir(cwd) {
        return Ok(());
    }
    let dir = cwd.display().to_string();
    Err(Problem::new(
        model_text::dir_not_visible(&dir),
        text::dir_not_visible(&dir),
    ))
}

/// What `server`, when it runs in the sandbox, does not see of the paths in its `args`, with the
/// setting that opens each.
pub(crate) fn hidden_args(server: &Server, sandbox: &CommandSandbox) -> Vec<String> {
    let McpTransport::Stdio {
        args,
        sandbox: true,
        ..
    } = &server.config.transport
    else {
        return Vec::new();
    };
    let paths = args.iter().filter(|arg| Path::new(arg).is_absolute());
    let hidden = paths.filter_map(|path| sandbox.hidden_path(path));
    let line = |notice: SandboxNotice| server.clean(&notice.screen);
    hidden.map(line).collect()
}

/// A process to start.
pub(crate) struct Start<'a> {
    program: PathBuf,
    args: Vec<String>,
    /// Set by the server's own settings, whatever `hidden_env` says.
    env: &'a [(String, SecretValue)],
    /// Not inherited, besides [`SCRUBBED_ENV`].
    hidden_env: &'a [String],
    /// What the sandbox gives its programs for the server inside.
    launcher_env: Vec<(String, OsString)>,
    cwd: &'a Path,
}

/// What to start for `command` with `args`, in the sandbox of `sandbox` when it is given.
pub(crate) async fn command_to_start<'a>(
    command: &str,
    args: &[String],
    env: &'a [(String, SecretValue)],
    cwd: &'a Path,
    sandbox: Option<&'a StartContext>,
) -> Result<Start<'a>, Problem> {
    // Windows: `npx` is `npx.cmd` (PATH + PATHEXT); the child's own PATH wins if it sets one.
    let child_path = env
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| value.expose());
    let program = crate::command::program(command, child_path, cwd);
    let (program, args) = match sandbox {
        Some(context) => {
            check_dir(&context.sandbox, cwd)?;
            wrap(&context.sandbox, &program, args).await?
        }
        None => (program, args.to_vec()),
    };
    Ok(Start {
        program,
        args,
        env,
        hidden_env: sandbox
            .map(|context| context.hidden_env.as_slice())
            .unwrap_or_default(),
        launcher_env: sandbox
            .map(|context| context.sandbox.launcher_env())
            .unwrap_or_default(),
        cwd,
    })
}

/// The scrubbed environment, then what the sandbox adds, then the server's own.
fn set_env(command: &mut Command, start: &Start<'_>) {
    let hidden = start.hidden_env.iter().map(String::as_str);
    for name in SCRUBBED_ENV.iter().copied().chain(hidden) {
        command.env_remove(name);
    }
    for (name, value) in &start.launcher_env {
        command.env(name, value);
    }
    for (name, value) in start.env {
        command.env(name, value.expose());
    }
    command.env(naparnik_core::tool::CHILD_COMMAND_VAR, "1");
}

/// Starts `start` as the root of its own process tree with the scrubbed environment plus its own.
/// Its stderr is read from then on.
pub(crate) fn spawn(
    start: &Start<'_>,
    mark: &crate::SessionMarker,
) -> std::io::Result<(
    ChildGuard,
    tokio::process::ChildStdout,
    tokio::process::ChildStdin,
    Stderr,
)> {
    let mut wrap = CommandWrap::with_new(&start.program, |c| {
        c.args(&start.args);
        set_env(c, start);
        c.current_dir(start.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    });
    #[cfg(unix)]
    wrap.wrap(ProcessGroup::leader());
    // The job adds its own flag to these.
    #[cfg(windows)]
    wrap.wrap(CreationFlags(CREATE_NO_WINDOW)).wrap(JobObject);
    wrap.wrap(KillOnDrop);
    let activity = mark();
    let mut child = ChildGuard::new(wrap.spawn()?, activity);
    let stdout = child.child.stdout().take();
    let stdin = child.child.stdin().take();
    let stderr = child.child.stderr().take();
    match (stdout, stdin, stderr) {
        (Some(stdout), Some(stdin), Some(stderr)) => {
            Ok((child, stdout, stdin, Stderr::drain(stderr)))
        }
        _ => Err(std::io::Error::other(text::NO_PIPES)),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
    use std::time::Duration;

    use naparnik_core::config::{FilePins, McpServerConfig, McpServerName, McpSource, SandboxMode};
    use naparnik_core::sandbox::{
        Availability, ProbeOutput, ProbeRunner, SandboxBackend, SandboxError, SandboxPolicy,
    };
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    use super::*;

    /// For what must happen; a test that passes never waits so long.
    const LIMIT: Duration = Duration::from_secs(20);

    /// Hands out rights when the test says so, for one start at a time like the backend of Windows.
    #[derive(Debug)]
    struct RightsBackend {
        asked: UnboundedSender<()>,
        /// Panics when the other side is gone.
        answers: Mutex<Receiver<()>>,
    }

    impl SandboxBackend for RightsBackend {
        fn name(&self) -> &'static str {
            "rights"
        }

        fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
            Availability::Available
        }

        fn wrap(
            &self,
            _policy: &SandboxPolicy,
            argv: &[String],
        ) -> Result<Vec<String>, SandboxError> {
            let answers = self.answers.lock().unwrap();
            // The test may not listen.
            let _ignored = self.asked.send(());
            match answers.recv_timeout(LIMIT) {
                Ok(()) => Ok(argv.to_vec()),
                Err(RecvTimeoutError::Timeout) => Err(SandboxError::Other("no answer".to_owned())),
                Err(RecvTimeoutError::Disconnected) => panic!("the panic of the test"),
            }
        }
    }

    struct NoProbe;

    impl ProbeRunner for NoProbe {
        fn run(&self, _argv: &[String]) -> std::io::Result<ProbeOutput> {
            Err(std::io::ErrorKind::Unsupported.into())
        }
    }

    /// The sandbox, what tells that it is at work, and what ends that.
    fn stand() -> (Arc<CommandSandbox>, UnboundedReceiver<()>, Sender<()>) {
        let (ask, asked) = unbounded_channel();
        let (answer, answers) = channel();
        let backend = Arc::new(RightsBackend {
            asked: ask,
            answers: Mutex::new(answers),
        });
        let policy = SandboxPolicy::default();
        let sandbox = CommandSandbox::new(SandboxMode::Auto, policy, backend, &NoProbe);
        (Arc::new(sandbox), asked, answer)
    }

    async fn start(sandbox: Arc<CommandSandbox>) -> Result<(PathBuf, Vec<String>), Problem> {
        wrap(&sandbox, Path::new("server"), &[]).await
    }

    /// The runtime of the test has one thread: the answer comes only if the start leaves it free.
    #[tokio::test]
    async fn other_work_goes_on_while_rights_are_handed_out() {
        let (sandbox, mut asked, answer) = stand();
        let other = async {
            asked.recv().await.unwrap();
            answer.send(()).unwrap();
        };
        let (started, ()) = tokio::join!(start(sandbox), other);
        assert_eq!(started, Ok((PathBuf::from("server"), Vec::new())));
    }

    /// A start whose time is up comes back at once. The rights are handed out to the end all the
    /// same, and the next start waits for that.
    #[tokio::test]
    async fn a_start_given_up_does_not_wait_but_the_next_one_does() {
        let (sandbox, mut asked, answer) = stand();
        let config = McpServerConfig {
            name: McpServerName::try_from("s".to_owned()).unwrap(),
            source: McpSource::User,
            transport: McpTransport::Stdio {
                command: "never-started".to_owned(),
                args: Vec::new(),
                env: BTreeMap::new(),
                cwd: None,
                sandbox: true,
            },
            enabled: true,
            startup_timeout: Duration::from_millis(1),
            tool_timeout: Duration::from_secs(1),
            tools_allow: None,
            tools_deny: Vec::new(),
        };
        let context = StartContext {
            mark: Box::new(|| Box::new(())),
            project_root: PathBuf::from("."),
            env: Arc::new(HashMap::<String, String>::new()),
            trusted_files: FilePins::new(),
            sandbox: Arc::clone(&sandbox),
            hidden_env: Vec::new(),
            proxy: Arc::default(),
            renewals: crate::Renewals::default(),
            roots: None,
            records: None,
            tools: naparnik_core::tool::WeakSharedTools::default(),
            changes: tokio::sync::watch::Sender::default(),
        };
        let server = Arc::new(Server::new(config, Arc::new(context)));
        let error = server.start().await.unwrap_err();
        assert!(error.contains(text::START_TIMEOUT), "{error}");
        assert_eq!(server.pid(), None);

        asked.recv().await.unwrap();
        let next = tokio::spawn(start(sandbox));
        tokio::task::yield_now().await;
        assert!(asked.try_recv().is_err() && !next.is_finished());
        answer.send(()).unwrap();
        asked.recv().await.unwrap();
        answer.send(()).unwrap();
        assert!(next.await.unwrap().is_ok());
    }

    /// The start of a sandbox has none of the variables hidden from it, and those it carries for the
    /// server inside.
    #[test]
    fn a_sandboxed_start_has_the_environment_of_its_launcher() {
        let marker = "NAPARNIK_CHILD_COMMAND";
        let hidden = ["LD_PRELOAD".to_owned(), marker.to_owned()];
        let start = Start {
            program: PathBuf::from("bwrap"),
            args: Vec::new(),
            env: &[],
            hidden_env: &hidden,
            launcher_env: vec![("CARRIED".to_owned(), OsString::from("/p/a.so"))],
            cwd: Path::new("."),
        };
        let mut command = Command::new(&start.program);
        set_env(&mut command, &start);
        let set: HashMap<_, _> = command.as_std().get_envs().collect();
        assert_eq!(
            set[std::ffi::OsStr::new(marker)],
            Some(std::ffi::OsStr::new("1"))
        );
        assert_eq!(set[std::ffi::OsStr::new("LD_PRELOAD")], None);
        let carried = set[std::ffi::OsStr::new("CARRIED")];
        assert_eq!(carried, Some(std::ffi::OsStr::new("/p/a.so")));
    }

    #[tokio::test]
    async fn a_panic_of_the_sandbox_refuses_the_start() {
        let (sandbox, _asked, answer) = stand();
        drop(answer);
        let refused = start(sandbox).await.unwrap_err();
        assert_eq!(refused.screen, text::SANDBOX_BROKE);
        assert_eq!(refused.model, model_text::SANDBOX_BROKE);
    }
}
