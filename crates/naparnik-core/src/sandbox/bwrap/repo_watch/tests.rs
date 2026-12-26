//! The repository watch without a sandbox: the test does what a command would, between
//! [`RepoWatch::command_starts`] and [`RepoWatch::command_ended`]. The real runs under bwrap are
//! in `bwrap::tests::real::bare`.

use super::*;

#[cfg(unix)]
mod moved;
#[cfg(target_os = "linux")]
mod race;

const EVIL: &str = "[core]\n\tbare = false\n\tpager = less\n\tfsmonitor = \"touch x; false\"\n";
const CLEAN: &str = "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\
                     \tlogallrefupdates = true\n";

fn project() -> (tempfile::TempDir, PathBuf, SandboxPolicy) {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap().join("proj");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.txt"), "a").unwrap();
    let policy = SandboxPolicy {
        project_root: root.clone(),
        git_roots: vec![root.clone()],
        ..SandboxPolicy::default()
    };
    (tmp, root, policy)
}

/// What `git init` leaves in `dir`, with `config` as given.
fn init(dir: &Path, config: &str) {
    fs::create_dir_all(dir.join("hooks")).unwrap();
    fs::create_dir_all(dir.join("objects")).unwrap();
    fs::create_dir_all(dir.join("refs/heads")).unwrap();
    fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(dir.join("config"), config).unwrap();
    fs::write(dir.join("hooks/pre-commit.sample"), "#!/bin/sh\n").unwrap();
}

fn command(watch: &RepoWatch, policy: &SandboxPolicy, body: impl FnOnce()) -> Vec<RepoEvent> {
    watch.command_starts(policy, ScanLimits::default());
    body();
    watch.command_ended(policy, ScanLimits::default())
}

/// A clean `git init` (at the root and in a subdirectory, also bare) is not reported and not
/// touched.
#[test]
fn a_clean_new_repository_is_silent() {
    let (_tmp, root, policy) = project();
    let watch = RepoWatch::default();
    let events = command(&watch, &policy, || {
        init(&root.join(".git"), CLEAN);
        init(&root.join("src/fixture.git"), "[core]\n\tbare = true\n");
    });
    assert_eq!(events, []);
    assert!(root.join(".git/HEAD").is_file());
    assert!(root.join("src/fixture.git/HEAD").is_file());
}

/// The basic case: the project root made a bare repository whose config runs a program, a
/// `.git` with a hook in a new subdirectory: both are renamed out of git's way and reported.
#[test]
fn a_new_repository_that_runs_programs_is_blocked() {
    let (_tmp, root, policy) = project();
    let watch = RepoWatch::default();
    let events = command(&watch, &policy, || {
        init(&root, EVIL);
        init(&root.join("deep/er/.git"), CLEAN);
        fs::write(root.join("deep/er/.git/hooks/post-checkout"), "#!/bin/sh\n").unwrap();
    });
    assert_eq!(events.len(), 2, "{events:?}");
    let blocked_git = root.join("deep/er/.git.naparnik-blocked");
    assert!(events.contains(&RepoEvent::Blocked {
        location: root.join("deep/er/.git"),
        findings: vec![
            root.join("deep/er/.git/hooks/post-checkout")
                .display()
                .to_string()
        ],
        renamed: vec![
            (root.join("deep/er/.git"), blocked_git.clone()),
            (
                blocked_git.join("HEAD"),
                blocked_git.join("HEAD.naparnik-blocked")
            ),
        ],
    }));
    let RepoEvent::Blocked {
        location, findings, ..
    } = events
        .iter()
        .find(|e| matches!(e, RepoEvent::Blocked { location, .. } if *location == root))
        .unwrap()
    else {
        panic!("{events:?}");
    };
    assert_eq!(location, &root);
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(!root.join("HEAD").exists());
    assert!(root.join("HEAD.naparnik-blocked").is_file());
    assert!(!root.join("deep/er/.git").exists());
    // The very next command that plants the same again is blocked again; after that, nothing
    // is new.
    let again = command(&watch, &policy, || init(&root, EVIL));
    assert!(
        matches!(&again[..], [RepoEvent::Blocked { location, renamed, .. }]
            if *location == root && renamed[0].1 == root.join("HEAD.naparnik-blocked-2")),
        "{again:?}"
    );
    assert_eq!(command(&watch, &policy, || {}), []);
}

