//! The user's repositories that a command moved, and those that never count as the user's.

use super::*;

/// The user's repository (with a program of the user's) moved by a command to a new place is
/// reported there and not renamed: it is known by its inode.
#[test]
fn a_moved_repository_of_the_user_is_not_renamed() {
    let (_tmp, root, policy) = project();
    init(&root.join("mine/.git"), EVIL);
    init(&root.join("bare"), EVIL);
    let watch = RepoWatch::default();
    let events = command(&watch, &policy, || {
        fs::rename(root.join("mine"), root.join("moved")).unwrap();
        fs::rename(root.join("bare"), root.join("moved.git")).unwrap();
    });
    assert_eq!(events.len(), 2, "{events:?}");
    let is_changed = |event: &RepoEvent| matches!(event, RepoEvent::Changed { .. });
    assert!(events.iter().all(is_changed), "{events:?}");
    assert!(root.join("moved/.git/HEAD").is_file());
    assert!(root.join("moved.git/HEAD").is_file());
}

/// `events` is one [`RepoEvent::MovedBlocked`] at `location`, and undoing its renames as the warning
/// says brings the repository back.
fn assert_hidden(events: &[RepoEvent], location: &Path) {
    let [
        RepoEvent::MovedBlocked {
            location: at,
            renamed,
            ..
        },
    ] = events
    else {
        panic!("{events:?}");
    };
    assert_eq!(at, location);
    assert!(!location.join("HEAD").exists(), "still active");
    let shown = notice(events).unwrap().screen;
    for (old, new) in renamed.iter().rev() {
        let command = format!("mv \"{}\" \"{}\"", new.display(), old.display());
        assert!(shown.contains(&command), "{shown}");
        fs::rename(new, old).unwrap();
    }
    assert!(location.join("HEAD").is_file(), "not brought back");
}

/// A command makes the user's test repository the `.git` of the project and gives it a program: a
/// setting, a hook or another config. Also when the place had a repository, and in two steps.
#[test]
fn a_moved_repository_with_a_new_program_is_hidden() {
    for (file, text) in [
        ("config", EVIL),
        ("hooks/post-checkout", "#!/bin/sh\n"),
        ("commondir", "../evil\n"),
        ("config.worktree", EVIL),
    ] {
        move_and_change(file, text, false, false);
        move_and_change(file, text, true, false);
        move_and_change(file, text, false, true);
    }
}

fn move_and_change(file: &str, text: &str, has_git: bool, in_two_steps: bool) {
    let (_tmp, root, policy) = project();
    let (git, fixture) = (root.join(".git"), root.join("fixtures/repo.git"));
    init(&fixture, CLEAN);
    if has_git {
        init(&git, CLEAN);
    }
    let move_it = || {
        if has_git {
            fs::rename(&git, root.join("old")).unwrap();
        }
        fs::rename(&fixture, &git).unwrap();
    };
    let watch = RepoWatch::default();
    if in_two_steps {
        assert_eq!(command(&watch, &policy, move_it), []);
    }
    let events = command(&watch, &policy, || {
        if !in_two_steps {
            move_it();
        }
        fs::write(git.join(file), text).unwrap();
    });
    assert_hidden(&events, &git);
}

/// The same for a repository that is bare at its new place too.
#[test]
fn a_moved_bare_repository_with_a_new_program_is_hidden() {
    let (_tmp, root, policy) = project();
    let moved = root.join("moved.git");
    init(&root.join("bare"), CLEAN);
    let watch = RepoWatch::default();
    let events = command(&watch, &policy, || {
        fs::rename(root.join("bare"), &moved).unwrap();
        fs::write(moved.join("config"), EVIL).unwrap();
    });
    assert_hidden(&events, &moved);
}

/// The user's `config.worktree` moved from one repository into another is an added file there.
#[test]
fn a_file_moved_between_repositories_is_renamed() {
    let (_tmp, root, policy) = project();
    let [from, to] = ["a", "b"].map(|name| root.join(name).join(".git"));
    init(&from, CLEAN);
    init(&to, CLEAN);
    fs::write(from.join("config.worktree"), EVIL).unwrap();
    let watch = RepoWatch::default();
    let events = command(&watch, &policy, || {
        fs::rename(from.join("config.worktree"), to.join("config.worktree")).unwrap();
    });
    assert!(
        matches!(&events[..], [RepoEvent::Undone { location, .. }] if *location == to),
        "{events:?}"
    );
    assert!(!to.join("config.worktree").exists());
}

/// A repository found while a background command ran does not count as the user's later: moved by a
/// command, it is renamed like one the command made.
#[test]
fn a_repository_found_in_doubt_is_not_the_users() {
    let (_tmp, root, policy) = project();
    let (found, moved) = (root.join("a/.git"), root.join("b/.git"));
    fs::create_dir(root.join("b")).unwrap();
    let watch = RepoWatch::default();
    watch.background(true);
    let events = command(&watch, &policy, || init(&found, EVIL));
    assert!(
        matches!(&events[..], [RepoEvent::Doubtful { .. }]),
        "{events:?}"
    );
    watch.background(false);
    assert_eq!(command(&watch, &policy, || {}), []);
    let events = command(&watch, &policy, || fs::rename(&found, &moved).unwrap());
    assert!(
        matches!(&events[..], [RepoEvent::Blocked { location, .. }] if *location == moved),
        "{events:?}"
    );
    assert!(!moved.exists());
}

/// Neither does one that could not be renamed: it stays a repository of the session's commands.
#[test]
fn a_repository_that_could_not_be_blocked_is_not_the_users() {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, root, policy) = project();
    let (dir, moved) = (root.join("a"), root.join("b/.git"));
    fs::create_dir(root.join("b")).unwrap();
    let mode = |mode| fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
    let watch = RepoWatch::default();
    let events = command(&watch, &policy, || {
        init(&dir.join(".git"), EVIL);
        mode(0o555);
    });
    mode(0o755);
    if !dir.join(".git").exists() {
        return; // root: no directory is closed to it
    }
    assert!(
        matches!(&events[..], [RepoEvent::BlockFailed { .. }]),
        "{events:?}"
    );
    assert_eq!(command(&watch, &policy, || {}), []);
    let events = command(&watch, &policy, || {
        fs::rename(dir.join(".git"), &moved).unwrap();
    });
    assert!(
        matches!(&events[..], [RepoEvent::Blocked { location, .. }] if *location == moved),
        "{events:?}"
    );
}
