//! Finding a program on Windows the way a shell does: a bare `npx` or `eslint` is `npx.cmd` /
//! `eslint.cmd` there, and Windows itself only appends `.exe` when it starts a process. Shared by
//! the checks after edits (`naparnik-tools`) and the stdio MCP servers (`naparnik-mcp`); a pure
//! function, so it is tested on every OS.

use std::path::{Path, PathBuf};

/// `PATHEXT` when the variable is not set.
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// The program to start for `command` on Windows. `path` and `pathext` are the values of `PATH`
/// and `PATHEXT` (`;`-separated), `is_file` tells whether a candidate exists.
///
/// - A command with an extension listed in `PATHEXT` (`npx.cmd`, `node.EXE`) is used as written
///   when it names a directory, otherwise it is looked up in `PATH` as is.
/// - Otherwise each extension of `PATHEXT` is appended in order, directory by directory of `PATH`
///   (for a command with a directory: in that directory only). The extensionless file is never
///   taken: next to `npx.cmd` npm also installs `npx`, a shell script Windows cannot start.
/// - Nothing found: `None` (the command is started as written and the error names it).
pub fn resolve_windows_command(
    command: &str,
    path: Option<&str>,
    pathext: Option<&str>,
    is_file: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let extensions: Vec<&str> = pathext
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(DEFAULT_PATHEXT)
        .split(';')
        .map(str::trim)
        .filter(|ext| ext.starts_with('.') && ext.len() > 1)
        .collect();
    let has_listed_extension = Path::new(command)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| {
            extensions
                .iter()
                .any(|listed| listed[1..].eq_ignore_ascii_case(ext))
        });
    let candidates = |dir: Option<&Path>| -> Vec<PathBuf> {
        let base = match dir {
            Some(dir) => dir.join(command),
            None => PathBuf::from(command),
        };
        if has_listed_extension {
            return vec![base];
        }
        extensions
            .iter()
            .map(|ext| {
                let mut name = base.clone().into_os_string();
                name.push(ext);
                PathBuf::from(name)
            })
            .collect()
    };
    let has_dir = command.contains(['/', '\\']) || command.contains(':');
    if has_dir {
        return candidates(None).into_iter().find(|c| is_file(c));
    }
    path.unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .flat_map(|dir| candidates(Some(Path::new(dir.trim_matches('"')))))
        .find(|candidate| is_file(candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows file names ignore case: candidates and results are compared in lower case.
    fn lower(path: &Path) -> String {
        path.to_string_lossy().to_lowercase()
    }

    fn resolve(
        command: &str,
        path: Option<&str>,
        pathext: Option<&str>,
        files: &[PathBuf],
    ) -> Option<String> {
        let files: Vec<String> = files.iter().map(|f| lower(f)).collect();
        resolve_windows_command(command, path, pathext, &|p| files.contains(&lower(p)))
            .map(|found| lower(&found))
    }

    #[test]
    fn a_bare_command_is_found_through_path_and_pathext() {
        let nodejs = Path::new(r"C:\Program Files\nodejs");
        let system = Path::new(r"C:\Windows\System32");
        let files = [
            nodejs.join("npx"),
            nodejs.join("npx.cmd"),
            nodejs.join("node.exe"),
            system.join("where.exe"),
            system.join("tool.vbs"),
        ];
        let path = Some(r"C:\Windows\System32;C:\Program Files\nodejs;");
        let find = |command: &str, pathext: Option<&str>| resolve(command, path, pathext, &files);
        let at = |dir: &Path, name: &str| Some(lower(&dir.join(name)));
        // The extensionless `npx` next to it (a shell script) is never taken.
        assert_eq!(find("npx", None), at(nodejs, "npx.cmd"));
        assert_eq!(find("node", None), at(nodejs, "node.exe"));
        assert_eq!(find("where", None), at(system, "where.exe"));
        // A listed extension (any case) is looked up as written.
        assert_eq!(find("npx.cmd", None), at(nodejs, "npx.cmd"));
        assert_eq!(find("NPX.Cmd", None), at(nodejs, "npx.cmd"));
        // An extension that is not listed gets one appended.
        assert_eq!(find("npx.cmd", Some(".EXE")), None);
        // Only the listed extensions are tried.
        assert_eq!(find("npx", Some(".EXE")), None);
        assert_eq!(find("tool", None), None);
        assert_eq!(find("tool", Some(".EXE;.VBS")), at(system, "tool.vbs"));
        assert_eq!(find("missing", None), None);
        // An empty PATHEXT means the default list; no PATH finds nothing.
        assert_eq!(find("npx", Some(" ")), at(nodejs, "npx.cmd"));
        assert_eq!(resolve("npx", None, None, &files), None);
    }

    #[test]
    fn a_command_with_a_directory_is_not_looked_up_in_path() {
        let elsewhere = Path::new(r"C:\elsewhere");
        let files = [
            PathBuf::from(r"D:\tools\its-mcp.bat"),
            PathBuf::from(r"D:\tools\run.exe"),
            elsewhere.join("other.exe"),
        ];
        let find = |command: &str| resolve(command, Some(r"C:\elsewhere"), None, &files);
        assert_eq!(
            find(r"D:\tools\its-mcp"),
            Some(r"d:\tools\its-mcp.bat".to_owned())
        );
        assert_eq!(
            find(r"D:\tools\run.exe"),
            Some(r"d:\tools\run.exe".to_owned())
        );
        assert_eq!(find(r"D:\tools\other"), None);
        assert_eq!(find("other"), Some(lower(&elsewhere.join("other.exe"))));
    }
}
