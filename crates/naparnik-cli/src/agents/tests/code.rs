//! Code agents: a real repository, a real copy, real commands.

#![cfg(test)]

use std::path::{Path, PathBuf};
use std::process::Command;

use naparnik_core::config::{Dirs, SandboxMode, SandboxSettings};
use naparnik_core::session::{JournalWriter, SessionLock, SessionMeta, journal_path};
use naparnik_tools::worktree::Error;

use super::*;

mod current_roots;
mod leftovers;
mod patches;

/// A session id without a journal.
pub(super) const SESSION: &str = "20260101T000000Z-aaaaaa";

pub(super) fn real_sandbox(config: &Path, tmp: &Path) -> Box<host::SandboxFor> {
    sandbox_beside(config, tmp, Arc::new(CommandSandbox::off()))
}

/// [`real_sandbox`] for the agents of a session with the sandbox `session`.
fn sandbox_beside(
    config: &Path,
    tmp: &Path,
    session: Arc<CommandSandbox>,
) -> Box<host::SandboxFor> {
    let dirs = Dirs {
        config: config.to_owned(),
        data: tmp.join("data"),
    };
    let settings = SandboxSettings {
        mode: SandboxMode::Auto,
        ..SandboxSettings::default()
    };
    setup::sandbox_for(dirs, settings, Vec::new(), session)
}

pub(super) fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {error}");
    String::from_utf8(out.stdout).unwrap()
}

/// [`project`] with a commit of `src/a.rs` and `src/b.rs`, then an uncommitted change of the
/// second and an untracked file.
pub(super) fn repository() -> tempfile::TempDir {
    let tmp = project();
    let root = tmp.path().join("proj");
    git(&root, &["init", "-q"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("src/b.rs"), "one\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    std::fs::write(root.join("src/b.rs"), "one\ndirty\n").unwrap();
    std::fs::write(root.join("notes.txt"), "mine\n").unwrap();
    tmp
}

/// Every file of the project (the index too, but not the rest of `.git`) with its bytes.
fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = vec![(
        PathBuf::from("index"),
        std::fs::read(root.join(".git/index")).unwrap(),
    )];
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if !path.ends_with(".git") {
                    dirs.push(path);
                }
            } else {
                files.push((path.clone(), std::fs::read(&path).unwrap()));
            }
        }
    }
    files.sort();
    files
}

pub(super) fn calls(calls: Vec<(String, String, String)>) -> Reply {
    Reply::Say(String::new(), calls)
}

pub(super) fn coder(id: &str, task: &str) -> (String, String, String) {
    let args = json!({"title": format!("T-{task}"), "task": task, "role": "code"});
    call(id, "run_agent", &args)
}

pub(super) fn write(id: &str, path: &str, content: &str) -> (String, String, String) {
    call(id, "write_file", &json!({"path": path, "content": content}))
}

pub(super) fn command(id: &str, command: &str) -> (String, String, String) {
    call(id, "run_command", &json!({"command": command}))
}

pub(super) fn apply(id: &str, agent: &str) -> (String, String, String) {
    call(id, "apply_agent_patch", &json!({"agent": agent}))
}

/// The replies of an agent that rewrites an existing file.
fn rewrite(path: &str, content: &str) -> Vec<Reply> {
    vec![
        read("r1", path),
        calls(vec![write("w1", path, content)]),
        say("Сделал."),
    ]
}

/// One code agent, then the parent's further `replies`.
pub(super) fn one_coder(agent: Vec<Reply>, replies: Vec<Reply>) -> Fake {
    let mut parent = vec![calls(vec![coder("c1", "task-1")])];
    parent.extend(replies);
    Fake::new(vec![(PARENT, parent), ("task-1", agent)])
}

impl Session {
    pub(super) fn root(&self) -> PathBuf {
        self.tmp.path().join("proj")
    }

    /// The end of a code agent's turn: its copy, patch and removal are real Git, so the wait is
    /// [`GIT_WAIT`], not the [`WAIT`] of the tests of the fake server. Visible to the tests of the
    /// other modules, which also run code agents and patches.
    pub(super) async fn turn_git(&mut self) -> Vec<Event> {
        self.until_within(GIT_WAIT, turn_ended).await
    }

    /// [`until`](Session::until) for the events of a code agent, which come after its Git work.
    pub(super) async fn until_git(&mut self, pred: impl Fn(&Event) -> bool) -> Vec<Event> {
        self.until_within(GIT_WAIT, pred).await
    }

    fn file(&self, path: &str) -> String {
        std::fs::read_to_string(self.root().join(path)).unwrap()
    }

    /// The worktree in a session with one code agent.
    fn agent_copy(&self) -> PathBuf {
        std::fs::read_dir(agents_dir(self.tmp.path()))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.is_dir())
            .unwrap()
    }

    /// No copy is left, on disk or in the repository.
    pub(super) async fn no_copies(&self) {
        // Not `Agents::wait_agents`: it gives up after `SETTLE_TIMEOUT` and says nothing, and what
        // is waited for here is real Git removing a copy. The wait is the test's own, so its
        // expiry is reported as such.
        let permits = tokio::time::timeout(GIT_WAIT, self.agents.0.acquire_many(MAX_AGENTS))
            .await
            .expect("the agents did not settle")
            .expect("the session is closed");
        drop(permits);
        assert_eq!(self.agents.0.available_permits(), MAX_AGENTS as usize);
        assert_eq!(copies(self.tmp.path()), 0);
        let list = git(&self.root(), &["worktree", "list", "--porcelain"]);
        assert_eq!(list.matches("worktree ").count(), 1, "{list}");
    }
}

fn agents_dir(tmp: &Path) -> PathBuf {
    dir_of(&tmp.join("data"), SESSION)
}

fn copies(tmp: &Path) -> usize {
    let entries = std::fs::read_dir(agents_dir(tmp)).into_iter().flatten();
    entries
        .filter(|e| e.as_ref().unwrap().path().is_dir())
        .count()
}