#[test]
fn the_watch_keeps_the_original_names_of_repository_entries() {
    let (_tmp, root, policy) = project();
    let watch = RepoWatch::default();
    let git = root.join(".g\u{200d}it");
    let head = root.join("src/HE\u{200c}AD");
    let events = command(&watch, &policy, || {
        fs::write(&git, "gitdir: missing\n").unwrap();
        fs::write(&head, "").unwrap();
        fs::write(root.join("src/config"), EVIL).unwrap();
    });
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(root.join(".g\u{200d}it.naparnik-blocked").exists());
    assert!(root.join("src/HE\u{200c}AD.naparnik-blocked").exists());
}

/// A `.git` file is read as git reads it (exact `gitdir: `, trailing spaces kept):
/// a bare repository with a program hidden inside a `.git` directory (the walk does not enter
/// those) and named by a new `.git` file with a trailing space is found; a new `.git` file that
/// names no directory, or is not of git's form, is blocked itself.
#[cfg(unix)]
#[test]
fn a_gitdir_file_is_read_like_git() {
    let (_tmp, root, policy) = project();
    let watch = RepoWatch::default();
    let events = command(&watch, &policy, || {
        init(&root.join("a/.git/x "), EVIL);
        fs::create_dir_all(root.join("b")).unwrap();
        fs::write(root.join("b/.git"), "gitdir: ../a/.git/x \n").unwrap();
        fs::create_dir_all(root.join("c")).unwrap();
        fs::write(root.join("c/.git"), "gitdir: ../missing\n").unwrap();
        fs::create_dir_all(root.join("d")).unwrap();
        fs::write(root.join("d/.git"), "gitdir:../a/.git/x \n").unwrap();
    });
    let blocked: Vec<&PathBuf> = events
        .iter()
        .filter_map(|e| match e {
            RepoEvent::Blocked { location, .. } => Some(location),
            _ => None,
        })
        .collect();
    assert_eq!(events.len(), 3, "{events:?}");
    for name in ["b", "c", "d"] {
        assert!(
            blocked.contains(&&root.join(name).join(".git")),
            "{events:?}"
        );
        assert!(!root.join(name).join(".git").exists());
    }
    assert!(
        events.iter().any(
            |e| matches!(e, RepoEvent::Blocked { location, findings, .. }
            if *location == root.join("b/.git")
                && findings.iter().any(|f| f.ends_with("fsmonitor = \"touch x; false\"")))
        ),
        "{events:?}"
    );
}

/// A repository a command of the session created clean is blocked when a later command gives it
/// a program; a repository that was there before is reported only (not renamed).
#[test]
fn later_changes_are_blocked_or_reported() {
    let (_tmp, root, policy) = project();
    init(&root.join("old.git"), "[core]\n\tbare = true\n");
    let watch = RepoWatch::default();
    assert_eq!(
        command(&watch, &policy, || init(&root.join(".git"), CLEAN)),
        []
    );
    let events = command(&watch, &policy, || {
        fs::write(root.join(".git/config"), EVIL).unwrap();
        fs::write(root.join("old.git/config"), EVIL).unwrap();
    });
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, RepoEvent::Blocked { location, .. }
        if *location == root.join(".git")))
    );
    assert!(events.contains(&RepoEvent::Changed {
        location: root.join("old.git"),
        findings: vec![
            format!(
                "{}: fsmonitor = \"touch x; false\"",
                root.join("old.git/config").display()
            ),
            format!("{}: pager = less", root.join("old.git/config").display()),
        ],
    }));
    assert!(root.join("old.git/HEAD").is_file());
    assert!(root.join(".git.naparnik-blocked").is_dir());
}

