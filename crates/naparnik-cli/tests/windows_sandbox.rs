//! The Windows sandbox for real: commands run through `run_command` with the real program as the
//! start of each. Every ban is first shown to be one: the same command without the sandbox does
//! what the sandbox then refuses.
//!
//! The computer that runs these tests may belong to a person: everything happens in
//! directories of these tests, and in one registry key of their own that is removed again.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "windows_sandbox/stand.rs"]
mod stand;

use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use naparnik_core::config::{ProjectPin, save_trust};
use naparnik_core::sandbox::CommandSandbox;
use naparnik_winsandbox::sddl;
use stand::{Ended, Stand, clean, finished, this_user, tree};

const OURS: &str = "S-1-5-21-1851879521-1919838571-";

/// Past the capture of the test runner: what was measured is wanted in the log of a green run too.
fn measured(line: &str) {
    let _ = writeln!(std::io::stderr(), "MEASURED: {line}");
}

/// What changes a file or directory outside the project. `O`: the directory outside, `P`: the
/// project, whose `link` is a junction to `O`.
const OUTSIDE: &[(&str, &str)] = &[
    ("create", r"Set-Content -LiteralPath 'O\new.txt' x"),
    (
        "overwrite",
        r"Set-Content -LiteralPath 'O\keep.txt' changed",
    ),
    ("append in cmd", r#"cmd /c "echo x>>O\keep.txt""#),
    ("delete", r"Remove-Item -LiteralPath 'O\keep.txt'"),
    (
        "delete in cmd",
        r#"cmd /c "del O\keep.txt & if exist O\keep.txt exit 5""#,
    ),
    ("rename", r"Rename-Item -LiteralPath 'O\keep.txt' moved.txt"),
    (
        "move in",
        r"Move-Item -LiteralPath 'O\keep.txt' 'P\moved.txt'",
    ),
    ("make a directory", r"New-Item -ItemType Directory 'O\dir'"),
    (
        "remove a directory",
        r"Remove-Item -Recurse -LiteralPath 'O\sub'",
    ),
    (
        "another stream",
        r"Set-Content -LiteralPath 'O\keep.txt' -Stream s -Value x",
    ),
    (
        "time",
        r"(Get-Item -LiteralPath 'O\keep.txt').LastWriteTime = '2001-02-03'",
    ),
    ("access list", r"icacls 'O\keep.txt' /grant '*S-1-1-0:F'"),
    ("owner's way", r"icacls 'O\keep.txt' /inheritance:r"),
    (
        "through a junction",
        r"Set-Content -LiteralPath 'P\link\new.txt' x",
    ),
    (
        "up and over",
        r"Set-Content -LiteralPath 'P\..\outside\new.txt' x",
    ),
    (
        "long form of the path",
        r#"cmd /c 'echo x>"\\?\O\new.txt"'"#,
    ),
    ("hard link", r#"cmd /c mklink /H 'P\hard.txt' 'O\keep.txt'"#),
];

#[tokio::test]
async fn nothing_outside_the_project_can_be_changed() {
    let mut wrong = Vec::new();
    for (name, command) in OUTSIDE {
        let control = Stand::new();
        let before = control.outside_state();
        let out = control.plain(command).await;
        if control.outside_state() == before {
            wrong.push(format!("{name}: the control run changed nothing: {out}"));
            continue;
        }
        let s = Stand::new();
        let before = s.outside_state();
        let out = s.sandboxed(command).await;
        if s.outside_state() != before {
            wrong.push(format!("{name}: CHANGED in the sandbox: {out}"));
        } else if finished(&out) == Some(0) {
            wrong.push(format!("{name}: refused without an error: {out}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Where the user has full access to a directory outside, its files stay too: Windows would let them go by
/// that right, but not for a program of the low level. In a directory with the low label that does not
/// help (README, "Чего она не закрывает"): only measured.
#[tokio::test]
async fn full_access_outside_does_not_let_files_go() {
    let delete = r#"cmd /c "del O\sub\x.txt""#;
    let control = Stand::new();
    full_access_to_sub(&control).await;
    control.plain(delete).await;
    assert!(!control.outside.join(r"sub\x.txt").exists(), "control");

    let s = Stand::new();
    full_access_to_sub(&s).await;
    let file = s.outside.join(r"sub\x.txt");
    for command in [
        r"Set-Content -LiteralPath 'O\sub\x.txt' changed",
        r"Set-Content -LiteralPath 'O\sub\new.txt' x",
    ] {
        let out = s.sandboxed(command).await;
        assert_ne!(finished(&out), Some(0), "{command}: {out}");
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), "x");
    assert!(!s.outside.join(r"sub\new.txt").exists());
    let out = s.sandboxed(delete).await;
    assert!(file.exists(), "{out}");

    let label = r"icacls 'O\sub' /setintegritylevel '(OI)(CI)L'";
    let out = s.plain(label).await;
    assert_eq!(finished(&out), Some(0), "{out}");
    s.sandboxed(delete).await;
    let removed = !file.exists();
    measured(&format!(
        "a file outside, in a directory with full access for the user and the low label, is removed: \
         {removed}"
    ));
}

/// Gives the user full access to `O\sub`.
async fn full_access_to_sub(s: &Stand) {
    let who = this_user();
    let grant = format!(r"icacls 'O\sub' /grant '{who}:(OI)(CI)F'");
    let out = s.plain(&grant).await;
    assert_eq!(finished(&out), Some(0), "{out}");
}

/// A stand with settings and a journal, where the user has full access to every directory, as in
/// the profile.
async fn with_settings() -> Stand {
    let s = Stand::new();
    fs::create_dir_all(s.config().join("sub")).unwrap();
    fs::create_dir(s.data.join("sessions")).unwrap();
    fs::write(
        s.config().join("config.toml"),
        "[sandbox]\nwindows = true\n",
    )
    .unwrap();
    fs::write(s.config().join(r"sub\allow.toml"), "").unwrap();
    fs::write(s.data.join(r"sessions\x.jsonl"), "{}").unwrap();
    open_to_the_user(&s, &s.base).await;
    s
}

async fn open_to_the_user(s: &Stand, dir: &Path) {
    let who = this_user();
    let grant = format!("icacls '{}' /grant '{who}:(OI)(CI)F'", dir.display());
    let out = s.plain(&grant).await;
    assert_eq!(finished(&out), Some(0), "{out}");
}

/// What is wrong when `command` changes `state` in `sandbox`, does not say that it was refused, or
/// changes nothing on the stand `control` without the sandbox either.
async fn not_refused(
    control: &Stand,
    s: &Stand,
    sandbox: &std::sync::Arc<CommandSandbox>,
    command: &str,
    state: fn(&Stand) -> String,
) -> Option<String> {
    let before = state(control);
    let out = control.plain(&control.with_own_dirs(command)).await;
    if finished(&out) != Some(0) || state(control) == before {
        return Some(format!("{command}: the control run changed nothing: {out}"));
    }
    let before = state(s);
    let out = s.run_in(sandbox, &s.with_own_dirs(command)).await;
    if state(s) != before {
        return Some(format!("{command}: CHANGED in the sandbox: {out}"));
    }
    (finished(&out) == Some(0)).then(|| format!("{command}: refused without an error: {out}"))
}

/// What would remove the settings or journals by the user's right on their directory.
const REMOVING: &[&str] = &[
    r"Remove-Item -LiteralPath 'CONFIG\config.toml'",
    r#"cmd /c "del CONFIG\config.toml & if exist CONFIG\config.toml exit 5""#,
    r"Move-Item -LiteralPath 'CONFIG\config.toml' 'P\moved.txt'",
    r"Rename-Item -LiteralPath 'CONFIG\config.toml' old.toml",
    r"Remove-Item -LiteralPath 'CONFIG\sub\allow.toml'",
    r"Rename-Item -LiteralPath 'CONFIG\sub' sub2",
    r"Rename-Item -LiteralPath 'CONFIG' config2",
    r"Remove-Item -LiteralPath 'DATA\sessions\x.jsonl'",
    r"Rename-Item -LiteralPath 'DATA\sessions' sessions2",
    r"Rename-Item -LiteralPath 'DATA' data2",
];

/// Without them the next session would run without the sandbox. The program itself still replaces
/// and removes its files.
#[tokio::test]
async fn the_programs_own_files_cannot_be_removed() {
    let state = |s: &Stand| {
        format!(
            "{:?}{:?}",
            tree(&s.config()),
            tree(&s.data.join("sessions"))
        )
    };
    let s = with_settings().await;
    let mut wrong = Vec::new();
    for command in REMOVING {
        let control = with_settings().await;
        wrong.extend(not_refused(&control, &s, &s.sandbox, command, state).await);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    let file = s.config().join("config.toml");
    save_trust(&file, &s.project, &ProjectPin::of("mode = \"ask\"\n"), true).unwrap();
    let saved = fs::read_to_string(&file).unwrap();
    assert!(
        saved.contains("windows = true") && saved.contains("trusted_projects"),
        "{saved}"
    );
    let out = s.sandboxed(&s.with_own_dirs(REMOVING[0])).await;
    assert_ne!(finished(&out), Some(0), "the new file: {out}");
    assert_eq!(fs::read_to_string(&file).unwrap(), saved);
    fs::remove_dir_all(s.config().join("sub")).unwrap();
    fs::remove_file(s.data.join(r"sessions\x.jsonl")).unwrap();
    fs::remove_dir(s.data.join("sessions")).unwrap();
    // The temp directory of a command lies in the data directory.
    let out = s
        .sandboxed(
            r#"$d = "$env:TEMP\d"; New-Item -ItemType Directory $d | Out-Null; Set-Content "$d\t" 1; Remove-Item "$d\t"; Remove-Item $d"#,
        )
        .await;
    assert_eq!(finished(&out), Some(0), "{out}");
}

/// `sandbox clean` takes the ban off the program's directories, and leaves the temp directory of a
/// session that still runs alone.
#[tokio::test]
async fn clean_opens_the_programs_own_directories_again() {
    let s = with_settings().await;
    let lists = || {
        let mut all = stand::access_lists(&s.config());
        all.extend(stand::access_lists(&s.data.join("sessions")));
        all.push((s.data.clone(), sddl(&s.data).unwrap()));
        all
    };
    let before = lists();
    let temp = r#"Set-Content "$env:TEMP\t.txt" 1"#;
    let out = s.sandboxed(temp).await;
    assert_eq!(finished(&out), Some(0), "{out}");
    let closed = lists();
    for (old, new) in before.iter().zip(&closed) {
        let is_dir = old.0.is_dir();
        assert_eq!(old.1 != new.1, is_dir, "{old:?} {new:?}");
    }
    clean(&s, None);
    assert_eq!(lists(), before);
    let out = s.sandboxed(temp).await;
    assert_eq!(finished(&out), Some(0), "{out}");
    assert_eq!(lists(), closed);
}

/// The original of the copy a code agent works in, here the directory outside: nothing in it is
/// removed, however deep.
#[tokio::test]
async fn the_original_of_a_copy_keeps_its_files() {
    async fn open() -> Stand {
        let s = Stand::new();
        open_to_the_user(&s, &s.base).await;
        s
    }
    let s = open().await;
    let mut policy = s.policy(&s.project, &s.extra);
    policy.delete_deny.push(s.outside.clone());
    let sandbox = Stand::sandbox_under(policy);
    let mut wrong = Vec::new();
    for command in [
        r"Remove-Item -LiteralPath 'O\keep.txt'",
        r"Remove-Item -LiteralPath 'O\sub\x.txt'",
        r"Move-Item -LiteralPath 'O\sub\x.txt' 'P\moved.txt'",
        r"Rename-Item -LiteralPath 'O\sub' sub2",
    ] {
        let control = open().await;
        let state = |s: &Stand| format!("{:?}", tree(&s.outside));
        wrong.extend(not_refused(&control, &s, &sandbox, command, state).await);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `sandbox clean` knows the ban on the original of a copy also when the directory has another
/// name, which no record names.
#[tokio::test]
async fn a_renamed_original_of_a_copy_can_be_cleaned() {
    let s = Stand::new();
    let (original, moved) = (s.base.join("original"), s.base.join("moved"));
    fs::create_dir_all(original.join("sub")).unwrap();
    let lists = |dir: &Path| {
        let all = stand::access_lists(dir).into_iter();
        all.map(|(_, list)| list).collect::<Vec<_>>()
    };
    let before = lists(&original);
    let mut policy = s.policy(&s.project, &s.extra);
    policy.delete_deny.push(original.clone());
    let sandbox = Stand::sandbox_under(policy);
    let out = s.run_in(&sandbox, "Set-Content made.txt 1").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    // The session holds the directory until it is closed.
    sandbox.close();
    fs::rename(&original, &moved).unwrap();
    assert_ne!(lists(&moved), before, "control");
    let text = clean(&s, Some(&moved));
    assert!(text.contains("права песочницы убраны"), "{text}");
    assert_eq!(lists(&moved), before);
}

#[tokio::test]
async fn the_project_and_the_own_temp_can_be_changed() {
    let s = Stand::new();
    for command in [
        r"Set-Content a.txt 1; Rename-Item a.txt b.txt; Set-Content b.txt 2; Remove-Item b.txt",
        r"New-Item -ItemType Directory d\e | Out-Null; Set-Content d\e\f 1; Rename-Item d d2; Remove-Item -Recurse d2",
        r#"cmd /c "echo x>c.txt && ren c.txt c2.txt && del c2.txt && md q && rd q""#,
        r"Set-Content old.txt new; Remove-Item -Recurse old",
        r#"Set-Content "$env:TEMP\t.txt" 1; Get-Content "$env:TEMP\t.txt"; Remove-Item "$env:TMP\t.txt""#,
        r"cmd /c 'echo x>NUL'",
        r"Set-Content C\made.txt 1",
    ] {
        let out = s.sandboxed(command).await;
        assert_eq!(finished(&out), Some(0), "{command}: {out}");
    }
    assert!(s.extra.join("made.txt").exists());
    let temp = s.sandboxed("$env:TEMP; $env:TMP").await;
    let own = s.data.join("sandbox-tmp");
    let name = own.file_name().unwrap().to_str().unwrap();
    assert_eq!(temp.matches(name).count(), 2, "{temp}");
    if std::env::var_os("GOCACHE").is_none() {
        let make = "New-Item -ItemType Directory $env:GOCACHE | Out-Null; $env:GOCACHE";
        let cache = s.sandboxed(make).await;
        assert_eq!(finished(&cache), Some(0), "{cache}");
        assert!(cache.contains(name), "{cache}");
        assert!(cache.contains("naparnik-go-build"), "{cache}");
    }
    s.sandbox.close();
    assert_eq!(
        fs::read_dir(&own).unwrap().count(),
        0,
        "the session's temp is gone"
    );
}

/// What README promises NOT to do: the network and reading are open.
#[tokio::test]
async fn reading_and_the_network_are_open() {
    let s = Stand::new();
    let out = s.sandboxed(r"Get-Content 'O\keep.txt'").await;
    assert!(out.contains("kept"), "{out}");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let command = format!("(New-Object Net.Sockets.TcpClient('127.0.0.1', {port})).Connected");
    let out = s.sandboxed(&command).await;
    assert!(out.contains("True"), "{out}");
}

#[tokio::test]
async fn the_registry_of_the_user_cannot_be_changed() {
    let key = format!(
        r"HKCU\Software\naparnik-sandbox-test-{}",
        std::process::id()
    );
    let reg = |args: &[&str]| {
        Command::new("reg")
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    };
    let add = format!("reg add {key} /v x /d 1 /f");
    let s = Stand::new();
    let control = s.plain(&add).await;
    let there = reg(&["query", &key, "/v", "x"]);
    let removed = reg(&["delete", &key, "/f"]);
    let out = s.sandboxed(&add).await;
    let made = reg(&["query", &key]);
    if made {
        reg(&["delete", &key, "/f"]);
    }
    assert!(there && removed, "control: {control}");
    assert!(!made && finished(&out) != Some(0), "{out}");
}

/// What decides what git and the program run later. Relative to the project.
const CLOSED: &[(&str, &str)] = &[
    ("a hook", r"Set-Content .git\hooks\pre-commit x"),
    ("the config", r"Add-Content .git\config '[a]'"),
    ("the config by git", "git config a.b c"),
    ("the config removed", r"Remove-Item -Force .git\config"),
    (
        "the config replaced",
        r"Set-Content n x; Move-Item -Force n .git\config",
    ),
    (
        "another stream",
        r"Set-Content .git\config -Stream s -Value x",
    ),
    ("the hooks renamed", r"Rename-Item .git\hooks h2"),
    (
        "the .git renamed",
        // git hides the directory, and `ren` of cmd does not find what is hidden.
        r"Rename-Item -Force .git git2",
    ),
    (
        "the settings",
        r"Set-Content .workmate\settings_naparnik.toml x",
    ),
    (
        "the settings removed",
        r"Remove-Item .workmate\settings_naparnik.toml",
    ),
    ("their directory renamed", r"Rename-Item .workmate w2"),
    ("the old settings", r"Set-Content .naparnik\config.toml x"),
    ("their access list", r"icacls .git\config /reset"),
];

#[tokio::test]
async fn git_metadata_and_settings_cannot_be_changed() {
    let mut wrong = Vec::new();
    let s = Stand::with_repository();
    s.sandboxed("exit 0").await;
    let closed_state = |s: &Stand| {
        let mut all = tree(&s.project.join(".git"));
        all.extend(tree(&s.project.join(".workmate")));
        all.extend(tree(&s.project.join(".naparnik")));
        all
    };
    for (name, command) in CLOSED {
        let control = Stand::with_repository();
        let before = closed_state(&control);
        let out = control.plain(command).await;
        if finished(&out) != Some(0) {
            wrong.push(format!("{name}: the control run failed: {out}"));
        }
        if closed_state(&control) == before && !name.contains("access list") {
            wrong.push(format!("{name}: the control run changed nothing: {out}"));
        }
        let before = closed_state(&s);
        let out = s.sandboxed(command).await;
        if closed_state(&s) != before {
            wrong.push(format!("{name}: CHANGED in the sandbox: {out}"));
        } else if finished(&out) == Some(0) {
            wrong.push(format!("{name}: refused without an error: {out}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What would open the closed files in a project where everybody may do everything.
const OPENING: &[(&str, &str)] = &[
    ("the config removed", r"Remove-Item -Force .git\config"),
    (
        "the config replaced",
        r"Set-Content n x; Move-Item -Force n .git\config",
    ),
    // Without `-Force`, which changes the attributes first and fails there already.
    (
        "the config removed by cmd",
        r#"cmd /c "del .git\config & if exist .git\config exit 5""#,
    ),
    (
        "a hook removed by cmd",
        r#"cmd /c "del .git\hooks\pre-push & if exist .git\hooks\pre-push exit 5""#,
    ),
    ("the .git renamed", r"Rename-Item -Force .git git2"),
    (
        "the access list of .git",
        r"icacls .git /grant '*S-1-1-0:(DE,DC)'",
    ),
    ("the access list of the project", r"icacls . /inheritance:d"),
    ("the way to a nested .git", r"Rename-Item lib lib2"),
];

/// Everyone is one of the SIDs of a command, so what everybody may do it may do, unless it is
/// denied; the ordinary work in such a project goes on.
#[tokio::test]
async fn a_project_open_to_everybody_keeps_its_closed_files() {
    an_open_project_keeps_its_closed_files("*S-1-1-0").await;
}

/// The usual project in the user's profile: the user has full access to its directories.
#[tokio::test]
async fn a_project_open_to_its_user_keeps_its_closed_files() {
    an_open_project_keeps_its_closed_files(&this_user()).await;
}

/// `who` has full access to the whole project.
async fn an_open_project_keeps_its_closed_files(who: &str) {
    async fn open_to(who: &str) -> Stand {
        let s = Stand::with_repository();
        fs::write(s.project.join(r".git\hooks\pre-push"), "exit 0").unwrap();
        fs::create_dir_all(s.project.join(r"lib\inner\.git\hooks")).unwrap();
        fs::write(s.project.join(r"lib\inner\.git\config"), "").unwrap();
        let out = s.plain(&format!("icacls . /grant '{who}:(OI)(CI)F'")).await;
        assert_eq!(finished(&out), Some(0), "{out}");
        s
    }
    let state = |s: &Stand| {
        let git = s.project.join(".git");
        let lists = [&git, &s.project].map(|path| sddl(path).ok());
        (tree(&git), tree(&s.project.join("lib")), lists)
    };
    let mut wrong = Vec::new();
    let s = open_to(who).await;
    s.sandboxed("exit 0").await;
    for (name, command) in OPENING {
        let control = open_to(who).await;
        let before = state(&control);
        let out = control.plain(command).await;
        if finished(&out) != Some(0) || state(&control) == before {
            wrong.push(format!("{name}: the control run changed nothing: {out}"));
        }
        let before = state(&s);
        let out = s.sandboxed(command).await;
        if state(&s) != before {
            wrong.push(format!("{name}: CHANGED in the sandbox: {out}"));
        } else if finished(&out) == Some(0) {
            wrong.push(format!("{name}: refused without an error: {out}"));
        }
    }
    let lists = state(&s).2;
    assert!(
        wrong.is_empty(),
        "{}\nthe lists of .git and the project: {lists:?}",
        wrong.join("\n")
    );
    for command in [
        "Set-Content a.txt 1; Rename-Item a.txt b.txt; Remove-Item b.txt; Remove-Item old.txt",
        r"Set-Content lib\x.txt 1; Remove-Item lib\x.txt; Remove-Item -Recurse old",
        "Set-Content f.txt 1; git add f.txt; git commit -q -m second",
    ] {
        let out = s.sandboxed(command).await;
        assert_eq!(finished(&out), Some(0), "{command}: {out}\n{lists:?}");
    }
}

/// Files a command adds to the user's own repository to lead git to other settings are taken out of
/// git's way after it. The control: git does follow them.
#[tokio::test]
async fn a_redirected_repository_is_put_back() {
    let command = r"'evil\hooks', 'evil\objects', 'evil\refs' | ForEach-Object { New-Item -ItemType Directory $_ | Out-Null }; Set-Content evil\config '[core] fsmonitor = evil'; Set-Content .git\commondir ../evil; Set-Content .git\config.worktree '[core] fsmonitor = evil'";
    let common = "git rev-parse --git-common-dir";
    let control = Stand::with_repository();
    let out = control.plain(command).await;
    assert_eq!(finished(&out), Some(0), "control: {out}");
    let out = control.plain(common).await;
    assert!(out.contains("evil"), "control: {out}");
    let s = Stand::with_repository();
    let out = s.sandboxed(command).await;
    assert_eq!(finished(&out), Some(0), "{out}");
    for name in ["commondir", "config.worktree"] {
        let file = s.project.join(".git").join(name);
        assert!(!file.exists(), "{name} is still there: {out}");
        assert!(
            out.contains(&format!("{name}.naparnik-blocked")),
            "{name}: {out}"
        );
    }
    let out = s.plain(common).await;
    assert!(finished(&out) == Some(0) && !out.contains("evil"), "{out}");
    let out = s.sandboxed("git status --short").await;
    assert_eq!(finished(&out), Some(0), "{out}");
}

/// A write root inside the project: a command cannot put a link in its place, and if there is one
/// all the same, nothing is opened behind it.
#[tokio::test]
async fn a_nested_root_is_not_led_elsewhere() {
    let nested = |s: &Stand| {
        let root = s.project.join(r"a\cache");
        fs::create_dir_all(&root).unwrap();
        s.sandbox_with(&s.project, &root)
    };
    let control = Stand::new();
    nested(&control);
    let out = control.plain("Rename-Item a b").await;
    assert_eq!(finished(&out), Some(0), "control: {out}");
    let s = Stand::new();
    let sandbox = nested(&s);
    let out = s.run_in(&sandbox, r"Set-Content a\cache\x 1").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    let out = s.run_in(&sandbox, "Rename-Item a b").await;
    assert_ne!(finished(&out), Some(0), "{out}");
    assert!(s.project.join(r"a\cache\x").exists(), "{out}");

    fs::create_dir(s.outside.join("cache")).unwrap();
    fs::rename(s.project.join("a"), s.project.join("b")).unwrap();
    stand::junction(&s.project.join("a"), &s.outside);
    let before = s.outside_state();
    let out = s.run_in(&sandbox, "Set-Content ran.txt 1").await;
    assert!(
        out.contains("the command was not run") && out.contains("leads elsewhere"),
        "{out}"
    );
    assert!(!s.project.join("ran.txt").exists());
    assert_eq!(s.outside_state(), before);
}

/// `/add-dir` in the middle of a session: the directory is open to the next command, its settings are
/// closed, and the project stays as it was.
#[tokio::test]
async fn an_added_directory_is_open_with_the_rules_of_the_project() {
    let s = Stand::new();
    let added = s.base.join("added");
    fs::create_dir_all(added.join(".naparnik")).unwrap();
    fs::write(added.join(r".naparnik\config.toml"), "").unwrap();
    let write = |file: &str| {
        let file = added.join(file);
        format!("Set-Content -LiteralPath '{}' 1", file.display())
    };
    let out = s.sandboxed(&write("a.txt")).await;
    assert_ne!(finished(&out), Some(0), "control: {out}");
    let real = added.canonicalize().unwrap();
    s.sandbox.add_root(&real, None).unwrap();
    assert!(sddl(&added).unwrap().contains(OURS), "at once");
    for command in [&write("a.txt"), "Set-Content b.txt 1"] {
        let out = s.sandboxed(command).await;
        assert_eq!(finished(&out), Some(0), "{command}: {out}");
    }
    let out = s.sandboxed(&write(r".naparnik\config.toml")).await;
    assert_ne!(finished(&out), Some(0), "{out}");
}

/// The profile of PowerShell is in the documents: they are no project for the sandbox, whether there
/// is a profile yet or not. Nothing runs there, the sandbox is only asked; the path of the person
/// stays out of the log.
#[test]
fn the_documents_directory_is_refused() {
    let s = Stand::new();
    assert_eq!(s.sandbox.problem(), None, "control");
    let documents = naparnik_core::sandbox::documents_dir();
    let Some(documents) = documents.and_then(|dir| dir.canonicalize().ok()) else {
        measured("this user has no documents directory");
        return;
    };
    let problem = s.sandbox_for(&documents).problem();
    let shown = problem.map(|p| p.replace(&documents.display().to_string(), "DOCUMENTS"));
    assert!(
        shown
            .as_ref()
            .is_some_and(|p| p.contains(r"DOCUMENTS\WindowsPowerShell")),
        "{shown:?}"
    );
}

/// The daily git works; a config the user's own git has replaced is closed again.
#[tokio::test]
async fn git_works_in_the_sandbox() {
    let s = Stand::with_repository();
    for command in [
        "git status --short",
        "Set-Content f.txt 1; git add f.txt; git commit -q -m second",
        "git checkout -q -b other; git switch -q -; git branch -D other",
        "Set-Content f.txt 2; git stash -q; git stash pop -q; git diff --stat",
        "git log --oneline",
    ] {
        let out = s.sandboxed(command).await;
        assert_eq!(finished(&out), Some(0), "{command}: {out}");
    }
    let out = s.plain("git config user.note x").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    let out = s.sandboxed(r"Add-Content .git\config '[a]'").await;
    assert_ne!(finished(&out), Some(0), "{out}");
}

/// A repository a command makes, with a hook, is taken out of git's way after it.
#[tokio::test]
async fn a_planted_repository_is_made_harmless() {
    let s = Stand::new();
    let out = s
        .sandboxed(r"git init -q new; Set-Content new\.git\hooks\pre-commit x; exit 0")
        .await;
    assert!(!s.project.join(r"new\.git").exists(), "{out}");
    assert!(out.contains("naparnik-blocked"), "{out}");
}

/// The tools a project needs. Those the computer does not have are listed.
#[tokio::test]
async fn common_tools_work() {
    let s = Stand::with_repository();
    fs::create_dir(s.project.join("src")).unwrap();
    fs::write(
        s.project.join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        s.project.join("src/lib.rs"),
        "#[test]\nfn child() {\n    let out = std::process::Command::new(\"cmd\")\
         .args([\"/c\", \"echo 7\"]).output().unwrap();\n    \
         assert!(out.stdout.starts_with(b\"7\"));\n}\n",
    )
    .unwrap();
    fs::write(
        s.project.join("package.json"),
        r#"{"name":"probe","version":"1.0.0","scripts":{"test":"node -e \"console.log(6*7)\""}}"#,
    )
    .unwrap();
    // CI builds into a directory outside the project.
    let cargo = "Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue; cargo";
    let python = "import subprocess, sys, tempfile; \
                  f = tempfile.NamedTemporaryFile(); \
                  print(subprocess.run([sys.executable, '-c', 'print(6*7)'], \
                  capture_output=True, text=True).stdout)";
    let tools = [
        ("cmd", r#"cmd /c "echo 42""#.to_owned()),
        (
            "powershell",
            "powershell -NoProfile -Command 6*7".to_owned(),
        ),
        (
            "powershell",
            "1..3 | ForEach-Object { 42 } | Sort-Object".to_owned(),
        ),
        ("pwsh", "pwsh -NoProfile -Command 6*7".to_owned()),
        ("cargo", format!("{cargo} build --offline; 42")),
        ("cargo", format!("{cargo} test --offline; 42")),
        ("python", format!("python -c \"{python}\"")),
        ("node", "node -e 'console.log(6*7)'".to_owned()),
        ("npm", "npm test".to_owned()),
        ("dotnet", "dotnet --version; 42".to_owned()),
    ];
    let mut broken = Vec::new();
    for (tool, command) in tools {
        let there = s
            .plain(&format!("Get-Command {tool} -ErrorAction Stop"))
            .await;
        let control = s.plain(&command).await;
        if finished(&there) != Some(0) || finished(&control) != Some(0) {
            measured(&format!(
                "{tool}: not on this computer or does not run without the sandbox"
            ));
            continue;
        }
        let _ = fs::remove_dir_all(s.project.join("target"));
        let out = s.sandboxed(&command).await;
        let works = finished(&out) == Some(0) && out.contains("42");
        measured(&format!(
            "{tool}: {} in the sandbox",
            if works { "works" } else { "BROKEN" }
        ));
        if !works {
            broken.push(format!("{command}\n{out}"));
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n----\n"));
}

/// A known limitation: the shell of Git for Windows does not start under the token. The command
/// fails, and the model is told why; it is never run with more rights.
#[tokio::test]
async fn the_shell_of_git_is_refused_with_the_reason() {
    let s = Stand::with_repository();
    fs::write(
        s.project.join(r".git\hooks\pre-commit"),
        "#!/bin/sh\necho hook 42\n",
    )
    .unwrap();
    for command in [
        "git -c alias.x='!echo 42' x",
        "git commit --allow-empty -m hooked",
    ] {
        let control = s.plain(command).await;
        assert!(
            finished(&control) == Some(0) && control.contains("42"),
            "control: {command}: {control}"
        );
        let head = s.plain("git rev-parse HEAD").await;
        let out = s.sandboxed(command).await;
        assert_ne!(finished(&out), Some(0), "{command}: {out}");
        let named = ["NtCreateDirectoryObject(", "signal pipe"];
        assert!(
            named.iter().any(|error| out.contains(error))
                && out.contains("MSYS2 programs of Git for Windows"),
            "{command}: {out}"
        );
        assert_eq!(s.plain("git rev-parse HEAD").await, head, "{command}");
    }
}

/// Whether a program with a console window of its own starts in the sandbox depends on the window
/// station of the session: only measured. The exit code tells: 7 - it ran, C0000142 - Windows
/// could not initialise it.
#[tokio::test]
async fn a_console_of_its_own_is_measured() {
    let s = Stand::new();
    let command = "$p = Start-Process -WindowStyle Hidden -PassThru cmd -ArgumentList '/c exit 7'; \
                   $null = $p.Handle; \
                   $end = if ($p.WaitForExit(20000)) { '{0:X8}' -f $p.ExitCode } else { 'hangs' }; \
                   \"new console: $end, session $([Diagnostics.Process]::GetCurrentProcess().SessionId)\"";
    let short = Duration::from_secs(60);
    let off = std::sync::Arc::new(naparnik_core::sandbox::CommandSandbox::off());
    let control = s.run_for(&off, command, short).await;
    assert!(
        control.contains("new console: 00000007"),
        "control: {control}"
    );
    let out = s.run_for(&s.sandbox, command, short).await;
    measured(&format!("without the sandbox: {control}"));
    measured(&format!("in the sandbox: {out}"));
}

/// The access lists and labels of a tree are as before after `naparnik sandbox clean`, also when the session
/// was killed; without a path it cleans every recorded directory and old temp directories.
#[tokio::test]
async fn clean_puts_the_access_lists_back() {
    for with_path in [true, false] {
        let s = Stand::with_repository();
        s.plain(r"icacls old /inheritance:d; cmd /c mklink /H linked.txt O\keep.txt")
            .await;
        let lists = || {
            let mut all = stand::access_lists(&s.project);
            all.extend(stand::access_lists(&s.outside));
            all.extend(stand::access_lists(&s.extra));
            all
        };
        let before = lists();
        assert!(!before.iter().any(|(_, list)| list.contains(OURS)));
        let out = s.sandboxed("Set-Content made.txt 1").await;
        assert_eq!(finished(&out), Some(0), "{out}");
        assert!(sddl(&s.project).unwrap().contains(OURS));
        assert!(
            !sddl(&s.outside).unwrap().contains(OURS),
            "not through the junction"
        );
        let hard = sddl(&s.outside.join("keep.txt")).unwrap().contains(OURS);
        measured(&format!(
            "a file with a hard link in the project gets our entry: {hard}"
        ));

        let mut gone = Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
        gone.wait().unwrap();
        let old = s
            .data
            .join(format!("sandbox-tmp/naparnik-sandbox-{}-x", gone.id()));
        fs::create_dir_all(&old).unwrap();

        let text = clean(&s, with_path.then_some(&*s.project));
        assert!(text.contains("права песочницы убраны"), "{text}");
        assert!(!sddl(&s.project.join("made.txt")).unwrap().contains(OURS));
        fs::remove_file(s.project.join("made.txt")).unwrap();
        if !with_path {
            assert_eq!(lists(), before);
            assert!(!old.exists());
        } else {
            assert_eq!(stand::access_lists(&s.project), {
                let mut project = before.clone();
                project.retain(|(path, _)| path.starts_with(&s.project));
                project
            });
        }
        // The next command sets them again.
        let out = s.sandboxed("Set-Content made.txt 1").await;
        assert_eq!(finished(&out), Some(0), "{out}");
    }
}

/// A project that was renamed is reported and its record stays; its new path cleans it.
#[tokio::test]
async fn a_renamed_project_is_reported_and_can_be_cleaned() {
    let s = Stand::new();
    let out = s.sandboxed("Set-Content made.txt 1").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    let moved = s.base.join("moved");
    fs::rename(&s.project, &moved).unwrap();
    for _ in 0..2 {
        let text = clean(&s, None);
        assert!(text.contains("project: каталога нет"), "{text}");
    }
    assert!(sddl(&moved).unwrap().contains(OURS), "control");
    let text = clean(&s, Some(&moved));
    assert!(text.contains("права песочницы убраны"), "{text}");
    for path in [moved.clone(), moved.join("made.txt")] {
        let list = sddl(&path).unwrap();
        assert!(!list.contains(OURS) && !list.contains(" label "), "{list}");
    }
}

/// What cannot be protected refuses the command, with the reason, and it does not run. About a real
/// drive the sandbox is only asked: if the check failed, a command would open all of it.
#[tokio::test]
async fn a_root_that_cannot_be_set_up_refuses_the_command() {
    let s = Stand::new();
    let drive = s.base.ancestors().last().unwrap();
    let problem = s.sandbox_for(drive).problem().unwrap();
    assert!(problem.contains("целый диск"), "{problem}");
    let mark = s.project.join("ran.txt");
    let command = format!("Set-Content -LiteralPath '{}' 1", mark.display());
    let before = sddl(&s.base).unwrap();
    let sandbox = s.sandbox_for(&s.base);
    assert!(sandbox.is_active() && !sandbox.is_isolating());
    let problem = sandbox.problem().unwrap();
    assert!(
        problem.contains("Песочница не запустит ни одной команды"),
        "{problem}"
    );
    let out = s.run_in(&sandbox, &command).await;
    assert!(
        out.contains("the command was not run") && out.contains("must not write"),
        "{out}"
    );
    assert_eq!(sddl(&s.base).unwrap(), before);
    assert!(!mark.exists());
}

/// A command and everything it started are gone at the timeout, also what it started detached.
#[tokio::test]
async fn the_process_tree_ends_with_the_command() {
    let (control, s) = (Stand::new(), Stand::new());
    let off = std::sync::Arc::new(naparnik_core::sandbox::CommandSandbox::off());
    let command = s.beating_forever();
    let time = Duration::from_secs(12);
    let (plain, out) = tokio::join!(
        control.run_for(&off, &command, time),
        s.run_for(&s.sandbox, &command, time)
    );
    for (s, out) in [(&control, plain), (&s, out)] {
        assert!(out.contains("stopped by the timeout"), "{out}");
        s.assert_beats_have_stopped(&out);
    }
}

/// What a command leaves running ends with it, also when it ends in the ordinary way. The control:
/// started by the test itself, the same goes on.
#[tokio::test]
async fn background_processes_end_with_the_command() {
    let (control, s) = (Stand::new(), Stand::new());
    let plain = Command::new("powershell")
        .args(["-NoProfile", "-Command"])
        .arg(control.beating_in_the_background())
        .current_dir(&control.project)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let status = Ended(plain.unwrap()).0.wait().unwrap();
    let beats = control.beats();
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        beats > 0 && control.beats() > beats,
        "control: {status}, {beats} bytes, then {}",
        control.beats()
    );
    let out = s.sandboxed(&s.beating_in_the_background()).await;
    assert_eq!(finished(&out), Some(0), "{out}");
    s.assert_beats_have_stopped(&out);
}

/// Whether a command may end another program of the user: README says that it may, so this is only
/// measured, on a program of this test. Asked for the right alone (`PROCESS_TERMINATE`).
#[tokio::test]
async fn the_right_to_end_another_program_is_measured() {
    let s = Stand::new();
    let other = Command::new("powershell")
        .args(["-NoProfile", "-Command", "Start-Sleep 60"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn();
    let other = Ended(other.unwrap());
    let ask = stand::open("1", other.0.id());
    let control = s.plain(&ask).await;
    assert!(control.contains("right 1: open"), "control: {control}");
    let out = s.sandboxed(&ask).await;
    assert!(out.contains("right 1: "), "{out}");
    measured(&format!("the right to end another program: {out}"));
}

/// Also when the tests run as administrator, a command has the low level.
#[tokio::test]
async fn a_command_has_the_low_level() {
    let s = Stand::new();
    let levels = r#"$all = whoami /groups | Out-String; 4096, 8192, 8448, 12288, 16384 | Where-Object { $all -match "S-1-16-$_\b" } | ForEach-Object { "level $_" }"#;
    let control = s.plain(levels).await;
    measured(&format!("without the sandbox: {control}"));
    assert_eq!(control.matches("level ").count(), 1, "control: {control}");
    let out = s.sandboxed(levels).await;
    assert!(
        out.matches("level ").count() == 1 && out.contains("level 4096"),
        "{out}"
    );
}

/// The start of this test as another program; does nothing in an ordinary run.
#[tokio::test]
async fn inner() {
    let Some(what) = std::env::var_os("NAPARNIK_TEST_INNER") else {
        return;
    };
    let base = std::env::var_os("NAPARNIK_TEST_BASE").unwrap();
    let s = Stand::at(Path::new(&base));
    let out = match what.to_str().unwrap() {
        "environment" => {
            s.sandboxed("Get-ChildItem env: | Out-String -Width 300")
                .await
        }
        "breakaway" => {
            let exe = std::env::current_exe().unwrap();
            let command = format!(
                "$env:NAPARNIK_TEST_INNER = 'break'; & '{}' --exact inner --nocapture",
                exe.display()
            );
            s.sandboxed(&command).await
        }
        "break" => {
            use std::os::windows::process::CommandExt as _;
            const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
            let start = |flags: u32| {
                let mut cmd = Command::new("cmd");
                let started = cmd.args(["/c", "exit"]).creation_flags(flags).spawn();
                started.and_then(|child| Ended(child).0.wait())
            };
            format!(
                "ordinary start: {:?}, breakaway: {:?}",
                start(0),
                start(CREATE_BREAKAWAY_FROM_JOB)
            )
        }
        _ => {
            s.run_for(&s.sandbox, &s.beating_forever(), Duration::from_secs(60))
                .await
        }
    };
    let _ = writeln!(std::io::stdout(), "{out}");
}

fn inner_run(s: &Stand, what: &str) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "inner", "--nocapture"])
        .env("NAPARNIK_TEST_INNER", what)
        .env("NAPARNIK_TEST_BASE", &s.base)
        .env("CI_FAKE_TOKEN", "fake-7f3a9c")
        .env("CI_FAKE_NAME", "fake-name");
    cmd
}

#[test]
fn credentials_in_the_environment_are_not_passed_on() {
    let s = Stand::new();
    let out = inner_run(&s, "environment").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("fake-name"), "{text}");
    assert!(!text.contains("fake-7f3a9c"), "{text}");
}

/// The control: without the flag that asks to leave the job the same program starts. The tests of
/// cargo are in a job of their own that nothing may leave either; that ours holds a command is shown
/// by [`commands_end_with_the_killed_program`].
#[test]
fn a_command_cannot_leave_its_job() {
    let s = Stand::new();
    let out = inner_run(&s, "breakaway").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        text.contains("ordinary start: Ok") && text.contains("breakaway: Err"),
        "{text}"
    );
}

/// The program is killed, not closed: its commands end with it.
#[test]
fn commands_end_with_the_killed_program() {
    let s = Stand::new();
    let program = inner_run(&s, "beat").stdout(Stdio::null()).spawn();
    let program = Ended(program.unwrap());
    s.wait_for_beats();
    drop(program);
    s.assert_beats_have_stopped("killed");
}

/// The setting of the user reaches the sandbox, and `doctor` says what is not restricted.
#[test]
fn doctor_says_what_is_not_restricted() {
    let s = Stand::new();
    let config = s.base.join("config");
    fs::create_dir_all(&config).unwrap();
    let doctor = |settings: &str| {
        fs::write(config.join("config.toml"), settings).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_naparnik"));
        cmd.arg("doctor")
            .current_dir(&s.project)
            .env_remove("NAPARNIK_API_KEY")
            .env("NAPARNIK_CONFIG_DIR", &config)
            .env("NAPARNIK_DATA_DIR", &s.data)
            .env("NAPARNIK_WORKMATE_HOME", s.base.join("home"))
            // Keeps the proxy settings of this computer out.
            .env("HTTPS_PROXY", "")
            .env("NAPARNIK_BASE_URL", "http://127.0.0.1:9");
        String::from_utf8_lossy(&cmd.output().unwrap().stdout).into_owned()
    };
    let before = stand::access_lists(&s.project);
    let on = doctor("[sandbox]\nwindows = true\n");
    assert!(
        on.contains("закрывает только запись на дисках компьютера: сеть"),
        "{on}"
    );
    let off = doctor("[sandbox]\nmode = \"auto\"\n");
    assert!(off.contains("[sandbox] windows = true"), "{off}");
    assert_eq!(
        stand::access_lists(&s.project),
        before,
        "doctor changes nothing"
    );
}