#[tokio::test]
async fn a_code_agent_returns_a_patch_that_is_applied_once() {
    let agent = vec![
        read("r1", "src/b.rs"),
        calls(vec![
            write("w1", "src/b.rs", "one\ndirty\nагент\n"),
            write("w2", "src/new.rs", "new\n"),
        ]),
        calls(vec![command("x1", "exit 3")]),
        say("Все тесты прошли."),
    ];
    let parent = vec![
        say("Патч готов."),
        calls(vec![apply("p1", "agent-1"), apply("p2", "agent-1")]),
        calls(vec![apply("p3", "agent-9")]),
        say("Итог."),
    ];
    let tmp = repository();
    let before = snapshot(&tmp.path().join("proj"));
    let mut session = Session::start_in(tmp, one_coder(agent, parent), &Options::default());
    let events = session.turn_git().await;

    let result = result(&session);
    let text = text_of(&result);
    assert_eq!(result.status, ToolStatus::Ok, "{text}");
    for line in [
        "(code: T-task-1)\nStatus: done\n",
        "copy only: src/b.rs +1 -0, src/new.rs +1 -0\n",
        "agent-1.patch\nIt is not applied",
        "Command: exit 3 -> exit code: 3\n",
        "did not have: 1: notes.txt\n",
    ] {
        assert!(text.contains(line), "{line:?} not in\n{text}");
    }
    assert!(!text.contains("NOT run"), "{text}");
    let progress = progress_of(&events, "c1");
    let last = "готово, изменено файлов: 2, патч agent-1";
    assert_eq!(progress.last().map(String::as_str), Some(last));
    assert_eq!(snapshot(&session.root()), before);
    session.no_copies().await;

    session.op(Op::UserInput {
        text: format!("{PARENT}: применяй"),
    });
    session.turn_git().await;
    assert_eq!(session.file("src/b.rs"), "one\ndirty\nагент\n");
    assert_eq!(session.file("src/new.rs"), "new\n");
    assert_eq!(session.file("notes.txt"), "mine\n");
}

#[tokio::test]
async fn agents_on_different_files_run_together_and_both_apply() {
    let both = calls(vec![coder("c1", "task-1"), coder("c2", "task-2")]);
    let applied = calls(vec![apply("p1", "agent-1"), apply("p2", "agent-2")]);
    let fake = Fake::new(vec![
        (PARENT, vec![both, applied, say("Итог.")]),
        ("task-1", rewrite("src/a.rs", "one\nfirst\n")),
        ("task-2", rewrite("src/b.rs", "second\n")),
    ]);
    let mut session = Session::start_in(repository(), fake, &Options::default());
    session.turn_git().await;
    for result in session.fake.results(PARENT, 0) {
        let text = text_of(&result);
        assert!(text.contains("The tests were NOT run"), "{text}");
        assert!(!text.contains("WARNING"), "{text}");
    }
    for result in session.fake.results(PARENT, 1) {
        assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
    }
    assert_eq!(session.file("src/a.rs"), "one\nfirst\n");
    assert_eq!(session.file("src/b.rs"), "second\n");
    session.no_copies().await;
}

#[tokio::test]
async fn a_second_patch_of_the_same_file_is_a_conflict_and_changes_nothing() {
    let fake = Fake::new(vec![
        (
            PARENT,
            vec![
                calls(vec![coder("c1", "task-1")]),
                calls(vec![coder("c2", "task-2")]),
                calls(vec![apply("p1", "agent-1")]),
                calls(vec![
                    apply("p2", "agent-2"),
                    apply("p3", "agent-1"),
                    apply("p4", "agent-7"),
                ]),
                say("Итог."),
            ],
        ),
        ("task-1", rewrite("src/a.rs", "one\nfirst\n")),
        (
            "task-2",
            vec![
                read("r1", "src/a.rs"),
                calls(vec![
                    write("w1", "src/a.rs", "one\nsecond\n"),
                    write("w2", "src/c.rs", "c\n"),
                ]),
                say("Сделал."),
            ],
        ),
    ]);
    let mut session = Session::start_in(repository(), fake, &Options::default());
    session.turn_git().await;
    let second = session.fake.results(PARENT, 1).remove(0);
    let warning = "WARNING: the unapplied patch of agent-1 changes the same files";
    assert!(text_of(&second).contains(warning), "{second:?}");
    assert_eq!(session.fake.results(PARENT, 2)[0].status, ToolStatus::Ok);
    let refused = session.fake.results(PARENT, 3);
    for (result, why) in refused.iter().zip([
        "conflict, nothing was changed",
        "already applied",
        "patches not applied yet: agent-2",
    ]) {
        assert_eq!(result.status, ToolStatus::Error);
        assert!(text_of(result).contains(why), "{result:?}");
    }
    assert!(text_of(&refused[0]).contains("src/a.rs"), "{refused:?}");
    assert_eq!(session.file("src/a.rs"), "one\nfirst\n");
    assert!(!session.root().join("src/c.rs").exists());
}

#[tokio::test]
async fn an_agent_that_changed_nothing_has_no_patch() {
    let fake = one_coder(vec![say("Нечего менять.")], vec![say("Итог.")]);
    let mut session = Session::start_in(repository(), fake, &Options::default());
    session.turn_git().await;
    let result = result(&session);
    let text = text_of(&result);
    assert!(
        text.contains("Changed files: none, there is no patch\n"),
        "{text}"
    );
    assert!(!text.contains("NOT run"), "{text}");
    session.no_copies().await;
}

#[tokio::test]
async fn a_failed_agent_reports_the_unsaved_patch_advice_only_in_the_result() {
    let work = calls(vec![command("g1", "git init -q inner")]);
    let fake = one_coder(vec![work, Reply::Fail], vec![say("Итог.")]);
    let mut session = Session::start_in(repository(), fake, &Options::default());
    let events = session.turn_git().await;
    let failed = result(&session);
    assert_eq!(failed.status, ToolStatus::Error);
    let model = text_of(&failed);
    assert!(model.contains("could NOT be saved"), "{model}");
    assert!(model.contains("\"inner\""), "{model}");
    let screen = events.iter().find_map(|event| match event {
        Event::ToolCallFinished { output_preview, .. } if output_preview.contains("сбой") => {
            Some(first_line(output_preview))
        }
        _ => None,
    });
    let line = screen.unwrap();
    assert!(line.chars().count() > 200, "{line}");
    assert!(line.contains("патч не сохранён"), "{line}");
    assert!(line.contains("\"inner\""), "{line}");
    let path = session.agent_copy().display().to_string();
    let (command, _) = removal_commands(&path);
    assert!(line.contains(&path) && line.ends_with(&command), "{line}");

    // The TUI receives a short progress line and the full first line above.
    let progress = progress_of(&events, "c1");
    assert_eq!(progress.last().unwrap(), "сбой, патч не сохранён");

    let mut err = Vec::new();
    let mut renderer = crate::render::Renderer::new(Vec::new(), &mut err);
    for event in &events {
        renderer.event(event).unwrap();
    }
    let shown = String::from_utf8(err).unwrap();
    assert!(shown.contains("сбой, патч не сохранён\n"), "{shown}");
    assert!(shown.contains(&format!("ошибка: {line}")), "{shown}");
    assert_eq!(shown.matches("патч не сохранён (").count(), 1, "{shown}");
    assert_eq!(shown.matches(&command).count(), 1, "{shown}");
}

