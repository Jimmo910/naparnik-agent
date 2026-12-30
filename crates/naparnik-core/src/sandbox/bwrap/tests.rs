use std::path::{Path, PathBuf};

use super::*;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

const HOSTILE: &str = "/home/u/q'u\"o te\nКир\\ (p)";

fn sample_mounts(network: bool) -> BwrapMounts {
    let p = |rel: &str| PathBuf::from(format!("{HOSTILE}/{rel}"));
    BwrapMounts {
        write_roots: vec![PathBuf::from(HOSTILE), PathBuf::from("/tmp")],
        guards: vec![p("sub")],
        read_only: vec![p(".git"), p("sub/.git")],
        hidden_files: vec![
            p(".env"),
            PathBuf::from("/home/u/.netrc"),
            PathBuf::from("/home/u/.ssh/id_rsa"),
        ],
        hidden_dirs: vec![
            PathBuf::from("/home/u/.ssh"),
            PathBuf::from("/home/u/.ssh/sub"),
            PathBuf::from("/home/u/.aws"),
            PathBuf::from("/home/u/.aws"),
        ],
        private_tmp: vec![(PathBuf::from("/s/tmp"), PathBuf::from("/tmp"))],
        view: View {
            links: vec![(PathBuf::from("usr/bin"), PathBuf::from("/bin"))],
            dirs: vec![PathBuf::from("/home/u")],
            shown: vec![PathBuf::from("/home/u/.cargo"), PathBuf::from("/usr")],
            ..View::default()
        },
        network,
    }
}

/// The exact list for a sample: flags, the links and directories of the root, the view, write roots,
/// the private `/tmp` and rename guards parents first (at the same depth in this order), the
/// fresh `/dev` and `/proc` (after the read-write binds), write-deny paths and `.git`
/// entries, secret files, secret dirs (those inside another hidden dir and duplicates dropped),
/// the root read-only, then the command; hostile characters passed as they are.
#[test]
fn the_argument_list_is_exact() {
    let argv = strings(&["sh", "-c", "cat .env"]);
    let args = bwrap_args(Path::new("/usr/bin/bwrap"), &sample_mounts(false), &argv).unwrap();
    let p = |rel: &str| format!("{HOSTILE}/{rel}");
    let expected: Vec<String> = [
        "/usr/bin/bwrap",
        "--die-with-parent",
        "--new-session",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-net",
        "--symlink",
        "usr/bin",
        "/bin",
        "--dir",
        "/home/u",
        "--ro-bind",
        "/usr",
        "/usr",
        "--bind",
        "/tmp",
        "/tmp",
        "--bind",
        "/s/tmp",
        "/tmp",
        "--ro-bind",
        "/home/u/.cargo",
        "/home/u/.cargo",
        "--bind",
        HOSTILE,
        HOSTILE,
        "--bind",
        &p("sub"),
        &p("sub"),
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--ro-bind",
        &p(".git"),
        &p(".git"),
        "--ro-bind",
        &p("sub/.git"),
        &p("sub/.git"),
        "--ro-bind",
        "/dev/null",
        &p(".env"),
        "--ro-bind",
        "/dev/null",
        "/home/u/.netrc",
        "--tmpfs",
        "/home/u/.ssh",
        "--remount-ro",
        "/home/u/.ssh",
        "--tmpfs",
        "/home/u/.aws",
        "--remount-ro",
        "/home/u/.aws",
        "--remount-ro",
        "/",
        "--",
        "sh",
        "-c",
        "cat .env",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    assert_eq!(args, expected);

    let with_network =
        bwrap_args(Path::new("/usr/bin/bwrap"), &sample_mounts(true), &argv).unwrap();
    let without: Vec<String> = expected
        .into_iter()
        .filter(|a| a != "--unshare-net")
        .collect();
    assert_eq!(with_network, without);
}

#[test]
fn unsafe_paths_are_refused() {
    let argv = strings(&["true"]);
    for bad in ["relative/dir", "/home/u/../etc"] {
        let mounts = BwrapMounts {
            write_roots: vec![PathBuf::from(bad)],
            ..BwrapMounts::default()
        };
        assert_eq!(
            bwrap_args(Path::new("/usr/bin/bwrap"), &mounts, &argv),
            Err(SandboxError::UnsafePath(PathBuf::from(bad)))
        );
    }
    assert_eq!(
        bwrap_args(Path::new("bwrap"), &BwrapMounts::default(), &argv),
        Err(SandboxError::UnsafePath(PathBuf::from("bwrap")))
    );
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let bad = PathBuf::from(OsStr::from_bytes(b"/home/u/\xff"));
        let mounts = BwrapMounts {
            hidden_files: vec![bad.clone()],
            ..BwrapMounts::default()
        };
        assert_eq!(
            bwrap_args(Path::new("/usr/bin/bwrap"), &mounts, &argv),
            Err(SandboxError::UnsafePath(bad))
        );
    }
}

