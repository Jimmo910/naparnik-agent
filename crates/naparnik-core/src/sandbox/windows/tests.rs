use super::*;
use crate::config::{Dirs, SandboxSettings};
use crate::sandbox::PolicyInputs;

struct Fixture {
    _tmp: tempfile::TempDir,
    base: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        for dir in ["home/.cargo/bin", "home/proj", "cache"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        Self { _tmp: tmp, base }
    }

    fn project(&self) -> PathBuf {
        self.base.join("home/proj")
    }

    fn make(&self, dirs: &[&str], files: &[&str]) {
        for dir in dirs {
            fs::create_dir_all(self.project().join(dir)).unwrap();
        }
        for file in files {
            fs::write(self.project().join(file), "x").unwrap();
        }
    }

    fn plan(&self, project: &Path, writable: &[&str]) -> Result<Plan, SandboxError> {
        let home = self.base.join("home");
        let settings = SandboxSettings {
            writable: writable.iter().map(|w| self.base.join(w)).collect(),
            ..SandboxSettings::default()
        };
        let policy = SandboxPolicy::build(PolicyInputs {
            project_root: project,
            home: Some(&home),
            dirs: &Dirs::from_bases(&home.join("cfg"), &home.join("data")),
            protected_files: &[],
            temp_dir: &self.base.join("temp"),
            settings: &settings,
        });
        plan(&policy, &[home], ScanLimits::default())
    }
}

#[test]
fn a_root_has_one_sid_of_ours() {
    let (a, b) = (
        root_sid(Path::new("C:\\Work\\A")),
        root_sid(Path::new("C:\\Work\\B")),
    );
    assert_ne!(a, b);
    assert_eq!(
        a,
        root_sid(Path::new("c:\\work\\a")),
        "Windows ignores the case"
    );
    assert!(is_ours(&a) && is_ours(&b));
    assert_eq!(a.split('-').count(), 8, "{a}");
    for other in ["S-1-1-0", "S-1-5-18", "S-1-5-21-1851879521-1-2-1001"] {
        assert!(!is_ours(other));
    }
}

/// The program's own directories are kept as soon as they are there, once when they are the same.
#[test]
fn the_own_directories_are_kept() {
    let f = Fixture::new();
    let settings = SandboxSettings::default();
    let (config, data) = (f.base.join("home/config"), f.base.join("home/data"));
    let kept = |config: &Path, data: &Path| {
        let policy = SandboxPolicy::build(PolicyInputs {
            project_root: &f.project(),
            home: Some(&f.base.join("home")),
            dirs: &Dirs {
                config: config.to_path_buf(),
                data: data.to_path_buf(),
            },
            protected_files: &[],
            temp_dir: &f.base.join("temp"),
            settings: &settings,
        });
        plan(&policy, &[], ScanLimits::default()).unwrap().kept
    };
    assert!(kept(&config, &data).is_empty());
    fs::create_dir(&data).unwrap();
    assert_eq!(kept(&config, &data), std::slice::from_ref(&data));
    assert_eq!(kept(&data, &data), std::slice::from_ref(&data));
    fs::create_dir(&config).unwrap();
    assert_eq!(kept(&config, &data), [config, data]);
}

/// The project and the existing `writable` directories are open, the system temp directory is not.
#[test]
fn the_roots_are_the_project_and_writable() {
    let f = Fixture::new();
    fs::create_dir(f.base.join("temp")).unwrap();
    let plan = f.plan(&f.project(), &["cache", "missing"]).unwrap();
    assert_eq!(plan.roots, [f.project(), f.base.join("cache")]);
    assert!(plan.make.is_empty() && plan.protected.is_empty());
}

#[test]
fn git_rules_follow_the_platform_spelling() {
    let f = Fixture::new();
    f.make(&[".GIT/lib/.git"], &[".GIT/config", ".GIT/lib/.git/config"]);
    let plan = f.plan(&f.project(), &[]).unwrap();
    let closed = |path: &str, how| plan.protected.contains(&(f.project().join(path), how));
    assert_eq!(closed(".GIT/config", Closed::Whole), cfg!(windows));
    assert_eq!(
        closed(".GIT/lib/.git/config", Closed::Whole),
        !cfg!(windows)
    );
}