#[tokio::test]
async fn a_failed_or_interrupted_agent_leaves_a_partial_patch_and_no_copy() {
    let work = || calls(vec![write("w1", "src/new.rs", "half\n")]);
    let fake = one_coder(vec![work(), Reply::Fail], vec![say("Итог.")]);
    let mut session = Session::start_in(repository(), fake, &Options::default());
    session.turn_git().await;
    let failed = result(&session);
    assert_eq!(failed.status, ToolStatus::Error);
    let text = text_of(&failed);
    assert!(text.contains("Status: failed: "), "{text}");
    assert!(text.contains("Patch (PARTIAL: "), "{text}");
    session.no_copies().await;

    let fake = one_coder(vec![work(), Reply::Hang], vec![]);
    let mut session = Session::start_in(repository(), fake, &Options::default());
    while session.fake.sent("task-1").len() < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    session.op(Op::Interrupt);
    let events = session.turn_git().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    // The turn is over, and the user still learns about the saved work.
    let partial = |e: &Event| {
        matches!(e, Event::Notice { message }
            if message.contains("частичный патч agent-1") && message.contains("src/new.rs"))
    };
    session.until_git(partial).await;
    session.no_copies().await;
    assert!(
        agents_dir(session.tmp.path())
            .join("agent-1.patch")
            .exists()
    );
}

/// The questions of each mode, by their summaries.
#[tokio::test]
async fn the_modes_of_the_session_hold_for_the_agent_and_for_the_patch() {
    for (mode, expected) in [
        (
            PermissionMode::Ask,
            vec![
                "code: T-task-1",
                "src/new.rs",
                "exit 0",
                "agent-1: src/new.rs",
            ],
        ),
        (PermissionMode::AutoEdit, vec!["code: T-task-1", "exit 0"]),
        (PermissionMode::FullAuto, vec![]),
    ] {
        let agent = vec![
            calls(vec![write("w1", "src/new.rs", "new\n")]),
            calls(vec![command("x1", "exit 0")]),
            say("Сделал."),
        ];
        let parent = vec![calls(vec![apply("p1", "agent-1")]), say("Итог.")];
        let options = Options {
            mode,
            ..Options::default()
        };
        let mut session = Session::start_in(repository(), one_coder(agent, parent), &options);
        for summary in expected {
            let asked = session.asked(Decision::Allow).await;
            assert_eq!(asked.summary, summary, "{mode}");
            if summary.starts_with("agent-1") {
                let diff = asked.preview.unwrap();
                assert!(diff.contains("+++ b/src/new.rs"), "{diff}");
            }
        }
        assert_eq!(questions(&session.turn_git().await), 0, "{mode}");
        assert_eq!(session.file("src/new.rs"), "new\n", "{mode}");
    }
}

#[tokio::test]
async fn plan_mode_and_deny_rules_refuse_the_patch() {
    let agent = || {
        vec![
            calls(vec![
                write("w1", "src/no.rs", "no\n"),
                command("x1", "echo made > src/no.rs"),
            ]),
            say("Сделал."),
        ]
    };
    let parent = |last: Reply| vec![last, calls(vec![apply("p1", "agent-1")]), say("Итог.")];
    // The rule names the file tool: it holds in the copy, and for the patch as well.
    let options = Options {
        rules: PermissionRules {
            deny: vec!["write_file(src/no.rs)".into()],
            ..PermissionRules::default()
        },
        ..Options::default()
    };
    let fake = one_coder(agent(), parent(calls(vec![apply("p0", "agent-1")])));
    let mut session = Session::start_in(repository(), fake, &options);
    session.turn_git().await;
    let written = session.fake.results("task-1", 0);
    assert_eq!(written[0].status, ToolStatus::Rejected);
    assert_eq!(written[1].status, ToolStatus::Ok);
    let refused = session.fake.results(PARENT, 1).remove(0);
    assert_eq!(refused.status, ToolStatus::Error);
    assert!(text_of(&refused).contains("src/no.rs"), "{refused:?}");
    assert!(!session.root().join("src/no.rs").exists());

    let fake = one_coder(agent(), parent(say("Готов.")));
    let mut session = Session::start_in(repository(), fake, &Options::default());
    session.turn_git().await;
    session.op(Op::SetMode {
        mode: PermissionMode::Plan,
    });
    session.op(Op::UserInput {
        text: format!("{PARENT}: применяй"),
    });
    session.turn().await;
    let sent = session.fake.sent(PARENT);
    let OutgoingContent::ToolResults(results) = &sent.last().unwrap().content else {
        panic!("{sent:?}")
    };
    assert_eq!(results[0].status, ToolStatus::Rejected, "{results:?}");
    assert!(!session.root().join("src/no.rs").exists());
}

#[tokio::test]
async fn the_original_project_and_secrets_are_closed() {
    let tmp = repository();
    let original = tmp.path().join("proj/src/a.rs");
    let sibling = tmp.path().join("outside.txt");
    let agent = vec![
        calls(vec![
            write("w1", original.to_str().unwrap(), "evil\n"),
            write("w2", sibling.to_str().unwrap(), "evil\n"),
            write("w3", ".env", "A=1\n"),
        ]),
        calls(vec![command("x1", "echo A=1 > .env")]),
        say("Сделал."),
    ];
    let parent = vec![calls(vec![apply("p1", "agent-1")]), say("Итог.")];
    let before = snapshot(&tmp.path().join("proj"));
    let mut session = Session::start_in(tmp, one_coder(agent, parent), &Options::default());
    let asked = session.asked(no()).await;
    assert!(asked.summary.ends_with("outside.txt"), "{}", asked.summary);
    assert!(asked.reason.contains("write_file"), "{}", asked.reason);
    assert_eq!(questions(&session.turn_git().await), 0);
    for refused in session.fake.results("task-1", 0) {
        assert_eq!(refused.status, ToolStatus::Rejected, "{refused:?}");
    }
    let patch = session.fake.results(PARENT, 1).remove(0);
    assert_eq!(patch.status, ToolStatus::Rejected, "{patch:?}");
    assert_eq!(snapshot(&session.root()), before);
    assert_eq!(std::fs::read_to_string(sibling).unwrap(), "x\n");
}

/// macOS and Windows: the copy lies in the directory of the settings, which is closed to the file
/// tools. The agent reads and edits its copy all the same, and nothing else there.
#[tokio::test]
async fn a_copy_in_the_settings_directory_is_open_to_its_agent_only() {
    let tmp = repository();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("notes.txt"), "private\n").unwrap();
    let notes = data.join("notes.txt").to_str().unwrap().to_owned();
    let agent = vec![
        read("r1", "src/a.rs"),
        calls(vec![
            call("r2", "read_file", &json!({"path": notes})),
            write("w1", &notes, "evil\n"),
            write("w2", "src/a.rs", "one\nedited\n"),
            write("w3", "src/c.rs", "new\n"),
        ]),
        say("Сделал."),
    ];
    let options = Options {
        one_dir: true,
        ..Options::default()
    };
    let fake = one_coder(
        agent,
        vec![calls(vec![apply("p1", "agent-1")]), say("Итог.")],
    );
    let mut session = Session::start_in(tmp, fake, &options);
    assert_eq!(questions(&session.turn_git().await), 0);
    let read = session.fake.results("task-1", 0).remove(0);
    assert_eq!(read.status, ToolStatus::Ok, "{read:?}");
    let results = session.fake.results("task-1", 1);
    for (result, status) in results.iter().zip([
        ToolStatus::Rejected,
        ToolStatus::Rejected,
        ToolStatus::Ok,
        ToolStatus::Ok,
    ]) {
        assert_eq!(result.status, status, "{result:?}");
        assert!(!text_of(result).contains("private"), "{result:?}");
    }
    assert_eq!(results.len(), 4);
    assert_eq!(std::fs::read_to_string(notes).unwrap(), "private\n");
    assert_eq!(session.fake.results(PARENT, 1)[0].status, ToolStatus::Ok);
    assert_eq!(session.file("src/a.rs"), "one\nedited\n");
    assert_eq!(session.file("src/c.rs"), "new\n");
    session.no_copies().await;
}