#[test]
fn a_missing_program_is_unavailable() {
    let backend = BwrapBackend::with_program(None);
    assert_eq!(backend.name(), "bwrap");
    assert!(matches!(
        backend.probe(&Scripted::new(Ok(true))),
        Availability::Unavailable(_)
    ));
    assert!(matches!(
        backend.wrap(&SandboxPolicy::default(), &strings(&["true"])),
        Err(SandboxError::Unavailable(_))
    ));
}

/// A probe runner with a fixed answer that records what it was asked to run.
struct Scripted {
    /// `Ok(success)` with the stderr below, or a start failure.
    answer: Result<bool, ()>,
    stderr: &'static str,
    seen: std::sync::Mutex<Vec<Vec<String>>>,
}

impl Scripted {
    fn new(answer: Result<bool, ()>) -> Self {
        Self {
            answer,
            stderr: "",
            seen: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl ProbeRunner for Scripted {
    fn run(&self, argv: &[String]) -> std::io::Result<super::super::ProbeOutput> {
        self.seen.lock().unwrap().push(argv.to_vec());
        match self.answer {
            Ok(success) => Ok(super::super::ProbeOutput {
                success,
                status: "exit status: 1".to_owned(),
                stderr: self.stderr.to_owned(),
            }),
            Err(()) => Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
        }
    }
}

#[test]
fn the_probe_runs_true_under_the_command_flags_through_the_runner() {
    let backend = BwrapBackend::with_program(Some(PathBuf::from("/opt/bwrap")));
    let ok = Scripted::new(Ok(true));
    assert_eq!(backend.probe(&ok), Availability::Available);
    let seen = ok.seen.lock().unwrap().clone();
    let whole = BwrapMounts {
        view: View::whole(),
        ..BwrapMounts::default()
    };
    let expected = bwrap_args(Path::new("/opt/bwrap"), &whole, &strings(&["true"])).unwrap();
    assert!(expected.windows(3).any(|w| w == ["--ro-bind", "/", "/"]));
    assert!(!expected.contains(&"--remount-ro".to_owned()));
    assert_eq!(seen, vec![expected]);

    let mut failed = Scripted::new(Ok(false));
    failed.stderr = "bwrap: No permissions\n  to create new namespace\n";
    let Availability::Unavailable(why) = backend.probe(&failed) else {
        panic!("a failed probe must make the backend unavailable");
    };
    assert!(
        why.ends_with(": bwrap: No permissions to create new namespace"),
        "{why}"
    );

    let silent = Scripted::new(Ok(false));
    let Availability::Unavailable(why) = backend.probe(&silent) else {
        panic!("a failed probe must make the backend unavailable");
    };
    assert!(why.ends_with(": exit status: 1"), "{why}");

    let Availability::Unavailable(why) = backend.probe(&Scripted::new(Err(()))) else {
        panic!("a probe that did not start must make the backend unavailable");
    };
    assert!(why.contains(text::BWRAP_PROBE_FAILED), "{why}");
}

#[test]
fn find_looks_in_the_given_path_only() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    std::fs::write(dir.join("bwrap"), "").unwrap();
    let found = BwrapBackend::find_in(&[], Some(dir.as_os_str()), &[]);
    assert_eq!(found.program(), Some(dir.join("bwrap").as_path()));
    let empty = tempfile::tempdir().unwrap();
    let elsewhere = BwrapBackend::find_in(&[], Some(empty.path().as_os_str()), &[]);
    assert_eq!(elsewhere.program(), None);
    assert_eq!(
        SYSTEM_BWRAP,
        ["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"]
    );
}

/// The fixed locations come before `PATH`; a candidate inside the project, a write root or the
/// temp directory (canonical, also through a symlinked `PATH` entry) is never used: a fake
/// `bwrap` a sandboxed command planted in `node_modules/.bin` or a venv first in `PATH` is skipped.
#[cfg(unix)]
#[test]
fn find_prefers_fixed_locations_and_refuses_planted_programs() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("proj");
    let planted = project.join("node_modules/.bin");
    let temp = base.join("tmp");
    let system = base.join("usr/bin");
    let user = base.join("home/.local/bin");
    for dir in [&planted, &temp, &system, &user] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("bwrap"), "").unwrap();
    }
    std::os::unix::fs::symlink(&planted, base.join("link-to-planted")).unwrap();
    let path = std::env::join_paths([
        planted.clone(),
        base.join("link-to-planted"),
        temp.clone(),
        user.clone(),
    ])
    .unwrap();
    let untrusted = [project, temp.clone()];
    let fixed = [base.join("missing/bwrap"), system.join("bwrap")];

    let found = BwrapBackend::find_in(&fixed, Some(&path), &untrusted);
    assert_eq!(found.program(), Some(system.join("bwrap").as_path()));
    let found = BwrapBackend::find_in(&[], Some(&path), &untrusted);
    assert_eq!(found.program(), Some(user.join("bwrap").as_path()));
    let only_planted = std::env::join_paths([planted.clone(), temp]).unwrap();
    let found = BwrapBackend::find_in(&[], Some(&only_planted), &untrusted);
    assert_eq!(found.program(), None);
    // A fixed location inside the project is refused as well.
    let found = BwrapBackend::find_in(&[planted.join("bwrap")], None, &untrusted);
    assert_eq!(found.program(), None);
    // Without the refusal the planted one would win (what the check is about).
    let found = BwrapBackend::find_in(&[], Some(&path), &[]);
    assert_eq!(found.program(), Some(planted.join("bwrap").as_path()));
}

