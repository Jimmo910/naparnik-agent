//! The integrity labels the low level of the commands takes, for real: they come with the first command,
//! what is closed does not get the low one, and `naparnik sandbox clean` takes them away. The right to set
//! them is not among those a user usually has in his own directories, so it is added for a moment.
//! Everything happens in directories of these tests.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "windows_sandbox/stand.rs"]
mod stand;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use naparnik_winsandbox::sddl;
use stand::{Stand, access_lists, clean, finished, this_user};

const OURS: &str = "S-1-5-21-1851879521-1919838571-";
const LOW: Option<&str> = Some("0x1000");
const MEDIUM: Option<&str> = Some("0x2000");

/// The level of the label in force on `path`; `None`: it has no label.
fn level(path: &Path) -> Option<String> {
    let list = sddl(path).unwrap();
    let label = list.split(" label ").nth(1)?;
    label.split(' ').next().map(str::to_owned)
}

/// An entry that lets somebody change the owner and nothing else, inherited or not.
fn has_added_right(list: &str) -> bool {
    let mut entries = list.split('(');
    entries.any(|entry| entry.starts_with("A;") && entry.contains(";WO;"))
}

fn icacls(path: &Path, args: &[&str]) {
    let out = Command::new("icacls").arg(path).args(args).output();
    let out = out.unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
}

/// Everything commands may write to.
fn lists(s: &Stand) -> Vec<(PathBuf, String)> {
    let mut all = access_lists(&s.project);
    all.extend(access_lists(&s.extra));
    all
}

/// What commands may change has the low label and nothing outside has one.
fn assert_open_is_low(s: &Stand) {
    for file in [
        "old.txt",
        r"old\deep\x.txt",
        "made.txt",
        r"dir\x",
        "by-hand.txt",
        ".git",
    ] {
        assert_eq!(level(&s.project.join(file)).as_deref(), LOW, "{file}");
    }
    for root in [&s.project, &s.extra] {
        assert_eq!(level(root).as_deref(), LOW, "{root:?}");
    }
    assert_eq!(level(&s.outside.join("keep.txt")), None);
}

/// `hooks` has its own label and may have the inherited low one too: what lies in it, and what the user makes
/// there later, must get its own.
fn assert_closed_is_medium(s: &Stand) {
    for file in [
        r".git\hooks",
        r".git\hooks\old",
        r".git\hooks\by-hand",
        r".git\config",
        r".workmate\settings_naparnik.toml",
    ] {
        let path = s.project.join(file);
        let list = sddl(&path).unwrap();
        assert_eq!(level(&path).as_deref(), MEDIUM, "{file}: {list}");
    }
}

fn assert_no_right_is_left(s: &Stand) {
    for (path, list) in lists(s) {
        assert!(!has_added_right(&list), "{path:?}: {list}");
    }
}

fn assert_nothing_is_ours(s: &Stand) {
    for (path, list) in lists(s) {
        let is_clean = !list.contains(OURS) && !list.contains(" label ");
        assert!(is_clean && !has_added_right(&list), "{path:?}: {list}");
    }
}

#[tokio::test]
async fn labels_come_with_a_command_and_go_with_clean() {
    let s = Stand::with_repository();
    fs::write(s.project.join(r".git\hooks\old"), "").unwrap();
    let before = lists(&s);
    let make =
        r"Set-Content made.txt 1; New-Item -ItemType Directory dir | Out-Null; Set-Content dir\x 1";
    for _ in 0..2 {
        let out = s.sandboxed(make).await;
        assert_eq!(finished(&out), Some(0), "{out}");
        for file in ["by-hand.txt", r".git\hooks\by-hand"] {
            fs::write(s.project.join(file), "").unwrap();
        }
        assert_open_is_low(&s);
        assert_closed_is_medium(&s);
        assert_no_right_is_left(&s);

        clean(&s, None);
        assert_nothing_is_ours(&s);
        for file in ["made.txt", "by-hand.txt", r"dir\x", r".git\hooks\by-hand"] {
            fs::remove_file(s.project.join(file)).unwrap();
        }
        fs::remove_dir(s.project.join("dir")).unwrap();
        assert_eq!(lists(&s), before);
    }
}