/// Windows asks about the right to delete apart from writing: the sandbox of the copy is told to keep
/// the files of the original.
#[test]
fn the_original_keeps_its_files() {
    let tmp = project();
    let (copy, original) = (tmp.path().join("copy"), tmp.path().join("proj"));
    std::fs::create_dir(&copy).unwrap();
    let sandbox = real_sandbox(&tmp.path().join("config"), tmp.path())(&copy, &original);
    let original = original.canonicalize().unwrap();
    assert!(sandbox.policy().delete_deny.contains(&original));
}

/// The project is itself a linked worktree. Its copy names the same common directory.
#[cfg(target_os = "linux")]
#[test]
fn the_agent_protects_the_common_git_directory_of_the_project() {
    use naparnik_core::sandbox::{ScanLimits, bwrap};

    let tmp = repository();
    let base = tmp.path().canonicalize().unwrap();
    let main = base.join("proj");
    let project = base.join("linked");
    let copy = base.join("data/agents/copy");
    git(&main, &["worktree", "add", "--detach", "../linked"]);
    git(
        &project,
        &["worktree", "add", "--detach", "../data/agents/copy"],
    );
    let sandbox = real_sandbox(&base.join("config"), &base)(&copy, &project);
    let policy = sandbox.policy();
    assert_eq!(policy.git_roots, [copy]);
    assert!(main.starts_with(&policy.temp_dir));
    let mounts = bwrap::resolve_mounts(&policy, ScanLimits::default(), &[]).unwrap();
    assert!(mounts.read_only.contains(&project));
    assert!(mounts.read_only.contains(&main.join(".git")));
}

/// Runs the test `name` of this program again with `TMPDIR` set to a directory of its own; `false`
/// in that second run.
fn ran_with_own_tmpdir(name: &str) -> bool {
    const CHILD: &str = "NAPARNIK_TEST_TEMP";
    if std::env::var_os(CHILD).is_some() {
        return false;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", name]).env(CHILD, "1");
    let out = child.env("TMPDIR", temp.path()).output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && said.contains("1 passed"), "{said}");
    true
}