/// The copy of a code agent lies in the data directory: the rest of it stays hidden.
#[cfg(unix)]
#[test]
fn a_project_in_the_data_directory_is_left_open() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let data = fs::canonicalize(tmp.path()).unwrap();
    let copy = data.join("agents/s/copy");
    fs::create_dir_all(&copy).unwrap();
    fs::create_dir_all(data.join("sessions")).unwrap();
    fs::write(data.join("agents/s/agent-1.patch"), "p").unwrap();
    let policy = SandboxPolicy {
        project_root: copy.clone(),
        read_deny: vec![data.clone()],
        write_roots: vec![copy.clone()],
        data_dir: data.clone(),
        network: true,
        ..SandboxPolicy::default()
    };
    let mounts = resolve_mounts(&policy, ScanLimits::default(), &[]).unwrap();
    assert_eq!(mounts.write_roots, [copy]);
    assert_eq!(mounts.hidden_dirs, [data.join("sessions")]);
    assert_eq!(mounts.hidden_files, [data.join("agents/s/agent-1.patch")]);
}

/// The policy resolved on a real tree: only existing paths, canonical, secret symlinks at their
/// targets, the missing `.naparnik/` left out; every `.git` under the git roots read-only (one
/// outside the write roots left alone), a missing root `.git` not mounted at all (no empty
/// mount point left in the project).
#[cfg(unix)]
#[test]
fn mounts_are_resolved_from_the_file_system() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("proj");
    let home = base.join("home");
    fs::create_dir_all(project.join(".git/hooks")).unwrap();
    fs::create_dir_all(project.join("nested/.git")).unwrap();
    fs::create_dir_all(home.join(".ssh")).unwrap();
    fs::create_dir_all(base.join("out")).unwrap();
    fs::write(project.join(".env"), "s").unwrap();
    fs::write(base.join("out/plain.txt"), "p").unwrap();
    std::os::unix::fs::symlink(base.join("out/plain.txt"), project.join(".env.local")).unwrap();
    let policy = SandboxPolicy {
        project_root: project.clone(),
        read_deny: vec![home.join(".ssh"), home.join(".netrc"), home.join(".aws")],
        write_roots: vec![project.clone(), base.join("tmp-missing")],
        write_deny: super::super::PROJECT_WRITE_DENY
            .iter()
            .map(|rel| project.join(rel))
            .collect(),
        git_roots: vec![project.clone()],
        network: true,
        ..SandboxPolicy::default()
    };
    let mounts = resolve_mounts(&policy, ScanLimits::default(), &[]).unwrap();
    assert_eq!(
        mounts,
        BwrapMounts {
            write_roots: vec![project.clone()],
            guards: vec![project.join("nested")],
            read_only: vec![project.join(".git"), project.join("nested/.git")],
            hidden_files: vec![base.join("out/plain.txt"), project.join(".env")],
            hidden_dirs: vec![home.join(".ssh")],
            private_tmp: Vec::new(),
            view: View::default(),
            network: true,
        }
    );
    // No `.git` at the root: nothing for it; a `.git` outside the write roots (in a
    // git root that is not writable) is not mounted.
    fs::rename(project.join(".git"), base.join("out/.git")).unwrap();
    let mut outside = policy.clone();
    outside.git_roots.push(base.join("out"));
    let mounts = resolve_mounts(&outside, ScanLimits::default(), &[]).unwrap();
    assert_eq!(mounts.read_only, [project.join("nested/.git")]);
    let args = bwrap_args(Path::new("/usr/bin/bwrap"), &mounts, &strings(&["true"])).unwrap();
    let root_git = project.join(".git").display().to_string();
    assert!(!args.contains(&root_git), "{args:?}");
    // Without git roots (a default policy) there are no git mounts.
    outside.git_roots.clear();
    let mounts = resolve_mounts(&outside, ScanLimits::default(), &[]).unwrap();
    assert!(mounts.read_only.is_empty());
    let limits = ScanLimits {
        max_entries: 1,
        max_found: 10,
    };
    assert_eq!(
        resolve_mounts(&policy, limits, &[]),
        Err(SandboxError::TooManyEntries { limit: 1 })
    );
}