/// Files a command adds to a repository that was there before and that lead git to other settings
/// are renamed, also a second time; one that was there already and a harmless one stay.
#[test]
fn a_file_that_redirects_an_existing_repository_is_renamed() {
    let (_tmp, root, policy) = project();
    let git = root.join(".git");
    let linked = root.join("linked.git");
    init(&git, CLEAN);
    init(&linked, CLEAN);
    fs::write(linked.join("commondir"), "../.git\n").unwrap();
    let watch = RepoWatch::default();
    let events = command(&watch, &policy, || {
        fs::write(git.join("commondir"), "../evil\n").unwrap();
        fs::write(git.join("config.worktree"), EVIL).unwrap();
        fs::write(linked.join("config.worktree"), CLEAN).unwrap();
        fs::write(linked.join("commondir"), "../evil\n").unwrap();
    });
    let renamed = ADDED.map(|name| {
        let blocked = git.join(format!("{name}{BLOCKED_SUFFIX}"));
        assert!(!git.join(name).exists() && blocked.is_file());
        (git.join(name), blocked)
    });
    assert_eq!(
        events,
        [RepoEvent::Undone {
            location: git.clone(),
            renamed: renamed.to_vec(),
        }]
    );
    let shown = notice(&events).unwrap();
    for text in [&shown.model, &shown.screen] {
        assert!(text.contains("commondir.naparnik-blocked"), "{text}");
    }
    assert!(linked.join("commondir").is_file() && linked.join("config.worktree").is_file());
    let again = command(&watch, &policy, || {
        fs::write(git.join("commondir"), "../evil\n").unwrap();
        fs::write(git.join("hooks/pre-push"), "#!/bin/sh\n").unwrap();
    });
    assert!(
        matches!(&again[..], [RepoEvent::Undone { .. }, RepoEvent::Changed { findings, .. }]
            if findings.len() == 1 && findings[0].contains("pre-push")),
        "{again:?}"
    );
    assert!(git.join("HEAD").is_file() && !git.join("commondir").exists());
}

/// What changed between two commands (the user, an approved unsandboxed command) is not
/// reported; the change of a hook a command makes is.
#[test]
fn changes_between_commands_are_not_counted() {
    let (_tmp, root, policy) = project();
    init(&root.join(".git"), CLEAN);
    let watch = RepoWatch::default();
    assert_eq!(command(&watch, &policy, || {}), []);
    fs::write(root.join(".git/config"), EVIL).unwrap();
    fs::write(root.join(".git/hooks/pre-push"), "#!/bin/sh\n").unwrap();
    assert_eq!(command(&watch, &policy, || {}), []);
    let events = command(&watch, &policy, || {
        fs::write(root.join(".git/hooks/next"), "#!/bin/sh\necho 2\n").unwrap();
        fs::rename(
            root.join(".git/hooks/next"),
            root.join(".git/hooks/pre-push"),
        )
        .unwrap();
    });
    assert_eq!(
        events,
        [RepoEvent::Changed {
            location: root.join(".git"),
            findings: vec![root.join(".git/hooks/pre-push").display().to_string()],
        }]
    );
}

/// A directory whose modification time the command set back (`touch -d`) is still read again:
/// the walk keys on the change time.
#[cfg(unix)]
#[test]
fn a_modification_time_set_back_does_not_hide_a_repository() {
    let (_tmp, root, policy) = project();
    let src = root.join("src");
    let before = fs::metadata(&src).unwrap().modified().unwrap();
    let watch = RepoWatch::default();
    let events = command(&watch, &policy, || {
        init(&src.join(".git"), EVIL);
        fs::File::open(&src).unwrap().set_modified(before).unwrap();
    });
    assert!(
        matches!(&events[..], [RepoEvent::Blocked { location, .. }] if *location == src.join(".git")),
        "{events:?}"
    );
}

/// A cached Windows listing with an equal stamp is not proof that it is still current.
#[cfg(windows)]
#[test]
fn an_equal_stamp_does_not_hide_a_fresh_directory_listing() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = [tmp.path().to_path_buf()];
    let root = &roots[0];
    let limits = ScanLimits::default();
    let mut dirs = HashMap::new();

    refresh(&mut dirs, &roots, limits).unwrap();
    let child = root.join("ordinary-child");
    fs::create_dir(&child).unwrap();
    // Simulate equal metadata without relying on real filesystem timestamp timing.
    dirs.get_mut(root).unwrap().stamp = DirStamp::of(root).unwrap();
    assert!(!dirs[root].subdirs.contains(&child));

    refresh(&mut dirs, &roots, limits).unwrap();
    assert!(dirs[root].subdirs.contains(&child));
}

