use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::*;
use crate::config::{Dirs, SandboxSettings};
use crate::permissions::SECRET_NAMES;

mod changes;

/// Runs probes for real (the tests' stand-in for `naparnik_tools::command::SystemProbeRunner`).
pub(crate) struct TestRunner;

impl ProbeRunner for TestRunner {
    fn run(&self, argv: &[String]) -> io::Result<ProbeOutput> {
        let (program, args) = argv.split_first().unwrap();
        let out = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .output()?;
        Ok(ProbeOutput {
            success: out.status.success(),
            status: out.status.to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

fn new_sandbox(
    mode: SandboxMode,
    policy: SandboxPolicy,
    backend: Arc<dyn SandboxBackend>,
) -> CommandSandbox {
    CommandSandbox::new(mode, policy, backend, &TestRunner)
}

fn touch(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "x").unwrap();
}

struct Sample {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    home: PathBuf,
    project: PathBuf,
    dirs: Dirs,
}

/// A home directory with some secrets, the program's directories and a project, all under one
/// canonical temp directory.
fn sample() -> Sample {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let home = base.join("home");
    let project = base.join("proj");
    fs::create_dir_all(home.join(".ssh")).unwrap();
    touch(&home.join(".netrc"));
    fs::create_dir_all(project.join(".git")).unwrap();
    let dirs = Dirs::from_bases(&home.join(".config"), &home.join(".local/share"));
    Sample {
        _tmp: tmp,
        base,
        home,
        project,
        dirs,
    }
}

fn policy_of(s: &Sample, settings: &SandboxSettings) -> SandboxPolicy {
    let protected = [s.base.join("elsewhere/key.txt")];
    SandboxPolicy::build(PolicyInputs {
        project_root: &s.project,
        home: Some(&s.home),
        dirs: &s.dirs,
        protected_files: &protected,
        temp_dir: &s.base.join("tmp"),
        settings,
    })
}

/// A link in place of the project settings is ignored at load, so it refuses no command and
/// nothing is mounted for it; `.git` and the home entries stay refused.
#[cfg(unix)]
#[test]
fn linked_settings_do_not_refuse_commands() {
    use std::os::unix::fs::symlink;
    let s = sample();
    let policy = policy_of(&s, &SandboxSettings::default());
    let read_only = || {
        bwrap::resolve_mounts(&policy, ScanLimits::default(), &[])
            .unwrap()
            .read_only
    };
    let plain = read_only();
    // The link to the project itself would close the whole project if its target were mounted.
    for (name, target) in [(".workmate", "elsewhere"), (".naparnik", ".")] {
        symlink(s.project.join(target), s.project.join(name)).unwrap();
    }
    assert_eq!(bwrap::preflight(&policy), Ok(()));
    assert_eq!(read_only(), plain);
    // The links are no part of what has to exist until the end of the session.
    let baseline = bwrap::Baseline::default();
    baseline.record(&policy);
    fs::rename(s.project.join(".naparnik"), s.project.join("gone")).unwrap();
    assert_eq!(baseline.check(&policy), Ok(()));
    touch(&s.project.join(".naparnik/config.toml"));
    assert_eq!(
        read_only().len(),
        plain.len() + 1,
        "the real directory is protected"
    );
}

/// The real file of the session start replaced from outside by a link that leads nowhere.
#[cfg(unix)]
#[test]
fn a_link_in_place_of_recorded_settings_does_not_refuse_commands() {
    let s = sample();
    let policy = policy_of(&s, &SandboxSettings::default());
    touch(&s.project.join(crate::config::PROJECT_SETTINGS));
    let baseline = bwrap::Baseline::default();
    baseline.record(&policy);
    let dir = s.project.join(".workmate");
    fs::rename(&dir, s.project.join("moved")).unwrap();
    assert!(baseline.check(&policy).is_err());
    std::os::unix::fs::symlink(s.project.join("missing"), &dir).unwrap();
    assert_eq!(baseline.check(&policy), Ok(()));
}

#[test]
fn policy_for_a_sample_project_gives_exact_lists() {
    let s = sample();
    let settings = SandboxSettings {
        network: true,
        writable: vec![
            PathBuf::from("~/.cargo"),
            s.base.join("cache"),
            PathBuf::from("~/.cargo"),
        ],
        ..SandboxSettings::default()
    };
    let policy = policy_of(&s, &settings);
    let h = |rel: &str| s.home.join(rel);
    assert_eq!(policy.project_root, s.project);
    assert_eq!(policy.secret_names, SECRET_NAMES);
    assert_eq!(
        policy.read_deny,
        [
            h(".ssh"),
            h(".aws"),
            h(".gnupg"),
            h(".config/gcloud"),
            h(".kube"),
            h(".docker/config.json"),
            h(".netrc"),
            h(".npmrc"),
            h(".cargo/credentials"),
            h(".cargo/credentials.toml"),
            h(".git-credentials"),
            h(".config/gh"),
            h(".pypirc"),
            h(".pgpass"),
            h(".vault-token"),
            h(".azure"),
            h(".terraform.d"),
            h(".m2/settings.xml"),
            h(".gradle/gradle.properties"),
            h(".codex"),
            h(".claude"),
            h(".config/naparnik"),
            h(".zsh_history"),
            h(".bash_history"),
            h("Library/Keychains"),
            h(".password-store"),
            h(".config/op"),
            h("Library/Application Support/Google/Chrome"),
            h(".config/google-chrome"),
            h("Library/Application Support/Microsoft Edge"),
            h(".config/microsoft-edge"),
            h("Library/Application Support/Firefox"),
            h(".mozilla/firefox"),
            h(".config/mozilla/firefox"),
            h("snap/firefox/common"),
            h(".var/app/org.mozilla.firefox"),
            h(".local/share/naparnik"),
            s.base.join("elsewhere/key.txt"),
        ]
    );
    assert_eq!(
        policy.write_roots,
        [
            s.project.clone(),
            s.base.join("tmp"),
            h(".cargo"),
            s.base.join("cache")
        ]
    );
    assert_eq!(
        policy.write_deny,
        [
            s.project.join(".naparnik"),
            s.project.join(crate::config::PROJECT_SETTINGS)
        ]
    );
    // Repositories are looked for in the project and the extra writable directories, not in
    // the system temp directory.
    assert_eq!(
        policy.git_roots,
        [s.project.clone(), h(".cargo"), s.base.join("cache")]
    );
    // The project is below the home directory, `~/.cargo` is writable: the home write-deny
    // entries inside it are denied.
    assert_eq!(
        policy.home_write_deny,
        [h(".cargo/bin"), h(".cargo/config.toml"), h(".cargo/config")]
    );
    assert!(policy.network);
    assert!(!policy_of(&s, &SandboxSettings::default()).network);
}

/// When a write root contains or equals the home directory, every [`HOME_WRITE_DENY`] entry is
/// denied for writing (existing or not; a symlinked dotfile also at its target); a write root
/// inside the home (`~/.cargo`, a project at `~/.config`) denies the entries it contains, and a
/// project that holds the target of a symlinked dotfile denies it too. The warning test: the
/// project root at or above the home directory.
#[cfg(unix)]
#[test]
fn home_write_deny_applies_when_a_write_root_contains_the_home() {
    let s = sample();
    let h = |rel: &str| s.home.join(rel);
    std::fs::create_dir_all(s.base.join("dotfiles")).unwrap();
    touch(&s.base.join("dotfiles/zshrc"));
    std::os::unix::fs::symlink(s.base.join("dotfiles/zshrc"), h(".zshrc")).unwrap();
    let policy = SandboxPolicy::build(PolicyInputs {
        project_root: &s.home,
        home: Some(&s.home),
        dirs: &s.dirs,
        protected_files: &[],
        temp_dir: &s.base.join("tmp"),
        settings: &SandboxSettings::default(),
    });
    let mut expected = vec![h(".zshrc"), s.base.join("dotfiles/zshrc")];
    expected.extend(HOME_WRITE_DENY[1..].iter().map(|rel| h(rel)));
    assert_eq!(policy.home_write_deny, expected);
    assert_eq!(
        HOME_WRITE_DENY,
        [
            ".zshrc",
            ".zprofile",
            ".zshenv",
            ".bashrc",
            ".bash_profile",
            ".profile",
            ".config/fish",
            "Library/LaunchAgents",
            ".config/autostart",
            ".config/systemd",
            ".gitconfig",
            ".config/git",
            ".ssh",
            "bin",
            ".local/bin",
            ".cargo/bin",
            ".bash_login",
            ".bash_logout",
            ".zlogin",
            ".zlogout",
            ".cargo/config.toml",
            ".cargo/config",
            ".gitconfig.local",
            "Library/Python",
            ".local/lib",
            ".vimrc",
            ".vim",
            ".config/nvim",
            ".emacs",
            ".emacs.el",
            ".emacs.d",
            ".config/emacs",
            ".tmux.conf",
            ".config/tmux",
        ]
    );
    // A write root above the home directory (`[sandbox] writable`) switches it on too.
    let above = SandboxSettings {
        writable: vec![s.base.clone()],
        ..SandboxSettings::default()
    };
    assert_eq!(policy_of(&s, &above).home_write_deny, expected);
    // `~/.cargo` writable, the project below the home: the entries in `~/.cargo`.
    let inside = SandboxSettings {
        writable: vec![PathBuf::from("~/.cargo")],
        ..SandboxSettings::default()
    };
    assert_eq!(
        policy_of(&s, &inside).home_write_deny,
        [h(".cargo/bin"), h(".cargo/config.toml"), h(".cargo/config")]
    );
    // The project at `~/.config`: the entries below it.
    let config = |root: &Path| {
        SandboxPolicy::build(PolicyInputs {
            project_root: root,
            home: Some(&s.home),
            dirs: &s.dirs,
            protected_files: &[],
            temp_dir: &s.base.join("tmp"),
            settings: &SandboxSettings::default(),
        })
        .home_write_deny
    };
    std::fs::create_dir_all(h(".config")).unwrap();
    assert_eq!(
        config(&h(".config")),
        [
            h(".config/fish"),
            h(".config/autostart"),
            h(".config/systemd"),
            h(".config/git"),
            h(".config/nvim"),
            h(".config/emacs"),
            h(".config/tmux")
        ]
    );
    // The project is the dotfiles repository a home profile links into: the link and its target.
    assert_eq!(
        config(&s.base.join("dotfiles")),
        [h(".zshrc"), s.base.join("dotfiles/zshrc")]
    );
    // An ordinary project below the home: none.
    assert!(config(&s.project).is_empty());
    assert!(root_covers_home(&s.home, &s.home));
    assert!(root_covers_home(&s.base, &s.home));
    assert!(!root_covers_home(&s.project, &s.home));
}

/// With the project root at the home directory the file tools' path guard denies the home
/// secrets the sandbox hides (the same list, [`HOME_SECRETS`]) in every mode, by reading and by
/// writing, also a file below a listed directory; an ordinary file there stays inside.
#[test]
fn the_path_guard_denies_the_home_secrets() {
    use crate::config::{PermissionMode, PermissionRules};
    use crate::permissions::{PathVerdict, PermissionPolicy, PolicyDecision};
    use crate::protocol::Risk;
    use crate::tool::PathAccess;
    let s = sample();
    touch(&s.home.join(".ssh/config"));
    touch(&s.home.join(".config/gh/hosts.yml"));
    touch(&s.home.join("notes.txt"));
    let key = s.base.join("elsewhere/key.txt");
    let protected = policy::protected_with_home_secrets(std::slice::from_ref(&key), Some(&s.home));
    assert_eq!(protected[0], key);
    assert_eq!(protected.len(), 1 + HOME_SECRETS.len());
    for mode in [
        PermissionMode::Plan,
        PermissionMode::Ask,
        PermissionMode::AutoEdit,
        PermissionMode::FullAuto,
    ] {
        let policy = PermissionPolicy::new(
            mode,
            &PermissionRules::default(),
            &s.home,
            protected.clone(),
        )
        .unwrap();
        for rel in [
            ".ssh/config",
            ".ssh",
            ".config/gh/hosts.yml",
            ".netrc",
            ".aws/x",
        ] {
            let path = s.home.join(rel);
            assert_eq!(
                policy.guard().check(&path, &s.home, false),
                PathVerdict::Secret,
                "{rel}"
            );
            for access in [PathAccess::Read(path.clone()), PathAccess::Write(path)] {
                let decision = policy.decide("read_file", Risk::ReadOnly, rel, &[access], &s.home);
                assert!(
                    matches!(decision, PolicyDecision::Deny { .. }),
                    "{mode:?} {rel}: {decision:?}"
                );
            }
        }
        assert_eq!(
            policy
                .guard()
                .check(&s.home.join("notes.txt"), &s.home, false),
            PathVerdict::Inside
        );
    }
    assert_eq!(
        policy::protected_with_home_secrets(std::slice::from_ref(&key), None),
        [key]
    );
}

/// Database credentials and application secrets by their usual names are hidden too
/// (`*_SECRET_KEY` by its ending); look-alikes are not.
#[test]
fn database_and_application_secrets_are_hidden() {
    for name in [
        "PGPASSWORD",
        "MYSQL_PWD",
        "SECRET_KEY_BASE",
        "DATABASE_URL",
        "DJANGO_SECRET_KEY",
        "AWS_SECRET_KEY",
        "SMTP_PASSWORD",
        "database_url",
    ] {
        assert!(is_hidden_env(name), "{name}");
    }
    for name in [
        "DATABASE_NAME",
        "PGHOST",
        "MYSQL_HOST",
        "SECRET_KEY_FILE_DIR",
    ] {
        assert!(!is_hidden_env(name), "{name}");
    }
}

/// The variables a sandboxed command does not inherit: the listed sockets and tokens, names by
/// ending and beginning (ASCII case ignored); `env_pass` of the settings lets named ones through.
#[test]
fn hidden_variables_and_env_pass() {
    for name in [
        "DBUS_SESSION_BUS_ADDRESS",
        "SSH_AUTH_SOCK",
        "GPG_AGENT_INFO",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "XDG_RUNTIME_DIR",
        "DOCKER_HOST",
        "GITHUB_TOKEN",
        "GH_TOKEN",
        "NPM_TOKEN",
        "CI_JOB_TOKEN",
        "MY_SECRET",
        "DB_PASSWORD",
        "PGPASSWD_X_PASSWD",
        "OPENAI_API_KEY",
        "MINIO_ACCESS_KEY",
        "AWS_PROFILE",
        "aws_session_token",
        "github_token",
    ] {
        assert!(is_hidden_env(name), "{name}");
    }
    for name in [
        "PATH",
        "HOME",
        "LANG",
        "TOKEN",
        "TOKENS_DIR",
        "SECRET_SAUCE",
        "XDG_CONFIG_HOME",
        "MY_TOKEN_FILE",
        "DISPLAY_MODE",
        "NAWS_X",
    ] {
        assert!(!is_hidden_env(name), "{name}");
    }
    let s = sample();
    let settings = SandboxSettings {
        env_pass: vec!["CI_JOB_TOKEN".to_owned()],
        ..SandboxSettings::default()
    };
    let policy = policy_of(&s, &settings);
    assert_eq!(policy.env_pass, ["CI_JOB_TOKEN"]);
    assert!(!policy.hides_env("CI_JOB_TOKEN"));
    assert!(policy.hides_env("ci_job_token"), "env_pass names are exact");
    assert!(policy.hides_env("SSH_AUTH_SOCK"));
    assert!(!policy.hides_env("PATH"));
    assert!(policy_of(&s, &SandboxSettings::default()).hides_env("CI_JOB_TOKEN"));
}

/// Paths are canonical where they exist (a project reached through a symlink, macOS
/// `/var` -> `/private/var`).
#[cfg(unix)]
#[test]
fn policy_paths_are_canonical() {
    let s = sample();
    let link = s.base.join("link-to-proj");
    std::os::unix::fs::symlink(&s.project, &link).unwrap();
    let policy = SandboxPolicy::build(PolicyInputs {
        project_root: &link,
        home: None,
        dirs: &s.dirs,
        protected_files: &[],
        temp_dir: &link,
        settings: &SandboxSettings::default(),
    });
    assert_eq!(policy.project_root, s.project);
    assert_eq!(policy.write_roots, std::slice::from_ref(&s.project));
    assert_eq!(policy.write_deny[0], s.project.join(".naparnik"));
    assert_eq!(policy.git_roots, std::slice::from_ref(&s.project));
    // No home: no home secrets.
    assert_eq!(policy.read_deny, [s.dirs.config.clone(), s.dirs.data]);
}

#[cfg(unix)]
#[test]
fn project_secrets_lists_existing_secret_paths() {
    use std::os::unix::fs::symlink;
    let s = sample();
    let p = &s.project;
    touch(&p.join(".env"));
    touch(&p.join("sub/deep/.ENV.local"));
    touch(&p.join("keys/server.pem"));
    touch(&p.join("certs.key/inside.txt"));
    touch(&p.join(".git/stray.key"));
    touch(&p.join("src/main.rs"));
    fs::write(p.join(".gitignore"), ".env\n").unwrap();
    touch(&s.base.join("outside/secret.pem"));
    touch(&s.base.join("outside/readme.txt"));
    symlink(p.join(".env"), p.join("link-to-env")).unwrap();
    symlink(s.base.join("outside/secret.pem"), p.join("innocent")).unwrap();
    symlink(s.base.join("outside/readme.txt"), p.join("id_rsa_link")).unwrap();
    symlink(s.base.join("outside/readme.txt"), p.join("plain-link")).unwrap();
    symlink(s.home.join(".netrc"), p.join("netrc.key")).unwrap();
    symlink(p.join("missing.pem"), p.join("dangling")).unwrap();

    let policy = policy_of(&s, &SandboxSettings::default());
    let found = policy.project_secrets(ScanLimits::default()).unwrap();
    let mut expected = vec![
        p.join(".env"),
        p.join(".git/stray.key"),
        p.join("certs.key"),
        p.join("keys/server.pem"),
        p.join("sub/deep/.ENV.local"),
        s.base.join("outside/readme.txt"),
        s.base.join("outside/secret.pem"),
    ];
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn project_secrets_counts_a_nested_project_only_once() {
    let mut s = sample();
    let outer = s.base.join("export");
    s.project = outer.join("configuration");
    let secret = s.project.join(".env");
    touch(&secret);
    touch(&s.project.join("module.bsl"));
    let mut policy = policy_of(&s, &SandboxSettings::default());
    policy.add_root(&outer, None);
    let limits = ScanLimits {
        max_entries: 3,
        max_found: 1,
    };
    assert_eq!(policy.project_secrets(limits).unwrap(), [secret]);
    touch(&outer.join("extra"));
    assert_eq!(
        policy.project_secrets(limits),
        Err(SandboxError::TooManyEntries { limit: 3 })
    );
}

#[test]
fn a_secret_directory_and_secrets_inside_its_nested_project_are_both_found() {
    let mut s = sample();
    let outer = s.base.join("export");
    let private = outer.join("sub/keys.pem");
    s.project = private.join("configuration");
    let secret = s.project.join(".env");
    touch(&secret);
    let mut policy = policy_of(&s, &SandboxSettings::default());
    policy.add_root(&outer, None);
    assert_eq!(
        policy.project_secrets(ScanLimits::default()).unwrap(),
        [private, secret]
    );
}

#[cfg(unix)]
#[test]
fn the_project_can_be_reached_even_when_its_parent_cannot_be_listed() {
    use std::os::unix::fs::PermissionsExt;

    let mut s = sample();
    let outer = s.base.join("export");
    let parent = outer.join("sub");
    s.project = parent.join("configuration");
    let secret = s.project.join(".env");
    touch(&secret);
    let mut policy = policy_of(&s, &SandboxSettings::default());
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o111)).unwrap();
    let found = policy.project_secrets(ScanLimits::default());
    policy.add_root(&outer, None);
    let denied = parent.read_dir().is_err();
    let explicit = policy.scan_roots().any(|root| root == &s.project);
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(found.unwrap(), std::slice::from_ref(&secret));
    if denied {
        assert!(explicit);
    }
    assert_eq!(
        policy.project_secrets(ScanLimits::default()).unwrap(),
        [secret]
    );
}

#[cfg(unix)]
#[test]
fn a_project_scan_requires_complete_directory_listings() {
    use std::os::unix::fs::PermissionsExt;

    let s = sample();
    let dir = s.project.join("src");
    let nested = dir.join("sub");
    fs::create_dir_all(nested.join(".git")).unwrap();
    let mut policy = policy_of(&s, &SandboxSettings::default());
    policy.add_root(&nested, None);
    let limits = ScanLimits::default();
    let cache = SecretsCache::default();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).unwrap();
    let denied = dir.read_dir().is_err();
    let secrets = cache.scan(&policy, limits);
    let repos = git::git_entries(&policy.git_roots, limits);
    let heads = git::head_dirs(&policy.git_roots, limits);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    if denied {
        assert!(secrets.is_err());
        assert!(repos.is_err());
        assert!(heads.is_err());
    }
    let scan = cache.scan(&policy, limits).unwrap();
    assert!(scan.git.contains(&nested.join(".git")));
}

#[cfg(unix)]
#[test]
fn project_and_git_scans_share_the_directory_access_check() {
    use std::os::unix::fs::PermissionsExt;

    let s = sample();
    let dir = s.project.join("volume");
    fs::create_dir(&dir).unwrap();
    let mut policy = policy_of(&s, &SandboxSettings::default());
    let limits = ScanLimits::default();
    let probe = Some(listing::DirectoryProbe(|_, _| Some((false, false))));
    policy.directory_probe = probe;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let secrets = policy.project_secrets(limits);
    let repos = git::git_entries_with(&policy.git_roots, limits, probe);
    let heads = git::head_dirs_with(&policy.git_roots, limits, probe);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(secrets.unwrap().is_empty());
    assert_eq!(repos.unwrap(), [s.project.join(".git")]);
    assert!(heads.unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn git_scan_visits_each_explicit_directory_once() {
    let s = sample();
    let link = s.project.join("linked");
    let nested = s.base.join("other/project");
    fs::create_dir_all(nested.join(".git")).unwrap();
    std::os::unix::fs::symlink(nested.parent().unwrap(), &link).unwrap();
    let roots = [s.project, link.join("project")];
    let repos = git::git_entries(&roots, ScanLimits::default()).unwrap();
    assert!(repos.contains(&nested.join(".git")));
}

#[test]
fn project_secrets_refuses_past_its_limits() {
    let s = sample();
    for name in ["a.pem", "b.pem", "c.pem"] {
        touch(&s.project.join(name));
    }
    let policy = policy_of(&s, &SandboxSettings::default());
    let all = ScanLimits {
        max_entries: 100,
        max_found: 3,
    };
    assert_eq!(policy.project_secrets(all).unwrap().len(), 3);
    assert_eq!(
        policy.project_secrets(ScanLimits {
            max_found: 2,
            ..all
        }),
        Err(SandboxError::TooManySecrets { limit: 2 })
    );
    // `.git`, three files: four entries.
    assert_eq!(
        policy.project_secrets(ScanLimits {
            max_entries: 3,
            ..all
        }),
        Err(SandboxError::TooManyEntries { limit: 3 })
    );
}

/// A backend that prefixes the argv and counts probes.
#[derive(Debug)]
struct Fake {
    available: bool,
    fail_wrap: bool,
    probes: Mutex<u32>,
}

impl Fake {
    fn new(available: bool) -> Arc<Self> {
        Arc::new(Self {
            available,
            fail_wrap: false,
            probes: Mutex::new(0),
        })
    }
}

impl SandboxBackend for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        *self.probes.lock().unwrap() += 1;
        if self.available {
            Availability::Available
        } else {
            Availability::Unavailable("нет fake".into())
        }
    }

    fn wrap(&self, policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        if self.fail_wrap {
            return Err(SandboxError::UnsafePath(PathBuf::from("/a\nb")));
        }
        let mut out = vec!["fake-sandbox".to_owned(), format!("net={}", policy.network)];
        out.extend(argv.iter().cloned());
        Ok(out)
    }

    fn denial_markers(&self) -> &'static [&'static str] {
        &["fake: denied"]
    }
}