#[test]
fn a_submodule_keeps_the_enclosing_git_directory_read_only_in_a_write_root() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("lib");
    let temp = base.join("temp");
    let outer = temp.join("main/.git");
    let module = outer.join("modules/lib");
    fs::create_dir(&project).unwrap();
    fs::create_dir_all(&module).unwrap();
    fs::write(
        project.join(".git"),
        "gitdir: ../temp/main/.git/modules/lib\n",
    )
    .unwrap();
    let mut policy = SandboxPolicy {
        project_root: project.clone(),
        git_roots: vec![project.clone()],
        write_roots: vec![project.clone()],
        ..SandboxPolicy::default()
    };
    let resolve = |p: &SandboxPolicy| resolve_mounts(p, ScanLimits::default(), &[]).unwrap();
    assert_eq!(resolve(&policy).read_only, [project.join(".git")]);
    policy.write_roots.push(temp);
    let mounts = resolve(&policy);
    for path in [project.join(".git"), module, outer] {
        assert!(mounts.read_only.contains(&path), "{mounts:?}");
    }
    assert_eq!(mounts.write_roots, policy.write_roots);
}

#[test]
fn an_absolute_commondir_is_mounted_only_in_a_write_root() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("project");
    let own = project.join("admin");
    let common = base.join("other/shared git");
    fs::create_dir_all(&own).unwrap();
    fs::create_dir_all(&common).unwrap();
    fs::write(project.join(".git"), "gitdir: admin\n").unwrap();
    fs::write(own.join("commondir"), common.to_str().unwrap()).unwrap();
    let mut policy = SandboxPolicy {
        project_root: project.clone(),
        git_roots: vec![project.clone()],
        write_roots: vec![project.clone()],
        ..SandboxPolicy::default()
    };
    let mounts = resolve_mounts(&policy, ScanLimits::default(), &[]).unwrap();
    assert_eq!(mounts.read_only, [project.join(".git"), own.clone()]);
    policy.add_root(&base.join("other"), None);
    let mounts = resolve_mounts(&policy, ScanLimits::default(), &[]).unwrap();
    assert_eq!(mounts.read_only, [common, project.join(".git"), own]);
}