#[test]
fn git_metadata_and_project_settings_stay_closed() {
    let f = Fixture::new();
    let git = f.project().join(".git");
    f.make(
        &[
            ".git/info",
            ".git/objects",
            ".naparnik",
            ".workmate",
            "sub/.git/hooks",
        ],
        &[
            ".git/HEAD",
            ".git/config",
            ".workmate/settings_naparnik.toml",
        ],
    );
    let plan = f.plan(&f.project(), &[]).unwrap();
    assert_eq!(plan.make, [git.join("hooks")], "only in a real repository");
    let closed = |path: &str, how| plan.protected.contains(&(f.project().join(path), how));
    for path in [
        ".git/config",
        ".git/hooks",
        "sub/.git/hooks",
        ".naparnik",
        ".workmate/settings_naparnik.toml",
    ] {
        assert!(closed(path, Closed::Whole), "{path}: {plan:?}");
    }
    for path in [".git", ".git/info", "sub", "sub/.git", ".workmate"] {
        assert!(closed(path, Closed::Name), "{path}: {plan:?}");
    }
    assert_eq!(plan.protected.len(), 10, "{plan:?}");
    assert_eq!(plan.roots_of(&git).count(), 1);
}

#[test]
fn the_common_directory_gets_the_git_rules_inside_a_write_root() {
    let f = Fixture::new();
    let common = f.base.join("cache/shared");
    fs::create_dir_all(common.join("worktrees/topic")).unwrap();
    fs::write(common.join("config"), "[core]\n").unwrap();
    fs::write(common.join("worktrees/topic/commondir"), "../..\n").unwrap();
    fs::write(
        f.project().join(".git"),
        "gitdir: ../../cache/shared/worktrees/topic\n",
    )
    .unwrap();
    let inside = f.plan(&f.project(), &["cache"]).unwrap();
    let config = common.join("config");
    assert!(inside.protected.contains(&(config, Closed::Whole)));
    assert!(inside.protected.contains(&(common.clone(), Closed::Name)));

    #[cfg(unix)]
    std::os::unix::fs::symlink("config", common.join("config.worktree")).unwrap();
    let outside = f.plan(&f.project(), &[]).unwrap();
    assert_eq!(
        outside.protected,
        [(f.project().join(".git"), Closed::Whole)]
    );
}

/// A write root inside another one, and the way to it, cannot be renamed by a command.
#[test]
fn a_nested_root_stays_in_its_place() {
    let f = Fixture::new();
    f.make(&["a/b/cache"], &[]);
    let nested = f.project().join("a/b/cache");
    let plan = f.plan(&f.project(), &["home/proj/a/b/cache"]).unwrap();
    assert_eq!(plan.roots, [f.project(), nested.clone()]);
    let way = [f.project().join("a/b"), f.project().join("a"), nested];
    assert_eq!(plan.protected, way.map(|dir| (dir, Closed::Name)));
}

/// With a link on the way to a write root, put there after the policy was made, nothing is opened.
#[cfg(unix)]
#[test]
fn a_root_that_leads_elsewhere_is_refused() {
    let f = Fixture::new();
    f.make(&["a/cache"], &[]);
    let root = f.project().join("a/cache");
    let policy = SandboxPolicy {
        project_root: f.project(),
        git_roots: vec![f.project(), root.clone()],
        ..SandboxPolicy::default()
    };
    let result = || plan(&policy, &[], ScanLimits::default());
    assert!(result().is_ok(), "control");
    fs::create_dir_all(f.base.join("other/cache")).unwrap();
    fs::rename(f.project().join("a"), f.project().join("a2")).unwrap();
    std::os::unix::fs::symlink(f.base.join("other"), f.project().join("a")).unwrap();
    assert_eq!(result(), Err(Problem::Moved(root).into()));
}