fn argv() -> Vec<String> {
    vec!["sh".into(), "-c".into(), "cat .env".into()]
}

#[test]
fn prepare_follows_mode_and_availability() {
    let policy = SandboxPolicy::default();
    // Active: wrapped.
    let sandbox = new_sandbox(SandboxMode::Auto, policy.clone(), Fake::new(true));
    assert_eq!(sandbox.state(), SandboxState::Active);
    assert_eq!(
        sandbox.prepare(&argv()),
        Prepared::Wrapped(
            ["fake-sandbox", "net=false", "sh", "-c", "cat .env"]
                .map(String::from)
                .to_vec()
        )
    );
    // Active in `required` too.
    let sandbox = new_sandbox(SandboxMode::Required, policy.clone(), Fake::new(true));
    assert!(matches!(sandbox.prepare(&argv()), Prepared::Wrapped(_)));
    // A policy the backend cannot express: refused, never run plain.
    let failing = Arc::new(Fake {
        available: true,
        fail_wrap: true,
        probes: Mutex::new(0),
    });
    let sandbox = new_sandbox(SandboxMode::Auto, policy.clone(), failing);
    let Prepared::Refused(refusal) = sandbox.prepare(&argv()) else {
        panic!("not refused");
    };
    // The screen gets the Russian reason, the model the English one.
    assert!(
        refusal.screen.starts_with(text::SANDBOX_REFUSED),
        "{refusal:?}"
    );
    assert!(
        refusal.screen.contains(text::SANDBOX_UNSAFE_PATH),
        "{refusal:?}"
    );
    assert_eq!(
        refusal.model,
        "the command was not run: the sandbox cannot apply its restrictions safely: a path \
         cannot be passed to the sandbox safely: /a\nb"
    );

    // auto + unavailable: as before, one warning per session.
    let sandbox = new_sandbox(SandboxMode::Auto, policy.clone(), Fake::new(false));
    assert_eq!(
        sandbox.state(),
        SandboxState::Unavailable("нет fake".into())
    );
    let Prepared::Plain {
        warning: Some(warning),
    } = sandbox.prepare(&argv())
    else {
        panic!("no warning");
    };
    assert!(warning.contains("нет fake"), "{warning}");
    assert_eq!(sandbox.prepare(&argv()), Prepared::Plain { warning: None });
    assert_eq!(sandbox.prepare(&argv()), Prepared::Plain { warning: None });

    // required + unavailable: refused every time.
    let sandbox = new_sandbox(SandboxMode::Required, policy.clone(), Fake::new(false));
    for _ in 0..2 {
        let Prepared::Refused(refusal) = sandbox.prepare(&argv()) else {
            panic!("not refused");
        };
        assert!(
            refusal
                .screen
                .starts_with(text::SANDBOX_REQUIRED_UNAVAILABLE),
            "{refusal:?}"
        );
        assert!(refusal.screen.contains("нет fake"), "{refusal:?}");
        assert_eq!(refusal.model, model_text::SANDBOX_REQUIRED_UNAVAILABLE);
    }

    // off: as before, no warning, the backend is not even probed.
    let fake = Fake::new(true);
    let sandbox = new_sandbox(SandboxMode::Off, policy, fake.clone());
    assert_eq!(*fake.probes.lock().unwrap(), 0);
    assert_eq!(sandbox.state(), SandboxState::Off);
    assert_eq!(sandbox.prepare(&argv()), Prepared::Plain { warning: None });
    assert_eq!(
        CommandSandbox::off().prepare(&argv()),
        Prepared::Plain { warning: None }
    );
}