/// The project rules apply to an added directory inside the system temp directory without giving
/// the agent rights to it. On Linux commands write to the system temp directory
/// only when `TMPDIR` names one, so the test starts itself with it. Windows uses private temp.
#[test]
fn the_agent_searches_the_added_directories_for_repositories() {
    use naparnik_core::sandbox::{PROJECT_WRITE_DENY, SandboxPolicy, ScanLimits, bwrap, seatbelt};
    const NAME: &str =
        "agents::tests::code::the_agent_searches_the_added_directories_for_repositories";

    if cfg!(target_os = "linux") && ran_with_own_tmpdir(NAME) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let (copy, original) = (base.join("copy"), base.join("proj"));
    let lib = base.join("lib");
    for dir in [&copy, &original, &lib.join(".git"), &lib.join(".naparnik")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let secret = lib.join(".env");
    std::fs::write(&secret, "x").unwrap();
    let session = Arc::new(CommandSandbox::off());
    let start = sandbox_beside(&base.join("config"), &base, Arc::clone(&session));
    let before = start(&copy, &original).policy();
    assert_eq!(before.git_roots, std::slice::from_ref(&copy));

    session.add_root(&lib, None).unwrap();
    let after = start(&copy, &original).policy();
    let git = lib.join(".git");
    assert_eq!(after.write_roots, before.write_roots);
    assert_eq!(after.readable, before.readable);
    assert!(after.extra_roots.is_empty());
    if cfg!(windows) {
        assert_eq!(after, before);
        return;
    }
    assert_eq!(after.git_roots, [copy, lib.clone()]);
    let limits = ScanLimits::default();
    assert_eq!(
        after.project_secrets(limits).unwrap(),
        std::slice::from_ref(&secret)
    );
    for rel in PROJECT_WRITE_DENY {
        assert!(after.write_deny.contains(&lib.join(rel)));
    }
    if cfg!(target_os = "linux") {
        let mounts = |p: &SandboxPolicy| bwrap::resolve_mounts(p, limits, &[]).unwrap();
        let control = mounts(&before);
        assert!(!control.read_only.contains(&git));
        assert!(!control.hidden_files.contains(&secret));
        let actual = mounts(&after);
        assert!(actual.read_only.contains(&git));
        assert!(actual.read_only.contains(&lib.join(".naparnik")));
        assert!(actual.hidden_files.contains(&secret));
    } else {
        let profile = seatbelt::profile(&after).unwrap();
        for rel in PROJECT_WRITE_DENY {
            let path = lib.join(rel);
            assert!(profile.params.iter().any(|(key, value)| {
                key.starts_with("WRITE_DENY_")
                    && Path::new(value) == path
                    && profile.text.lines().any(|line| {
                        line.starts_with("(deny file-write*") && line.contains(key.as_str())
                    })
            }));
        }
    }
}

/// The command sandbox of the copy: the copy is writable, the original project is not and cannot
/// be read either; git still works.
#[cfg(unix)]
#[tokio::test]
async fn commands_cannot_reach_the_original_project() {
    let tmp = repository();
    let probe = real_sandbox(&tmp.path().join("config"), tmp.path())(tmp.path(), tmp.path());
    if !probe.is_active() {
        assert!(std::env::var_os("NAPARNIK_REQUIRE_SANDBOX_TESTS").is_none());
        eprintln!("skipped: {}", probe.status_line());
        return;
    }
    let journals = tmp.path().join("data/sessions");
    std::fs::create_dir_all(&journals).unwrap();
    std::fs::write(journals.join("other"), "journal\n").unwrap();
    let original = tmp.path().join("proj").canonicalize().unwrap();
    let original = original.display();
    let script = format!(
        "echo made > made.txt; echo evil > '{original}/evil.txt'; cat '{original}/src/a.rs'; \
         cat '{original}/../data/sessions/other'; git status --short; exit 0"
    );
    let agent = vec![calls(vec![command("x1", &script)]), say("Сделал.")];
    let options = Options {
        sandboxed: true,
        ..Options::default()
    };
    let before = snapshot(&tmp.path().join("proj"));
    let mut session = Session::start_in(tmp, one_coder(agent, vec![say("Итог.")]), &options);
    session.turn_git().await;
    let output = session.fake.results("task-1", 0).remove(0);
    let output = text_of(&output);
    assert!(output.starts_with("exit code: 0"), "{output}");
    assert!(!output.contains("one\ntwo"), "{output}");
    assert!(!output.contains("journal\n"), "{output}");
    assert!(output.contains("?? made.txt"), "{output}");
    let result = result(&session);
    let changed = "copy only: made.txt +1 -0\n";
    assert!(text_of(&result).contains(changed), "{result:?}");
    assert_eq!(snapshot(&session.root()), before);
    session.no_copies().await;
}

#[test]
fn another_owner_calls_for_the_users_permission() {
    let result = tool::no_copy(&Error::Untrusted("work/project".into()));
    for part in [
        "another user",
        "only if they trust",
        "safe.directory",
        "role run",
        "research",
    ] {
        assert!(result.text.contains(part), "{result:?}");
    }
    assert!(result.text.ends_with(": work/project"), "{result:?}");
    for part in ["git init", "commit"] {
        assert!(!result.text.contains(part), "{result:?}");
    }
}

/// The schema of `run_agent` asks for a commit only when that is what the project lacks.
#[test]
fn the_missing_code_role_names_a_commit_only_when_there_is_none() {
    for error in [Error::NotRepository, Error::NoCommits] {
        assert!(model_text::no_code_role(&error).contains("commit"));
    }
    let slow = Error::Timeout(Duration::from_secs(3));
    for error in [Error::Untrusted("work/project".into()), slow] {
        let text = model_text::no_code_role(&error);
        assert!(text.contains("cannot be copied"), "{text}");
        assert!(!text.contains("commit"), "{text}");
    }
}

/// What both interfaces show of a failed call.
fn first_line(text: &str) -> &str {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    lines.next().unwrap()
}

/// The directory is long enough to go beyond the limit of other reasons.
#[test]
fn advice_about_another_owner_ends_with_the_command() {
    let path = format!("work/мой $проект/{}", "x".repeat(500));
    let untrusted = || Error::Untrusted(PathBuf::from(&path));
    let argument = if cfg!(windows) {
        "<каталог>".to_owned()
    } else {
        format!("'{path}'")
    };
    let command = format!("git config --global --add safe.directory {argument}");
    let project = store::Project::Unknown;
    for message in [
        tool::no_copy(&untrusted()).display.unwrap(),
        text::copy_left(Path::new("work/copy"), &untrusted(), &project),
        text::not_applied(&untrusted()),
    ] {
        let drawn = first_line(&message);
        assert!(drawn.contains(&path), "{message}");
        assert!(drawn.ends_with(&command), "{message}");
    }
}

/// One advice at a time: the one about the copy.
#[test]
fn an_unsaved_patch_of_another_owner_names_the_cause_only() {
    let (copy, project) = (Path::new("work/copy"), store::Project::Unknown);
    let error = Error::Untrusted(copy.into());
    let shown = text::patch_failed(&error, copy, &project);
    assert!(shown.contains("другому пользователю"), "{shown}");
    assert!(shown.contains("git worktree remove"), "{shown}");
    assert!(!shown.contains("safe.directory"), "{shown}");
    let model = model_text::patch_failed(&error.to_string(), copy, &project);
    assert!(model.ends_with(": work/copy"), "{model}");
}

/// The temporary directory itself can call for a placeholder on Windows.
fn removal_commands(path: &str) -> (String, String) {
    let command = "git worktree remove --force --force";
    if crate::copy::text::manual_path(path, cfg!(windows)) {
        (
            format!("{command} <каталог>"),
            format!("{command} <directory>"),
        )
    } else {
        let quoted = if cfg!(windows) {
            format!("{command} \"{path}\"")
        } else {
            format!("{command} '{}'", path.replace('\'', r"'\''"))
        };
        (quoted.clone(), quoted)
    }
}

#[cfg(unix)]
#[test]
fn a_lossy_directory_never_becomes_a_command_argument() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let project = store::Project::Unknown;
    let copy = Path::new(OsStr::from_bytes(b"work/bad\xffname"));
    let registration = Error::Registration(std::io::Error::other("busy"));
    let unlock = text::copy_left(copy, &registration, &project);
    assert!(unlock.contains("git worktree unlock <каталог>"));
    assert!(crate::text::git_untrusted(copy).ends_with("safe.directory <каталог>"));
    let screen = text::unsaved(copy, &project);
    assert!(screen.contains("git worktree remove --force --force <каталог>"));
    let model = model_text::patch_failed("busy", copy, &project);
    assert!(model.contains("git worktree remove --force --force <directory>"));
}

#[cfg(unix)]
#[test]
fn agent_commands_quote_the_directory_like_safe_directory() {
    let path = "work/it's $mine\x60";
    let copy = Path::new(path);
    let project = store::Project::Unknown;
    let argument = "'work/it'\\''s $mine\x60'";
    assert!(crate::text::git_untrusted(copy).ends_with(argument));
    let registration = Error::Registration(std::io::Error::other("busy"));
    let unlock = text::copy_left(copy, &registration, &project);
    assert!(unlock.contains(&format!("git worktree unlock {argument}")));
    for message in [
        text::unsaved(copy, &project),
        model_text::patch_failed("busy", copy, &project),
    ] {
        let remove = format!("git worktree remove --force --force {argument}");
        assert!(message.contains(&remove), "{message}");
    }
    let model = model_text::patch_failed("busy", Path::new("a\x1bb"), &project);
    assert!(model.contains("git worktree remove --force --force <directory>"));
}

#[test]
fn a_copy_timeout_has_separate_screen_and_model_texts() {
    let result = tool::no_copy(&Error::Timeout(Duration::from_secs(120)));
    assert!(
        result
            .text
            .contains("Git did not finish within 120 seconds")
    );
    assert!(!result.text.contains("git init"));
    for part in ["role run", "research"] {
        assert!(result.text.contains(part), "{result:?}");
    }
    let screen = result.display.unwrap();
    assert!(
        screen.ends_with("git не завершил работу за 120 с"),
        "{screen}"
    );
}

#[test]
fn slow_includes_are_not_a_request_for_a_commit() {
    let limit = Duration::from_secs(3);
    for error in [Error::IncludeTimeout(limit), Error::CheckTimeout(limit)] {
        let message = tool::no_copy(&error).text;
        assert!(
            message.contains("If it fails again, tell the user."),
            "{message}"
        );
    }
    let result = tool::no_copy(&Error::IncludeTimeout(Duration::from_secs(3)));
    assert!(result.text.contains("included"), "{result:?}");
    assert!(result.text.contains("3 seconds"), "{result:?}");
    assert!(!result.text.contains("git init"));
    let screen = result.display.unwrap();
    assert!(screen.contains("подключённые файлы настроек git за 3 с"));
}

