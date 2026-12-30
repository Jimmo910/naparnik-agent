use std::fs;

use super::*;

fn weekly(used_percent: f64) -> Budget {
    Budget {
        limits: naparnik_api::BudgetLimits {
            sliding_5h: None,
            weekly: Some(BudgetLimit {
                used_percent,
                resets_at: None,
            }),
        },
    }
}

#[test]
fn the_newest_reading_wins_a_timestamp_tie_in_either_worker_order() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(tmp.path(), tmp.path());
    let writes = Arc::new(BudgetWrites::default());
    let first = BudgetFile::with_writes(&dirs, "demo", Arc::clone(&writes));
    let second = BudgetFile::with_writes(&dirs, "demo", writes);
    let at = || "2026-12-01T00:00:00Z".parse().unwrap();
    for (reversed, percent) in [(false, 5.0), (true, 7.0)] {
        let older = first.prepare(&weekly(3.0), at).unwrap();
        let newer = second.prepare(&weekly(percent), at).unwrap();
        let expected = Arc::clone(&newer.line);
        if reversed {
            newer.save();
            older.save();
        } else {
            older.save();
            newer.save();
        }
        assert_eq!(fs::read(dirs.budget_file()).unwrap(), &*expected);
    }
}

#[test]
fn a_new_reading_wins_even_after_the_clock_moves_back() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(tmp.path(), tmp.path());
    let file = BudgetFile::new(&dirs, "demo");
    let older = file
        .prepare(&weekly(3.0), || "2026-12-01T00:00:01Z".parse().unwrap())
        .unwrap();
    older.save();
    let newer = file
        .prepare(&weekly(5.0), || "2026-12-01T00:00:00Z".parse().unwrap())
        .unwrap();
    let expected = Arc::clone(&newer.line);
    newer.save();
    assert_eq!(fs::read(dirs.budget_file()).unwrap(), &*expected);
}

#[test]
fn exit_waits_for_a_write_that_has_not_started() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(tmp.path(), tmp.path());
    let writes = Arc::new(BudgetWrites::default());
    let file = BudgetFile::with_writes(&dirs, "demo", Arc::clone(&writes));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        // Occupy the only worker until the exit wait has been polled.
        let (release, hold) = std::sync::mpsc::channel();
        let busy = tokio::task::spawn_blocking(move || hold.recv().unwrap());
        let expected = file.record(&weekly(5.0)).unwrap();
        drop(file);
        let wait = writes.wait();
        tokio::pin!(wait);
        tokio::select! {
            biased;
            () = &mut wait => panic!("exit missed a queued write"),
            () = std::future::ready(()) => {}
        }
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), wait)
            .await
            .unwrap();
        assert_eq!(fs::read(dirs.budget_file()).unwrap(), &*expected);
        busy.await.unwrap();
    });
}

#[cfg(windows)]
#[test]
fn replace_retries_after_a_reader_releases_the_file() {
    use std::io::Write as _;
    use std::os::windows::fs::OpenOptionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    fs::write(&path, b"old").unwrap();
    let mut reader = Some(
        fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap(),
    );
    let mut staged = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
    staged.write_all(b"new").unwrap();
    persist(staged, &path, || drop(reader.take())).unwrap();
    assert!(reader.is_none());
    assert_eq!(fs::read(path).unwrap(), b"new");
}
