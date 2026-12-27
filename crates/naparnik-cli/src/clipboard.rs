//! The text the user selected with the mouse, put on the clipboard with the system's own program:
//! the text goes to its stdin, never into an argument, and the program is named by an absolute path
//! (no search in `PATH` or the project). In a remote session the system's clipboard is not the
//! user's, and a system may have none: then the terminal is asked (OSC 52, by the TUI).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use naparnik_core::config::EnvSource;
use naparnik_core::tool::SCRUBBED_ENV;
use naparnik_tui::host::Copied;
use tokio::io::AsyncWriteExt as _;

use crate::text;

mod picture;
pub(crate) use picture::picture;

/// A program that has not taken the text by then is killed.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Longer texts are cut or dropped by terminals (the limit of xterm and others for a sequence is
/// 100 000 bytes, base64 makes 4 of 3).
const TERMINAL_LIMIT: usize = 74_000;
/// Where Linux and the BSDs keep programs.
pub(crate) const UNIX_DIRS: [&str; 4] = [
    "/usr/bin",
    "/usr/local/bin",
    "/bin",
    "/run/current-system/sw/bin",
];
/// `clip.exe` guesses the encoding of its input; this reads UTF-8.
const WINDOWS_SCRIPT: &str = "$in = New-Object IO.StreamReader([Console]::OpenStandardInput(), \
     [Text.Encoding]::UTF8); Set-Clipboard -Value $in.ReadToEnd()";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum System {
    Mac,
    Windows,
    Other,
}

pub(crate) const HERE: System = if cfg!(target_os = "macos") {
    System::Mac
} else if cfg!(windows) {
    System::Windows
} else {
    System::Other
};

/// A program that puts its stdin on the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Way {
    program: PathBuf,
    args: &'static [&'static str],
}

pub(crate) fn is_set(env: &dyn EnvSource, name: &str) -> bool {
    env.var(name).is_some_and(|value| !value.is_empty())
}

/// The programs to try, in order; none in a remote session.
fn ways(system: System, env: &dyn EnvSource, exists: &dyn Fn(&Path) -> bool) -> Vec<Way> {
    if is_set(env, "SSH_CONNECTION") || is_set(env, "SSH_TTY") {
        return Vec::new();
    }
    let candidates: Vec<Way> = match system {
        System::Mac => vec![Way {
            program: "/usr/bin/pbcopy".into(),
            args: &[],
        }],
        System::Windows => env
            .var("SystemRoot")
            .map(|root| Way {
                program: PathBuf::from(root)
                    .join("System32")
                    .join("WindowsPowerShell")
                    .join("v1.0")
                    .join("powershell.exe"),
                args: &["-NoProfile", "-NonInteractive", "-Command", WINDOWS_SCRIPT],
            })
            .into_iter()
            .collect(),
        System::Other => {
            let wayland: &[(&str, &[&str])] = &[("wl-copy", &["--type", "text/plain"])];
            let x11: &[(&str, &[&str])] = &[
                ("xclip", &["-selection", "clipboard", "-in"]),
                ("xsel", &["--clipboard", "--input"]),
            ];
            [("WAYLAND_DISPLAY", wayland), ("DISPLAY", x11)]
                .into_iter()
                .filter(|(display, _)| is_set(env, display))
                .flat_map(|(_, programs)| programs)
                .flat_map(|(name, args)| {
                    UNIX_DIRS.iter().map(move |dir| Way {
                        program: Path::new(dir).join(name),
                        args,
                    })
                })
                .collect()
        }
    };
    candidates
        .into_iter()
        .filter(|way| way.program.is_absolute() && exists(&way.program))
        .collect()
}

/// Whether the program took the text.
async fn run(way: &Way, text: &str) -> bool {
    let mut command = tokio::process::Command::new(&way.program);
    command
        .args(way.args)
        // pbcopy reads its input in the encoding of the locale, which may be unset.
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for name in SCRUBBED_ENV {
        command.env_remove(name);
    }
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: PowerShell gets a console of its own and leaves the TUI's alone.
        command.creation_flags(0x0800_0000);
    }
    let copy = async {
        let mut child = command.spawn().ok()?;
        let mut stdin = child.stdin.take()?;
        stdin.write_all(text.as_bytes()).await.ok()?;
        stdin.shutdown().await.ok()?;
        drop(stdin);
        child.wait().await.ok().filter(|status| status.success())
    };
    matches!(tokio::time::timeout(TIMEOUT, copy).await, Ok(Some(_)))
}

/// What is left when no program took the text.
fn by_terminal(env: &dyn EnvSource, text: String) -> Copied {
    if matches!(env.var("TERM").as_deref(), Some("linux" | "dumb")) {
        Copied::Failed(text::NO_CLIPBOARD.to_owned())
    } else if text.len() > TERMINAL_LIMIT {
        Copied::Failed(text::TOO_LONG_FOR_TERMINAL.to_owned())
    } else {
        Copied::ByTerminal(text)
    }
}