#[cfg(windows)]
#[test]
fn windows_agent_advice_keeps_the_directory_out_of_commands() {
    let path = "work/мой $проект";
    let copy = Path::new(path);
    let project = store::Project::Unknown;
    let registration = Error::Registration(std::io::Error::other("busy"));
    let refusal = tool::no_copy(&Error::Untrusted(copy.into()));
    let note = format!("Каталог для команды: {path}. Подставьте его вместо <каталог>");
    for (message, command) in [
        (refusal.display.unwrap(), "safe.directory <каталог>"),
        (
            text::copy_left(copy, &registration, &project),
            "git worktree unlock <каталог>.",
        ),
        (
            text::unsaved(copy, &project),
            "git worktree remove --force --force <каталог>",
        ),
    ] {
        let drawn = first_line(&message);
        assert!(drawn.contains(&note), "{message}");
        assert!(drawn.contains(command), "{message}");
        assert!(!message.contains(&format!("\"{path}\"")), "{message}");
    }
    let model = model_text::patch_failed("busy", copy, &project);
    assert!(model.contains("git worktree remove --force --force <directory>"));
    let note = format!("The directory for the command: {path}. ");
    assert!(model.contains(&note), "{model}");
    let root = Path::new(r"C:\");
    let screen = text::unsaved(root, &project);
    assert!(screen.ends_with("--force <каталог>"), "{screen}");
    let model = model_text::patch_failed("busy", root, &project);
    assert!(model.contains("--force <directory>"), "{model}");
}

/// Asking the user about an agent that cannot start would only waste the answer.
#[tokio::test]
async fn a_code_agent_without_commits_is_refused_without_a_question() {
    for (init, model, screen) in [
        (false, "not a Git repository", "проект не в репозитории git"),
        (true, "repository has no commits", "нет ни одного коммита"),
    ] {
        let tmp = project();
        if init {
            git(&tmp.path().join("proj"), &["init", "-q"]);
        }
        let fake = one_coder(vec![], vec![say("Итог.")]);
        let mut session = Session::start_in(tmp, fake, &asking());
        // No copy is made: the short check of the repository refuses the start.
        let events = session.turn().await;
        assert_eq!(questions(&events), 0, "{events:?}");
        let result = result(&session);
        assert_eq!(result.status, ToolStatus::Error);
        let text = text_of(&result);
        for part in [model, "git init", "role run"] {
            assert!(text.contains(part), "{part:?} not in\n{text}");
        }
        let shown = events.iter().find_map(|e| match e {
            Event::ToolCallFinished { output_preview, .. } => Some(output_preview.as_str()),
            _ => None,
        });
        let shown = shown.unwrap();
        assert!(shown.contains(screen), "{shown}");
        assert_eq!(shown.lines().count(), 1, "{shown}");
        assert_eq!(session.fake.server().created, 1, "only the parent");
    }
}

async fn sweep(data: &Path) -> Vec<String> {
    let (sender, events) = tokio::sync::mpsc::unbounded_channel();
    super::sweep(data, &sender, &[]).await;
    warnings(events)
}

fn warnings(mut events: tokio::sync::mpsc::UnboundedReceiver<Event>) -> Vec<String> {
    let mut warnings = Vec::new();
    while let Ok(Event::Warning { message }) = events.try_recv() {
        warnings.push(message);
    }
    warnings
}

/// The lock of the session with the directory `dir`, as soon as nobody holds it.
async fn locked(dir: &Path) -> SessionLock {
    let free = async {
        loop {
            if let Ok(lock) = SessionLock::acquire(&dir.join("session")) {
                return lock;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(WAIT, free).await.unwrap()
}

/// One sweep of the session with the directory `dir`, which never passes it by because of its lock.
async fn sweep_once(dir: &Path, is_deleted: bool) -> Vec<String> {
    let (sender, events) = tokio::sync::mpsc::unbounded_channel();
    let lock = locked(dir).await;
    store::sweep_locked(dir.to_owned(), is_deleted, lock, Some(&sender), &[]).await;
    warnings(events)
}

/// A code agent waiting for its last reply after writing a file in its copy.
async fn paused_after_write() -> (Session, Arc<Semaphore>, PathBuf) {
    paused_with_replies(vec![say("Итог.")]).await
}

async fn paused_with_replies(replies: Vec<Reply>) -> (Session, Arc<Semaphore>, PathBuf) {
    let gate = Arc::new(Semaphore::new(0));
    let agent = vec![
        calls(vec![write("w1", "src/new.rs", "work\n")]),
        Reply::Held(Arc::clone(&gate), "Готово.".into()),
    ];
    let fake = one_coder(agent, replies);
    let session = Session::start_in(repository(), fake, &Options::default());
    tokio::time::timeout(GIT_WAIT, async {
        while session.fake.sent("task-1").len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let copy = session.agent_copy();
    let file = copy.join("src/new.rs");
    assert_eq!(std::fs::read(&file).unwrap(), b"work\n");
    (session, gate, copy)
}

#[tokio::test]
async fn a_possible_move_is_reported_with_the_patch_and_after_apply() {
    let replies = vec![calls(vec![apply("p1", "agent-1")]), say("Итог.")];
    let (mut session, gate, copy) = paused_with_replies(replies).await;
    let dir = agents_dir(session.tmp.path());
    std::fs::write(copy.join(".gitignore"), "build/\n").unwrap();
    std::fs::create_dir(copy.join("build")).unwrap();
    let file = copy.join("build/b.js");
    std::fs::remove_file(copy.join("src/b.rs")).unwrap();
    std::fs::write(&file, "one\ndirty\nextra\n").unwrap();
    gate.add_permits(1);
    let events = session.turn_git().await;
    let pair = "src/b.rs -> build/b.js";
    for report in [0, 1] {
        let result = session.fake.results(PARENT, report).remove(0);
        let model = text_of(&result);
        assert_eq!(result.status, ToolStatus::Ok, "{model}");
        assert!(model.contains(pair) && model.contains("kept"), "{model}");
        assert!(!model.contains("unchecked"), "{model}");
    }
    let shown = format!("{events:?}");
    assert_eq!(shown.matches(pair).count(), 2, "{shown}");
    assert!(
        shown.contains("git worktree remove --force --force"),
        "{shown}"
    );
    assert!(!shown.contains("не удалось проверить переносы"), "{shown}");
    assert!(!session.root().join("src/b.rs").exists());
    assert_eq!(session.file("src/new.rs"), "work\n");
    assert!(copy.with_extension("unsaved").is_file());
    let metadata = std::fs::read(dir.join("agent-1.json")).unwrap();
    let record: serde_json::Value = serde_json::from_slice(&metadata).unwrap();
    let path = dir.join("agent-1.patch");
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(record["applied"], true);
    assert_eq!(record["bytes"], bytes.len());
    assert_eq!(record["sha256"], patch_hash(&path, &bytes).unwrap());
    assert_eq!(
        record["ignored"]["moves"],
        json!([["src/b.rs", "build/b.js"]])
    );
    session.op(Op::Shutdown);
    session.engine.task.await.unwrap();
    sweep_once(&dir, true).await;
    assert_eq!(std::fs::read(file).unwrap(), b"one\ndirty\nextra\n");
}

#[tokio::test]
async fn an_unmatched_rewrite_survives_apply_and_session_cleanup() {
    let replies = vec![calls(vec![apply("p1", "agent-1")]), say("Итог.")];
    let (mut session, gate, copy) = paused_with_replies(replies).await;
    let dir = agents_dir(session.tmp.path());
    std::fs::write(copy.join(".gitignore"), "*.skip\n").unwrap();
    let draft = copy.join("draft.skip");
    std::fs::rename(copy.join("src/b.rs"), &draft).unwrap();
    let rewritten = "A completely different and much longer file.\n";
    std::fs::write(&draft, rewritten).unwrap();
    gate.add_permits(1);

    let events = session.turn_git().await;
    let shown = format!("{events:?}");
    assert!(shown.contains("не удалось проверить переносы"), "{shown}");
    assert!(
        shown.contains("draft.skip") && shown.contains("сохранил копию"),
        "{shown}"
    );
    assert!(!session.root().join("src/b.rs").exists());
    assert!(!session.root().join("draft.skip").exists());
    assert!(copy.with_extension("unsaved").is_file());
    session.op(Op::Shutdown);
    session.engine.task.await.unwrap();
    sweep_once(&dir, true).await;
    assert_eq!(std::fs::read_to_string(draft).unwrap(), rewritten);
}

#[tokio::test]
async fn a_stopped_agent_lists_patch_files_before_the_ignored_files() {
    let (mut session, _gate, copy) = paused_after_write().await;
    std::fs::write(copy.join(".gitignore"), "generated\n").unwrap();
    std::fs::rename(copy.join("src/b.rs"), copy.join("generated")).unwrap();
    session.op(Op::Interrupt);
    let notice = |event: &Event| matches!(event, Event::Notice { message } if message.contains("частичный патч agent-1"));
    let events = session.until_git(notice).await;
    let Some(Event::Notice { message }) = events.last() else {
        panic!("missing notice");
    };
    let (patch, extra) = message.split_once('\n').unwrap();
    assert!(
        patch.contains("src/b.rs") && patch.contains("src/new.rs"),
        "{message}"
    );
    assert!(
        extra.contains("generated") && !extra.contains("src/b.rs"),
        "{message}"
    );
    assert!(extra.contains("сохранил копию"), "{extra}");
    assert!(copy.with_extension("unsaved").is_file());
    assert!(copy.join("generated").is_file());
}

#[tokio::test]
async fn an_incomplete_move_check_keeps_both_the_patch_and_the_copy() {
    let (mut session, gate, copy) = paused_after_write().await;
    let dir = agents_dir(session.tmp.path());
    std::fs::write(copy.join(".gitignore"), "build/\n").unwrap();
    let build = copy.join("build");
    std::fs::create_dir(&build).unwrap();
    std::fs::rename(copy.join("src/b.rs"), build.join("0")).unwrap();
    for i in 1..300 {
        std::fs::write(build.join(i.to_string()), "generated\n").unwrap();
    }
    gate.add_permits(1);
    let events = session.turn_git().await;
    let made = result(&session);
    let model = text_of(&made);
    assert!(
        model.contains("build/") && model.contains("unchecked"),
        "{model}"
    );
    assert!(model.contains(&copy.display().to_string()), "{model}");
    assert!(
        model.contains("Exact copies") && model.contains("build/0"),
        "{model}"
    );
    let shown = format!("{events:?}");
    assert!(shown.contains("не удалось проверить переносы"), "{shown}");
    assert!(
        shown.contains("git worktree remove --force --force"),
        "{shown}"
    );
    assert!(shown.contains("точные копии удалённых файлов"), "{shown}");
    assert!(!shown.contains("побочные файлы программ"), "{shown}");
    let record = std::fs::read(dir.join("agent-1.json")).unwrap();
    let record: serde_json::Value = serde_json::from_slice(&record).unwrap();
    assert_eq!(record["ignored"]["unchecked"], json!(["build/"]));
    assert_eq!(record["ignored"]["copies"], json!(["build/0"]));
    let patch = std::fs::read_to_string(dir.join("agent-1.patch")).unwrap();
    assert!(patch.contains("src/b.rs") && patch.contains("src/new.rs"));
    assert!(copy.with_extension("unsaved").is_file());
    session.op(Op::Shutdown);
    session.engine.task.await.unwrap();
    sweep_once(&dir, false).await;
    assert!(build.join("299").is_file());
}

#[tokio::test]
async fn a_filter_added_during_work_keeps_the_only_copy_even_without_a_journal() {
    let (mut session, gate, copy) = paused_after_write().await;
    let dir = agents_dir(session.tmp.path());
    let file = copy.join("src/new.rs");
    let project = session.root().display().to_string();
    git(&session.root(), &["config", "filter.mark.clean", "cat"]);
    gate.add_permits(1);
    let events = session.turn_git().await;
    let result = result(&session);
    let model = text_of(&result);
    let path = copy.display().to_string();
    assert!(model.contains("filter.mark"), "{model}");
    assert!(model.contains("kept") && model.contains(&path), "{model}");
    assert!(model.contains(&project), "{model}");
    assert!(
        events.iter().any(|event| matches!(event,
            Event::ToolCallFinished { output_preview, .. }
                if output_preview.contains("патч не сохранён") && output_preview.contains(&path)
                    && output_preview.contains(&project)
        )),
        "{events:?}"
    );
    assert!(!dir.join("agent-1.patch").exists());
    assert!(copy.with_extension("unsaved").is_file());
    session.op(Op::Shutdown);
    session.engine.task.await.unwrap();
    // Without a channel for the warning, as after the deletion of the session.
    store::sweep_locked(dir.clone(), true, locked(&dir).await, None, &[]).await;
    assert_eq!(std::fs::read(&file).unwrap(), b"work\n");
    let warnings = sweep_once(&dir, true).await;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains(&path), "{warnings:?}");
    let (screen_command, model_command) = removal_commands(&path);
    assert!(warnings[0].contains(&screen_command) && model.contains(&model_command));
    assert!(warnings[0].contains(&project), "{warnings:?}");
    assert!(copy.with_extension("kept").is_file());
    assert_eq!(std::fs::read(&file).unwrap(), b"work\n");
    git(
        &session.tmp.path().join("proj"),
        &["config", "--unset", "filter.mark.clean"],
    );
    assert!(sweep_once(&dir, true).await.is_empty());
    assert_eq!(std::fs::read(&file).unwrap(), b"work\n");
    // The command of the warning works on the locked copy. Then nothing keeps the directory.
    git(
        &session.tmp.path().join("proj"),
        &["worktree", "remove", "--force", "--force", &path],
    );
    assert!(!copy.exists());
    assert!(sweep_once(&dir, true).await.is_empty());
    assert!(!dir.exists());
}

#[tokio::test]
async fn a_sweep_removes_only_what_a_crashed_session_left() {
    let tmp = repository();
    let root = tmp.path().join("proj");
    let data = tmp.path().join("data");
    let meta = SessionMeta::new(root.clone(), root.clone(), "http://x".into());
    drop(JournalWriter::create(&data, &meta).unwrap());
    let id = meta.session_id.as_str();
    let dir = data.join("agents").join(id);

    let off = Arc::new(CommandSandbox::off());
    let store = store::Store::new(&data, id, &root, &root, off);
    let copy = store.copy().await.unwrap();
    store.release(&copy).await.unwrap();
    std::fs::write(dir.join("agent-1.patch"), "p").unwrap();
    let foreign = tmp.path().join("foreign");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            foreign.to_str().unwrap(),
        ],
    );

    // The session is running.
    sweep(&data).await;
    assert!(copy.root().exists());

    // It crashed; its journal is there, so it may be continued and keeps its patch.
    // An older version kept no original.
    drop(store);
    std::fs::rename(dir.join("original"), tmp.path().join("original")).unwrap();
    swept(&data, copy.root()).await;
    assert!(dir.join("agent-1.patch").exists());
    assert!(foreign.join("src/a.rs").exists());
    let list = git(&root, &["worktree", "list", "--porcelain"]);
    assert_eq!(list.matches("worktree ").count(), 2, "{list}");

    // The journal is gone, and the patches go with it.
    let journal = journal_path(&data, id).unwrap();
    std::fs::remove_file(&journal).unwrap();
    let held = SessionLock::acquire(&dir.join("session")).unwrap();
    sweep(&data).await;
    assert!(dir.exists());
    drop(held);
    swept(&data, &dir).await;
}

/// A journal keeps the patch. A new filter does not keep the copy or run during cleanup.
#[tokio::test]
async fn a_sweep_removes_a_copy_when_the_repository_now_has_a_filter() {
    let tmp = repository();
    let (root, data) = (tmp.path().join("proj"), tmp.path().join("data"));
    let meta = SessionMeta::new(root.clone(), root.clone(), "https://example.invalid".into());
    drop(JournalWriter::create(&data, &meta).unwrap());
    let id = &meta.session_id;
    let off = Arc::new(CommandSandbox::off());
    let store = store::Store::new(&data, id, &root, &root, off);
    let copy = store.copy().await.unwrap();
    std::fs::write(copy.root().join("new"), "saved\n").unwrap();
    let made = store.finish(&copy).await.unwrap();
    assert!(!made.files.is_empty());
    let patch = store.save(&made, false, &root).unwrap().patch;
    store.release(&copy).await.unwrap();
    let mark = tmp.path().join("ran");
    let clean = format!(
        "touch '{}'; cat",
        mark.display().to_string().replace('\\', "/")
    );
    std::fs::write(root.join(".gitattributes"), "src/b.rs filter=mark\n").unwrap();
    git(&root, &["config", "filter.mark.clean", &clean]);
    sweep(&data).await;
    assert!(copy.root().exists());
    drop(store);
    swept(&data, copy.root()).await;
    assert_eq!(std::fs::read(&patch).unwrap(), made.bytes);
    let list = git(&root, &["worktree", "list", "--porcelain"]);
    assert!(!list.contains(copy.id()), "{list}");
    assert!(!mark.exists());
    git(&root, &["diff"]);
    assert!(mark.exists());
}

/// The session worked in a copy (`--worktree`) that the user has removed since: what its agents left
/// is removed through the original.
#[tokio::test]
async fn a_sweep_reaches_the_original_when_the_copy_of_the_session_is_gone() {
    let tmp = repository();
    let (root, data) = (tmp.path().join("proj"), tmp.path().join("data"));
    let session = tmp.path().join("session");
    let args = ["worktree", "add", "-q", "--detach"];
    git(&root, &[&args[..], &[session.to_str().unwrap()]].concat());

    let off = Arc::new(CommandSandbox::off());
    let store = store::Store::new(&data, SESSION, &session, &root, off);
    let copy = store.copy().await.unwrap();
    store.release(&copy).await.unwrap();
    // For the sweep too, no git is taken from the original.
    let mut closed = store.closed().await.unwrap();
    assert_eq!(closed.original.as_ref(), Some(&root));
    closed.writable.push(std::env::temp_dir());
    let kept = store::closed_of(&data.join("agents").join(SESSION), &[]).unwrap();
    assert_eq!(kept, closed);
    let locked = || git(&root, &["worktree", "list", "--porcelain"]).contains("\nlocked naparnik-");
    assert!(locked());
    drop(store);
    std::fs::rename(&session, tmp.path().join("removed")).unwrap();
    swept(&data, copy.root()).await;
    assert!(!locked());
}

/// No step of the agents takes a file from there: a copy, a patch, and the removal of what is left.
#[tokio::test]
async fn an_included_file_in_the_data_of_the_program_is_refused() {
    use naparnik_tools::git_settings::SettingsError;
    use naparnik_tools::worktree::{self, Error};

    const LEFT: &str = "naparnik-aaaaaaaaaaaaaaaa";
    let tmp = repository();
    let (root, data) = (tmp.path().join("proj"), tmp.path().join("data"));
    let off = Arc::new(CommandSandbox::off());
    let store = store::Store::new(&data, SESSION, &root, &root, off);
    let dir = data.join("agents").join(SESSION);
    git(&root, &["config", "include.path", "../../beside.cfg"]);
    assert!(store.obstacle().await.is_none());
    for file in ["../../data/none.cfg", "../../data/worktrees/none.cfg"] {
        git(&root, &["config", "include.path", file]);
        let expected = SettingsError::Include(file.to_owned());
        let kept = store::closed_of(&dir, &[]).unwrap();
        let (closed, never) = (store.closed().await.unwrap(), Default::default());
        let copied = store.copy().await.map(|_| ());
        let applied = worktree::apply(&root, &root, b"", &closed, &never).await;
        let removed = worktree::remove_stale(&root, &dir, LEFT, &kept, &never).await;
        let looked = store.obstacle().await.map_or(Ok(()), Err);
        for result in [looked, copied, applied, removed] {
            let refused = matches!(&result, Err(Error::Settings(error)) if *error == expected);
            assert!(refused, "{file}: {result:?}");
        }
    }
}

/// Sweeps until `gone` is removed. A process another test starts at this moment holds an inherited
/// lock until its `exec`, and a sweep leaves a locked session alone.
async fn swept(data: &std::path::Path, gone: &std::path::Path) {
    for _ in 0..100 {
        sweep(data).await;
        if !gone.exists() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("not removed: {}", gone.display());
}
