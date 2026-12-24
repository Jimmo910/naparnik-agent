//! Opens the address of a sign-in in the user's browser with the system's own program, named by an
//! absolute path (no search in `PATH` or the project). In a remote session, and where there is no
//! screen, nothing is started: the address is printed anyway.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use naparnik_core::config::{EnvSource, SystemEnv};
use naparnik_core::tool::SCRUBBED_ENV;

use crate::clipboard::{HERE, System, UNIX_DIRS, is_set};

/// The program that opens an address, with its arguments before the address.
type Way = (PathBuf, &'static [&'static str]);

fn way(system: System, env: &dyn EnvSource, exists: &dyn Fn(&Path) -> bool) -> Option<Way> {
    if is_set(env, "SSH_CONNECTION") || is_set(env, "SSH_TTY") {
        return None;
    }
    let candidates: Vec<Way> = match system {
        System::Mac => vec![("/usr/bin/open".into(), &[])],
        System::Windows => {
            let root = env.var("SystemRoot").map(PathBuf::from);
            let program = root.map(|root| root.join("System32").join("rundll32.exe"));
            // Not `cmd /c start`: that would read `&` in the address as the end of the command.
            let args: &[&str] = &["url.dll,FileProtocolHandler"];
            program.into_iter().map(|p| (p, args)).collect()
        }
        System::Other if is_set(env, "WAYLAND_DISPLAY") || is_set(env, "DISPLAY") => UNIX_DIRS
            .iter()
            .map(|dir| (Path::new(dir).join("xdg-open"), &[][..]))
            .collect(),
        System::Other => Vec::new(),
    };
    candidates
        .into_iter()
        .find(|(program, _)| program.is_absolute() && exists(program))
}

/// Opens `address`, only ever one of a sign-in the user has just asked for; `false`: nothing was
/// started. The browser is not a part of naparnik: it stays when naparnik ends.
pub(crate) fn open(address: &str) -> bool {
    if !address.starts_with("https://") && !address.starts_with("http://") {
        return false;
    }
    let Some((program, args)) = way(HERE, &SystemEnv, &|path| path.is_file()) else {
        return false;
    };
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .arg(address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for name in SCRUBBED_ENV {
        command.env_remove(name);
    }
    // Ctrl+C in the terminal is not for the browser.
    #[cfg(unix)]
    command.process_group(0);
    command.spawn().is_ok()
}

#[cfg(all(test, unix))]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn each_system_has_its_program_and_a_remote_session_none() {
        let program = |system, pairs: &[(&str, &str)]| {
            let owned = |(name, value): &(&str, &str)| ((*name).to_owned(), (*value).to_owned());
            let env: HashMap<String, String> = pairs.iter().map(owned).collect();
            way(system, &env, &|_| true).map(|(program, _)| program.display().to_string())
        };
        let windows = ("SystemRoot", "/windows");
        let screen = ("DISPLAY", ":0");
        assert_eq!(program(System::Mac, &[]).as_deref(), Some("/usr/bin/open"));
        assert_eq!(
            program(System::Windows, &[windows]).as_deref(),
            Some("/windows/System32/rundll32.exe")
        );
        assert_eq!(program(System::Windows, &[("SystemRoot", "windows")]), None);
        assert_eq!(
            program(System::Other, &[screen]).as_deref(),
            Some("/usr/bin/xdg-open")
        );
        assert_eq!(program(System::Other, &[]), None);
        for system in [System::Mac, System::Windows, System::Other] {
            let remote = ("SSH_CONNECTION", "192.0.2.1 1 192.0.2.2 22");
            assert_eq!(program(system, &[remote, windows, screen]), None);
        }
        assert!(!open("file:///etc/passwd"));
        assert!(!open("-a Calculator"));
    }
}