/// Two commands at once: the second start does not take a new snapshot, so what the first one
/// planted is found by whichever ends first.
#[test]
fn overlapping_commands_share_the_snapshot() {
    let (_tmp, root, policy) = project();
    let watch = RepoWatch::default();
    let limits = ScanLimits::default();
    watch.command_starts(&policy, limits);
    init(&root.join("a/.git"), EVIL);
    watch.command_starts(&policy, limits);
    let first = watch.command_ended(&policy, limits);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(watch.command_ended(&policy, limits), []);
}

/// Overlapping commands: the first one's end blocks a planted repository; the second, still
/// running (no new snapshot at its start), plants the same again: blocked again at its end (the
/// blocked location is not kept in the snapshot the second end compares with).
#[test]
fn a_repository_planted_again_by_an_overlapping_command_is_blocked_again() {
    let (_tmp, root, policy) = project();
    let watch = RepoWatch::default();
    let limits = ScanLimits::default();
    watch.command_starts(&policy, limits);
    watch.command_starts(&policy, limits);
    init(&root.join("a"), EVIL);
    let first = watch.command_ended(&policy, limits);
    assert!(
        matches!(&first[..], [RepoEvent::Blocked { .. }]),
        "{first:?}"
    );
    init(&root.join("a"), EVIL);
    let second = watch.command_ended(&policy, limits);
    assert!(
        matches!(&second[..], [RepoEvent::Blocked { location, .. }] if *location == root.join("a")),
        "{second:?}"
    );
}

/// What was blocked is not found again. Overlapping commands: the first end
/// blocks a planted `.git` that holds a submodule's git directory with a program; the second end
/// does not find that inner directory as a new repository in `.git.naparnik-blocked` and block
/// it again.
#[test]
fn a_blocked_directory_is_not_found_again() {
    let (_tmp, root, policy) = project();
    let watch = RepoWatch::default();
    let limits = ScanLimits::default();
    watch.command_starts(&policy, limits);
    watch.command_starts(&policy, limits);
    init(&root.join(".git"), CLEAN);
    init(&root.join(".git/modules/sub"), EVIL);
    let first = watch.command_ended(&policy, limits);
    assert!(
        matches!(&first[..], [RepoEvent::Blocked { location, .. }] if *location == root.join(".git")),
        "{first:?}"
    );
    assert_eq!(watch.command_ended(&policy, limits), []);
    let inner = root.join(".git.naparnik-blocked/modules/sub/HEAD");
    assert!(inner.is_file());
    // Nor by the next command.
    assert_eq!(command(&watch, &policy, || {}), []);
    assert!(inner.is_file());
}

/// The name [`block`] gives hides nothing: a repository in a directory a command named so, or in
/// one that was renamed, is blocked like any other.
#[test]
fn a_repository_under_a_blocked_name_is_found() {
    let (_tmp, root, policy) = project();
    let watch = RepoWatch::default();
    let first = command(&watch, &policy, || {
        init(&root.join("x.naparnik-blocked/.git"), EVIL);
        init(&root.join(".git"), EVIL);
    });
    assert_eq!(first.len(), 2, "{first:?}");
    assert!(!root.join("x.naparnik-blocked/.git").exists());
    let renamed = root.join(".git.naparnik-blocked");
    for planted in [
        renamed.clone(),
        renamed.join("sub/.git"),
        renamed.join("modules/m"),
    ] {
        let events = command(&watch, &policy, || init(&planted, EVIL));
        assert!(
            matches!(&events[..], [RepoEvent::Blocked { location, .. }] if *location == planted),
            "{events:?}"
        );
        assert!(!planted.join("HEAD").exists(), "{planted:?}");
    }
}

/// Past the walk's limit nothing is checked, and the report says so.
#[test]
fn past_the_limit_the_check_is_incomplete() {
    let (_tmp, root, policy) = project();
    let watch = RepoWatch::default();
    let tight = ScanLimits {
        max_entries: 1,
        max_found: 10,
    };
    watch.command_starts(&policy, tight);
    init(&root.join(".git"), EVIL);
    assert_eq!(
        watch.command_ended(&policy, tight),
        [RepoEvent::Incomplete { limit: 2 }]
    );
}