/// A `writable` directory in the project that leads out of it, itself or by a link on the way, is
/// known with where it leads, also when it is not there yet; the others are not concerned.
#[cfg(unix)]
#[test]
fn a_writable_directory_that_leads_out_of_the_project_is_known() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    f.make(&["real/sub"], &[]);
    fs::create_dir_all(f.base.join("other/cache")).unwrap();
    let project = f.project();
    symlink(f.base.join("other"), project.join("link")).unwrap();
    symlink(project.join("real"), project.join("within")).unwrap();
    symlink(&project, f.base.join("way")).unwrap();
    let other = f.base.join("other");
    for (path, target) in [
        (project.join("link"), other.clone()),
        (project.join("link/cache"), other.join("cache")),
        (project.join("link/missing"), other.join("missing")),
        (f.base.join("way/link"), other.clone()),
    ] {
        assert_eq!(leads_out(&project, &path), Some(target), "{path:?}");
    }
    for path in [
        project.join("real/sub"),
        project.join("missing"),
        project.join("within/sub"),
        f.base.join("way/real"),
        other,
        f.base.join("cache"),
    ] {
        assert_eq!(leads_out(&project, &path), None, "{path:?}");
    }
}

/// The same for a `writable` directory inside another one: a command can put a link there too.
#[cfg(unix)]
#[test]
fn a_writable_directory_that_leads_out_of_another_one_is_known() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    f.make(&[], &[]);
    let (wide, target) = (f.base.join("wide"), f.base.join("target"));
    for dir in [wide.join("real"), target.clone()] {
        fs::create_dir_all(dir).unwrap();
    }
    symlink(&target, wide.join("new")).unwrap();
    let of = |path: &Path| leads_out_of(&[f.project(), wide.clone(), path.to_path_buf()], path);
    assert_eq!(of(&wide.join("new")), Some(target.clone()));
    assert_eq!(of(&wide.join("new/sub")), Some(target.join("sub")));
    for path in [wide.clone(), wide.join("real"), target] {
        assert_eq!(of(&path), None, "{path:?}");
    }
}

/// The warning names the setting, the directory and what it leads to.
#[test]
fn the_warning_names_the_setting() {
    let warning = led_out(Path::new(r"\\?\X:\p\cache"), Path::new(r"\\?\Y:\other"));
    for part in ["[sandbox] writable", r" X:\p\cache ", r" Y:\other"] {
        assert!(warning.contains(part), "{warning}");
    }
}

/// A path that is not there yet is still found inside a write root.
#[test]
fn a_missing_path_is_made_canonical_as_far_as_it_exists() {
    let f = Fixture::new();
    let way_round = f.base.join("cache").join("..").join("home");
    assert_eq!(real_path(&way_round), f.base.join("home"));
    let missing = real_path(&way_round.join("Docs").join("profile"));
    assert_eq!(missing, f.base.join("home").join("Docs").join("profile"));
    let policy = SandboxPolicy {
        git_roots: vec![f.base.join("home")],
        ..SandboxPolicy::default()
    };
    let refused = plan(&policy, &[missing], ScanLimits::default());
    assert!(
        matches!(
            refused,
            Err(SandboxError::Windows(Problem::Contains { .. }))
        ),
        "{refused:?}"
    );
}

/// A directory added to the project (`/add-dir`) is open, with its settings and git closed like
/// those of the project; also one that holds the project.
#[test]
fn an_added_directory_has_the_rules_of_the_project() {
    let f = Fixture::new();
    let lib = f.base.join("work/lib");
    for dir in [".naparnik", ".git/hooks", "app/.naparnik"] {
        fs::create_dir_all(lib.join(dir)).unwrap();
    }
    let policy_of = |project: PathBuf| {
        let mut policy = SandboxPolicy {
            project_root: project.clone(),
            write_deny: vec![project.join(".naparnik")],
            git_roots: vec![project],
            ..SandboxPolicy::default()
        };
        policy.add_root(&lib, None);
        policy
    };
    for project in [f.project(), lib.join("app")] {
        let policy = policy_of(project.clone());
        let plan = plan(&policy, &[f.base.join("home")], ScanLimits::default()).unwrap();
        assert_eq!(plan.roots, [project, lib.clone()]);
        for (path, how) in [
            (".naparnik", Closed::Whole),
            (".git/hooks", Closed::Whole),
            (".git", Closed::Name),
        ] {
            let closed = (lib.join(path), how);
            assert!(plan.protected.contains(&closed), "{path}: {plan:?}");
        }
    }
}

/// A `gitdir:` file is closed itself; the directory it names only when it is in a write root.
#[test]
fn a_gitdir_file_is_closed() {
    let f = Fixture::new();
    fs::create_dir_all(f.base.join("main/.git/worktrees/w")).unwrap();
    f.make(&[], &[]);
    let link = f.project().join(".git");
    let target = f.base.join("main/.git/worktrees/w");
    fs::write(&link, format!("gitdir: {}\n", target.display())).unwrap();
    let plan = f.plan(&f.project(), &[]).unwrap();
    assert_eq!(plan.protected, [(link, Closed::Whole)]);
}