/// Without the network the existing socket masks are hidden (a directory as a tmpfs, anything
/// else under `/dev/null`); missing ones are skipped, one a write root is inside is applied
/// around it (here nothing is next to the way to the root); with the network nothing is masked.
/// The default list is the decided one.
#[cfg(unix)]
#[test]
fn socket_masks_apply_only_without_the_network() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("work/proj");
    let run_user = base.join("run/user");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(run_user.join("1000")).unwrap();
    fs::write(base.join("docker.sock"), "").unwrap();
    let masks = [
        run_user.clone(),
        base.join("docker.sock"),
        base.join("missing.sock"),
        base.join("work"),
    ];
    let mut policy = SandboxPolicy {
        project_root: project.clone(),
        write_roots: vec![project],
        ..SandboxPolicy::default()
    };
    let mounts = resolve_mounts(&policy, ScanLimits::default(), &masks).unwrap();
    assert_eq!(mounts.hidden_dirs, [run_user]);
    assert_eq!(mounts.hidden_files, [base.join("docker.sock")]);
    policy.network = true;
    let mounts = resolve_mounts(&policy, ScanLimits::default(), &masks).unwrap();
    assert!(mounts.hidden_dirs.is_empty() && mounts.hidden_files.is_empty());

    assert_eq!(
        SOCKET_MASKS,
        [
            "/run/user",
            "/tmp/.X11-unix",
            "/var/run/docker.sock",
            "/run/docker.sock",
            "/run/dbus/system_bus_socket",
            "/var/run/dbus/system_bus_socket",
            "/run/containerd",
            "/run/docker",
            "/run/screen",
            "/var/run/screen",
            "/var/lib/lxd/unix.socket",
            "/var/snap/lxd/common/lxd/unix.socket",
        ]
    );
    let backend = BwrapBackend::with_program(None);
    assert_eq!(
        backend.socket_masks,
        SOCKET_MASKS.iter().map(PathBuf::from).collect::<Vec<_>>()
    );
}

/// With the project root at the home directory the existing home write-deny entries are bound
/// read-only (a symlinked dotfile at its target, though commands are refused while the link is
/// there); missing ones are not mounted (that would create them). With the project below the
/// home directory none are.
#[cfg(unix)]
#[test]
fn home_write_deny_entries_are_bound_read_only() {
    use std::fs;

    use crate::config::{Dirs, SandboxSettings};
    use crate::sandbox::PolicyInputs;
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let home = base.join("home");
    fs::create_dir_all(home.join(".config/fish")).unwrap();
    fs::create_dir_all(home.join("proj")).unwrap();
    fs::create_dir_all(base.join("dotfiles")).unwrap();
    fs::write(home.join(".zshrc"), "z").unwrap();
    fs::write(base.join("dotfiles/bashrc"), "b").unwrap();
    std::os::unix::fs::symlink(base.join("dotfiles/bashrc"), home.join(".bashrc")).unwrap();
    let dirs = Dirs::from_bases(&base.join("cfg"), &base.join("data"));
    let policy_at = |root: &Path| {
        SandboxPolicy::build(PolicyInputs {
            project_root: root,
            home: Some(&home),
            dirs: &dirs,
            protected_files: &[],
            temp_dir: &base.join("tmp"),
            settings: &SandboxSettings::default(),
        })
    };
    // The link `~/.bashrc` itself cannot be protected, so commands are refused; what would be
    // mounted is still the target.
    assert_eq!(
        resolve_mounts(&policy_at(&home), ScanLimits::default(), &[]),
        Err(SandboxError::ProtectedSymlink(home.join(".bashrc")))
    );
    let policy = policy_at(&home);
    let scan = ProjectScan::walk(&policy, ScanLimits::default()).unwrap();
    let mounts = mounts_for_scan(&policy, &scan, &[], None);
    assert_eq!(
        mounts.read_only,
        [
            home.join(".zshrc"),
            base.join("dotfiles/bashrc"),
            home.join(".config/fish"),
        ]
    );
    let args = bwrap_args(Path::new("/usr/bin/bwrap"), &mounts, &strings(&["true"])).unwrap();
    let zshrc = home.join(".zshrc").display().to_string();
    assert!(
        args.windows(3)
            .any(|w| w == ["--ro-bind", zshrc.as_str(), zshrc.as_str()]),
        "{args:?}"
    );
    let below = resolve_mounts(&policy_at(&home.join("proj")), ScanLimits::default(), &[]);
    assert!(below.unwrap().read_only.is_empty());
}

