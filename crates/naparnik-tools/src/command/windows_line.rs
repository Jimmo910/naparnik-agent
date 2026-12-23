//! The command line of a program on Windows, where a process gets one string and splits it itself.
//! No Windows call here, so it is tested on every OS.

use std::io;
use std::path::{Path, PathBuf};

/// What to start.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Started {
    pub(super) program: PathBuf,
    /// The program's name and its arguments, quoted.
    pub(super) line: String,
}

/// `path` without the `\\?\` that `canonicalize` puts before `C:\...`: many programs do not take
/// it. Paths too long without it keep it.
pub(super) fn user_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(plain) if plain.get(1..3) == Some(r":\") && plain.len() < 260 => plain.into(),
        _ => path.to_path_buf(),
    }
}

/// `arg` in quotes, as the C library and .NET take them apart: backslashes before a quote are
/// doubled, a quote gets one before it.
fn quoted(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        let before = if c == '"' {
            backslashes * 2 + 1
        } else {
            backslashes
        };
        out.extend(std::iter::repeat_n('\\', before));
        out.push(c);
        backslashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// How to start `program` (an existing file) with `args`. A batch file (`npm.cmd`) goes through
/// the `cmd.exe` in `system_root`, which would read quotes, percent signs and line ends in an
/// argument as its own: such an argument is refused.
pub(super) fn started(program: &Path, args: &[String], system_root: &Path) -> io::Result<Started> {
    let program = user_path(program);
    let name = program.to_string_lossy().into_owned();
    let line = std::iter::once(quoted(&name))
        .chain(args.iter().map(|arg| quoted(arg)))
        .collect::<Vec<_>>()
        .join(" ");
    let is_batch = program
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
    if !is_batch {
        return Ok(Started { program, line });
    }
    let read_by_cmd = |text: &str| text.contains(['"', '%', '\r', '\n']);
    if read_by_cmd(&name) || args.iter().any(|arg| read_by_cmd(arg)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            super::model_text::BATCH_ARGUMENT,
        ));
    }
    Ok(Started {
        program: system_root.join("System32").join("cmd.exe"),
        line: format!("cmd.exe /e:ON /v:OFF /d /c \"{line}\""),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(args: &[&str]) -> String {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        started(Path::new("p.exe"), &args, Path::new("W"))
            .unwrap()
            .line
    }

    #[test]
    fn arguments_are_quoted_as_programs_take_them_apart() {
        assert_eq!(line(&[]), r#""p.exe""#);
        assert_eq!(line(&["a b", ""]), r#""p.exe" "a b" """#);
        assert_eq!(line(&[r#"say "hi""#]), r#""p.exe" "say \"hi\"""#);
        assert_eq!(line(&[r"C:\dir\", r"a\b"]), r#""p.exe" "C:\dir\\" "a\b""#);
        assert_eq!(line(&[r#"\\"x"#]), r#""p.exe" "\\\\\"x""#);
    }

    #[test]
    fn a_batch_file_goes_through_cmd() {
        let start = |arg: &str| started(Path::new("npm.CMD"), &[arg.to_owned()], Path::new("W"));
        let ok = start("a & b").unwrap();
        assert!(ok.program.ends_with("System32/cmd.exe"));
        assert_eq!(ok.line, r#"cmd.exe /e:ON /v:OFF /d /c ""npm.CMD" "a & b"""#);
        for bad in ["%PATH%", "a\"b", "a\nb"] {
            assert_eq!(start(bad).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn the_long_path_prefix_is_dropped_when_it_can_be() {
        let plain = |path: &str| user_path(Path::new(path)).to_string_lossy().into_owned();
        assert_eq!(plain(r"\\?\C:\a\b"), r"C:\a\b");
        assert_eq!(plain(r"C:\a"), r"C:\a");
        assert_eq!(plain(r"\\?\UNC\s\x"), r"\\?\UNC\s\x");
        let long = format!(r"\\?\C:\{}", "x".repeat(300));
        assert_eq!(plain(&long), long);
    }
}
