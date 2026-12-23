//! `doctor` in a 1C project: whether java and a BSL Language Server are in `PATH`, and the check
//! after edits to copy into the settings. It searches nothing else and writes nothing.

use std::path::PathBuf;

use naparnik_core::winpath::resolve_windows_command;

use crate::text;

/// The program of the BSL Language Server's own packages; also the start of its jar's name.
const SERVER: &str = "bsl-language-server";

/// `name` as a program of `path` (the value of `PATH`); on Windows with `pathext`.
fn find(name: &str, path: Option<&str>, pathext: Option<&str>) -> Option<PathBuf> {
    if cfg!(windows) {
        return resolve_windows_command(name, path, pathext, &|file| file.is_file());
    }
    std::env::split_paths(path?)
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
}

fn found_line(label: &str, program: Option<&PathBuf>) -> String {
    match program {
        Some(file) => format!("{label}: {}", file.display()),
        None => format!("{label}: {}", text::DOCTOR_NOT_IN_PATH),
    }
}

/// The lines of the section: what was found and the settings block, which starts the server's
/// program if it is in `PATH` and otherwise its jar with java.
pub(super) fn lines(path: Option<&str>, pathext: Option<&str>) -> Vec<String> {
    let server = find(SERVER, path, pathext);
    let java = find("java", path, pathext);
    let start = if server.is_some() {
        format!("\"{SERVER}\"")
    } else {
        format!(
            "\"java\", \"-jar\", \"{}/{SERVER}-exec.jar\"",
            text::DOCTOR_JAR_DIR
        )
    };
    vec![
        found_line(text::DOCTOR_BSL_SERVER, server.as_ref()),
        found_line(text::DOCTOR_JAVA, java.as_ref()),
        text::DOCTOR_BSL_BLOCK.to_owned(),
        "[[checks]]".to_owned(),
        "glob = \"**/*.bsl\"".to_owned(),
        format!(
            "command = [{start}, \"--analyze\", \"--srcDir\", \"{{dir}}\", \
             \"--reporter\", \"console\", \"--silent\"]"
        ),
        "timeout_sec = 120".to_owned(),
        // One diagnostic of the `console` reporter takes about 600 characters.
        "max_output = 20000".to_owned(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_block_follows_what_is_in_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let shown = |path| lines(path, None).join("\n");

        let none = shown(Some(path));
        assert!(none.contains("BSL Language Server: нет в PATH"), "{none}");
        assert!(none.contains("Java: нет в PATH"), "{none}");
        let jar = "command = [\"java\", \"-jar\", \"/путь/к/bsl-language-server-exec.jar\", \
                   \"--analyze\", \"--srcDir\", \"{dir}\",";
        assert!(none.contains(jar), "{none}");
        assert!(none.contains("Java 21"), "{none}");
        assert!(none.ends_with("\nmax_output = 20000"), "{none}");

        for name in ["java", SERVER] {
            let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
            std::fs::write(dir.path().join(file), "").unwrap();
        }
        let both = shown(Some(path));
        assert!(!both.contains("нет в PATH"), "{both}");
        let program = "command = [\"bsl-language-server\", \"--analyze\", \"--srcDir\", \"{dir}\",";
        assert!(both.contains(program), "{both}");
        assert!(shown(None).contains("Java: нет в PATH"));
    }
}
