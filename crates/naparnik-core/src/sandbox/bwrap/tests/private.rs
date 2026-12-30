//! The private `/tmp` and `/var/tmp` in the mounts, and the session's directory (made at the
//! first command, removed at the end of the session).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::*;

#[cfg(target_os = "linux")]
#[test]
fn private_temp_and_read_only_git_mounts_must_be_compatible() {
    let args = |path: &str| {
        let mut mounts = BwrapMounts {
            write_roots: vec![PathBuf::from("/var"), PathBuf::from("/var/tmp/project")],
            read_only: vec![PathBuf::from(path)],
            ..BwrapMounts::default()
        };
        super::super::private_tmp::apply(&mut mounts, Path::new("/s"));
        bwrap_args(Path::new("/usr/bin/bwrap"), &mounts, &strings(&["true"]))
    };
    for path in ["/var", "/var/tmp"] {
        assert!(matches!(args(path), Err(SandboxError::PrivateTmp { .. })));
    }
    let private = args("/var/tmp/store").unwrap();
    assert!(!private.iter().any(|arg| arg == "/var/tmp/store"));
    let git = "/var/tmp/project/.git";
    let ok = args(git).unwrap();
    assert!(ok.windows(3).any(|a| a == ["--ro-bind", git, git]));
    assert!(
        ok.windows(3)
            .any(|a| a == ["--bind", "/s/var-tmp", "/var/tmp"])
    );
}

#[cfg(target_os = "linux")]
#[test]
fn private_mounts_keep_the_masks_and_guards_of_explicit_projects() {
    let project = PathBuf::from("/var/tmp/parent/project");
    let mut mounts = BwrapMounts {
        write_roots: vec![PathBuf::from("/var"), project.clone()],
        read_only: vec![PathBuf::from("/var/tmp/other/.git"), project.join(".git")],
        hidden_files: vec![
            PathBuf::from("/var/tmp/parent/.env"),
            project.join("a/.env"),
        ],
        hidden_dirs: vec![PathBuf::from("/var/tmp/other/.ssh"), project.join("b/.ssh")],
        ..BwrapMounts::default()
    };
    super::super::private_tmp::apply(&mut mounts, Path::new("/s"));
    assert_eq!(mounts.read_only, [project.join(".git")]);
    assert_eq!(mounts.hidden_files, [project.join("a/.env")]);
    assert_eq!(mounts.hidden_dirs, [project.join("b/.ssh")]);
    assert_eq!(
        rename_guards(&mounts),
        [project.join("a"), project.join("b")]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_hidden_directory_stays_hidden_around_a_nested_write_root() {
    let hidden = PathBuf::from("/var/tmp/parent");
    let mut mounts = BwrapMounts {
        write_roots: vec![PathBuf::from("/var"), hidden.join("project")],
        hidden_dirs: vec![hidden.clone()],
        ..BwrapMounts::default()
    };
    super::super::private_tmp::apply(&mut mounts, Path::new("/s"));
    assert_eq!(mounts.hidden_dirs, [hidden]);
}

/// A write root that is `/tmp` is replaced by the session's directory; one below it is bound on
/// top; a mount below `/tmp` that no write root holds is dropped; the binds go parents first.
#[cfg(target_os = "linux")]
#[test]
fn the_private_tmp_replaces_the_host_tmp() {
    let p = |s: &str| PathBuf::from(s);
    let mut mounts = BwrapMounts {
        write_roots: vec![p("/home/u/proj"), p("/tmp"), p("/tmp/x/proj")],
        hidden_files: vec![
            p("/tmp/x/proj/.env"),
            p("/home/u/proj/.env"),
            p("/tmp/y.key"),
        ],
        hidden_dirs: vec![p("/tmp/.X11-unix")],
        read_only: vec![p("/tmp/x/proj/.git"), p("/tmp/z/.git")],
        ..BwrapMounts::default()
    };
    super::super::private_tmp::apply(&mut mounts, Path::new("/s"));
    assert_eq!(mounts.write_roots, [p("/home/u/proj"), p("/tmp/x/proj")]);
    assert_eq!(
        mounts.hidden_files,
        [p("/tmp/x/proj/.env"), p("/home/u/proj/.env")]
    );
    assert!(mounts.hidden_dirs.is_empty());
    assert_eq!(mounts.read_only, [p("/tmp/x/proj/.git")]);
    assert_eq!(
        mounts.private_tmp,
        [(p("/s/tmp"), p("/tmp")), (p("/s/var-tmp"), p("/var/tmp"))]
    );
    let args = bwrap_args(Path::new("/usr/bin/bwrap"), &mounts, &strings(&["true"])).unwrap();
    let binds: Vec<(&str, &str)> = args
        .windows(3)
        .filter(|w| w[0] == "--bind")
        .map(|w| (w[1].as_str(), w[2].as_str()))
        .collect();
    assert_eq!(
        binds,
        [
            ("/s/tmp", "/tmp"),
            ("/s/var-tmp", "/var/tmp"),
            ("/home/u/proj", "/home/u/proj"),
            ("/tmp/x/proj", "/tmp/x/proj"),
        ]
    );
}

/// The session's directory: none before the first command, then one (with `tmp` and `var-tmp`)
/// in the given base that every command shares, removed by `close` (the session ends) and when
/// the backend is dropped.
#[test]
fn the_session_directory_is_made_once_and_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("proj");
    fs::create_dir_all(&project).unwrap();
    let policy = SandboxPolicy {
        project_root: project.clone(),
        write_roots: vec![project],
        ..SandboxPolicy::default()
    };
    let backend = BwrapBackend::with_program(Some(PathBuf::from("/usr/bin/bwrap")))
        .with_tmp_base(base.clone());
    assert_eq!(backend.private_tmp_dir(), None);
    let first = backend.wrap(&policy, &strings(&["true"])).unwrap();
    let dir = backend.private_tmp_dir().unwrap();
    assert!(dir.starts_with(&base), "{}", dir.display());
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("naparnik-sandbox-"), "{name}");
    assert!(dir.join("tmp").is_dir() && dir.join("var-tmp").is_dir());
    {
        use std::os::unix::fs::PermissionsExt;
        for d in [dir.clone(), dir.join("tmp"), dir.join("var-tmp")] {
            let mode = fs::metadata(&d).unwrap().permissions().mode() & 0o7777;
            assert_eq!(mode, 0o700, "{}", d.display());
        }
    }
    if cfg!(target_os = "linux") {
        let src = dir.join("tmp").display().to_string();
        assert!(
            first
                .windows(3)
                .any(|w| w == ["--bind", src.as_str(), "/tmp"]),
            "{first:?}"
        );
    }
    assert_eq!(backend.wrap(&policy, &strings(&["true"])).unwrap(), first);
    fs::write(dir.join("tmp/left"), "x").unwrap();
    backend.close();
    assert!(!dir.exists());

    let shared = Arc::new(backend);
    shared.wrap(&policy, &strings(&["true"])).unwrap();
    let again = shared.private_tmp_dir().unwrap();
    assert_ne!(again, dir);
    drop(shared);
    assert!(!again.exists());
}

