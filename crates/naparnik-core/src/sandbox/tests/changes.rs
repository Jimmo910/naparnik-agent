//! [`CommandSandbox::add_root`] while the backend works for it, and what others see meanwhile.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use super::*;

/// For what must happen; a test that passes never waits so long.
const LIMIT: Duration = Duration::from_secs(20);

type Answer = Result<(), SandboxError>;

/// Hands out rights only when the test says so.
#[derive(Debug)]
struct GrantsBackend {
    /// The added directories of the policy whose rights are asked for.
    asked: Sender<Vec<PathBuf>>,
    /// The end of that; a test that failed drops the other side.
    answers: Mutex<Receiver<Answer>>,
    /// The directories whose rights are complete.
    granted: Mutex<Vec<PathBuf>>,
    /// The added directories each command started and ended with.
    watched: Mutex<Vec<(&'static str, Vec<PathBuf>)>>,
}

impl SandboxBackend for GrantsBackend {
    fn name(&self) -> &'static str {
        "grants"
    }

    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    /// The command is the list of the added directories; refused when the rights are not those.
    fn wrap(&self, policy: &SandboxPolicy, _argv: &[String]) -> Result<Vec<String>, SandboxError> {
        if *self.granted.lock().unwrap() != policy.extra_roots {
            return Err(SandboxError::Other("half of a change".to_owned()));
        }
        Ok(names(&policy.extra_roots))
    }

    /// Commands see the added directories alone.
    fn view(&self, policy: &SandboxPolicy) -> Option<Vec<PathBuf>> {
        Some(policy.extra_roots.clone())
    }

    fn command_starts(&self, policy: &SandboxPolicy) {
        let roots = policy.extra_roots.clone();
        self.watched.lock().unwrap().push(("starts", roots));
    }

    fn command_ended(&self, policy: &SandboxPolicy) -> Option<SandboxNotice> {
        let roots = policy.extra_roots.clone();
        self.watched.lock().unwrap().push(("ends", roots));
        None
    }

    fn policy_changed(&self, policy: &SandboxPolicy) -> Answer {
        self.asked.send(policy.extra_roots.clone()).unwrap();
        let answer = self.answers.lock().unwrap().recv();
        answer.unwrap_or_else(|_| Err(SandboxError::Other("the test failed".to_owned())))?;
        *self.granted.lock().unwrap() = policy.extra_roots.clone();
        Ok(())
    }
}

struct Stand {
    backend: Arc<GrantsBackend>,
    sandbox: Arc<CommandSandbox>,
    asked: Receiver<Vec<PathBuf>>,
    answer: Sender<Answer>,
}

fn stand() -> Stand {
    let (ask, asked) = channel();
    let (answer, answers) = channel();
    let backend = Arc::new(GrantsBackend {
        asked: ask,
        answers: Mutex::new(answers),
        granted: Mutex::default(),
        watched: Mutex::default(),
    });
    let shared = Arc::clone(&backend) as Arc<dyn SandboxBackend>;
    let sandbox = new_sandbox(SandboxMode::Auto, SandboxPolicy::default(), shared);
    Stand {
        backend,
        sandbox: Arc::new(sandbox),
        asked,
        answer,
    }
}

impl Stand {
    /// What `work` gives, on a thread of its own.
    fn beside<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Arc<CommandSandbox>) -> T + Send + 'static,
    ) -> Receiver<T> {
        let (done, result) = channel();
        let sandbox = Arc::clone(&self.sandbox);
        thread::spawn(move || {
            // The test may have failed already.
            let _ignored = done.send(work(&sandbox));
        });
        result
    }

    fn add(&self, dir: &'static str) -> Receiver<Answer> {
        self.beside(move |sandbox| sandbox.add_root(Path::new(dir), None))
    }

    /// Waits until the backend is at work for a change: the directories it is asked for.
    fn asked(&self) -> Vec<String> {
        names(&self.asked.recv_timeout(LIMIT).unwrap())
    }

    fn command(&self) -> Prepared {
        self.sandbox.prepare(&["true".to_owned()])
    }
}

fn names(dirs: &[PathBuf]) -> Vec<String> {
    dirs.iter().map(|dir| dir.display().to_string()).collect()
}

fn wrapped(dirs: &[&str]) -> Prepared {
    Prepared::Wrapped(dirs.iter().map(|dir| (*dir).to_owned()).collect())
}

