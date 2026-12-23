//! The rename guards, the mount limit and the baseline of protected paths (pure or on the
//! test's own temp directory; the real runs are in `real/rename.rs`).

use std::path::PathBuf;

use super::super::guards::{mount_count, within_limit};
use super::*;

fn paths(items: &[&str]) -> Vec<PathBuf> {
    items.iter().map(PathBuf::from).collect()
}

/// Every directory between the outermost write root and a protected path is guarded; not the
/// write roots themselves, not what lies inside a read-only path or a hidden directory, not what
/// is outside the write roots.
#[test]
fn rename_guards_cover_every_directory_between_a_root_and_a_protected_path() {
    let mounts = BwrapMounts {
        write_roots: paths(&["/p", "/p/w", "/t"]),
        read_only: paths(&["/p/.git", "/p/a/b/.git"]),
        hidden_files: paths(&[
            "/p/a/c/.env",
            "/p/.git/sub/.env",
            "/h/.netrc",
            "/p/w/x/y.key",
            "/p/top.pem",
        ]),
        hidden_dirs: paths(&["/p/s/secret.key", "/p/s/secret.key/inner/z"]),
        ..BwrapMounts::default()
    };
    let guards = rename_guards(&mounts);
    assert_eq!(
        guards,
        paths(&["/p/a", "/p/a/b", "/p/a/c", "/p/s", "/p/w/x"])
    );
    let with = BwrapMounts { guards, ..mounts };
    let args = bwrap_args(Path::new("/usr/bin/bwrap"), &with, &strings(&["true"])).unwrap();
    let binds: Vec<&str> = args
        .windows(3)
        .filter(|w| w[0] == "--bind" && w[1] == w[2])
        .map(|w| w[1].as_str())
        .collect();
    assert_eq!(
        binds,
        [
            "/p", "/t", "/p/w", "/p/a", "/p/s", "/p/a/b", "/p/a/c", "/p/w/x"
        ]
    );
    let first_ro = args
        .windows(2)
        .position(|w| w[0] == "--ro-bind" && w[1] != "/")
        .unwrap();
    let last_bind = args.iter().rposition(|a| a == "--bind").unwrap();
    assert!(last_bind < first_ro, "{args:?}");
}

/// Past the limit the command is refused; the count is every mount.
#[test]
fn too_many_mounts_are_refused() {
    let mounts = BwrapMounts {
        write_roots: paths(&["/p"]),
        guards: paths(&["/p/a"]),
        read_only: paths(&["/p/a/.git"]),
        hidden_files: paths(&["/p/.env"]),
        hidden_dirs: paths(&["/h/.ssh"]),
        private_tmp: vec![(PathBuf::from("/s/tmp"), PathBuf::from("/tmp"))],
        view: View::whole(),
        network: false,
    };
    assert_eq!(mount_count(&mounts), 7);
    assert_eq!(within_limit(&mounts, 7), Ok(()));
    assert_eq!(
        within_limit(&mounts, 6),
        Err(SandboxError::TooManyMounts { limit: 6 })
    );
    assert_eq!(MAX_MOUNTS, 4_000);
}

/// A protected path inside a write root that existed when the session started and is gone now
/// refuses the next command (with the path in the message) until it is back; one that did not
/// exist, and one outside the write roots, do not.
#[cfg(unix)]
#[test]
fn a_protected_path_that_disappeared_refuses_the_next_command() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("proj");
    let home = base.join("home");
    fs::create_dir_all(project.join(".naparnik")).unwrap();
    fs::create_dir_all(home.join(".ssh")).unwrap();
    let data = tempfile::tempdir().unwrap();
    let policy = SandboxPolicy {
        data_dir: data.path().to_path_buf(),
        project_root: project.clone(),
        read_deny: vec![home.join(".ssh"), project.join(".netrc")],
        write_roots: vec![project.clone()],
        write_deny: vec![project.join(".naparnik")],
        ..SandboxPolicy::default()
    };
    let backend = BwrapBackend::with_program(Some(PathBuf::from("/usr/bin/bwrap")));
    let argv = strings(&["true"]);
    backend.wrap(&policy, &argv).unwrap();
    fs::remove_dir(home.join(".ssh")).unwrap();
    backend.wrap(&policy, &argv).unwrap();
    fs::remove_dir(project.join(".naparnik")).unwrap();
    let err = backend.wrap(&policy, &argv).unwrap_err();
    assert_eq!(
        err,
        SandboxError::ProtectedPathGone(project.join(".naparnik"))
    );
    let screen = err.to_string();
    assert!(screen.contains(".naparnik"), "{screen}");
    assert!(err.model().contains(".naparnik"), "{}", err.model());
    fs::create_dir(project.join(".naparnik")).unwrap();
    backend.wrap(&policy, &argv).unwrap();
}