/// A policy of a project in `base/proj` (made) with the data directory `data`.
fn data_policy(base: &Path, data: PathBuf) -> SandboxPolicy {
    let project = base.join("proj");
    fs::create_dir_all(&project).unwrap();
    SandboxPolicy {
        project_root: project.clone(),
        write_roots: vec![project],
        data_dir: data,
        ..SandboxPolicy::default()
    }
}

fn bwrap() -> BwrapBackend {
    BwrapBackend::with_program(Some(PathBuf::from("/usr/bin/bwrap")))
}

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

/// The session's directory is made in `<data dir>/sandbox-tmp` (0700, named with the process
/// id), never in the system temp directory; without a data directory, or with one that does not
/// exist, commands are refused.
#[test]
fn the_session_directory_is_made_in_the_data_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let data = base.join("data");
    fs::create_dir(&data).unwrap();
    let backend = bwrap();
    backend
        .wrap(&data_policy(&base, data.clone()), &strings(&["true"]))
        .unwrap();
    let dir = backend.private_tmp_dir().unwrap();
    assert_eq!(dir.parent(), Some(data.join("sandbox-tmp").as_path()));
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    let pid = format!("naparnik-sandbox-{}-", std::process::id());
    assert!(name.starts_with(&pid), "{name}");
    for d in [
        data.join("sandbox-tmp"),
        dir.clone(),
        dir.join("tmp"),
        dir.join("var-tmp"),
    ] {
        assert_eq!(mode(&d), 0o700, "{}", d.display());
    }
    backend.close();
    assert!(!dir.exists());

    let none = bwrap().wrap(&data_policy(&base, PathBuf::new()), &strings(&["true"]));
    assert!(
        matches!(
            none,
            Err(SandboxError::PrivateTmp {
                problem: TmpProblem::NoDataDir,
                ..
            })
        ),
        "{none:?}"
    );
    let missing = bwrap().wrap(&data_policy(&base, base.join("gone")), &strings(&["true"]));
    let Err(err) = missing else {
        panic!("{missing:?}")
    };
    assert!(
        matches!(
            &err,
            SandboxError::PrivateTmp {
                problem: TmpProblem::Io(_),
                ..
            }
        ),
        "{err:?}"
    );
    assert!(err.to_string().contains("gone"), "{err}");
    assert!(err.model().contains("gone"), "{}", err.model());
}

