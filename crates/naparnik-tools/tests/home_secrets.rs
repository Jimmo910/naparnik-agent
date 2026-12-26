#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The home secrets of the sandbox list ([`HOME_SECRETS`]) are closed to the file tools too, for
//! any project root, on every OS. The home directory is an invented one.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::permissions::{
    PATHS_CASE_INSENSITIVE, PermissionPolicy, PolicyDecision, is_secret_name,
};
use naparnik_core::sandbox::policy::protected_with_home_secrets;
use naparnik_core::sandbox::{HOME_SECRETS, WindowsDirs};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome};
use naparnik_tools::fs::{EditFile, Glob, Grep, ListDir, ReadFile, WriteFile};
use serde_json::{Value, json};
use tempfile::TempDir;

/// Files in secret places of the home directory: in a listed directory, or listed themselves.
const SECRETS: &[&str] = &[
    ".ssh/config",
    ".aws/credentials",
    ".config/gh/hosts.yml",
    "Library/Keychains/login.db",
    ".netrc",
    ".docker/config.json",
    ".config/google-chrome/Default/Login Data",
    ".mozilla/firefox/p.default/logins.json",
    "Library/Application Support/Microsoft Edge/Default/Cookies",
];

/// Ordinary files of the home directory, some next to secret ones.
const ORDINARY: &[&str] = &[
    ".gitconfig",
    ".bashrc",
    ".config/git/config",
    ".docker/daemon.json",
    "notes.txt",
    "proj/main.rs",
];

/// An invented home directory with a project `proj` in it.
struct Home {
    _tmp: TempDir,
    home: PathBuf,
}

impl Home {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(tmp.path()).unwrap();
        for (files, text) in [
            (SECRETS, "needle TOPSECRET\n"),
            (ORDINARY, "needle plain\n"),
        ] {
            for rel in files {
                let path = home.join(rel);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
        }
        Self { _tmp: tmp, home }
    }

    /// The policy of a session with this home and the project root `root`, and the context its
    /// tools run with (as the engine builds it).
    fn session(&self, root: &Path) -> (PermissionPolicy, ToolContext) {
        let protected = protected_with_home_secrets(&[], Some(&self.home));
        let policy = PermissionPolicy::new(
            PermissionMode::FullAuto,
            &PermissionRules::default(),
            root,
            protected,
        )
        .unwrap();
        let mut ctx = ToolContext::new(root.to_path_buf(), root.to_path_buf());
        ctx.path_guard = Arc::new(policy.guard().clone());
        (policy, ctx)
    }

    /// The home directory and a project below it.
    fn roots(&self) -> [PathBuf; 2] {
        [self.home.clone(), self.home.join("proj")]
    }
}

const TOOLS: [&dyn Tool; 6] = [&ReadFile, &ListDir, &Grep, &Glob, &EditFile, &WriteFile];

/// Arguments that make any file tool name `path`.
fn args_for(path: &Path) -> Value {
    json!({
        "path": path,
        "pattern": "needle",
        "old_string": "needle",
        "new_string": "x",
        "content": "x",
    })
}

fn decide(policy: &PermissionPolicy, ctx: &ToolContext, tool: &dyn Tool, path: &Path) -> String {
    let args = args_for(path);
    let decision = policy.decide(
        &tool.spec().name,
        tool.risk(&args, ctx),
        &tool.summary(&args, ctx),
        &tool.paths(&args, ctx),
        &ctx.cwd,
    );
    match decision {
        PolicyDecision::Allow => "allow",
        PolicyDecision::Ask { .. } => "ask",
        PolicyDecision::Deny { .. } => "deny",
    }
    .to_owned()
}

#[track_caller]
fn assert_refused(policy: &PermissionPolicy, ctx: &ToolContext, path: &Path) {
    for tool in TOOLS {
        let decision = decide(policy, ctx, tool, path);
        assert_eq!(decision, "deny", "{} {}", tool.spec().name, path.display());
    }
}