#[test]
fn the_backend_is_probed_once_per_session() {
    let fake = Fake::new(true);
    let sandbox = new_sandbox(SandboxMode::Auto, SandboxPolicy::default(), fake.clone());
    for _ in 0..3 {
        sandbox.prepare(&argv());
        sandbox.status_line();
    }
    assert_eq!(*fake.probes.lock().unwrap(), 1);
}

#[test]
fn status_lines() {
    let net = SandboxPolicy {
        network: true,
        ..SandboxPolicy::default()
    };
    let line = |mode, policy: &SandboxPolicy, available| {
        new_sandbox(mode, policy.clone(), Fake::new(available)).status_line()
    };
    assert_eq!(
        line(SandboxMode::Auto, &SandboxPolicy::default(), true),
        "Песочница команд: fake, включена, сеть запрещена"
    );
    assert_eq!(
        line(SandboxMode::Required, &net, true),
        "Песочница команд: fake, включена, сеть разрешена"
    );
    assert_eq!(
        line(SandboxMode::Auto, &SandboxPolicy::default(), false),
        "Песочница команд: fake, недоступна (нет fake; команды выполняются без изоляции)"
    );
    assert_eq!(
        line(SandboxMode::Required, &SandboxPolicy::default(), false),
        "Песочница команд: fake, недоступна (нет fake; команды не выполняются \
         (sandbox.mode = \"required\"))"
    );
    assert_eq!(
        line(SandboxMode::Off, &net, true),
        "Песочница команд: fake, выключена (sandbox.mode = \"off\")"
    );
    // The platform backend: Seatbelt on macOS (always present there), bwrap on Linux (active
    // where it works, otherwise unavailable with a reason), none on Windows.
    let path = std::env::var_os("PATH");
    let platform = new_sandbox(
        SandboxMode::Auto,
        SandboxPolicy::default(),
        platform_backend(path.as_deref(), &[], Vec::new(), None, Vec::new()),
    );
    if cfg!(target_os = "macos") {
        assert_eq!(platform.backend_name(), "seatbelt");
        assert_eq!(platform.state(), SandboxState::Active);
    }
    if cfg!(target_os = "linux") {
        assert_eq!(platform.backend_name(), "bwrap");
    }
    if cfg!(windows) {
        assert_eq!(platform.backend_name(), "нет");
    }
    let state = platform.state();
    assert!(
        state == SandboxState::Active
            || matches!(&state, SandboxState::Unavailable(why) if !why.is_empty()),
        "{state:?}"
    );
    let name = platform.backend_name();
    assert!(
        platform
            .status_line()
            .starts_with(&format!("Песочница команд: {name}, ")),
        "{}",
        platform.status_line()
    );
}