/// `wrap` walks the project for secrets once per session, not before every command; the
/// program's own edit (`files_changed`) makes the next command walk it again and hide what is
/// new.
#[cfg(unix)]
#[test]
fn wrap_reuses_the_secrets_scan_until_files_change() {
    use std::fs;
    use std::sync::Arc;

    use crate::sandbox::SecretsCache;
    let tmp = tempfile::tempdir().unwrap();
    let project = fs::canonicalize(tmp.path()).unwrap();
    fs::write(project.join(".env"), "s").unwrap();
    let data = tempfile::tempdir().unwrap();
    let policy = SandboxPolicy {
        data_dir: data.path().to_path_buf(),
        project_root: project.clone(),
        secret_names: crate::permissions::SECRET_NAMES,
        write_roots: vec![project.clone()],
        ..SandboxPolicy::default()
    };
    let cache = Arc::new(SecretsCache::default());
    let backend = BwrapBackend::with_program(Some(PathBuf::from("/usr/bin/bwrap")))
        .with_secrets_cache(Arc::clone(&cache));
    let argv = strings(&["true"]);
    let hides = |args: &[String], name: &str| {
        let path = project.join(name).display().to_string();
        args.windows(3)
            .any(|w| w == ["--ro-bind", "/dev/null", path.as_str()])
    };
    let first = backend.wrap(&policy, &argv).unwrap();
    assert!(hides(&first, ".env"), "{first:?}");
    fs::write(project.join("new.key"), "k").unwrap();
    assert_eq!(backend.wrap(&policy, &argv).unwrap(), first);
    assert_eq!(cache.scans(), 1);
    backend.files_changed();
    let third = backend.wrap(&policy, &argv).unwrap();
    assert_eq!(cache.scans(), 2);
    assert!(
        hides(&third, "new.key") && hides(&third, ".env"),
        "{third:?}"
    );
}

/// The git walk shares the secrets scan's cache: a nested repository made after the first
/// command is not looked for again until files change; then it is bound read-only.
#[cfg(unix)]
#[test]
fn wrap_reuses_the_git_walk_with_the_secrets_scan() {
    use std::fs;
    use std::sync::Arc;

    use crate::sandbox::SecretsCache;
    let tmp = tempfile::tempdir().unwrap();
    let project = fs::canonicalize(tmp.path()).unwrap();
    fs::create_dir_all(project.join(".git")).unwrap();
    let data = tempfile::tempdir().unwrap();
    let policy = SandboxPolicy {
        data_dir: data.path().to_path_buf(),
        project_root: project.clone(),
        write_roots: vec![project.clone()],
        git_roots: vec![project.clone()],
        ..SandboxPolicy::default()
    };
    let cache = Arc::new(SecretsCache::default());
    let backend = BwrapBackend::with_program(Some(PathBuf::from("/usr/bin/bwrap")))
        .with_secrets_cache(Arc::clone(&cache));
    let argv = strings(&["true"]);
    let read_only = |args: &[String], rel: &str| {
        let path = project.join(rel).display().to_string();
        args.windows(3)
            .any(|w| w == ["--ro-bind", path.as_str(), path.as_str()])
    };
    let first = backend.wrap(&policy, &argv).unwrap();
    assert!(read_only(&first, ".git"), "{first:?}");
    fs::create_dir_all(project.join("sub/.git")).unwrap();
    assert_eq!(backend.wrap(&policy, &argv).unwrap(), first);
    assert_eq!(cache.scans(), 1);
    backend.files_changed();
    let third = backend.wrap(&policy, &argv).unwrap();
    assert_eq!(cache.scans(), 2);
    assert!(
        read_only(&third, ".git") && read_only(&third, "sub/.git"),
        "{third:?}"
    );
}

#[cfg(unix)]
mod filter_probe;
mod guards;
#[cfg(unix)]
mod private;
#[cfg(target_os = "linux")]
mod real;
#[cfg(unix)]
mod search;

