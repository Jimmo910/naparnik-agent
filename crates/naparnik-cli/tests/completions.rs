//! `naparnik completions <shell>`: the program prints the script and nothing else, and the shell
//! itself, where it is installed, accepts the script.

use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::{Command, Output};

use tempfile::TempDir;

/// `naparnik completions <shell>` without settings and a key; none are created.
fn completions(shell: &str) -> anyhow::Result<Output> {
    let dir = tempfile::tempdir()?;
    let run = Command::new(env!("CARGO_BIN_EXE_naparnik"))
        .args(["completions", shell])
        .env_remove("NAPARNIK_API_KEY")
        .env("NAPARNIK_CONFIG_DIR", dir.path().join("no-config"))
        .env("NAPARNIK_DATA_DIR", dir.path().join("no-data"))
        .current_dir(dir.path())
        .output()?;
    assert!(!dir.path().join("no-config").exists());
    assert!(!dir.path().join("no-data").exists());
    Ok(run)
}

/// The script of the shell in a file of its own directory.
fn script_file(shell: &str) -> anyhow::Result<(TempDir, PathBuf)> {
    let run = completions(shell)?;
    assert!(run.status.success(), "{run:?}");
    assert!(run.stderr.is_empty(), "{run:?}");
    let script = String::from_utf8(run.stdout)?;
    assert!(script.contains("project-info"), "{shell}: {script}");
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("script");
    fs::write(&file, script)?;
    Ok((dir, file))
}

/// The output of the shell; `None`, with a note, when it is not installed here.
#[allow(clippy::print_stderr)] // test helper: says what was skipped
fn shell_output(program: &str, args: &[&OsStr]) -> anyhow::Result<Option<Output>> {
    match Command::new(program).args(args).output() {
        Ok(output) => Ok(Some(output)),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            eprintln!("{program} not found: skipped");
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

/// The shell reads the script without running it.
#[cfg(unix)]
fn assert_syntax(shell: &str, check: &str) -> anyhow::Result<()> {
    let (_dir, file) = script_file(shell)?;
    if let Some(output) = shell_output(shell, &[check.as_ref(), file.as_os_str()])? {
        assert!(output.status.success(), "{shell}: {output:?}");
        assert!(output.stderr.is_empty(), "{shell}: {output:?}");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn bash_zsh_and_fish_accept_their_scripts() -> anyhow::Result<()> {
    assert_syntax("bash", "-n")?;
    assert_syntax("zsh", "-n")?;
    assert_syntax("fish", "--no-execute")
}

#[cfg(unix)]
#[test]
fn bash_completes_commands_and_modes() -> anyhow::Result<()> {
    let (_dir, file) = script_file("bash")?;
    let test = r#"source "$1"; shift; COMP_WORDS=("$@"); COMP_CWORD=$(($# - 1))
        _naparnik naparnik "${COMP_WORDS[COMP_CWORD]}" "${COMP_WORDS[COMP_CWORD-1]}"
        printf '%s\n' "${COMPREPLY[@]}""#;
    for (words, wanted) in [
        (&["naparnik", "comp"][..], "completions\n"),
        (&["naparnik", "completions", "po"], "powershell\n"),
        (&["naparnik", "exec", "--mode", "auto"], "auto-edit\n"),
        (&["naparnik", "exec", "--js"], "--json\n"),
    ] {
        let mut args = ["-c", test, "bash"].map(OsStr::new).to_vec();
        args.push(file.as_os_str());
        args.extend(words.iter().map(OsStr::new));
        if let Some(output) = shell_output("bash", &args)? {
            let offered = String::from_utf8_lossy(&output.stdout);
            assert_eq!(offered, wanted, "{words:?}: {output:?}");
        }
    }
    Ok(())
}

/// Windows PowerShell, and PowerShell 7 on every system that has it.
#[test]
fn powershell_accepts_its_script() -> anyhow::Result<()> {
    let (_dir, file) = script_file("powershell")?;
    let path = file.display().to_string().replace('\'', "''");
    let check = format!("$null = [scriptblock]::Create([IO.File]::ReadAllText('{path}'))");
    for program in ["powershell", "pwsh"] {
        let args = ["-NoProfile", "-NonInteractive", "-Command", &check].map(OsStr::new);
        if let Some(output) = shell_output(program, &args)? {
            assert!(output.status.success(), "{program}: {output:?}");
        }
    }
    Ok(())
}

#[test]
fn an_unknown_shell_is_a_usage_error() -> anyhow::Result<()> {
    let run = completions("tcsh")?;
    assert_eq!(run.status.code(), Some(2));
    assert!(run.stdout.is_empty(), "{run:?}");
    let error = String::from_utf8(run.stderr)?;
    assert!(error.contains("powershell"), "{error}");
    Ok(())
}