#[test]
fn denial_hint_needs_a_marker() {
    let sandbox = new_sandbox(SandboxMode::Auto, SandboxPolicy::default(), Fake::new(true));
    for output in [
        "cat: .env: Operation not permitted",
        "touch: cannot touch '/x': Read-only file system",
        "curl: (7) Couldn't connect: Network is unreachable",
        "fake: denied",
    ] {
        for asks in [true, false] {
            assert_eq!(
                sandbox.denial_hint(output, asks),
                Some(model_text::denial_hint(false, asks)),
                "{output}"
            );
        }
    }
    assert_eq!(
        sandbox.denial_hint("error[E0308]: mismatched types", true),
        None
    );
    // Not bwrap: a .git in the output does not change the hint.
    assert_eq!(
        sandbox.denial_hint("fatal: .git/index.lock: Read-only file system", true),
        Some(model_text::denial_hint(false, true))
    );
}

/// With confirmations the hint says the user decides; with confirmations off it promises no
/// question and names the ask rules. Under bwrap (the whole .git is read-only) a refused write
/// in a .git gets the hint that git add/commit/checkout need `unsandboxed: true`.
#[test]
fn denial_hint_variants() {
    let asks = model_text::denial_hint(false, true);
    assert!(asks.contains("unsandboxed: true"), "{asks}");
    assert!(
        asks.contains("the user decides whether to run it without isolation"),
        "{asks}"
    );
    let quiet = model_text::denial_hint(false, false);
    assert!(quiet.contains("unsandboxed: true"), "{quiet}");
    assert!(!quiet.contains("the user decides whether"), "{quiet}");
    assert!(quiet.contains("Confirmations are off"), "{quiet}");
    assert!(quiet.contains("ask rule"), "{quiet}");

    let bwrap = new_sandbox(
        SandboxMode::Auto,
        SandboxPolicy::default(),
        Arc::new(NamedBwrap),
    );
    let refused = "fatal: Unable to create '/p/.git/index.lock': Read-only file system";
    let git = bwrap.denial_hint(refused, true).unwrap();
    assert!(
        git.contains("on this system the whole .git directory is read-only inside the sandbox"),
        "{git}"
    );
    for command in ["git add", "git commit", "git checkout"] {
        assert!(git.contains(command), "{git}");
    }
    assert!(git.contains("unsandboxed: true"), "{git}");
    assert!(git.contains("The user decides"), "{git}");
    let git_quiet = bwrap.denial_hint(refused, false).unwrap();
    assert!(!git_quiet.contains("The user decides"), "{git_quiet}");
    assert!(git_quiet.contains("ask rule"), "{git_quiet}");
    // Under bwrap, a denial that does not name .git: the plain hint.
    assert_eq!(
        bwrap.denial_hint("cat: .env: Permission denied", true),
        Some(asks)
    );
}

