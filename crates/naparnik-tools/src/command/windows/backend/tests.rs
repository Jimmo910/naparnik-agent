//! Several commands at once in the same write roots: who waits for whom.

use std::process::Command;

use super::*;

const NOW: Duration = Duration::ZERO;

/// Two directories with a closed one in each, and a policy with a data directory beside them.
fn place() -> (tempfile::TempDir, SandboxPolicy, [PathBuf; 2]) {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let roots = ["a", "b"].map(|name| base.join(name));
    for root in &roots {
        fs::create_dir_all(root.join("closed")).unwrap();
        fs::write(root.join("closed").join("file"), "").unwrap();
    }
    let policy = SandboxPolicy {
        data_dir: base.join("data"),
        ..SandboxPolicy::default()
    };
    (tmp, policy, roots)
}

fn plan_of(roots: &[&PathBuf]) -> Plan {
    let closed = |root: &&PathBuf| (root.join("closed"), Closed::Whole);
    Plan {
        roots: roots.iter().map(|root| root.to_path_buf()).collect(),
        protected: roots.iter().map(closed).collect(),
        ..Plan::default()
    }
}

fn is_set(root: &Path) -> bool {
    let sid = root_sid(root);
    calls::is_set(root, &sid, Rule::Write).unwrap()
        && calls::is_set(&root.join("closed"), &sid, Rule::ReadOnly).unwrap()
}

/// As when somebody has changed the access list; the record still says "done".
fn take_away(root: &Path) {
    assert!(calls::remove(root, &windows::is_ours, true).unwrap());
    assert!(!is_set(root), "control");
}

#[test]
fn a_root_held_by_another_is_a_refusal_at_the_end_of_the_waiting() {
    let (_tmp, policy, [root, _]) = place();
    let (plan, records) = (plan_of(&[&root]), Records::of(&policy.data_dir));
    let waited: Result<(), SandboxError> = Err(Problem::Waited(root.clone()).into());
    let mut session = Session::open(&policy).unwrap();
    for finished in [false, true] {
        assert_eq!(records.is_done(&root, Rule::Write), finished);
        let lock = records.lock(&root, Rule::Write, NOW).unwrap();
        assert_eq!(session.carry_out(&plan, &policy, NOW), waited);
        drop(lock);
        assert_eq!(session.carry_out(&plan, &policy, NOW), Ok(()));
        assert!(is_set(&root));
    }
}

/// A command that hands out rights in a new root shares the finished ones: the commands there go on, also
/// the first one of another session. Only one that lacks something needs the root alone.
#[test]
fn a_shared_finished_root_stops_no_command() {
    let (_tmp, policy, [root, _]) = place();
    let (plan, records) = (plan_of(&[&root]), Records::of(&policy.data_dir));
    let mut first = Session::open(&policy).unwrap();
    assert_eq!(first.carry_out(&plan, &policy, NOW), Ok(()));
    let shared = records.share(&root, Rule::Write, NOW).unwrap();
    let mut second = Session::open(&policy).unwrap();
    for session in [&mut first, &mut second] {
        assert_eq!(session.carry_out(&plan, &policy, NOW), Ok(()));
    }
    take_away(&root);
    let waited: Result<(), SandboxError> = Err(Problem::Waited(root.clone()).into());
    assert_eq!(second.carry_out(&plan, &policy, NOW), waited);
    drop(shared);
    assert_eq!(second.carry_out(&plan, &policy, NOW), Ok(()));
    assert!(is_set(&root));
}

/// Both start with shared locks and find something missing in both roots, which they name in another order.
#[test]
fn two_commands_that_lack_something_do_not_block_each_other() {
    let (_tmp, policy, [a, b]) = place();
    let plans = [plan_of(&[&a, &b]), plan_of(&[&b, &a])];
    let mut sessions = [(); 2].map(|()| Session::open(&policy).unwrap());
    for _ in 0..5 {
        std::thread::scope(|scope| {
            let policy = &policy;
            let pairs = sessions.iter_mut().zip(&plans);
            let runs: Vec<_> = pairs
                .map(|(session, plan)| scope.spawn(move || session.carry_out(plan, policy, WAIT)))
                .collect();
            for run in runs {
                assert_eq!(run.join().unwrap(), Ok(()));
            }
        });
        for root in [&a, &b] {
            assert!(is_set(root));
            take_away(root);
        }
    }
}

/// A closed file somebody has opened to everybody since: the root is finished, and yet something is missing.
#[test]
fn the_next_session_closes_a_file_opened_since() {
    let (_tmp, policy, [root, _]) = place();
    let plan = plan_of(&[&root]);
    let mut first = Session::open(&policy).unwrap();
    assert_eq!(first.carry_out(&plan, &policy, NOW), Ok(()));
    let file = root.join("closed").join("file");
    let out = Command::new("icacls")
        .arg(user_path(&file))
        .args(["/grant", "*S-1-1-0:F"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let is_open = || calls::is_open(&file, &root_sid(&root)).unwrap();
    assert!(is_open(), "control");
    let mut second = Session::open(&policy).unwrap();
    assert_eq!(second.carry_out(&plan, &policy, NOW), Ok(()));
    assert!(!is_open());
}