async fn copy_with(ways: &[Way], env: &(dyn EnvSource + Sync), text: String) -> Copied {
    for way in ways {
        if run(way, &text).await {
            return Copied::Done;
        }
    }
    by_terminal(env, text)
}

/// Copies `text`; only ever called for a selection of the user.
pub(crate) async fn copy(env: &(dyn EnvSource + Sync), text: String) -> Copied {
    let ways = ways(HERE, env, &|path| path.is_file());
    copy_with(&ways, env, text).await
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        let owned = |(name, value): &(&str, &str)| ((*name).to_owned(), (*value).to_owned());
        pairs.iter().map(owned).collect()
    }

    fn programs(system: System, pairs: &[(&str, &str)], there: &[&str]) -> Vec<String> {
        let exists = |path: &Path| there.iter().any(|name| path.ends_with(name));
        ways(system, &env(pairs), &exists)
            .iter()
            .map(|way| {
                way.program
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn each_system_has_its_program_and_a_remote_session_none() {
        let all = ["pbcopy", "powershell.exe", "wl-copy", "xclip", "xsel"];
        let windows = [("SystemRoot", "/windows")];
        assert_eq!(programs(System::Mac, &[], &all), ["pbcopy"]);
        assert_eq!(
            programs(System::Windows, &windows, &all),
            ["powershell.exe"]
        );
        assert!(programs(System::Windows, &[("SystemRoot", "windows")], &all).is_empty());
        let wayland = ("WAYLAND_DISPLAY", "wayland-0");
        let x11 = ("DISPLAY", ":0");
        let found = programs(System::Other, &[wayland, x11], &all);
        assert_eq!(found.first().map(String::as_str), Some("wl-copy"));
        assert!(found.iter().any(|name| name == "xsel"), "{found:?}");
        let found = programs(System::Other, &[x11], &["bin/xsel"]);
        assert!(!found.is_empty() && found.iter().all(|name| name == "xsel"));
        assert!(programs(System::Other, &[], &all).is_empty());
        for system in [System::Mac, System::Windows, System::Other] {
            let remote = ("SSH_CONNECTION", "192.0.2.1 1 192.0.2.2 22");
            assert!(programs(system, &[remote, x11, windows[0]], &all).is_empty());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_text_goes_to_stdin_whole_and_a_failing_program_leaves_it_to_the_next() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let script = |name: &str, body: &str| {
            let program = dir.path().join(name);
            std::fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&program, mode).unwrap();
            Way { program, args: &[] }
        };
        let broken = script("broken", "cat > /dev/null; exit 1");
        let fake = script("fake", "cat > \"$0.out\"; echo \"$#\" > \"$0.args\"");
        let missing = Way {
            program: dir.path().join("missing"),
            args: &[],
        };
        let text = "  Процедура\n\tпривет 界 \u{2764}\u{fe0f}".to_owned();
        let none = env(&[]);
        let all = [missing.clone(), broken.clone(), fake.clone()];
        assert_eq!(copy_with(&all, &none, text.clone()).await, Copied::Done);
        let got = std::fs::read_to_string(dir.path().join("fake.out")).unwrap();
        assert_eq!(got, text);
        let args = std::fs::read_to_string(dir.path().join("fake.args")).unwrap();
        assert_eq!(args.trim(), "0");
        assert_eq!(
            copy_with(&[missing, broken], &none, text.clone()).await,
            Copied::ByTerminal(text)
        );
    }

    #[tokio::test]
    async fn when_nothing_can_take_the_text_it_says_so() {
        let failed = |copied| matches!(copied, Copied::Failed(_));
        let console = env(&[("TERM", "linux")]);
        assert!(failed(copy_with(&[], &console, "x".into()).await));
        let long = "x".repeat(TERMINAL_LIMIT + 1);
        let xterm = env(&[("TERM", "xterm-256color")]);
        assert!(failed(copy_with(&[], &xterm, long).await));
        assert_eq!(
            copy_with(&[], &xterm, "x".into()).await,
            Copied::ByTerminal("x".into())
        );
    }

    /// The real script with `Set-Clipboard` replaced: the clipboard of the machine is not touched.
    #[cfg(windows)]
    #[test]
    fn the_windows_script_reads_utf8() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out.txt");
        let root = std::env::var("SystemRoot").unwrap();
        let script = format!(
            "function Set-Clipboard([string]$Value) {{ [IO.File]::WriteAllText($env:OUT, $Value) }}; \
             {WINDOWS_SCRIPT}"
        );
        let mut child = std::process::Command::new(
            Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        )
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .env("OUT", &out)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
        let text = "Процедура\r\n  привет 界 \u{2764}\u{fe0f}";
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(text.as_bytes()).unwrap();
        drop(stdin);
        assert!(child.wait().unwrap().success());
        assert_eq!(std::fs::read_to_string(out).unwrap(), text);
    }
}