/// An available backend that only carries bwrap's name.
#[derive(Debug)]
struct NamedBwrap;

impl SandboxBackend for NamedBwrap {
    fn name(&self) -> &'static str {
        bwrap::NAME
    }

    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    fn wrap(&self, _policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        Ok(argv.to_vec())
    }
}

/// An available backend that only carries Seatbelt's name.
#[derive(Debug)]
struct NamedSeatbelt;

impl SandboxBackend for NamedSeatbelt {
    fn name(&self) -> &'static str {
        seatbelt::NAME
    }

    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    fn wrap(&self, _policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        Ok(argv.to_vec())
    }
}

/// Git errors under Seatbelt get the list of commands that need `unsandboxed: true`.
#[test]
fn denial_hint_for_git_under_seatbelt() {
    let sandbox = new_sandbox(
        SandboxMode::Auto,
        SandboxPolicy::default(),
        Arc::new(NamedSeatbelt),
    );
    for refused in [
        "error: unable to write symref for HEAD: Operation not permitted\nfatal: unable to update \
         HEAD",
        "error: could not write config file .git/config: Operation not permitted",
        "rm: .git/hooks/pre-commit: Operation not permitted",
        "mv: rename .git to backup: Operation not permitted",
        "rmdir: 'repo/.git': Operation not permitted",
        "rm: \"repo/HEAD\": Permission denied",
        "mv: renamed output\nfatal: unable to update HEAD: Permission denied",
    ] {
        let hint = sandbox.denial_hint(refused, true).unwrap();
        for name in [
            "git checkout",
            "git switch",
            "git rebase",
            "git status, add, commit",
            "stash",
            "unsandboxed: true",
            "The user decides",
        ] {
            assert!(hint.contains(name), "{name}: {hint}");
        }
        let quiet = sandbox.denial_hint(refused, false).unwrap();
        assert!(quiet.contains("Confirmations are off"), "{quiet}");
        assert!(quiet.contains("git checkout"), "{quiet}");
    }
    assert_eq!(
        sandbox.denial_hint("cat: .env: Operation not permitted", true),
        Some(model_text::denial_hint_seatbelt(false, true))
    );
}

#[test]
fn seatbelt_hint_explains_directory_moves() {
    let sandbox = new_sandbox(
        SandboxMode::Auto,
        SandboxPolicy::default(),
        Arc::new(NamedSeatbelt),
    );
    for asks in [true, false] {
        let hint = model_text::denial_hint_seatbelt(false, asks);
        for refused in [
            "mv: rename project to tmp/p: Operation not permitted",
            "mv: rename docs.gitlab to tmp/p: Operation not permitted",
            "rmdir: HEAD-office: Operation not permitted",
            "mkdir: site.github.io/.workmate: Operation not permitted",
            "ln: docs.gitlab/.workmate: Operation not permitted",
            "cp: HEAD-office/.workmate: Permission denied",
            "rm: project/.git/HEAD: Operation not permitted\nrm: project: Operation not permitted",
            "HEAD is main\nmv: rename project to tmp/p: Operation not permitted",
        ] {
            let actual = sandbox.denial_hint(refused, asks).unwrap();
            assert_eq!(actual, hint, "{refused}");
        }
        assert!(
            hint.contains("The project directory, added directories"),
            "{hint}"
        );
        assert!(
            hint.contains("cannot be renamed, moved or removed"),
            "{hint}"
        );
        assert!(hint.contains("unsandboxed: true"), "{hint}");
        assert!(hint.contains("cannot create .workmate"), "{hint}");
        assert!(hint.contains("write_file"), "{hint}");
        assert!(hint.contains(".workmate/WORKMATE.md"), "{hint}");
        assert!(!hint.contains("git checkout"), "{hint}");
        assert_eq!(hint.contains("Confirmations are off"), !asks);
    }
}

#[test]
fn preamble_facts_only_when_active() {
    let net = SandboxPolicy {
        network: true,
        ..SandboxPolicy::default()
    };
    let active = new_sandbox(SandboxMode::Auto, net.clone(), Fake::new(true));
    assert_eq!(
        active.preamble(),
        Some(PreambleSandbox {
            network: true,
            home_protected: false,
            writes_only: false,
            reads: Reads::Everything,
        })
    );
    let unavailable = new_sandbox(SandboxMode::Auto, net.clone(), Fake::new(false));
    assert_eq!(unavailable.preamble(), None);
    let off = new_sandbox(SandboxMode::Off, net, Fake::new(true));
    assert_eq!(off.preamble(), None);
}

/// The program's config and data directories are made before the policy (private on
/// Unix), so that they exist and are protected from the first command.
#[test]
fn the_program_directories_are_created() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = crate::config::Dirs::from_bases(&tmp.path().join("cfg"), &tmp.path().join("data"));
    create_program_dirs(&dirs).unwrap();
    assert!(dirs.config.is_dir() && dirs.data.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dirs.config)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    create_program_dirs(&dirs).unwrap();
}

/// The variables that name the sockets of the user's terminal multiplexers and editors
/// (a client in the sandbox would find the user's server by them) are hidden.
#[test]
fn multiplexer_and_editor_variables_are_hidden() {
    for name in [
        "TMUX",
        "TMUX_TMPDIR",
        "STY",
        "SCREENDIR",
        "KITTY_LISTEN_ON",
        "NVIM",
        "NVIM_LISTEN_ADDRESS",
        "EMACS_SERVER_FILE",
    ] {
        assert!(is_hidden_env(name), "{name}");
    }
}

/// A write root of `/` (the project root `/` or `writable = ["/"]`) is refused by both
/// backends, before anything is walked; any other root is not.
#[test]
fn a_root_write_root_is_refused_by_both_backends() {
    let settings = SandboxSettings {
        writable: vec![PathBuf::from("/")],
        ..SandboxSettings::default()
    };
    let tmp = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(&tmp.path().join("cfg"), &tmp.path().join("data"));
    let build = |root: &Path, settings: &SandboxSettings| {
        SandboxPolicy::build(PolicyInputs {
            project_root: root,
            home: None,
            dirs: &dirs,
            protected_files: &[],
            temp_dir: tmp.path(),
            settings,
        })
    };
    let refused = [
        build(Path::new("/"), &SandboxSettings::default()),
        build(tmp.path(), &settings),
    ];
    for policy in &refused {
        assert_eq!(
            policy.refuse_root_write_root(),
            Err(SandboxError::RootWriteRoot)
        );
        assert_eq!(
            seatbelt::profile(policy).unwrap_err(),
            SandboxError::RootWriteRoot
        );
        assert_eq!(
            bwrap::resolve_mounts(policy, ScanLimits::default(), &[]).unwrap_err(),
            SandboxError::RootWriteRoot
        );
    }
    let err = SandboxError::RootWriteRoot;
    assert!(err.to_string().contains("[sandbox] writable"), "{err}");
    assert!(
        err.model().contains("[sandbox] writable"),
        "{}",
        err.model()
    );
    let fine = build(tmp.path(), &SandboxSettings::default());
    assert_eq!(fine.refuse_root_write_root(), Ok(()));
    assert!(seatbelt::profile(&fine).is_ok());
}

/// What the file tools of an agent may read when only the consent for the sandbox is given: not the
/// program's directories, not what the command sees otherwise, nor a directory above them.
#[test]
fn commands_read_what_the_sandbox_does_not_hide() {
    let s = sample();
    let policy = policy_of(&s, &SandboxSettings::default());
    let sandbox = |mode, backend| CommandSandbox {
        mode,
        backend,
        availability: Availability::Available,
        policy: RwLock::new(Arc::new(policy.clone())),
        changes: RwLock::new(()),
        warned: AtomicBool::new(false),
        marker_warning: Arc::default(),
        closed: AtomicBool::new(false),
    };
    let bwrap: Arc<dyn SandboxBackend> = Arc::new(bwrap::BwrapBackend::find(None, &[]));
    let seatbelt: Arc<dyn SandboxBackend> = Arc::new(seatbelt::SeatbeltBackend::default());
    let linux = ["/proc/self/environ", "/tmp/x.txt", "/var/tmp", "/run"];
    let macos = ["/.vol/1/2", "/System/Volumes/Data/x.txt", "/System"];
    let journal = s.dirs.data.join("sessions/x.jsonl");
    let both = [journal.as_path(), &s.dirs.data, &s.home, Path::new("/")];
    for (backend, hidden) in [(bwrap, &linux[..]), (seatbelt, &macos[..])] {
        let hidden = hidden.iter().map(Path::new).chain(both);
        let is_narrow = backend.name() == bwrap::NAME;
        let on = sandbox(SandboxMode::Auto, Arc::clone(&backend));
        let off = sandbox(SandboxMode::Off, backend);
        let elsewhere = on.commands_read(Path::new("/srv/other/AGENTS.md"));
        assert_eq!(elsewhere, !is_narrow, "only macOS shows all but the closed");
        for path in hidden {
            assert!(!on.commands_read(path), "{}", path.display());
            assert!(off.commands_read(path), "{}", path.display());
        }
    }
}