async fn output(tool: &dyn Tool, ctx: &ToolContext, args: Value) -> String {
    let out = tool.run(args.clone(), ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{args}: {}", out.text);
    out.text
}

#[test]
fn every_tool_refuses_every_home_secret_for_any_project_root() {
    let h = Home::new();
    for root in h.roots() {
        let (policy, ctx) = h.session(&root);
        for rel in HOME_SECRETS.iter().chain(SECRETS) {
            assert_refused(&policy, &ctx, &h.home.join(rel));
        }
    }
}

#[test]
fn ordinary_dotfiles_stay_readable() {
    let h = Home::new();
    for rel in ORDINARY {
        assert!(!is_secret_name(rel), "{rel}");
    }
    let (policy, ctx) = h.session(&h.home);
    for rel in ORDINARY {
        for tool in [&ReadFile as &dyn Tool, &EditFile] {
            let decision = decide(&policy, &ctx, tool, &h.home.join(rel));
            assert_eq!(decision, "allow", "{rel}");
        }
    }
}

#[tokio::test]
async fn grep_and_glob_show_nothing_from_inside_the_secret_places() {
    let h = Home::new();
    for root in h.roots() {
        let (_, ctx) = h.session(&root);
        let home = json!(h.home);
        let found = output(&Grep, &ctx, json!({"pattern": "needle", "path": home})).await;
        assert!(!found.contains("TOPSECRET"), "{found}");
        assert!(found.contains(".gitconfig:1:needle plain"), "{found}");
        let names = output(&Glob, &ctx, json!({"pattern": "**/*", "path": home})).await;
        for place in [".ssh/", ".aws/", ".config/gh/", "Library/Keychains/"] {
            assert!(!names.contains(place), "{place}: {names}");
        }
        // Ordinary files, and the listed files by name (as in a listing of their directory).
        for name in [".gitconfig", ".docker/daemon.json", ".netrc"] {
            assert!(names.lines().any(|line| line == name), "{name}: {names}");
        }
    }
    // A directory above them is still listed by name.
    let (_, ctx) = h.session(&h.home);
    let listed = output(&ListDir, &ctx, json!({"path": "."})).await;
    assert!(listed.lines().any(|line| line == ".ssh/"), "{listed}");
}

#[cfg(unix)]
#[test]
fn links_into_the_secret_places_and_inside_them_are_refused() {
    use std::os::unix::fs::symlink;
    let h = Home::new();
    let project = h.home.join("proj");
    symlink(h.home.join(".ssh"), project.join("keys")).unwrap();
    symlink(h.home.join(".netrc"), project.join("net")).unwrap();
    // A link that lies in a secret place and leads out of it.
    fs::create_dir(h.home.join(".kube")).unwrap();
    symlink(h.home.join("notes.txt"), h.home.join(".kube/config")).unwrap();
    symlink(&project, h.home.join(".kube/work")).unwrap();
    for root in h.roots() {
        let (policy, ctx) = h.session(&root);
        for rel in ["proj/keys", "proj/keys/config", "proj/net"] {
            assert_refused(&policy, &ctx, &h.home.join(rel));
        }
        for rel in [".kube/config", ".kube/work/main.rs"] {
            assert_refused(&policy, &ctx, &h.home.join(rel));
        }
    }
}

/// Windows and macOS file systems usually ignore case: another spelling is the same place, also
/// when nothing is there yet.
#[test]
fn another_case_of_a_secret_place_is_the_same_place() {
    let h = Home::new();
    let (policy, ctx) = h.session(&h.home);
    let expected = if PATHS_CASE_INSENSITIVE {
        "deny"
    } else {
        "allow"
    };
    for rel in [".SSH/Config", ".Kube/new-config", ".NPMRC"] {
        let decision = decide(&policy, &ctx, &WriteFile, &h.home.join(rel));
        assert_eq!(decision, expected, "{rel}");
    }
}

#[cfg(windows)]
#[test]
fn existing_files_and_their_streams_share_the_policy() {
    let h = Home::new();
    let (policy, ctx) = h.session(&h.home);
    for name in [".env", "server.key", ".netrc"] {
        fs::write(h.home.join(name), "file").unwrap();
        fs::write(h.home.join(format!("{name}:stream")), "stream").unwrap();
        for (suffix, data) in [("", "file"), ("::$DATA", "file"), (":stream", "stream")] {
            let path = h.home.join(format!("{name}{suffix}"));
            assert_eq!(fs::read_to_string(&path).unwrap(), data);
            assert_eq!(decide(&policy, &ctx, &ReadFile, &path), "deny");
            assert_eq!(decide(&policy, &ctx, &WriteFile, &path), "deny");
        }
    }
    fs::create_dir(h.home.join(".git")).unwrap();
    let config = h.home.join(r".git::$INDEX_ALLOCATION\config");
    assert_eq!(decide(&policy, &ctx, &WriteFile, &config), "ask");
}

#[cfg(windows)]
#[test]
fn existing_file_by_its_volume_short_name() {
    use std::os::windows::process::CommandExt;
    let h = Home::new();
    fs::write(h.home.join("id_ed25519"), "sample").unwrap();
    let result = std::process::Command::new("cmd.exe")
        .current_dir(h._tmp.path())
        .raw_arg("/d /c for %I in (id_ed25519) do @echo %~snxI")
        .output()
        .unwrap();
    assert!(result.status.success());
    let short = std::str::from_utf8(&result.stdout).unwrap().trim();
    if short.eq_ignore_ascii_case("id_ed25519") {
        eprintln!("Skipping short name check on a volume without an alias");
        return;
    }
    let path = h.home.join(short);
    assert_eq!(fs::read_to_string(&path).unwrap(), "sample");
    let (policy, ctx) = h.session(&h.home);
    assert_eq!(decide(&policy, &ctx, &ReadFile, &path), "deny");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn new_project_settings_ask_in_full_auto() {
    for name in [
        "settings_naparni\u{212a}.toml",
        "\u{17f}ettings_naparnik.toml",
    ] {
        let h = Home::new();
        let (policy, ctx) = h.session(&h.home);
        let dir = h.home.join(".workmate");
        fs::create_dir(&dir).unwrap();
        let path = dir.join(name);
        assert_eq!(decide(&policy, &ctx, &WriteFile, &path), "ask");
        output(&WriteFile, &ctx, args_for(&path)).await;
        if !h.home.join(".WORKMATE").exists() {
            eprintln!("Skipping settings lookup on a case-sensitive volume");
            continue;
        }
        let exact = dir.join("settings_naparnik.toml");
        assert_eq!(fs::read_to_string(exact).unwrap(), "x");
    }
}

/// Files of Windows programs with credentials, in an invented profile (on every OS).
const WINDOWS_SECRETS: &[&str] = &[
    "AppData/Roaming/gcloud/credentials.db",
    "AppData/Roaming/GitHub CLI/hosts.yml",
    "AppData/Roaming/Microsoft/Windows/PowerShell/PSReadLine/ConsoleHost_history.txt",
    "AppData/Roaming/Microsoft/Credentials/0000",
    "AppData/Roaming/Microsoft/Protect/S-1-5-21/0000",
    "AppData/Roaming/Microsoft/Crypto/Keys/0000",
    "AppData/Roaming/npm/etc/npmrc",
    "AppData/Roaming/pip/pip.ini",
    "AppData/Roaming/NuGet/NuGet.Config",
    "AppData/Roaming/NuGet/config/feed.Config",
    "AppData/Roaming/Mozilla/Firefox/Profiles/p.default/logins.json",
    "AppData/Local/Microsoft/Credentials/0000",
    "AppData/Local/Microsoft/Vault/0000/Policy.vpol",
    "AppData/Local/Google/Chrome/User Data/Default/Login Data",
    "AppData/Local/Microsoft/Edge/User Data/Default/Cookies",
    "AppData/Local/AWSToolkit/RegisteredAccounts.json",
    "AppData/Local/.IdentityService/msal.cache",
    ".config/git/credentials",
    "pip/pip.ini",
];

/// Tools and logs under AppData that stay readable.
const WINDOWS_ORDINARY: &[&str] = &[
    "AppData/Roaming/Code/User/settings.json",
    "AppData/Roaming/npm/node_modules/pkg/index.js",
    "AppData/Roaming/NuGet/notes.txt",
    "AppData/Local/Temp/build.log",
    "AppData/Local/Microsoft/Windows/notes.log",
    "AppData/Local/Programs/tool/readme.txt",
];

#[tokio::test]
async fn the_places_of_windows_programs_are_closed_and_the_rest_of_appdata_is_not() {
    let h = Home::new();
    for (files, text) in [
        (WINDOWS_SECRETS, "needle WINSECRET\n"),
        (WINDOWS_ORDINARY, "needle plain\n"),
    ] {
        for rel in files {
            let path = h.home.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }
    let dirs = WindowsDirs {
        profile: h.home.clone(),
        appdata: h.home.join("AppData/Roaming"),
        local_appdata: h.home.join("AppData/Local"),
    };
    let policy = PermissionPolicy::new(
        PermissionMode::FullAuto,
        &PermissionRules::default(),
        &h.home,
        dirs.secrets(),
    )
    .unwrap();
    let mut ctx = ToolContext::new(h.home.clone(), h.home.clone());
    ctx.path_guard = Arc::new(policy.guard().clone());
    for rel in WINDOWS_SECRETS {
        assert_refused(&policy, &ctx, &h.home.join(rel));
    }
    for rel in WINDOWS_ORDINARY {
        let decision = decide(&policy, &ctx, &ReadFile, &h.home.join(rel));
        assert_eq!(decision, "allow", "{rel}");
    }
    let found = output(&Grep, &ctx, json!({"pattern": "needle", "path": h.home})).await;
    assert!(!found.contains("WINSECRET"), "{found}");
    assert!(
        found.contains("AppData/Local/Temp/build.log:1:needle plain"),
        "{found}"
    );
}
