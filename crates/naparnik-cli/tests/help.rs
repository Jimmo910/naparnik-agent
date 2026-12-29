//! The help and the usage errors of the program are Russian, also where the words come from the
//! library that parses the command line.

use std::process::{Command, Output};

/// What the library says when it is not translated.
const ENGLISH: [&str; 3] = ["Print help", "Print version", "Print this message"];

/// `naparnik <args>` without settings and a key.
fn naparnik(args: &[&str]) -> anyhow::Result<Output> {
    let dir = tempfile::tempdir()?;
    Ok(Command::new(env!("CARGO_BIN_EXE_naparnik"))
        .args(args)
        .env_remove("NAPARNIK_API_KEY")
        .env("NAPARNIK_CONFIG_DIR", dir.path().join("no-config"))
        .env("NAPARNIK_DATA_DIR", dir.path().join("no-data"))
        .current_dir(dir.path())
        .output()?)
}

#[test]
fn help_pages_are_russian_and_succeed() -> anyhow::Result<()> {
    for args in [
        &["--help"][..],
        &["-h"],
        &["help"],
        &["exec", "--help"],
        &["mcp", "list", "--help"],
        &["help", "sessions", "delete"],
        &["sandbox", "help"],
    ] {
        let run = naparnik(args)?;
        assert_eq!(run.status.code(), Some(0), "{args:?}: {run:?}");
        let page = String::from_utf8(run.stdout)?;
        assert!(page.contains("Вызов:"), "{args:?}: {page}");
        for english in ENGLISH {
            assert!(!page.contains(english), "{args:?}: {page}");
        }
    }
    Ok(())
}

#[test]
fn exec_usage_requires_a_prompt_unless_a_file_is_attached() -> anyhow::Result<()> {
    for args in [["exec", "--help"], ["help", "exec"]] {
        let page = String::from_utf8(naparnik(&args)?.stdout)?;
        let usage = page.split("\n\n").find(|s| s.contains("Вызов:")).unwrap();
        assert!(
            usage.contains("naparnik exec [ПАРАМЕТРЫ] <ЗАДАЧА>"),
            "{page}"
        );
        assert!(usage.contains("--attach <ФАЙЛ> [ЗАДАЧА]"), "{page}");
    }
    Ok(())
}

#[test]
fn the_version_option_is_told_in_russian_and_works() -> anyhow::Result<()> {
    let help = naparnik(&["--help"])?;
    let page = String::from_utf8(help.stdout)?;
    assert!(page.contains("Показать версию"), "{page}");
    let version = naparnik(&["--version"])?;
    assert_eq!(version.status.code(), Some(0), "{version:?}");
    assert!(version.stdout.starts_with(b"naparnik "), "{version:?}");
    Ok(())
}

#[test]
fn a_wrong_command_line_is_told_in_russian_with_code_2() -> anyhow::Result<()> {
    for (args, detail) in [
        (&["completions", "nosuch"][..], "nosuch"),
        (&["--nosuch"], "--nosuch"),
        (&["exec"], "<ЗАДАЧА>"),
        (&["help", "nosuch"], "nosuch"),
        (&["--yolo", "--mode", "ask"], "--yolo"),
    ] {
        let run = naparnik(args)?;
        assert_eq!(run.status.code(), Some(2), "{args:?}: {run:?}");
        assert!(run.stdout.is_empty(), "{args:?}: {run:?}");
        let error = String::from_utf8(run.stderr)?;
        assert!(
            error.starts_with("Ошибка в командной строке"),
            "{args:?}: {error}"
        );
        assert!(error.contains(detail), "{args:?}: {error}");
    }
    Ok(())
}

/// A command that needs a subcommand shows its help: that is not an error line.
#[test]
fn a_command_without_its_subcommand_shows_its_help() -> anyhow::Result<()> {
    let run = naparnik(&["mcp"])?;
    assert_eq!(run.status.code(), Some(2), "{run:?}");
    let page = String::from_utf8(run.stderr)?;
    assert!(page.contains("Вызов:"), "{page}");
    assert!(!page.contains("Ошибка в командной строке"), "{page}");
    Ok(())
}

#[test]
fn no_completion_script_has_the_words_of_the_library() -> anyhow::Result<()> {
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let run = naparnik(&["completions", shell])?;
        assert_eq!(run.status.code(), Some(0), "{shell}: {run:?}");
        let script = String::from_utf8(run.stdout)?;
        for english in ENGLISH {
            assert!(!script.contains(english), "{shell}: {english}");
        }
        // The bash script has no texts at all.
        if shell != "bash" {
            assert!(script.contains("Показать справку"), "{shell}");
        }
    }
    Ok(())
}