/// A hidden directory is empty for a command, also inside a write root: it cannot start there, and
/// an MCP server is not told of it. A copy of the project in the data directory is open.
#[test]
fn a_hidden_directory_is_not_there_for_a_command() {
    let s = sample();
    let copy = s.dirs.data.join("worktrees/id/fix");
    let journals = s.dirs.data.join("sessions");
    let docs = s.project.join("docs");
    for dir in [&copy, &journals, &docs, &s.project.join("src")] {
        fs::create_dir_all(dir).unwrap();
    }
    let mut plain = policy_of(&s, &SandboxSettings::default());
    plain.read_deny.push(docs.clone());
    let mut in_copy = plain.clone();
    in_copy.project_root.clone_from(&copy);
    in_copy.write_roots.push(copy.clone());
    let mut backends: Vec<Arc<dyn SandboxBackend>> =
        vec![Arc::new(seatbelt::SeatbeltBackend::default())];
    if cfg!(unix) {
        backends.push(Arc::new(bwrap::BwrapBackend::find(None, &[])));
    }
    for backend in backends {
        let sandbox = |mode, policy: &SandboxPolicy| CommandSandbox {
            mode,
            backend: Arc::clone(&backend),
            availability: Availability::Available,
            policy: RwLock::new(Arc::new(policy.clone())),
            changes: RwLock::new(()),
            warned: AtomicBool::new(false),
            marker_warning: Arc::default(),
            closed: AtomicBool::new(false),
        };
        let on = sandbox(SandboxMode::Auto, &plain);
        assert!(on.has_dir(&s.project) && on.has_dir(&s.project.join("src")));
        for dir in [&docs, &journals, &copy, &s.home.join(".ssh")] {
            assert!(!on.has_dir(dir), "{}: {}", backend.name(), dir.display());
        }
        assert!(sandbox(SandboxMode::Off, &plain).has_dir(&docs));
        let on = sandbox(SandboxMode::Auto, &in_copy);
        assert!(on.has_dir(&copy) && !on.has_dir(&journals));
    }
}

/// An added directory gets the rules of the project: writable, its settings and git metadata
/// closed, its secrets found.
#[test]
fn an_added_directory_gets_the_rules_of_the_project() {
    let s = sample();
    let lib = s.base.join("lib");
    touch(&lib.join("conf/.env"));
    touch(&lib.join(".naparnik/config.toml"));
    fs::create_dir_all(lib.join(".git")).unwrap();
    let sandbox = new_sandbox(
        SandboxMode::Off,
        policy_of(&s, &SandboxSettings::default()),
        Arc::new(UnavailableBackend {
            reason: String::new(),
        }),
    );
    sandbox.add_root(&lib, Some(&s.home)).unwrap();
    sandbox.add_root(&lib, Some(&s.home)).unwrap();
    let policy = sandbox.policy();
    assert_eq!(policy.extra_roots, std::slice::from_ref(&lib));
    let count = |list: &[PathBuf], path: PathBuf| list.iter().filter(|p| **p == path).count();
    assert_eq!(count(&policy.write_roots, lib.clone()), 1);
    assert_eq!(count(&policy.git_roots, lib.clone()), 1);
    for rel in PROJECT_WRITE_DENY {
        assert_eq!(count(&policy.write_deny, lib.join(rel)), 1, "{rel}");
        assert_eq!(count(&policy.write_deny, s.project.join(rel)), 1, "{rel}");
    }
    let secrets = policy.project_secrets(ScanLimits::default()).unwrap();
    assert_eq!(secrets, [lib.join("conf/.env")]);
}

/// An agent sees the tool directory read-only. The scan budget covers the project and
/// the visible part of the added directory, even when their parent has many other files.
#[cfg(unix)]
#[test]
fn added_secrets_follow_the_commands_view() {
    let exe = std::env::current_exe().unwrap();
    let tmp = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let tools = base.join("tools");
    let lib = tools.join("lib");
    let secret = lib.join("deep/.env");
    touch(&secret);
    touch(&tools.join("other/.env"));
    touch(&lib.join("closed/.env"));
    let s = sample();
    let mut policy = policy_of(&s, &SandboxSettings::default());
    policy.read_deny.push(lib.join("closed"));
    let plain = policy.clone();
    policy.restrict_added(&lib);
    policy.restrict_added(&lib.join("deep"));
    assert_eq!(policy.extra_roots, plain.extra_roots);
    assert_eq!(policy.readable, plain.readable);
    assert_eq!(policy.write_roots, plain.write_roots);
    assert_eq!(policy.write_deny, plain.write_deny);
    assert_eq!(policy.git_roots, plain.git_roots);
    let cache = SecretsCache::default();
    let limits = ScanLimits {
        max_entries: 4,
        max_found: 1,
    };
    assert!(cache.scan(&policy, limits).unwrap().secrets.is_empty());
    policy.tool_dirs.push(tools.clone());
    let visible = cache.scan(&policy, limits).unwrap();
    assert_eq!(visible.secrets, std::slice::from_ref(&secret));
    assert_eq!(cache.scan(&policy, limits).unwrap(), visible);
    assert_eq!(cache.scans(), 2);
    let mut mounts = bwrap::resolve_mounts(&policy, limits, &[]).unwrap();
    bwrap::view::narrow(&mut mounts, bwrap::view::resolve(&policy, &[], None, None));
    assert!(mounts.view.shown.contains(&tools));
    assert!(mounts.hidden_files.contains(&secret));
    assert!(!mounts.write_roots.contains(&lib));
    policy.tool_dirs.clear();
    assert!(cache.scan(&policy, limits).unwrap().secrets.is_empty());
}

#[cfg(unix)]
#[test]
fn added_system_directory_has_its_own_secret_rule() {
    let s = sample();
    let mut policy = policy_of(&s, &SandboxSettings::default());
    let lib = Path::new("/opt/example/lib");
    let plain = seatbelt::profile(&policy).unwrap();
    policy.restrict_added(lib);
    let profile = seatbelt::profile(&policy).unwrap();
    let (key, _) = profile
        .params
        .iter()
        .find(|(_, value)| Path::new(value) == lib)
        .unwrap();
    let filter = format!("(subpath (param \"{key}\"))");
    assert!(profile.text.lines().any(|line| {
        line.starts_with("(deny file-read-data file-write*")
            && line.contains(&filter)
            && line.contains(r"/\.[eE][nN][vV]")
    }));
    let mut allows = profile
        .text
        .lines()
        .filter(|line| line.starts_with("(allow "));
    assert!(allows.all(|line| !line.contains(&filter)));
    policy.read_deny.push(lib.to_path_buf());
    let mut control = policy_of(&s, &SandboxSettings::default());
    control.read_deny.push(lib.to_path_buf());
    assert_ne!(profile, plain);
    assert_eq!(seatbelt::profile(&policy), seatbelt::profile(&control));
}

#[cfg(unix)]
fn guards_setting_parent(profile: &seatbelt::Profile, dir: &Path) -> bool {
    profile.params.iter().any(|(key, value)| {
        key.starts_with("WRITE_DENY_DIR_")
            && Path::new(value) == dir
            && profile.text.lines().any(|line| {
                line.starts_with("(deny file-write-unlink")
                    && line.contains(&format!("(literal (param \"{key}\"))"))
            })
    })
}