/// `/status` and everybody else who only looks at the policy gets the old one at once.
#[test]
fn readers_do_not_wait_while_rights_are_handed_out() {
    let s = stand();
    let added = s.add("/lib");
    assert_eq!(s.asked(), ["/lib"]);
    let seen = s.beside(|sandbox| {
        let _shown = (sandbox.status_line(), sandbox.problem(), sandbox.preamble());
        let _read = sandbox.commands_read(Path::new("/srv/a"));
        sandbox.policy().extra_roots.clone()
    });
    let seen = seen.recv_timeout(LIMIT);
    assert_eq!(seen, Ok(Vec::new()));
    s.answer.send(Ok(())).unwrap();
    assert_eq!(added.recv_timeout(LIMIT), Ok(Ok(())));
    assert_eq!(names(&s.sandbox.policy().extra_roots), ["/lib"]);
}

/// The places commands see change with the policy: not while the backend works, and not at all when it
/// fails.
#[test]
fn the_view_has_a_directory_only_after_the_change() {
    let s = stand();
    let sees = |dir: &str| s.sandbox.visible().unwrap().contains(dir);
    let failed = s.add("/bad");
    assert_eq!(s.asked(), ["/bad"]);
    assert!(!sees("/bad"), "at work");
    let error = SandboxError::Other("no rights".to_owned());
    s.answer.send(Err(error.clone())).unwrap();
    assert_eq!(failed.recv_timeout(LIMIT), Ok(Err(error)));
    let added = s.add("/lib");
    assert_eq!(s.asked(), ["/lib"]);
    s.answer.send(Ok(())).unwrap();
    assert_eq!(added.recv_timeout(LIMIT), Ok(Ok(())));
    assert!(sees("/lib") && !sees("/bad"));
}

/// A command that starts or ends during a change does it with the whole new policy, when its rights
/// are there.
#[test]
fn a_command_never_meets_half_of_a_change() {
    let s = stand();
    assert_eq!(s.command(), wrapped(&[]));
    let running = s.sandbox.command_starts();
    let added = s.add("/lib");
    assert_eq!(s.asked(), ["/lib"]);
    let started = s.beside(|sandbox| sandbox.prepare(&["true".to_owned()]));
    let ended = s.beside(move |_| running.finish());
    s.answer.send(Ok(())).unwrap();
    assert_eq!(added.recv_timeout(LIMIT), Ok(Ok(())));
    assert_eq!(started.recv_timeout(LIMIT), Ok(wrapped(&["/lib"])));
    assert_eq!(ended.recv_timeout(LIMIT), Ok(None));
    let lib = vec![PathBuf::from("/lib")];
    let watched = s.backend.watched.lock().unwrap();
    assert_eq!(*watched, [("starts", Vec::new()), ("ends", lib)]);
}

/// Two changes at once go one after the other, and the second one knows of the first.
#[test]
fn two_changes_at_once_are_both_kept() {
    let s = stand();
    let first = s.add("/one");
    assert_eq!(s.asked(), ["/one"]);
    let second = s.add("/two");
    s.answer.send(Ok(())).unwrap();
    assert_eq!(first.recv_timeout(LIMIT), Ok(Ok(())));
    assert_eq!(s.asked(), ["/one", "/two"]);
    s.answer.send(Ok(())).unwrap();
    assert_eq!(second.recv_timeout(LIMIT), Ok(Ok(())));
    assert_eq!(s.command(), wrapped(&["/one", "/two"]));
}

/// What failed leaves nothing behind: commands go on with the old policy, and so does the next
/// change.
#[test]
fn a_failed_change_leaves_the_old_policy() {
    let s = stand();
    let error = SandboxError::Other("no rights".to_owned());
    let failed = s.add("/bad");
    assert_eq!(s.asked(), ["/bad"]);
    s.answer.send(Err(error.clone())).unwrap();
    assert_eq!(failed.recv_timeout(LIMIT), Ok(Err(error)));
    assert_eq!(s.command(), wrapped(&[]));
    let added = s.add("/lib");
    assert_eq!(s.asked(), ["/lib"]);
    s.answer.send(Ok(())).unwrap();
    assert_eq!(added.recv_timeout(LIMIT), Ok(Ok(())));
    assert_eq!(s.command(), wrapped(&["/lib"]));
}