/// The sockets named by this process's environment become masks: a socket's directory, or
/// the socket alone where the directory holds the home or a write root; `tmux-*` in
/// `TMUX_TMPDIR`, `SCREENDIR`, `~/.screen`; values that are no absolute path (an abstract or TCP
/// address, a relative name) are skipped.
#[cfg(unix)]
#[test]
fn sockets_named_by_the_environment_are_masked() {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let home = base.join("home");
    let proj = base.join("work/proj");
    let tmux_tmpdir = base.join("tt");
    for dir in [
        &home,
        &proj,
        &tmux_tmpdir.join("tmux-1000"),
        &tmux_tmpdir.join("other"),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    let vars: HashMap<&str, OsString> = [
        ("TMUX", "/x/tmux-1000/default,123,0".to_owned()),
        ("NVIM", home.join("nvim.sock").display().to_string()),
        ("NVIM_LISTEN_ADDRESS", "127.0.0.1:6666".to_owned()),
        ("KITTY_LISTEN_ON", "unix:/k/kitty-1".to_owned()),
        (
            "EMACS_SERVER_FILE",
            base.join("work/server").display().to_string(),
        ),
        ("TMUX_TMPDIR", tmux_tmpdir.display().to_string()),
        ("SCREENDIR", "/s/screens".to_owned()),
    ]
    .into_iter()
    .map(|(k, v)| (k, OsString::from(v)))
    .collect();
    let lookup = |name: &str| vars.get(name).cloned();
    let masks = masks::from_env(&lookup, Some(&home), std::slice::from_ref(&proj));
    assert_eq!(
        masks,
        [
            PathBuf::from("/x/tmux-1000"),
            home.join("nvim.sock"),
            PathBuf::from("/k"),
            base.join("work/server"),
            tmux_tmpdir.join("tmux-1000"),
            PathBuf::from("/s/screens"),
            home.join(".screen"),
            home.join(".docker/desktop"),
            home.join(".docker/run"),
            home.join(".rd"),
            home.join(".colima"),
            home.join(".config/colima"),
            home.join(".lima"),
        ]
    );
    let abstract_kitty =
        |name: &str| (name == "KITTY_LISTEN_ON").then(|| OsString::from("unix:@kitty"));
    assert!(masks::from_env(&abstract_kitty, None, &[]).is_empty());
    let root_socket = |name: &str| (name == "NVIM").then(|| OsString::from("/nvim.sock"));
    assert_eq!(
        masks::from_env(&root_socket, None, &[]),
        [PathBuf::from("/nvim.sock")]
    );
}

/// The socket files under the runtime directories are found right before a command: nested
/// ones too, not those in a directory that is masked already (it is hidden whole), not through a
/// symlinked directory, not in a sticky directory (`/run/lock`); regular files are not sockets.
#[cfg(unix)]
#[test]
fn sockets_in_the_runtime_directories_are_found() {
    use std::fs;
    use std::os::unix::net::UnixListener;
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let run = base.join("run");
    for dir in ["svc/deep", "masked", "plain", "lock"] {
        fs::create_dir_all(run.join(dir)).unwrap();
    }
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(run.join("lock"), fs::Permissions::from_mode(0o1777)).unwrap();
    }
    fs::create_dir_all(base.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(base.join("elsewhere"), run.join("link")).unwrap();
    let mut listeners = Vec::new();
    for sock in [
        "a.sock",
        "svc/deep/b",
        "masked/c",
        "../elsewhere/d",
        "lock/e",
    ] {
        listeners.push(UnixListener::bind(run.join(sock)).unwrap());
    }
    fs::write(run.join("plain/file.sock"), "").unwrap();
    let mut found = masks::sockets_in(std::slice::from_ref(&run), &[run.join("masked")]);
    found.sort();
    assert_eq!(found, [run.join("a.sock"), run.join("svc/deep/b")]);
}

/// The walk of the real `/run` stays on `/run`'s file system: every socket found is on its
/// device (`/run/user/<uid>`, with sockets of its own, is a separate tmpfs that the walk must
/// not enter; with no masks given here nothing else keeps it out).
#[cfg(target_os = "linux")]
#[test]
fn the_socket_walk_stays_on_one_file_system() {
    use std::os::unix::fs::MetadataExt;
    let run = std::path::PathBuf::from("/run");
    let Ok(dev) = std::fs::metadata(&run).map(|m| m.dev()) else {
        return;
    };
    for socket in masks::sockets_in(std::slice::from_ref(&run), &[]) {
        // A socket that vanished since (another program's) is not a finding.
        if let Ok(meta) = socket.symlink_metadata() {
            assert_eq!(
                meta.dev(),
                dev,
                "{} is on another file system",
                socket.display()
            );
        }
    }
}

/// A socket whose path is not UTF-8 is not returned (bwrap gets only UTF-8 paths: such a mask
/// would refuse every command); one with a UTF-8 path next to it is.
#[cfg(target_os = "linux")]
#[test]
fn a_socket_with_a_non_utf8_path_is_left_out() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::UnixListener;
    let tmp = tempfile::tempdir().unwrap();
    let run = std::fs::canonicalize(tmp.path()).unwrap();
    let odd = run.join(std::ffi::OsStr::from_bytes(b"s\xff.sock"));
    let _odd = UnixListener::bind(&odd).unwrap();
    let _good = UnixListener::bind(run.join("good.sock")).unwrap();
    assert_eq!(
        masks::sockets_in(std::slice::from_ref(&run), &[]),
        [run.join("good.sock")]
    );
}

