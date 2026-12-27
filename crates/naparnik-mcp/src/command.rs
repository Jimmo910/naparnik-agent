//! Finding the program of a stdio server. On Windows a bare `command = "npx"` is `npx.cmd`, and
//! Windows itself only appends `.exe` when it starts a process, so the program is looked up the
//! way a shell does it with [`resolve_windows_command`] (shared with the checks after edits).

use std::path::{Path, PathBuf};

use naparnik_core::winpath::resolve_windows_command;

/// The program to start for a stdio server. A relative command with a directory
/// (`bin/server`, `.\run.cmd`) is taken against `cwd`, the directory the child starts in (on
/// every OS: which directory a relative program path means after a change of directory is
/// platform-specific). Then on Windows it is looked up with [`resolve_windows_command`] (`PATH`
/// of the child's configured `env` if it sets one, else of this process); elsewhere it is used
/// as is.
pub(crate) fn program(command: &str, child_path: Option<&str>, cwd: &Path) -> PathBuf {
    let joined;
    let command = if has_directory(command) && Path::new(command).is_relative() {
        joined = cwd.join(command);
        match joined.to_str() {
            Some(text) => text,
            // Not UTF-8: no lookup; started as is and the error names it.
            None => return joined,
        }
    } else {
        command
    };
    if cfg!(windows) {
        let process_path = std::env::var("PATH").ok();
        let pathext = std::env::var("PATHEXT").ok();
        let path = child_path.or(process_path.as_deref());
        if let Some(found) = resolve_windows_command(command, path, pathext.as_deref(), &|p| {
            cwd.join(p).is_file()
        }) {
            return cwd.join(found);
        }
    }
    PathBuf::from(command)
}

/// Whether `command` names a directory (and is not looked up in `PATH`).
fn has_directory(command: &str) -> bool {
    if cfg!(windows) {
        command.contains(['/', '\\'])
    } else {
        command.contains('/')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn relative_path_entries_start_in_the_server_directory() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let local = cwd.join("node_modules").join(".bin");
        let other = cwd.join("other");
        for bin in [&local, &other] {
            std::fs::create_dir_all(bin).unwrap();
            std::fs::write(bin.join("example-server.cmd"), "").unwrap();
        }
        let path = format!(r"node_modules\.bin;{}", other.display());
        let found = program("example-server", Some(&path), cwd);
        assert_eq!(found.parent(), Some(local.as_path()));
    }

    #[test]
    fn elsewhere_the_command_is_started_as_written() {
        let cwd = std::env::temp_dir().join("project");
        if !cfg!(windows) {
            assert_eq!(program("npx", Some("/usr/bin"), &cwd), PathBuf::from("npx"));
            assert_eq!(
                program("/opt/its/server", None, &cwd),
                PathBuf::from("/opt/its/server")
            );
        }
    }

    /// A relative command with a directory is resolved against the server's own `cwd` (the
    /// directory the child starts in), not the directory of this process, on every OS.
    #[test]
    fn a_relative_command_with_a_directory_is_resolved_against_the_server_cwd() {
        let cwd = std::env::temp_dir().join("project").join("tools");
        assert_eq!(program("bin/its-mcp", None, &cwd), cwd.join("bin/its-mcp"));
        assert_eq!(program("./run", None, &cwd), cwd.join("./run"));
    }
}