/// The first symlink inside a write root on the way to a path, found on the canonical form
/// of the path so far: a link outside the write roots (a home that is itself a link) is followed,
/// the write root itself is not reported, a missing component ends the walk.
#[cfg(unix)]
#[test]
fn a_symlink_inside_a_write_root_on_the_way_is_found() {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::super::guards::symlink_on_the_way;
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let home = base.join("real-home");
    fs::create_dir_all(home.join(".local/share/naparnik")).unwrap();
    fs::create_dir_all(base.join("dotfiles/config/naparnik")).unwrap();
    symlink(base.join("dotfiles/config"), home.join(".config")).unwrap();
    symlink(&home, base.join("home-link")).unwrap();
    let roots = [home.clone()];
    let via_link = base.join("home-link");
    for start in [&home, &via_link] {
        assert_eq!(
            symlink_on_the_way(&start.join(".config/naparnik"), &roots),
            Some(home.join(".config"))
        );
        assert_eq!(
            symlink_on_the_way(&start.join(".local/share/naparnik"), &roots),
            None
        );
        assert_eq!(
            symlink_on_the_way(&start.join(".config/missing/x"), &roots),
            Some(home.join(".config"))
        );
        assert_eq!(symlink_on_the_way(&start.join("no/such"), &roots), None);
    }
    // Outside every write root (the project elsewhere), and the root itself a link's target.
    assert_eq!(
        symlink_on_the_way(&home.join(".config/naparnik"), &[base.join("proj")]),
        None
    );
    assert_eq!(
        symlink_on_the_way(&via_link.join(".local"), std::slice::from_ref(&home)),
        None
    );

    let policy = SandboxPolicy {
        project_root: home.clone(),
        write_roots: vec![home.clone()],
        symlink_free: vec![
            home.join(".local/share/naparnik"),
            home.join(".config/naparnik"),
        ],
        ..SandboxPolicy::default()
    };
    assert_eq!(
        super::super::preflight(&policy),
        Err(SandboxError::ProtectedSymlink(home.join(".config")))
    );
}

/// `naparnik doctor` says why every command would be refused (an active sandbox only).
#[cfg(unix)]
#[test]
fn the_doctor_line_names_the_refusal() {
    use std::sync::Arc;

    use crate::config::SandboxMode;
    use crate::sandbox::{CommandSandbox, ProbeOutput, ProbeRunner};
    struct Passes;
    impl ProbeRunner for Passes {
        fn run(&self, _argv: &[String]) -> std::io::Result<ProbeOutput> {
            Ok(ProbeOutput {
                success: true,
                status: String::new(),
                stderr: String::new(),
            })
        }
    }
    let backend = Arc::new(BwrapBackend::with_program(Some(PathBuf::from(
        "/usr/bin/bwrap",
    ))));
    let at = |roots: Vec<PathBuf>, mode| {
        let policy = SandboxPolicy {
            write_roots: roots,
            ..SandboxPolicy::default()
        };
        CommandSandbox::new(mode, policy, backend.clone(), &Passes).problem()
    };
    let line = at(vec![PathBuf::from("/")], SandboxMode::Required).unwrap();
    assert!(
        line.starts_with("Песочница не запустит ни одной команды этого проекта: "),
        "{line}"
    );
    assert!(line.contains("[sandbox] writable"), "{line}");
    assert_eq!(at(vec![PathBuf::from("/")], SandboxMode::Off), None);
    assert_eq!(at(vec![PathBuf::from("/p")], SandboxMode::Required), None);
}