/// Without the network `/bin/sh` opens the filter for `bwrap`; with it `bwrap` is started as
/// before. A processor without a filter is refused, for `naparnik doctor` too, and only without
/// the network.
#[cfg(unix)]
#[test]
fn commands_without_the_network_start_with_the_socket_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let mut policy = SandboxPolicy {
        project_root: base.join("proj"),
        ..SandboxPolicy::default()
    };
    let bwrap = || {
        BwrapBackend::with_program(Some(PathBuf::from("/usr/bin/bwrap")))
            .with_tmp_base(base.clone())
    };
    let backend = bwrap().with_arch("x86_64");
    let args = backend.wrap(&policy, &strings(&["true"])).unwrap();
    let filter = backend.private_tmp_dir().unwrap().join(seccomp::FILE_NAME);
    let expected = [
        "/bin/sh",
        "-c",
        "exec 3<\"$0\" \"$@\"",
        filter.to_str().unwrap(),
        "/usr/bin/bwrap",
        "--seccomp",
        "3",
    ];
    assert_eq!(args[..7], expected);
    assert_eq!(std::fs::read(filter).ok(), seccomp::program("x86_64"));

    let unknown = bwrap().with_arch("riscv64");
    let refused = SandboxError::NoSocketFilter("riscv64".to_owned());
    let wrapped = unknown.wrap(&policy, &strings(&["true"]));
    assert_eq!(wrapped, Err(refused.clone()));
    assert_eq!(unknown.preflight(&policy), Err(refused));
    policy.network = true;
    let args = unknown.wrap(&policy, &strings(&["true"])).unwrap();
    assert_eq!(args[0], "/usr/bin/bwrap");
    assert!(!args.contains(&"--seccomp".to_owned()));
}

/// The variables of the dynamic loader are in no argument, only their names in the shell that
/// becomes the command after everything else; the mounts are those of the command itself.
#[cfg(unix)]
#[test]
fn the_command_gets_the_variables_of_the_loader_last() {
    use std::ffi::OsString;
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let policy = SandboxPolicy {
        project_root: base.join("proj"),
        network: true,
        ..SandboxPolicy::default()
    };
    let program = Some(PathBuf::from("/usr/bin/bwrap"));
    let backend = BwrapBackend::with_program(program).with_tmp_base(base);
    let argv = strings(&["true", "a b"]);
    let before = backend.wrap(&policy, &argv).unwrap();
    let vars = vec![("LD_AUDIT".to_owned(), OsString::from("/p/a.so"))];
    let backend = backend.with_loader_vars(vars);
    let args = backend.wrap(&policy, &argv).unwrap();
    let end = args.iter().position(|arg| arg == "--").unwrap();
    assert_eq!(args[..=end], before[..=end]);
    let script = "export LD_AUDIT=\"$NAPARNIK_PASS_LD_AUDIT\"; \
                  unset NAPARNIK_PASS_LD_AUDIT; exec \"$@\"";
    let expected = strings(&["sh", "-c", script, "sh", "true", "a b"]);
    assert_eq!(args[end + 1..], expected);
    assert!(!args.iter().any(|arg| arg.contains("/p/a.so")), "{args:?}");
    assert!(backend.keeps_from_launcher("LD_AUDIT"));
    assert!(!backend.keeps_from_launcher("NAPARNIK_PASS_LD_AUDIT"));
}

/// A socket in the project (from the cached scan) and one in another write root are masked
/// without the network. A file that took a socket's place stays visible, and `TMPDIR` around the
/// project does not walk the project again.
#[cfg(unix)]
#[test]
fn sockets_in_the_write_roots_are_found() {
    use std::fs;
    use std::os::unix::net::UnixListener;
    let tmp = tempfile::Builder::new().prefix("s").tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("p");
    fs::create_dir_all(project.join("d")).unwrap();
    let (inside, beside) = (project.join("d/s"), base.join("t"));
    let _listeners = [&inside, &beside].map(|path| UnixListener::bind(path).unwrap());
    fs::write(project.join("plain"), "").unwrap();
    let policy = SandboxPolicy {
        project_root: project.clone(),
        write_roots: vec![project.clone(), base],
        ..SandboxPolicy::default()
    };
    let scan = ProjectScan::walk(&policy, ScanLimits::default()).unwrap();
    assert_eq!(scan.sockets, std::slice::from_ref(&inside));
    let found = |masked: &[PathBuf]| masks::in_write_roots(&policy, &scan, masked);
    assert_eq!(found(&[]), [inside.clone(), beside.clone()]);
    fs::rename(&inside, project.join("d/moved")).unwrap();
    fs::write(&inside, "a file now").unwrap();
    assert_eq!(found(&[]), [beside]);
}
