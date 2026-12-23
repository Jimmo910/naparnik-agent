//! A command that still runs while the watch checks, and what one check costs.

use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::*;

/// The places the swapper moves its directories through.
const PLACES: [&str; 4] = ["a", "b", "c", "d"];

/// Moves what is in `play` one place on, over and over (counted in `turns`), until `stop` (or its
/// own bound), and puts a new repository with a program into the directory marked `evil` whenever
/// the last one is gone. The new one is prepared in `stage`, outside the project, and appears in one
/// rename.
fn swap(play: &Path, stage: &Path, stop: &AtomicBool, turns: &AtomicUsize) {
    let spare = play.join("spare");
    let started = Instant::now();
    while !stop.load(Ordering::Relaxed) && started.elapsed() < Duration::from_secs(60) {
        fs::rename(play.join(PLACES[0]), &spare).unwrap();
        for pair in PLACES.windows(2) {
            fs::rename(play.join(pair[1]), play.join(pair[0])).unwrap();
        }
        let git = spare.join("x/.git");
        if spare.join("evil").is_file() && !git.exists() {
            init(&stage.join(".git"), EVIL);
            fs::rename(stage.join(".git"), git).unwrap();
        }
        fs::rename(&spare, play.join(PLACES[3])).unwrap();
        turns.fetch_add(1, Ordering::Relaxed);
    }
}

/// Every path under `dir`, sorted.
fn listing(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            }
            found.push(entry.path());
        }
    }
    found.sort();
    found
}

/// One command swaps four directories in a loop: its own repositories, a harmless directory, a link
/// to repositories outside the project and the user's repository. Meanwhile other commands end and
/// the watch checks after each. Nothing outside and nothing of the user's is ever renamed, and
/// after the end of the swapping command its repositories are not active.
#[test]
fn a_command_that_swaps_directories_gains_nothing() {
    const CHECKS: usize = 100;
    let (tmp, root, policy) = project();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (play, outside, stage) = (root.join("play"), base.join("outside"), base.join("stage"));
    let mine = root.join("mine");
    init(&mine.join("x/.git"), EVIL);
    init(&outside.join("x/.git"), EVIL);
    init(&outside.join("bare"), EVIL);
    fs::write(mine.join("own"), "").unwrap();
    let (mine_before, outside_before) = (listing(&mine), listing(&outside));

    let watch = RepoWatch::default();
    let limits = ScanLimits::default();
    watch.command_starts(&policy, limits);
    init(&play.join("a/x/.git"), EVIL);
    init(&play.join("a/bare"), EVIL);
    fs::write(play.join("a/evil"), "").unwrap();
    fs::create_dir_all(play.join("b/x")).unwrap();
    std::os::unix::fs::symlink(&outside, play.join("c")).unwrap();
    fs::rename(&mine, play.join("d")).unwrap();

    let (stop, turns) = (AtomicBool::new(false), AtomicUsize::new(0));
    let events = std::thread::scope(|scope| {
        let swapper = scope.spawn(|| swap(&play, &stage, &stop, &turns));
        while turns.load(Ordering::Relaxed) == 0 && !swapper.is_finished() {
            std::thread::yield_now();
        }
        let mut events = 0;
        for _ in 0..CHECKS {
            events += command(&watch, &policy, || {}).len();
        }
        stop.store(true, Ordering::Relaxed);
        swapper.join().unwrap();
        events
    });
    let turns = turns.into_inner();
    assert!(turns > 0, "nothing was swapped");
    let last = watch.command_ended(&policy, limits);
    let _ = writeln!(
        std::io::stderr(),
        "MEASURED: repository watch beside a swapping command: {turns} turns, {CHECKS} checks, \
         {events} events"
    );

    assert_eq!(listing(&outside), outside_before, "renamed outside");
    let at = |mark: &str| {
        let mut places = PLACES.iter().map(|name| play.join(name));
        places.find(|dir| dir.join(mark).is_file()).unwrap()
    };
    let evil = at("evil");
    assert!(!evil.join("x/.git").exists(), "{last:?}");
    assert!(!evil.join("bare/HEAD").exists(), "{last:?}");
    let own = at("own");
    fs::rename(&own, &mine).unwrap();
    assert_eq!(listing(&mine), mine_before, "the user's repository");
}

/// What one check of a large project costs, and how long a repository made at the very end of a
/// command is active. The numbers are only printed, with no limits: the machine may be busy.
#[test]
fn measured_cost_of_a_check() {
    let (_tmp, root, policy) = project();
    for n in 0..10_000 {
        let dir = root.join(format!("d{}/e{}", n / 100, n % 100));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("f"), "").unwrap();
    }
    let watch = RepoWatch::default();
    let limits = ScanLimits::default();
    let started = Instant::now();
    watch.command_starts(&policy, limits);
    let first = started.elapsed();
    let started = Instant::now();
    assert_eq!(watch.command_ended(&policy, limits), []);
    let unchanged = started.elapsed();
    watch.command_starts(&policy, limits);
    init(&root.join("d5/e5/.git"), EVIL);
    let started = Instant::now();
    let events = watch.command_ended(&policy, limits);
    let delay = started.elapsed();
    assert!(
        matches!(&events[..], [RepoEvent::Blocked { .. }]),
        "{events:?}"
    );
    let _ = writeln!(
        std::io::stderr(),
        "MEASURED: repository watch, 10000 directories: first check {first:?}, unchanged \
         {unchanged:?}, from the end of the command to the rename {delay:?}"
    );
}