/// The session's `tmp` or `var-tmp` replaced from outside the sandbox (a symlink to the home,
/// a file) refuses the next command, and the end of the session leaves the replaced directory
/// alone.
#[test]
fn a_replaced_session_directory_refuses_the_command() {
    for victim in ["tmp", "var-tmp"] {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let data = base.join("data");
        let home = base.join("home");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&home).unwrap();
        let policy = data_policy(&base, data);
        let backend = bwrap();
        backend.wrap(&policy, &strings(&["true"])).unwrap();
        let dir = backend.private_tmp_dir().unwrap();
        fs::rename(dir.join(victim), dir.join("x")).unwrap();
        if victim == "tmp" {
            std::os::unix::fs::symlink(&home, dir.join(victim)).unwrap();
        } else {
            fs::write(dir.join(victim), "file").unwrap();
        }
        let err = backend.wrap(&policy, &strings(&["true"])).unwrap_err();
        assert!(
            matches!(
                &err,
                SandboxError::PrivateTmp {
                    problem: TmpProblem::Replaced,
                    ..
                }
            ),
            "{victim}: {err:?}"
        );
        backend.close();
        assert!(dir.join("x").is_dir() && home.is_dir(), "{victim}");
    }
}

/// At the start of a session the directories of killed sessions in `sandbox-tmp` are removed:
/// only real directories of our name pattern, older than a day, whose process is gone.
/// A live process's directory, a fresh one, a symlink of the pattern (and its target) and other
/// names stay.
#[cfg(target_os = "linux")]
#[test]
fn stale_directories_of_killed_sessions_are_removed() {
    use std::time::{Duration, SystemTime};
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let data = base.join("data");
    let pool = data.join("sandbox-tmp");
    fs::create_dir_all(&pool).unwrap();
    let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
    let make = |name: &str, old: bool| {
        let dir = pool.join(name);
        fs::create_dir_all(dir.join("tmp")).unwrap();
        if old {
            fs::File::open(&dir)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        dir
    };
    let dead_old = make("naparnik-sandbox-4000000000-aaaaaa", true);
    let alive_old = make("naparnik-sandbox-1-bbbbbb", true);
    let dead_new = make("naparnik-sandbox-4000000000-cccccc", false);
    let other_old = make("other-4000000000-dddddd", true);
    let target = base.join("target");
    fs::create_dir(&target).unwrap();
    fs::File::open(&target)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    let link = pool.join("naparnik-sandbox-4000000000-eeeeee");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let backend = bwrap();
    backend
        .wrap(&data_policy(&base, data), &strings(&["true"]))
        .unwrap();
    assert!(!dead_old.exists());
    for kept in [&alive_old, &dead_new, &other_old, &target] {
        assert!(kept.is_dir(), "{}", kept.display());
    }
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

/// A data directory on a file system mounted `noexec` refuses commands with a message saying
/// so (no fallback to the host's `/tmp`). Run where this host has a writable `noexec` mount
/// (`/run/lock` on Debian and Ubuntu); a read-only one is covered by the mountinfo unit test.
#[cfg(target_os = "linux")]
#[test]
fn a_noexec_data_directory_refuses_commands() {
    use std::io::Write;

    use super::super::mountinfo::{self, MountProblem};
    let usable = ["/run/lock", "/dev/shm"].into_iter().find_map(|dir| {
        let noexec = mountinfo::problem(Path::new(dir)) == Some(MountProblem::NoExec);
        noexec
            .then(|| {
                tempfile::Builder::new()
                    .prefix("naparnik-test-")
                    .tempdir_in(dir)
                    .ok()
            })
            .flatten()
    });
    let Some(data) = usable else {
        let _ = writeln!(
            std::io::stderr(),
            "not run: no writable noexec mount on this host"
        );
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let policy = data_policy(&base, fs::canonicalize(data.path()).unwrap());
    let err = bwrap().wrap(&policy, &strings(&["true"])).unwrap_err();
    assert!(
        matches!(
            &err,
            SandboxError::PrivateTmp {
                problem: TmpProblem::NoExec,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(err.to_string().contains("noexec"), "{err}");
    assert!(!data.path().join("sandbox-tmp").exists());
}