/// Labels the user has set himself are there again after `clean`, also when ours stood in their place.
#[tokio::test]
async fn labels_of_the_user_come_back() {
    let s = Stand::new();
    let who = this_user();
    for dir in [&s.project, &s.extra] {
        icacls(dir, &["/grant", &format!("{who}:(OI)(CI)F")]);
    }
    icacls(&s.project, &["/setintegritylevel", "(OI)(CI)M"]);
    icacls(&s.project.join("old.txt"), &["/setintegritylevel", "L"]);
    icacls(&s.extra, &["/setintegritylevel", "(OI)(CI)L"]);
    // From here on the user has no right to set a label in the project.
    icacls(&s.project, &["/remove:g", &who]);
    let same = ["/setintegritylevel", "(OI)(CI)M"];
    let refused = Command::new("icacls").arg(&s.project).args(same).output();
    let refused = refused.unwrap();
    assert!(!refused.status.success(), "control: {refused:?}");
    let before = lists(&s);
    assert_eq!(level(&s.project).as_deref(), MEDIUM, "control");
    for command in ["Set-Content made.txt 1", r"Set-Content C\made.txt 1"] {
        let out = s.sandboxed(command).await;
        assert_eq!(finished(&out), Some(0), "{command}: {out}");
    }
    assert_eq!(level(&s.project).as_deref(), LOW);
    clean(&s, None);
    for dir in [&s.project, &s.extra] {
        fs::remove_file(dir.join("made.txt")).unwrap();
    }
    assert_eq!(lists(&s), before);
}

/// Without the right to set the label, and without a way to add it, no command runs.
#[tokio::test]
async fn a_project_that_cannot_be_labelled_refuses_the_command() {
    let s = Stand::with_repository();
    icacls(&s.project, &["/deny", &format!("{}:(WO)", this_user())]);
    let before = lists(&s);
    for _ in 0..2 {
        let out = s.sandboxed("Set-Content ran.txt 1").await;
        assert!(
            out.contains("the command was not run") && out.contains("integrity label"),
            "{out}"
        );
        assert!(!s.project.join("ran.txt").exists());
        assert_eq!(level(&s.project), None);
    }
    clean(&s, None);
    assert_eq!(lists(&s), before);
}

/// A file moved here from elsewhere on the same drive keeps its access list and has no label: a command
/// cannot change it until the rights are handed out anew.
#[tokio::test]
async fn a_file_moved_here_is_closed_until_the_rights_are_set_anew() {
    let s = Stand::new();
    let out = s.sandboxed("exit 0").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    let came = s.project.join("came.txt");
    fs::rename(s.outside.join("keep.txt"), &came).unwrap();
    let write = "Set-Content came.txt new";
    let out = s.sandboxed(write).await;
    assert_ne!(finished(&out), Some(0), "{out}");
    assert_eq!(fs::read_to_string(&came).unwrap(), "kept");
    clean(&s, None);
    let out = s.sandboxed(write).await;
    assert_eq!(finished(&out), Some(0), "{out}");
}

/// git puts a new file in the place of its config: outside the sandbox that takes the medium label away
/// (README), and the next command puts it back before it starts.
#[tokio::test]
async fn a_replaced_config_is_closed_again_by_the_next_command() {
    let s = Stand::with_repository();
    let config = s.project.join(r".git\config");
    let out = s.sandboxed("exit 0").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    assert_eq!(level(&config).as_deref(), MEDIUM);
    let out = s.plain("git config user.name Other").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    assert_eq!(level(&config).as_deref(), LOW, "README says so");
    let text = fs::read_to_string(&config).unwrap();
    let out = s.sandboxed(r"Add-Content .git\config x").await;
    assert_ne!(finished(&out), Some(0), "{out}");
    assert_eq!(level(&config).as_deref(), MEDIUM);
    assert_eq!(fs::read_to_string(&config).unwrap(), text);
}

/// A file outside with a hard link in the project gets the entries and the label too. When the link is gone
/// before the project is cleaned, they stay on the file, and `clean` finds them where it lies.
#[tokio::test]
async fn a_file_whose_link_in_the_project_is_gone_can_be_cleaned() {
    let s = Stand::new();
    let (file, link) = (s.outside.join("keep.txt"), s.project.join("linked.txt"));
    let before = access_lists(&s.outside);
    fs::hard_link(&file, &link).unwrap();
    let out = s.sandboxed("exit 0").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    fs::remove_file(&link).unwrap();
    clean(&s, None);
    let left = sddl(&file).unwrap();
    assert!(left.contains(OURS), "control: {left}");
    assert_eq!(level(&file).as_deref(), LOW, "control: {left}");
    let text = clean(&s, Some(&s.outside));
    assert!(text.contains("права песочницы убраны"), "{text}");
    assert_eq!(access_lists(&s.outside), before);
}

/// README warns about it: Windows starts a program from a file with the low label at the low level, also
/// for the user himself.
#[tokio::test]
async fn a_program_in_the_project_runs_at_the_low_level_until_clean() {
    let s = Stand::new();
    let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    fs::copy(cmd, s.project.join("tool.exe")).unwrap();
    let is_low = async || {
        let out = s.plain(r".\tool.exe /d /c whoami /groups").await;
        assert!(out.contains("S-1-16-"), "{out}");
        out.contains("S-1-16-4096")
    };
    assert!(!is_low().await, "control");
    let out = s.sandboxed("exit 0").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    assert!(is_low().await);
    clean(&s, None);
    assert!(!is_low().await);
}