/// The home directory, what holds it, and a directory with a part of it that decides what runs
/// later are refused, and so is a whole drive.
#[test]
fn wide_roots_are_refused() {
    let f = Fixture::new();
    let refused = |project: &Path, writable: &[&str]| match f.plan(project, writable) {
        Err(SandboxError::Windows(problem)) => problem,
        other => panic!("{other:?}"),
    };
    for (project, writable) in [
        (f.base.join("home"), &[][..]),
        (f.base.clone(), &[]),
        (f.project(), &["home"]),
        (f.project(), &["home/.cargo"]),
    ] {
        let problem = refused(&project, writable);
        assert!(matches!(problem, Problem::Contains { .. }), "{problem:?}");
    }
    let root = f.base.ancestors().last().unwrap();
    assert_eq!(refused(root, &[]), Problem::Drive(root.to_path_buf()));
}

#[cfg(unix)]
#[test]
fn a_link_in_place_of_git_is_refused() {
    let f = Fixture::new();
    fs::create_dir_all(f.base.join("other")).unwrap();
    f.make(&[".git"], &[".git/HEAD"]);
    let hooks = f.project().join(".git/hooks");
    std::os::unix::fs::symlink(f.base.join("other"), &hooks).unwrap();
    let err = f.plan(&f.project(), &[]).unwrap_err();
    assert_eq!(err, Problem::Link(hooks).into());
}

/// The shell of Git for Windows gets a hint of its own.
#[test]
fn a_shell_that_cannot_start_is_explained() {
    assert!(!shell_refused("Access is denied"));
    for output in [
        "sh.exe: *** fatal error - couldn't create signal pipe, Win32 error 5",
        r"sh.exe: *** fatal error - NtCreateDirectoryObject(\BaseNamedObjects\msys-2.0S5-1): 0xC0000022",
    ] {
        assert!(DENIAL_MARKERS.iter().any(|marker| output.contains(marker)));
        assert!(shell_refused(output));
        for asks in [true, false] {
            let hint = denial_hint(output, asks);
            assert!(hint.contains("Git for Windows") && hint.contains("unsandboxed: true"));
        }
    }
}

/// Both texts say plainly what is not restricted; the refusals name the path.
#[test]
fn the_texts_say_what_is_not_restricted() {
    assert!(STATE.contains("сетевые диски и чтение") && STATE.contains("не ограничены"));
    for asks in [true, false] {
        let preamble = preamble(asks);
        for open in ["NOT restricted: the network, network drives", "not undone"] {
            assert!(preamble.contains(open), "{preamble}");
        }
        assert!(denial_hint("Access is denied", asks).contains("only inside the project"));
        assert!(denial_hint("Access is denied", asks).contains("unsandboxed: true"));
    }
    let path = PathBuf::from("X:\\p");
    for problem in [
        Problem::Drive(path.clone()),
        Problem::Network(path.clone()),
        Problem::NoAccessLists(path.clone()),
        Problem::Link(path.clone()),
        Problem::Moved(path.clone()),
        Problem::Label {
            path: path.clone(),
            error: "os error 5".into(),
        },
        Problem::Waited(path.clone()),
        Problem::TooManyClosed { path, limit: 7 },
    ] {
        assert!(problem.to_string().contains("X:\\p"));
        assert!(problem.model().contains("X:\\p"));
        // The way back from what was set before the refusal.
        let is_label = matches!(problem, Problem::Label { .. });
        let names_clean = problem.to_string().contains("naparnik sandbox clean");
        assert!(names_clean || !is_label, "{problem}");
    }
}

/// `git gc` does not reach the submodules by itself.
#[test]
fn the_advice_for_submodules_reaches_them() {
    for (dir, advice) in [
        ("modules", "git submodule foreach git gc)"),
        ("hooks", "помогает git gc)"),
    ] {
        let path = Path::new("p").join(".git").join(dir);
        let text = Problem::TooManyClosed { path, limit: 7 }.to_string();
        assert!(text.contains(advice), "{text}");
    }
}