#[cfg(unix)]
#[test]
fn seatbelt_reserves_the_settings_directory_names() {
    let s = sample();
    let mut policy = policy_of(&s, &SandboxSettings::default());
    let added = s.base.join("lib");
    let restricted = policy.temp_dir.join("work");
    fs::create_dir_all(&added).unwrap();
    fs::create_dir_all(&restricted).unwrap();
    policy.add_root(&added, None);
    policy.restrict_added(&restricted);
    let profile = seatbelt::profile(&policy).unwrap();
    let reserved: Vec<_> = profile
        .params
        .iter()
        .filter(|(key, _)| {
            profile.text.lines().any(|line| {
                line.starts_with("(deny file-write-create ")
                    && line.contains(&format!("(literal (param \"{key}\"))"))
            })
        })
        .map(|(_, path)| PathBuf::from(path))
        .collect();
    assert_eq!(
        reserved,
        [&s.project, &added, &restricted].map(|root| root.join(".workmate"))
    );
}

#[cfg(unix)]
#[test]
fn session_keeps_the_way_to_added_settings_from_the_outermost_write_root() {
    let s = sample();
    let temp = s.base.join("tmp");
    let parent = temp.join("a");
    let lib = parent.join("b/lib");
    let other = s.base.join("other");
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&other).unwrap();
    let mut policy = policy_of(&s, &SandboxSettings::default());
    let plain = seatbelt::profile(&policy).unwrap();
    assert!(guards_setting_parent(&plain, &s.project));
    assert!(!guards_setting_parent(&plain, &temp));
    policy.add_root(&lib, None);
    policy.add_root(&other, None);
    let original = temp.join("copies/original");
    policy.write_deny.push(original.clone());
    assert!(policy.setting_root(&original).is_none());
    let profile = seatbelt::profile(&policy).unwrap();
    let guarded = |dir: &Path| guards_setting_parent(&profile, dir);
    assert!(guarded(&lib));
    assert!(guarded(&parent.join("b")));
    assert!(guarded(&parent));
    assert!(guarded(&temp));
    assert!(!guarded(&temp.join("copies")));
    assert!(!guarded(&lib.join("build")));
    assert!(guarded(&other.join(".workmate")));
    assert!(guarded(&other));
    assert!(!guarded(&s.base));
}

#[cfg(unix)]
#[test]
fn session_keeps_the_project_name_inside_a_configured_write_root() {
    let mut s = sample();
    let work = s.base.join("work");
    s.project = work.join("project");
    fs::create_dir_all(&s.project).unwrap();
    let settings = SandboxSettings {
        writable: vec![work.clone()],
        ..SandboxSettings::default()
    };
    let policy = policy_of(&s, &settings);
    let profile = seatbelt::profile(&policy).unwrap();
    assert!(guards_setting_parent(&profile, &s.project));
    assert!(guards_setting_parent(&profile, &work));
    assert!(!guards_setting_parent(&profile, &policy.temp_dir));
}

/// An added directory under the temp directory gets the project rules once, without granting access.
#[cfg(unix)]
#[test]
fn repositories_are_searched_for_where_commands_may_write() {
    let s = sample();
    let temp = s.base.join("tmp");
    let parent = temp.join("a");
    let lib = parent.join("lib");
    fs::create_dir_all(lib.join("deep/.git")).unwrap();
    touch(&lib.join("deep/.env"));
    touch(&lib.join(".naparnik/config.toml"));
    touch(&lib.join(crate::config::PROJECT_SETTINGS));
    touch(&temp.join("other/.env"));
    let plain = policy_of(&s, &SandboxSettings::default());
    let read_only = |policy: &SandboxPolicy| {
        bwrap::resolve_mounts(policy, ScanLimits::default(), &[])
            .unwrap()
            .read_only
    };
    let git = lib.join("deep/.git");
    assert!(!read_only(&plain).contains(&git), "control");

    let mut policy = plain.clone();
    policy.restrict_added(&lib);
    policy.restrict_added(&lib);
    assert_eq!(policy.git_roots, [s.project.clone(), lib.clone()]);
    assert_eq!(policy.write_roots, plain.write_roots);
    assert_eq!(policy.project_roots().collect::<Vec<_>>(), [&s.project]);
    assert_eq!(
        policy.write_deny.len(),
        plain.write_deny.len() + PROJECT_WRITE_DENY.len()
    );
    let limits = ScanLimits::default();
    assert_eq!(
        policy.project_secrets(limits).unwrap(),
        [lib.join("deep/.env")]
    );
    let mounts = bwrap::resolve_mounts(&policy, limits, &[]).unwrap();
    assert!(mounts.read_only.contains(&git));
    assert!(mounts.hidden_files.contains(&lib.join("deep/.env")));
    for rel in PROJECT_WRITE_DENY {
        assert!(mounts.read_only.contains(&lib.join(rel)));
    }
    assert!(mounts.guards.contains(&lib));

    // Keep all three names even when the nearer directory is a write root too.
    policy.write_roots.push(parent.clone());
    let profile = seatbelt::profile(&policy).unwrap();
    let guarded = |dir: &Path| guards_setting_parent(&profile, dir);
    assert!(guarded(&lib) && guarded(&parent));
    assert!(guarded(&temp));

    // Of a directory that holds the temp directory only that part joins the git roots.
    let mut policy = plain;
    policy.restrict_added(&s.base);
    assert_eq!(policy.git_roots, [s.project.clone(), temp.clone()]);
    assert!(policy.write_deny.contains(&temp.join(".naparnik")));
    assert_eq!(
        policy.project_secrets(limits).unwrap(),
        [lib.join("deep/.env"), temp.join("other/.env")]
    );
    assert!(read_only(&policy).contains(&git));
}

#[cfg(unix)]
#[test]
fn an_agent_applies_project_rules_inside_a_configured_write_root() {
    let s = sample();
    let cache = s.base.join("cache");
    let lib = cache.join("lib");
    touch(&lib.join("conf/.env"));
    let settings = SandboxSettings {
        writable: vec![cache],
        ..SandboxSettings::default()
    };
    let mut policy = policy_of(&s, &settings);
    let roots = policy.write_roots.clone();
    let cache = SecretsCache::default();
    let limits = ScanLimits::default();
    assert!(cache.scan(&policy, limits).unwrap().secrets.is_empty());
    policy.restrict_added(&lib);
    assert_eq!(policy.write_roots, roots);
    assert!(policy.write_deny.contains(&lib.join(".naparnik")));
    let secrets = cache.scan(&policy, limits).unwrap().secrets;
    assert_eq!(secrets, [lib.join("conf/.env")]);
}

#[cfg(unix)]
#[test]
fn added_settings_behind_a_link_leave_the_target_alone() {
    let s = sample();
    let lib = s.base.join("tmp/lib");
    fs::create_dir_all(&lib).unwrap();
    std::os::unix::fs::symlink(&lib, lib.join(".naparnik")).unwrap();
    let mut policy = policy_of(&s, &SandboxSettings::default());
    policy.restrict_added(&lib);
    let mounts = bwrap::resolve_mounts(&policy, ScanLimits::default(), &[]).unwrap();
    assert!(!mounts.read_only.contains(&lib));
    let backend = seatbelt::SeatbeltBackend::default();
    assert!(backend.wrap(&policy, &[]).is_ok());
}

/// A directory outside the write roots is not searched: a `.git` there that is a symlink refuses no
/// command.
#[cfg(unix)]
#[test]
fn a_directory_outside_the_write_roots_is_not_searched_for_repositories() {
    let s = sample();
    fs::create_dir_all(s.base.join("tmp")).unwrap();
    let lib = s.base.join("lib");
    fs::create_dir_all(&lib).unwrap();
    std::os::unix::fs::symlink(s.project.join(".git"), lib.join(".git")).unwrap();
    touch(&lib.join(".env"));
    touch(&lib.join(".naparnik/config.toml"));
    let plain = policy_of(&s, &SandboxSettings::default());
    let mut policy = plain.clone();
    policy.restrict_added(&lib);
    let mounts = bwrap::resolve_mounts(&policy, ScanLimits::default(), &[]).unwrap();
    assert!(!mounts.hidden_files.contains(&lib.join(".env")));
    assert!(!mounts.read_only.contains(&lib.join(".naparnik")));
    assert_eq!(seatbelt::profile(&policy), seatbelt::profile(&plain));
    assert_eq!(policy.linked_git, [lib.join(".git")]);
    policy.linked_git.clear();
    assert_eq!(policy.added_read_checks, [lib]);
    policy.added_read_checks.clear();
    assert_eq!(policy, plain);

    // Commands get their own directory in place of this one.
    let mut private = SandboxPolicy {
        temp_dir: PathBuf::from("/tmp"),
        write_roots: vec![PathBuf::from("/tmp")],
        ..SandboxPolicy::default()
    };
    private.restrict_added(Path::new("/tmp/lib"));
    assert!(private.git_roots.is_empty());
    assert!(private.write_deny.is_empty());
}