/// The screen says a blocked repository may be the user's own and how to undo; past the limit
/// both texts say a repository may have been planted and nothing was checked.
#[test]
fn the_texts_say_what_may_have_happened() {
    let blocked = RepoEvent::Blocked {
        location: PathBuf::from("/p/.git"),
        findings: vec!["/p/.git/hooks/x".to_owned()],
        renamed: vec![(
            PathBuf::from("/p/.git"),
            PathBuf::from("/p/.git.naparnik-blocked"),
        )],
    };
    let shown = notice(&[blocked]).unwrap();
    let failed = notice(&[RepoEvent::BlockFailed {
        location: PathBuf::from("/p/a/.git"),
        findings: vec!["/p/a/.git/hooks/x".to_owned()],
        renamed: vec![(
            PathBuf::from("/p/a/.git"),
            PathBuf::from("/p/a/.git.naparnik-blocked"),
        )],
        error: "resource busy".to_owned(),
    }]);
    let failed = failed.unwrap();
    for text in [&failed.model, &failed.screen] {
        assert!(text.contains("/p/a/.git.naparnik-blocked"), "{text}");
        assert!(text.contains("resource busy"), "{text}");
    }
    assert!(
        shown.screen.contains("мог быть ваш") && shown.screen.contains("mv "),
        "{}",
        shown.screen
    );
    let past = notice(&[RepoEvent::Incomplete { limit: 9 }]).unwrap();
    assert!(past.model.contains("may have planted"), "{}", past.model);
    assert!(past.model.contains("nothing was checked"), "{}", past.model);
    assert!(
        past.screen.starts_with("ВНИМАНИЕ") && past.screen.contains("ничего не проверено"),
        "{}",
        past.screen
    );
}

/// A taken name gets a number; a `.git` file is renamed alone.
#[test]
fn block_picks_a_free_name() {
    let (_tmp, root, _policy) = project();
    fs::create_dir_all(root.join(".git.naparnik-blocked")).unwrap();
    fs::write(root.join(".git"), "gitdir: elsewhere\n").unwrap();
    let (renamed, outcome) = block(
        std::slice::from_ref(&root),
        &root.join(".git"),
        &Own::default(),
    );
    assert!(matches!(outcome, Outcome::Safe), "{outcome:?}");
    assert_eq!(
        renamed,
        [(root.join(".git"), root.join(".git.naparnik-blocked-2"))]
    );
}

/// While a background command runs the user works in the project too: what appears then, also
/// during an ordinary command, is reported once and never renamed.
#[test]
fn nothing_is_renamed_while_a_background_command_runs() {
    let (_tmp, root, policy) = project();
    let watch = RepoWatch::default();
    let limits = ScanLimits::default();
    let doubtful = |events: &[RepoEvent], dir: &Path| {
        assert!(
            matches!(events, [RepoEvent::Doubtful { location, .. }] if location == dir),
            "{events:?}"
        );
        assert!(dir.join("HEAD").is_file(), "renamed: {dir:?}");
    };
    let [first, second, third, last] = ["a", "b", "c", "d"].map(|n| root.join(n).join(".git"));

    // Moved to the background in the middle, with an ordinary command beside it.
    watch.command_starts(&policy, limits);
    watch.background(true);
    init(&first, EVIL);
    doubtful(&command(&watch, &policy, || {}), &first);
    init(&second, EVIL);
    doubtful(&watch.command_ended(&policy, limits), &second);
    watch.background(false);

    // The end of a background command inside an ordinary one leaves the doubt; one without the
    // sandbox counts too.
    watch.background(true);
    let events = command(&watch, &policy, || {
        init(&third, EVIL);
        watch.background(false);
    });
    doubtful(&events, &third);
    let notice = notice(&events).unwrap();
    assert!(notice.screen.contains("фоновая команда"), "{notice:?}");
    assert!(notice.screen.contains("не запускайте в нём git"));

    // Afterwards the usual rule holds again, but not for what appeared in doubt.
    let events = command(&watch, &policy, || {
        init(&last, EVIL);
        fs::write(third.join("hooks/post-checkout"), "#!/bin/sh\n").unwrap();
    });
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(!last.exists(), "{events:?}");
    assert!(third.join("HEAD").is_file(), "{events:?}");
}