#[cfg(unix)]
#[test]
fn the_session_and_agent_check_git_above_an_added_subdirectory() {
    let s = sample();
    let temp = s.base.join("tmp");
    let sub = temp.join("main/a/src");
    let entry = temp.join("main/.git");
    let store = temp.join("store");
    let other = temp.join("other/.git");
    for dir in [&sub, &store, &other] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(&entry, "gitdir: ../store\n").unwrap();
    let plain = policy_of(&s, &SandboxSettings::default());
    let mut session = plain.clone();
    session.add_root(&sub, None);
    let mut agent = plain.clone();
    agent.restrict_added(&sub);
    assert_eq!(agent.write_roots, plain.write_roots);
    let scan = |p: &SandboxPolicy| bwrap::resolve_mounts(p, ScanLimits::default(), &[]);
    assert!(!scan(&plain).unwrap().read_only.contains(&entry));
    for policy in [&session, &agent] {
        let mounts = scan(policy).unwrap();
        assert!(mounts.read_only.contains(&entry));
        assert!(mounts.read_only.contains(&store));
        assert!(!mounts.read_only.contains(&other));
    }
    fs::rename(&entry, temp.join("saved")).unwrap();
    std::os::unix::fs::symlink(&store, &entry).unwrap();
    assert_eq!(scan(&session), Err(SandboxError::GitSymlink(entry.clone())));
    let cache = SecretsCache::default();
    let cached = || cache.scan(&session, ScanLimits::default());
    assert_eq!(cached(), Err(SandboxError::GitSymlink(entry.clone())));
    fs::rename(&entry, temp.join("link")).unwrap();
    fs::rename(temp.join("saved"), &entry).unwrap();
    assert!(cached().unwrap().git.contains(&store));
}

#[cfg(unix)]
#[test]
fn the_next_command_reads_a_repaired_git_path_file() {
    let s = sample();
    let file = s.project.join(".git/commondir");
    fs::create_dir(&file).unwrap();
    let policy = policy_of(&s, &SandboxSettings::default());
    let cache = SecretsCache::default();
    let scan = || cache.scan(&policy, ScanLimits::default());
    let backend = seatbelt::SeatbeltBackend::default();
    let wrap = || backend.wrap(&policy, &[]);
    let error = SandboxError::GitPathFile(file.clone());
    assert_eq!(scan(), Err(error.clone()));
    assert_eq!(wrap(), Err(error));
    fs::rename(&file, s.base.join("saved")).unwrap();
    fs::write(&file, "../shared\n").unwrap();
    let error = SandboxError::GitCommonDir {
        file,
        dir: s.project.join(".git/../shared"),
    };
    assert_eq!(scan(), Err(error.clone()));
    assert_eq!(wrap(), Err(error));
    let shared = s.project.join("shared");
    fs::create_dir(&shared).unwrap();
    assert!(scan().unwrap().git.contains(&shared));
    assert!(wrap().is_ok());
}

/// A worktree outside the write roots, its main repository in the temp directory: the common git
/// directory is read-only. An unreadable optional entry is skipped. A path read from
/// `commondir` must name an existing directory.
#[cfg(unix)]
#[test]
fn the_common_git_directory_of_a_worktree_outside_the_write_roots_is_read_only() {
    let s = sample();
    let common = s.base.join("tmp/main/.git");
    let own = common.join("worktrees/lib");
    let lib = s.base.join("lib");
    for dir in [&own, &lib] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(lib.join(".git"), "gitdir: ../tmp/main/.git/worktrees/lib\n").unwrap();
    let commondir = own.join("commondir");
    fs::write(&commondir, "../..\n").unwrap();
    let read_only = |policy: &SandboxPolicy| {
        bwrap::resolve_mounts(policy, ScanLimits::default(), &[])
            .unwrap()
            .read_only
    };
    let mut policy = policy_of(&s, &SandboxSettings::default());
    let plain = read_only(&policy);
    assert!(!plain.contains(&common), "control");

    policy.restrict_added(&lib);
    assert_eq!(policy.git_roots, std::slice::from_ref(&s.project));
    let mounts = read_only(&policy);
    assert!(mounts.contains(&common), "{mounts:?}");
    assert!(!mounts.contains(&lib.join(".git")), "{mounts:?}");

    let cache = SecretsCache::default();
    let scan = || cache.scan(&policy, ScanLimits::default());
    fs::write(&commondir, "../../shared\n").unwrap();
    assert_eq!(
        scan(),
        Err(SandboxError::GitCommonDir {
            file: commondir.clone(),
            dir: own.join("../../shared"),
        })
    );
    let shared = common.join("shared");
    fs::create_dir(&shared).unwrap();
    let checked = scan().unwrap().git;
    assert!(checked.contains(&own) && checked.contains(&shared));

    fs::rename(&commondir, own.join("moved")).unwrap();
    fs::create_dir(&commondir).unwrap();
    assert_eq!(read_only(&policy), plain);
}

#[cfg(windows)]
#[test]
fn an_agent_protects_settings_in_a_writable_directory_on_windows() {
    let s = sample();
    let writable = s.base.join("libs");
    let lib = writable.join("lib");
    touch(&lib.join(".naparnik/config.toml"));
    touch(&lib.join(crate::config::PROJECT_SETTINGS));
    let settings = SandboxSettings {
        windows: true,
        writable: vec![writable.clone()],
        ..SandboxSettings::default()
    };
    let mut policy = policy_of(&s, &settings);
    policy.restrict_added(&lib);
    let plan = windows::plan(&policy, &[], ScanLimits::default()).unwrap();
    assert_eq!(plan.roots, [s.project, writable]);
    for rel in PROJECT_WRITE_DENY {
        assert!(
            plan.protected
                .contains(&(lib.join(rel), windows::Closed::Whole))
        );
    }
    assert!(plan.protected.contains(&(lib, windows::Closed::Name)));
}

/// On Windows the git roots are what commands may write to: a search adds none.
#[cfg(windows)]
#[test]
fn a_search_for_repositories_opens_nothing_on_windows() {
    let s = sample();
    let lib = s.base.join("tmp/lib");
    fs::create_dir_all(&lib).unwrap();
    let plain = policy_of(&s, &SandboxSettings::default());
    let mut policy = plain.clone();
    policy.restrict_added(&lib);
    assert_eq!(policy, plain);
}

/// The secret places under AppData are asked of the OS on Windows only: elsewhere nothing
/// changes.
#[test]
fn windows_directories_are_known_only_on_windows() {
    assert_eq!(windows_dirs().is_some(), cfg!(windows));
}

/// Makes something for each command, like the private `/tmp` of bwrap.
#[derive(Debug, Default)]
struct MakesBackend {
    made: AtomicBool,
}

impl SandboxBackend for MakesBackend {
    fn name(&self) -> &'static str {
        "makes"
    }

    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    fn wrap(&self, _policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        self.made.store(true, Ordering::SeqCst);
        Ok(argv.to_vec())
    }

    fn close(&self) {
        self.made.store(false, Ordering::SeqCst);
    }
}

/// The work for an interrupted command can end after the session: nothing starts then, and what was
/// made does not stay.
#[test]
fn what_is_made_after_the_end_of_the_session_goes_too() {
    let backend = Arc::new(MakesBackend::default());
    let shared = Arc::clone(&backend) as Arc<dyn SandboxBackend>;
    let sandbox = new_sandbox(SandboxMode::Auto, SandboxPolicy::default(), shared);
    let argv = ["true".to_owned()];
    assert!(matches!(sandbox.prepare(&argv), Prepared::Wrapped(_)));
    assert!(backend.made.load(Ordering::SeqCst), "control");
    sandbox.close();
    assert!(matches!(sandbox.prepare(&argv), Prepared::Refused(_)));
    assert!(!backend.made.load(Ordering::SeqCst));
}