/// While a background command runs nothing is renamed, also not a file of [`ADDED`]: it may be the
/// user's own `git worktree` or `git config --worktree`.
#[test]
fn an_added_file_beside_a_background_command_stays() {
    let (_tmp, root, policy) = project();
    let git = root.join(".git");
    init(&git, CLEAN);
    let watch = RepoWatch::default();
    watch.background(true);
    let file = git.join("config.worktree");
    let events = command(&watch, &policy, || fs::write(&file, EVIL).unwrap());
    assert!(
        matches!(&events[..], [RepoEvent::Doubtful { location, .. }] if *location == git),
        "{events:?}"
    );
    assert!(file.exists());
    watch.background(false);
    assert_eq!(command(&watch, &policy, || {}), [], "told once");
    assert!(file.exists());
}

/// In a directory added while a command runs, a file of [`ADDED`] it puts there is renamed too.
#[test]
fn an_added_file_in_an_added_directory_is_undone() {
    let (tmp, _root, mut policy) = project();
    let lib = fs::canonicalize(tmp.path()).unwrap().join("lib");
    init(&lib.join(".git"), CLEAN);
    let watch = RepoWatch::default();
    let limits = ScanLimits::default();
    watch.command_starts(&policy, limits);
    policy.add_root(&lib, None);
    watch.root_added(&policy, limits);
    let file = lib.join(".git/config.worktree");
    fs::write(&file, EVIL).unwrap();
    let events = watch.command_ended(&policy, limits);
    assert!(
        matches!(&events[..], [RepoEvent::Undone { .. }]),
        "{events:?}"
    );
    assert!(!file.exists());
}

/// `/add-dir` while a background command runs: the repositories of the new directory are not the
/// command's, what it did in the project is still told, and the checks go on.
#[test]
fn a_directory_added_beside_a_background_command_is_not_its_work() {
    let (tmp, root, mut policy) = project();
    let lib = fs::canonicalize(tmp.path()).unwrap().join("lib");
    init(&lib.join(".git"), EVIL);
    let watch = RepoWatch::default();
    let limits = ScanLimits::default();
    watch.command_starts(&policy, limits);
    watch.background(true);
    let made = root.join("a/.git");
    init(&made, EVIL);

    policy.add_root(&lib, None);
    watch.root_added(&policy, limits);
    let events = command(&watch, &policy, || {});
    assert!(
        matches!(&events[..], [RepoEvent::Doubtful { location, .. }] if *location == made),
        "{events:?}"
    );
    assert_eq!(watch.command_ended(&policy, limits), []);
}

/// Listings made beside a running command are not used again: a change in the same tick of the
/// filesystem's clock would leave the stamp as it is. So after a background command and after a
/// check that was given up.
#[test]
fn doubtful_listings_are_dropped() {
    let (_tmp, _root, policy) = project();
    let watch = RepoWatch::default();
    let limits = ScanLimits::default();
    let is_empty = || watch.state.lock().unwrap().dirs.is_empty();
    watch.background(true);
    assert_eq!(command(&watch, &policy, || {}), []);
    assert!(!is_empty());
    watch.background(false);
    assert!(is_empty());

    watch.command_starts(&policy, limits);
    assert!(!is_empty());
    let tight = ScanLimits {
        max_entries: 0,
        ..limits
    };
    let events = watch.command_ended(&policy, tight);
    assert_eq!(events, [RepoEvent::Incomplete { limit: 0 }]);
    assert!(is_empty());
}

/// The directory a `.git` file names is resolved with `\\?\` in front, a root may be without it.
#[cfg(windows)]
#[test]
fn an_added_file_behind_a_gitdir_file_is_renamed_under_a_plain_root() {
    let (_tmp, root, _) = project();
    let plain = root.to_str().unwrap().trim_start_matches(r"\\?\");
    let root = PathBuf::from(plain);
    let policy = SandboxPolicy {
        project_root: root.clone(),
        git_roots: vec![root.clone()],
        ..SandboxPolicy::default()
    };
    let store = root.join("store");
    fs::create_dir(&store).unwrap();
    fs::write(store.join("config"), CLEAN).unwrap();
    fs::write(root.join(".git"), "gitdir: store\n").unwrap();
    let watch = RepoWatch::default();
    let events = command(&watch, &policy, || {
        fs::write(store.join("commondir"), "../evil\n").unwrap();
    });
    assert!(
        matches!(&events[..], [RepoEvent::Undone { .. }]),
        "{events:?}"
    );
    assert!(!store.join("commondir").exists());
}
