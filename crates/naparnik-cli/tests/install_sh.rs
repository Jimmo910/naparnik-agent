//! `scripts/install.sh` in a clean temporary HOME: install twice (idempotent), the PATH hint,
//! `--prefix` (also relative), uninstall twice, a foreign `naparnik` left in place. The script is
//! POSIX sh: every scenario runs under `/bin/sh` and under `dash`, `busybox sh` and `bash` when the
//! host has them. Unix only (the script is for Linux and macOS); `install.ps1` gets text checks and,
//! where `pwsh` exists, a check of its PATH-entry functions (it runs for real in `install_ps1.rs`).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use naparnik_testkit::write_executable;

const SYSTEM_PATH: &str = "/usr/bin:/bin";

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install.sh")
}

fn install_ps1() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install.ps1")
}

/// `name` in the test's PATH or in the usual system directories.
fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(
            ["/bin", "/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"]
                .iter()
                .map(PathBuf::from),
        )
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// A shell to run the script with: the program and its leading arguments.
#[derive(Clone, Debug)]
struct Shell {
    program: PathBuf,
    args: Vec<&'static str>,
}

/// `/bin/sh` always; `dash`, `busybox sh` and `bash` when present.
fn shells() -> Vec<Shell> {
    let mut list = vec![Shell {
        program: PathBuf::from("/bin/sh"),
        args: vec![],
    }];
    if let Some(dash) = find_program("dash") {
        list.push(Shell {
            program: dash,
            args: vec![],
        });
    }
    if let Some(busybox) = find_program("busybox") {
        list.push(Shell {
            program: busybox,
            args: vec!["sh"],
        });
    }
    if let Some(bash) = find_program("bash") {
        list.push(Shell {
            program: bash,
            args: vec![],
        });
    }
    list
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// `<shell> <script> ARGS` in `cwd` with HOME=`home`, only the system PATH plus `extra_path`.
fn run_script(
    shell: &Shell,
    script: &Path,
    cwd: &Path,
    home: &Path,
    extra_path: Option<&Path>,
    args: &[&str],
) -> Run {
    run_script_env(shell, script, cwd, home, extra_path, &[], args)
}

/// [`run_script`] with more environment variables.
fn run_script_env(
    shell: &Shell,
    script: &Path,
    cwd: &Path,
    home: &Path,
    extra_path: Option<&Path>,
    envs: &[(&str, &str)],
    args: &[&str],
) -> Run {
    let path = match extra_path {
        Some(dir) => format!("{}:{SYSTEM_PATH}", dir.display()),
        None => SYSTEM_PATH.to_owned(),
    };
    let out = Command::new(&shell.program)
        .args(&shell.args)
        .arg(script)
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("HOME", home)
        .env("PATH", path)
        .envs(envs.iter().copied())
        .output()
        .unwrap();
    Run {
        code: out.status.code(),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
    }
}

/// `<shell> scripts/install.sh ARGS` with HOME=`home`.
fn install(shell: &Shell, home: &Path, extra_path: Option<&Path>, args: &[&str]) -> Run {
    run_script(shell, &script(), home, home, extra_path, args)
}

/// The install ends with where to get an own key: the lines of `KEY_HELP`, each a line of its own.
fn assert_key_help(stdout: &str) {
    let lines: Vec<&str> = stdout.lines().collect();
    for line in naparnik_core::config::KEY_HELP {
        assert!(lines.contains(&line), "no {line:?} in\n{stdout}");
    }
}

/// A fake `naparnik` binary (a shell script answering `naparnik <body>`) in `dir`.
fn fake_binary(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("naparnik");
    write_executable(&path, &format!("#!/bin/sh\necho naparnik {body}\n")).unwrap();
    path
}

fn new_home(tmp: &Path) -> PathBuf {
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();
    home
}

#[test]
fn the_script_is_posix_sh() {
    let text = std::fs::read_to_string(script()).unwrap();
    assert!(text.starts_with("#!/bin/sh\n"), "{}", &text[..40]);
    // The checks run it under the shells the host has; shellcheck where installed.
    if let Some(shellcheck) = find_program("shellcheck") {
        let out = Command::new(shellcheck)
            .args(["-s", "sh"])
            .arg(script())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

fn installs_idempotently_and_uninstalls(shell: &Shell) {
    let tmp = tempfile::tempdir().unwrap();
    let home = new_home(tmp.path());
    let src = fake_binary(tmp.path(), "v1");
    let src_arg = src.to_str().unwrap();
    let dest = home.join(".local/bin/naparnik");
    let bindir = home.join(".local/bin");

    let r = install(shell, &home, None, &["--binary", src_arg]);
    assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
    assert!(
        r.stdout.contains("Установлено: "),
        "{shell:?}: {}",
        r.stdout
    );
    assert_eq!(std::fs::read(&dest).unwrap(), std::fs::read(&src).unwrap());
    let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    // Not in PATH: the hint names the directory and how to add it.
    assert!(
        r.stdout
            .contains(&format!("Каталога {} нет в PATH", bindir.display())),
        "{shell:?}: {}",
        r.stdout
    );
    assert!(
        r.stdout
            .contains(&format!("export PATH=\"{}:$PATH\"", bindir.display())),
        "{shell:?}: {}",
        r.stdout
    );
    assert_key_help(&r.stdout);
    // No profile was touched: the home holds only .local/bin/naparnik.
    let entries: Vec<_> = std::fs::read_dir(&home).unwrap().collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(std::fs::read_dir(&bindir).unwrap().count(), 1);

    // Again: nothing changes, no temporary files are left.
    let r = install(shell, &home, Some(&bindir), &["--binary", src_arg]);
    assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
    assert!(
        r.stdout
            .contains(&format!("Уже установлено: {} (v1)\n", dest.display())),
        "{shell:?}: {}",
        r.stdout
    );
    assert_key_help(&r.stdout);
    assert!(!r.stdout.contains("нет в PATH"), "{shell:?}: {}", r.stdout);
    assert_eq!(std::fs::read_dir(&bindir).unwrap().count(), 1);

    // A different binary replaces the old one.
    let newer = tmp.path().join("newer");
    std::fs::create_dir_all(&newer).unwrap();
    let src2 = fake_binary(&newer, "v2");
    let r = install(
        shell,
        &home,
        Some(&bindir),
        &["--binary", src2.to_str().unwrap()],
    );
    assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
    assert!(
        r.stdout.contains("Установлено: "),
        "{shell:?}: {}",
        r.stdout
    );
    assert!(
        r.stdout.contains("\nОбновлено: v1 -> v2\n"),
        "{shell:?}: {}",
        r.stdout
    );
    assert_eq!(std::fs::read(&dest).unwrap(), std::fs::read(&src2).unwrap());

    // Uninstall without the archive's binary: the copy answers `naparnik v2` to --version.
    let r = install(shell, &home, None, &["--uninstall"]);
    assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("Удалено: "), "{shell:?}: {}", r.stdout);
    assert!(!dest.exists());
    let r = install(shell, &home, None, &["--uninstall"]);
    assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
    assert!(
        r.stdout.contains("naparnik не установлен"),
        "{shell:?}: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("portal.1c.ru"),
        "{shell:?}: {}",
        r.stdout
    );
}

#[test]
fn installs_into_local_bin_idempotently_and_uninstalls_under_every_shell() {
    let list = shells();
    for shell in &list {
        installs_idempotently_and_uninstalls(shell);
    }
    eprintln!("install.sh ran under {list:?}");
}

#[test]
fn reinstall_repairs_an_identical_file_without_execute_permission() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let src = fake_binary(tmp.path(), "v1");
        let args = ["--binary", src.to_str().unwrap()];
        let dest = home.join(".local/bin/naparnik");
        let r = install(shell, &home, None, &args);
        assert_eq!(r.code, Some(0), "{shell:?}: {}", r.stderr);
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o644)).unwrap();

        let r = install(shell, &home, None, &args);
        assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
        assert!(
            r.stdout.contains("Установлено: "),
            "{shell:?}: {}",
            r.stdout
        );
        let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755, "{shell:?}");
        let entries = std::fs::read_dir(home.join(".local/bin")).unwrap();
        assert_eq!(entries.count(), 1, "{shell:?}: {}", r.stdout);
        assert!(!r.stdout.contains("Прежний файл сохранён"), "{}", r.stdout);
    }
}

#[test]
fn a_directory_or_a_link_to_one_cannot_receive_the_binary() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let src = fake_binary(tmp.path(), "v1");
        let dest = home.join(".local/bin/naparnik");
        std::fs::create_dir_all(&dest).unwrap();
        for link in [false, true] {
            if link {
                let dir = home.join("dir");
                std::fs::rename(&dest, &dir).unwrap();
                std::os::unix::fs::symlink(dir, &dest).unwrap();
            }
            let r = install(shell, &home, None, &["--binary", src.to_str().unwrap()]);
            assert_eq!(r.code, Some(1), "{shell:?}: {}{}", r.stdout, r.stderr);
            assert!(r.stderr.contains("каталог"), "{shell:?}: {}", r.stderr);
            assert!(!r.stdout.contains("Установлено"), "{shell:?}: {}", r.stdout);
            assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0, "{shell:?}");
        }
    }
}

/// The archive layout: install.sh and naparnik side by side, the script run by its `#!/bin/sh`.
#[test]
fn prefix_and_the_binary_next_to_the_script() {
    let tmp = tempfile::tempdir().unwrap();
    let home = new_home(tmp.path());
    let unpacked = tmp.path().join("naparnik-0.1.0-x");
    std::fs::create_dir_all(&unpacked).unwrap();
    write_executable(
        &unpacked.join("install.sh"),
        &std::fs::read_to_string(script()).unwrap(),
    )
    .unwrap();
    fake_binary(&unpacked, "packed");
    let prefix = tmp.path().join("opt");
    let prefix_arg = prefix.to_str().unwrap();

    let run = |args: &[&str]| {
        let out = Command::new(unpacked.join("install.sh"))
            .args(args)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", SYSTEM_PATH)
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap(),
        )
    };
    let (code, out) = run(&["--prefix", prefix_arg]);
    assert_eq!(code, Some(0), "{out}");
    let dest = prefix.join("bin/naparnik");
    assert_eq!(
        std::fs::read_to_string(&dest).unwrap(),
        "#!/bin/sh\necho naparnik packed\n"
    );
    assert!(!home.join(".local").exists());
    let (code, out) = run(&["--prefix", prefix_arg, "--uninstall"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(!dest.exists());
}

/// A relative `--prefix` is taken from the current directory and named absolute in the PATH
/// advice (a relative PATH entry would depend on the directory of each shell); one starting with a
/// dash is not read as an option.
#[test]
fn a_relative_prefix_is_made_absolute() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        // The shell reports the physical directory (macOS: /private/var/...).
        let cwd = std::fs::canonicalize(tmp.path()).unwrap();
        let home = new_home(&cwd);
        let src = fake_binary(&cwd, "v1");
        let src_arg = src.to_str().unwrap();
        for (prefix, bindir) in [
            ("rel/opt", cwd.join("rel/opt/bin")),
            ("./dot", cwd.join("dot/bin")),
            ("-dash", cwd.join("-dash/bin")),
        ] {
            let r = run_script(
                shell,
                &script(),
                &cwd,
                &home,
                None,
                &["--prefix", prefix, "--binary", src_arg],
            );
            assert_eq!(
                r.code,
                Some(0),
                "{shell:?} {prefix}: {}{}",
                r.stdout,
                r.stderr
            );
            let dest = bindir.join("naparnik");
            assert!(dest.is_file(), "{shell:?} {prefix}: {}", r.stdout);
            assert!(
                r.stdout
                    .contains(&format!("Установлено: {}", dest.display())),
                "{shell:?} {prefix}: {}",
                r.stdout
            );
            assert!(
                r.stdout
                    .contains(&format!("export PATH=\"{}:$PATH\"", bindir.display())),
                "{shell:?} {prefix}: {}",
                r.stdout
            );
            // The absolute directory in PATH counts as being in PATH.
            let r = run_script(
                shell,
                &script(),
                &cwd,
                &home,
                Some(&bindir),
                &["--prefix", prefix, "--binary", src_arg],
            );
            assert_eq!(
                r.code,
                Some(0),
                "{shell:?} {prefix}: {}{}",
                r.stdout,
                r.stderr
            );
            assert!(
                !r.stdout.contains("нет в PATH"),
                "{shell:?} {prefix}: {}",
                r.stdout
            );
            let r = run_script(
                shell,
                &script(),
                &cwd,
                &home,
                None,
                &["--prefix", prefix, "--uninstall"],
            );
            assert_eq!(
                r.code,
                Some(0),
                "{shell:?} {prefix}: {}{}",
                r.stdout,
                r.stderr
            );
            assert!(!dest.exists(), "{shell:?} {prefix}");
        }
        assert!(!home.join(".local").exists());
    }
}

#[test]
fn install_saves_a_foreign_program_under_a_free_name() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let src = fake_binary(tmp.path(), "v1");
        let bindir = home.join(".local/bin");
        std::fs::create_dir_all(&bindir).unwrap();
        let dest = bindir.join("naparnik");
        let foreign = "#!/bin/sh\necho other 1.0\n";
        write_executable(&dest, foreign).unwrap();
        let taken = bindir.join("naparnik.saved");
        std::fs::write(&taken, "keep").unwrap();
        let link = bindir.join("naparnik.saved.2");
        std::os::unix::fs::symlink("missing", &link).unwrap();

        let r = install(shell, &home, None, &["--binary", src.to_str().unwrap()]);
        assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
        let saved = bindir.join("naparnik.saved.3");
        assert!(r.stdout.contains(saved.to_str().unwrap()), "{}", r.stdout);
        assert_eq!(std::fs::read_to_string(saved).unwrap(), foreign);
        assert_eq!(std::fs::read_to_string(taken).unwrap(), "keep");
        assert_eq!(std::fs::read_link(link).unwrap(), Path::new("missing"));
        assert_eq!(std::fs::read(dest).unwrap(), std::fs::read(src).unwrap());
    }
}

#[test]
fn install_preserves_a_dangling_link_as_a_link() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let src = fake_binary(tmp.path(), "v1");
        let bindir = home.join(".local/bin");
        std::fs::create_dir_all(&bindir).unwrap();
        let dest = bindir.join("naparnik");
        let target = Path::new("../missing/naparnik");
        std::os::unix::fs::symlink(target, &dest).unwrap();

        let r = install(shell, &home, None, &["--binary", src.to_str().unwrap()]);
        assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
        assert_eq!(std::fs::read(dest).unwrap(), std::fs::read(src).unwrap());
        let saved = bindir.join("naparnik.saved");
        assert_eq!(std::fs::read_link(saved).unwrap(), target, "{shell:?}");
    }
}

#[test]
fn a_failed_final_rename_restores_the_previous_file() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let src = fake_binary(tmp.path(), "v1");
        let bindir = home.join(".local/bin");
        std::fs::create_dir_all(&bindir).unwrap();
        let dest = bindir.join("naparnik");
        std::fs::write(&dest, "original").unwrap();
        // BusyBox can use its own mv before searching PATH. Source the installer with a
        // function that fails only the final move, optionally blocking rollback.
        let wrapper = home.join("wrapper.sh");
        write_executable(
            &wrapper,
            r#"#!/bin/sh
mv() {
    for arg in "$@"; do
        case "$arg" in
            */.naparnik.*)
                if [ -f "$HOME/block" ]; then mkdir "$HOME/.local/bin/naparnik"; fi
                return 1
                ;;
        esac
    done
    command mv "$@"
}
installer=$1
shift
. "$installer"
"#,
        )
        .unwrap();

        let installer = script();
        let args = [
            installer.to_str().unwrap(),
            "--binary",
            src.to_str().unwrap(),
        ];
        let run = || run_script(shell, &wrapper, &home, &home, None, &args);
        let r = run();
        assert_eq!(r.code, Some(1), "{shell:?}: {}{}", r.stdout, r.stderr);
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "original");
        assert_eq!(std::fs::read_dir(&bindir).unwrap().count(), 1, "{shell:?}");
        assert!(!r.stdout.contains("Прежний файл сохранён"), "{}", r.stdout);

        std::fs::write(home.join("block"), "").unwrap();
        let r = run();
        assert_eq!(r.code, Some(1), "{shell:?}: {}{}", r.stdout, r.stderr);
        let saved = bindir.join("naparnik.saved");
        assert!(r.stderr.contains(saved.to_str().unwrap()), "{}", r.stderr);
        assert_eq!(std::fs::read_to_string(saved).unwrap(), "original");
        assert_eq!(std::fs::read_dir(dest).unwrap().count(), 0, "{shell:?}");
        assert_eq!(std::fs::read_dir(bindir).unwrap().count(), 2, "{shell:?}");
    }
}

/// `--uninstall` removes only naparnik: a file whose `--version` does not start with "naparnik "
/// stays (exit 1 with a message), unless it is byte-identical to the binary given with --binary.
#[test]
fn uninstall_leaves_a_foreign_file_in_place() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let bindir = home.join(".local/bin");
        std::fs::create_dir_all(&bindir).unwrap();
        let dest = bindir.join("naparnik");

        // An executable of someone else's.
        let foreign = "#!/bin/sh\necho other-tool 1.0\n";
        write_executable(&dest, foreign).unwrap();
        let r = install(shell, &home, None, &["--uninstall"]);
        assert_eq!(r.code, Some(1), "{shell:?}: {}{}", r.stdout, r.stderr);
        assert!(
            r.stderr.contains("- не naparnik"),
            "{shell:?}: {}",
            r.stderr
        );
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), foreign);

        // A data file (not executable).
        std::fs::write(&dest, "notes\n").unwrap();
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o644)).unwrap();
        let r = install(shell, &home, None, &["--uninstall"]);
        assert_eq!(r.code, Some(1), "{shell:?}: {}{}", r.stdout, r.stderr);
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "notes\n");

        // Byte-identical to the archive's binary: removed whatever its --version says.
        write_executable(&dest, foreign).unwrap();
        let same = tmp.path().join("same");
        write_executable(&same, foreign).unwrap();
        let r = install(
            shell,
            &home,
            None,
            &["--uninstall", "--binary", same.to_str().unwrap()],
        );
        assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
        assert!(!dest.exists(), "{shell:?}");
    }
}

#[test]
fn missing_binary_and_unknown_arguments_fail() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let r = install(
            shell,
            tmp.path(),
            None,
            &["--binary", tmp.path().join("nope").to_str().unwrap()],
        );
        assert_eq!(r.code, Some(1), "{shell:?}");
        assert!(r.stderr.contains("не найден"), "{shell:?}: {}", r.stderr);
        assert!(!tmp.path().join(".local").exists());
        let r = install(shell, tmp.path(), None, &["--frobnicate"]);
        assert_eq!(r.code, Some(2), "{shell:?}");
        assert!(
            r.stderr.contains("неизвестный аргумент"),
            "{shell:?}: {}",
            r.stderr
        );
        let r = install(shell, tmp.path(), None, &["--prefix"]);
        assert_eq!(r.code, Some(2), "{shell:?}");
    }
}

/// A binary that does not run on this machine (an archive of another architecture: the shell
/// says "cannot execute binary file") is refused before it replaces anything: the installed copy
/// stays and no temporary file is left.
#[test]
fn a_binary_that_does_not_run_here_keeps_the_installed_copy() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let bindir = home.join(".local/bin");
        let dest = bindir.join("naparnik");
        let good = fake_binary(tmp.path(), "v1");
        let r = install(shell, &home, None, &["--binary", good.to_str().unwrap()]);
        assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);

        let other = tmp.path().join("other-arch");
        std::fs::create_dir_all(&other).unwrap();
        let wrong = other.join("naparnik");
        write_executable(
            &wrong,
            "#!/bin/sh\necho \"cannot execute binary file: Exec format error\" >&2\nexit 126\n",
        )
        .unwrap();
        let r = install(shell, &home, None, &["--binary", wrong.to_str().unwrap()]);
        assert_eq!(r.code, Some(1), "{shell:?}: {}{}", r.stdout, r.stderr);
        assert!(
            r.stderr.contains("не запускается на этом компьютере"),
            "{shell:?}: {}",
            r.stderr
        );
        assert_eq!(std::fs::read(&dest).unwrap(), std::fs::read(&good).unwrap());
        assert_eq!(std::fs::read_dir(&bindir).unwrap().count(), 1, "{shell:?}");
    }
}

/// The update names both versions; an installed copy that does not run, or is another program,
/// has none and stops nothing.
#[test]
fn an_update_names_the_old_version_when_there_is_one() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let bindir = home.join(".local/bin");
        std::fs::create_dir_all(&bindir).unwrap();
        let new = fake_binary(tmp.path(), "'0.2.71 (1a2b3c4, x)'");
        for (old, said) in [
            (
                "echo 'naparnik 0.2.70 (0a1b2c3, x)'",
                Some("Обновлено: 0.2.70 -> 0.2.71"),
            ),
            (
                "echo 'naparnik 0.2.71 (1a2b3c4-dirty, x)'",
                Some("Версия 0.2.71 уже была установлена, файл заменён."),
            ),
            ("exit 126", None),
            ("echo 'naparnik 0.2.70 (0a1b2c3, x)'; exit 1", None),
            ("echo other 1.0", None),
        ] {
            write_executable(&bindir.join("naparnik"), &format!("#!/bin/sh\n{old}\n")).unwrap();
            let r = install(shell, &home, None, &["--binary", new.to_str().unwrap()]);
            assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
            assert!(r.stdout.contains("(naparnik 0.2.71 (1a2b3c4, x))\n"));
            let line = r
                .stdout
                .lines()
                .find(|l| l.contains("Обновлено") || l.contains("Версия"));
            assert_eq!(line, said, "{shell:?}, {old}: {}", r.stdout);
        }
    }
}

#[test]
fn only_a_downgrade_between_releases_warns_about_settings() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let bindir = home.join(".local/bin");
        std::fs::create_dir_all(&bindir).unwrap();
        for (old, new, warn) in [
            ("0.3.71", "0.3.70", true),
            ("0.3.9", "0.3.10", false),
            ("0.3.71-dev.g123", "0.3.70", false),
            ("0.3.71", "0.3.0-dev", false),
            ("0.3.71", "0.2.70", false),
        ] {
            fake_binary(&bindir, old);
            let src = fake_binary(tmp.path(), new);
            let r = install(shell, &home, None, &["--binary", src.to_str().unwrap()]);
            assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
            assert_eq!(
                r.stderr.contains("может не распознать новые настройки"),
                warn,
                "{shell:?} {old} -> {new}: {}",
                r.stderr
            );
        }
    }
}

#[test]
fn the_path_warning_names_both_files_only_when_another_copy_comes_first() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let src = fake_binary(tmp.path(), "v1");
        let bindir = home.join(".local/bin");
        let dest = bindir.join("naparnik");
        let other = home.join("old bin");
        std::fs::create_dir_all(&other).unwrap();
        let old = fake_binary(&other, "v0");
        for (first, second, warn) in [(&other, &bindir, true), (&bindir, &other, false)] {
            let path = format!("{}:{}:{SYSTEM_PATH}", first.display(), second.display());
            let r = run_script_env(
                shell,
                &script(),
                &home,
                &home,
                None,
                &[("PATH", &path)],
                &["--binary", src.to_str().unwrap()],
            );
            assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
            assert_eq!(r.stderr.contains("в PATH"), warn, "{shell:?}: {}", r.stderr);
            if warn {
                assert!(r.stderr.contains(old.to_str().unwrap()), "{}", r.stderr);
                assert!(r.stderr.contains(dest.to_str().unwrap()), "{}", r.stderr);
                assert!(r.stderr.contains("в начало PATH"), "{}", r.stderr);
            }
        }
    }
}

#[test]
fn the_path_warning_ignores_a_trailing_slash_and_an_identical_copy() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let src = fake_binary(tmp.path(), "v1");
        let bindir = home.join(".local/bin/");
        let args = ["--binary", src.to_str().unwrap()];
        for first in [bindir.as_path(), tmp.path()] {
            let r = install(shell, &home, Some(first), &args);
            assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
            assert!(!r.stderr.contains("в PATH"), "{shell:?}: {}", r.stderr);
        }
    }
}

/// `--prefix ""` is an error (it would mean `/bin`).
#[test]
fn an_empty_prefix_is_an_error() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let src = fake_binary(tmp.path(), "v1");
        let r = install(
            shell,
            &home,
            None,
            &["--prefix", "", "--binary", src.to_str().unwrap()],
        );
        assert_eq!(r.code, Some(2), "{shell:?}: {}{}", r.stdout, r.stderr);
        assert!(
            r.stderr.contains("--prefix: нужен каталог"),
            "{shell:?}: {}",
            r.stderr
        );
        assert!(!r.stdout.contains("Установлено"), "{shell:?}: {}", r.stdout);
    }
}

/// For fish the PATH hint is `fish_add_path`; the script still edits no profile.
#[test]
fn the_path_hint_for_fish_is_fish_add_path() {
    let tmp = tempfile::tempdir().unwrap();
    let home = new_home(tmp.path());
    let src = fake_binary(tmp.path(), "v1");
    let bindir = home.join(".local/bin");
    let r = run_script_env(
        &shells()[0],
        &script(),
        &home,
        &home,
        None,
        &[("SHELL", "/usr/local/bin/fish")],
        &["--binary", src.to_str().unwrap()],
    );
    assert_eq!(r.code, Some(0), "{}{}", r.stdout, r.stderr);
    assert!(
        r.stdout
            .contains(&format!("fish_add_path \"{}\"", bindir.display())),
        "{}",
        r.stdout
    );
    assert!(!r.stdout.contains("export PATH"), "{}", r.stdout);
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn the_apparmor_hint_requires_an_installed_bwrap_that_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let home = new_home(tmp.path());
    let src = fake_binary(tmp.path(), "v1");
    // Keep the host's bwrap out of PATH even when it is installed for the sandbox tests.
    let tools = tmp.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    for name in [
        "id", "ls", "awk", "mkdir", "mktemp", "cp", "chmod", "uname", "mv", "rm", "cmp",
    ] {
        std::os::unix::fs::symlink(find_program(name).unwrap(), tools.join(name)).unwrap();
    }
    write_executable(&tools.join("cat"), "#!/bin/sh\necho 1\n").unwrap();
    // A saved key keeps the login instructions from mentioning doctor separately.
    let envs = [
        ("PATH", tools.to_str().unwrap()),
        ("NAPARNIK_API_KEY", FAKE_KEY),
    ];
    let shell = &shells()[0];
    let run = || install_with_env(shell, &home, &envs, &src);

    let missing = run();
    assert!(!missing.contains("AppArmor"), "{missing}");
    assert!(!missing.contains("sysctl"), "{missing}");
    assert!(missing.contains("install bubblewrap"), "{missing}");
    assert!(missing.contains("naparnik doctor"), "{missing}");

    let bwrap = tools.join("bwrap");
    write_executable(&bwrap, "#!/bin/sh\nexit 1\n").unwrap();
    let failed = run();
    assert!(failed.contains("AppArmor"), "{failed}");
    assert!(!failed.contains("install bubblewrap"), "{failed}");

    write_executable(&bwrap, "#!/bin/sh\nexit 0\n").unwrap();
    let working = run();
    assert!(!working.contains("AppArmor"), "{working}");
}

/// Run as root (an `id` that says uid 0) with a home of another user: a warning, the install
/// still goes on.
#[test]
fn root_with_the_home_of_another_user_is_warned() {
    let uid = Command::new("id").arg("-u").output().unwrap();
    if String::from_utf8_lossy(&uid.stdout).trim() == "0" {
        eprintln!("the test runs as root: its home is root's, skipped");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = new_home(tmp.path());
    let shims = tmp.path().join("shims");
    std::fs::create_dir_all(&shims).unwrap();
    write_executable(
        &shims.join("id"),
        "#!/bin/sh\nif [ \"$1\" = -u ]; then echo 0; else exec /usr/bin/id \"$@\"; fi\n",
    )
    .unwrap();
    let src = fake_binary(tmp.path(), "v1");
    let r = install(
        &shells()[0],
        &home,
        Some(&shims),
        &["--binary", src.to_str().unwrap()],
    );
    assert_eq!(r.code, Some(0), "{}{}", r.stdout, r.stderr);
    assert!(
        r.stderr.contains("предупреждение: запуск от root"),
        "{}",
        r.stderr
    );
    assert!(home.join(".local/bin/naparnik").is_file());
}

/// BSD chmod (macOS) takes a `--` after the mode operand for a file name: a `chmod` first in PATH
/// that fails like it must not break the install (Linux runs GNU chmod, which accepts `--`).
#[test]
fn chmod_gets_no_double_dash_as_on_macos() {
    let tmp = tempfile::tempdir().unwrap();
    let home = new_home(tmp.path());
    let shims = tmp.path().join("shims");
    std::fs::create_dir_all(&shims).unwrap();
    write_executable(
        &shims.join("chmod"),
        "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = -- ] && { echo \"chmod: --: No such file or directory\" >&2; exit 1; }; done\nexec /bin/chmod \"$@\"\n",
    )
    .unwrap();
    let src = fake_binary(tmp.path(), "v1");
    let r = install(
        &shells()[0],
        &home,
        Some(&shims),
        &["--binary", src.to_str().unwrap()],
    );
    assert_eq!(r.code, Some(0), "{}{}", r.stdout, r.stderr);
    let dest = home.join(".local/bin/naparnik");
    let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
}

/// An update goes over a program that runs (the real one, `login` waiting for a key on its stdin):
/// the new copy takes the name, the running process keeps its old file and ends by itself.
#[test]
fn updates_over_a_running_program() {
    for shell in &shells() {
        let tmp = tempfile::tempdir().unwrap();
        let home = new_home(tmp.path());
        let dest = home.join(".local/bin/naparnik");
        let real = env!("CARGO_BIN_EXE_naparnik");
        let r = install(shell, &home, None, &["--binary", real]);
        assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
        let mut running = Command::new(&dest)
            .arg("login")
            .env_clear()
            .env("HOME", &home)
            // Keeps the proxy settings of this computer out.
            .env("HTTPS_PROXY", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        let newer = fake_binary(tmp.path(), "v2");
        let r = install(shell, &home, None, &["--binary", newer.to_str().unwrap()]);
        let still_running = running.try_wait().unwrap().is_none();
        // The end of stdin: the old program reads an empty key and reports it.
        drop(running.stdin.take());
        let status = running.wait().unwrap();

        assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
        assert_eq!(
            std::fs::read(&dest).unwrap(),
            std::fs::read(&newer).unwrap()
        );
        assert!(still_running, "{shell:?}");
        assert_eq!(status.code(), Some(1), "{shell:?}: {status:?}");
    }
}

/// An invented key: an installer only looks whether a key is there and never prints it.
const FAKE_KEY: &str = "nk-test-installer-0000";

/// The end of the output when there is no key to ask for.
const SAVED_FILE: &str = "Ключ уже сохранён.";
const SAVED_ENV: &str = "Ключ задан в переменной NAPARNIK_API_KEY.";
const NEXT_WITH_KEY: &str = "Дальше: naparnik в каталоге проекта.";

/// Installs into `home` under `shell` and returns what it printed; the key is not in it.
fn install_with_env(shell: &Shell, home: &Path, envs: &[(&str, &str)], binary: &Path) -> String {
    let args = ["--binary", binary.to_str().unwrap()];
    let r = run_script_env(shell, &script(), home, home, None, envs, &args);
    assert_eq!(r.code, Some(0), "{shell:?}: {}{}", r.stdout, r.stderr);
    assert!(!r.stdout.contains(FAKE_KEY), "{shell:?}: {}", r.stdout);
    assert!(!r.stderr.contains(FAKE_KEY), "{shell:?}: {}", r.stderr);
    r.stdout
}

fn assert_asks_for_a_key(stdout: &str) {
    assert_key_help(stdout);
    assert!(stdout.contains("Дальше: naparnik login"), "{stdout}");
    assert!(!stdout.contains(SAVED_FILE), "{stdout}");
    assert!(!stdout.contains(SAVED_ENV), "{stdout}");
}

fn assert_key_is_there(stdout: &str, note: &str) {
    let end = format!("\n\n{note}\n{NEXT_WITH_KEY}\n");
    assert!(stdout.contains(&end), "no {end:?} in\n{stdout}");
    assert!(!stdout.contains("portal.1c.ru"), "{stdout}");
    assert!(!stdout.contains("naparnik login"), "{stdout}");
}

/// `naparnik login` of the real program with the key on stdin: it saves the file where the program
/// itself looks for it.
fn save_key(home: &Path, envs: &[(&str, &str)]) {
    let mut login = Command::new(env!("CARGO_BIN_EXE_naparnik"))
        .arg("login")
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .envs(envs.iter().copied())
        // `login` asks the server about the key: a closed port here, so the key is saved
        // unchecked and nothing leaves this computer.
        .env("NAPARNIK_BASE_URL", "http://127.0.0.1:9")
        // Keeps the proxy settings of this computer out.
        .env("HTTPS_PROXY", "")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    login
        .stdin
        .take()
        .unwrap()
        .write_all(FAKE_KEY.as_bytes())
        .unwrap();
    assert!(login.wait().unwrap().success());
}

/// An update does not ask for the key `naparnik login` has saved, also with
/// `$XDG_CONFIG_HOME` (used on Linux, ignored on macOS as by the program).
#[test]
fn a_key_saved_by_login_is_not_asked_for_again() {
    let tmp = tempfile::tempdir().unwrap();
    let src = fake_binary(tmp.path(), "v1");
    let xdg = tmp.path().join("xdg config");
    let with_xdg = [("XDG_CONFIG_HOME", xdg.to_str().unwrap())];
    for (name, envs) in [("plain", &[][..]), ("with-xdg", &with_xdg[..])] {
        let home = new_home(&tmp.path().join(name));
        for shell in &shells() {
            assert_asks_for_a_key(&install_with_env(shell, &home, envs, &src));
        }
        save_key(&home, envs);
        for shell in &shells() {
            assert_key_is_there(&install_with_env(shell, &home, envs, &src), SAVED_FILE);
        }
    }
}

/// The variables that move the key or carry it. An empty or blank variable counts as not set.
#[test]
fn the_key_variables_are_respected_by_install_sh() {
    let tmp = tempfile::tempdir().unwrap();
    let home = new_home(tmp.path());
    let src = fake_binary(tmp.path(), "v1");
    let config = tmp.path().join("config dir");
    let key_file = tmp.path().join("own key");
    let config_dir = [("NAPARNIK_CONFIG_DIR", config.to_str().unwrap())];
    let own_file = [("NAPARNIK_API_KEY_FILE", key_file.to_str().unwrap())];
    for shell in &shells() {
        for blank in ["", "  "] {
            let envs = [("NAPARNIK_API_KEY", blank)];
            assert_asks_for_a_key(&install_with_env(shell, &home, &envs, &src));
        }
        let envs = [("NAPARNIK_API_KEY", FAKE_KEY)];
        assert_key_is_there(&install_with_env(shell, &home, &envs, &src), SAVED_ENV);
        assert_asks_for_a_key(&install_with_env(shell, &home, &config_dir, &src));
        assert_asks_for_a_key(&install_with_env(shell, &home, &own_file, &src));
    }
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("api_key"), FAKE_KEY).unwrap();
    std::fs::write(&key_file, FAKE_KEY).unwrap();
    for shell in &shells() {
        for envs in [&config_dir, &own_file] {
            assert_key_is_there(&install_with_env(shell, &home, envs, &src), SAVED_FILE);
        }
    }
    // install.ps1 runs only on Windows, where only ASCII is compared: its lines are checked here.
    let ps1 = std::fs::read_to_string(install_ps1()).unwrap();
    for line in [SAVED_FILE, SAVED_ENV, NEXT_WITH_KEY] {
        assert!(ps1.contains(&format!("'{line}'")), "no {line:?}");
    }
}

/// `install.ps1` does not run here: check that it prints the same key lines (`Write-Host '<line>'`)
/// and starts with a UTF-8 BOM, without which Windows PowerShell 5.1 misreads the Cyrillic text.
#[test]
fn install_ps1_prints_the_same_key_help() {
    let bytes = std::fs::read(install_ps1()).unwrap();
    assert!(
        bytes.starts_with(b"\xEF\xBB\xBF"),
        "install.ps1 needs a UTF-8 BOM"
    );
    let text = String::from_utf8(bytes).unwrap();
    for line in naparnik_core::config::KEY_HELP {
        assert!(
            !line.contains('\''),
            "{line:?} cannot go into a single-quoted string"
        );
        let call = format!("Write-Host '{line}'");
        assert!(
            text.lines().any(|l| l.trim() == call),
            "no {call:?} in install.ps1"
        );
    }
}

/// `install.ps1` (its registry branches run nowhere, so a check of its text): the usage line runs it with
/// `-ExecutionPolicy Bypass -File`; the user PATH is written as REG_EXPAND_SZ and announced with
/// WM_SETTINGCHANGE "Environment" (not through [Environment]::SetEnvironmentVariable, which writes
/// REG_SZ); the session's $env:Path gets the directory; entries are compared expanded.
#[test]
fn install_ps1_announces_and_compares_the_path_expanded() {
    let text = std::fs::read_to_string(install_ps1()).unwrap();
    let code: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .collect();
    let has = |needle: &str| code.iter().any(|l| l.contains(needle));
    assert!(
        text.lines()
            .take(10)
            .any(|l| l.contains("powershell -ExecutionPolicy Bypass -File .\\install.ps1")),
        "no usage line"
    );
    assert!(has("-Type ExpandString"));
    assert!(has("SendMessageTimeout($HWND_BROADCAST, $WM_SETTINGCHANGE"));
    assert!(has("$WM_SETTINGCHANGE = 0x1A"));
    assert!(has("'Environment'"));
    assert!(has("[Environment]::ExpandEnvironmentVariables($Entry)"));
    assert!(!has("SetEnvironmentVariable"), "writes REG_SZ");
    // Every PATH comparison goes through Test-PathEntry (no plain -ieq on the raw entry).
    assert!(
        !has("$_.TrimEnd('\\') -ieq"),
        "an unexpanded comparison is left"
    );
    assert!(
        has("$env:Path = (@($env:Path -split ';'"),
        "the session PATH is not updated"
    );
    // Set-UserPath announces every write.
    let set_user_path = text
        .split("function Set-UserPath")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .unwrap();
    assert!(
        set_user_path.contains("Send-EnvironmentChange"),
        "{set_user_path}"
    );
}

/// Where `pwsh` exists, the PATH-entry functions of `install.ps1` run
/// for real: taken out of the script's syntax tree, so nothing touches the registry.
#[test]
fn install_ps1_path_entries_are_compared_expanded_where_pwsh_exists() {
    let Some(pwsh) = find_program("pwsh") else {
        eprintln!("pwsh not found: skipped");
        return;
    };
    let probe = r#"
$errs = $null; $tok = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($args[0], [ref]$tok, [ref]$errs)
if ($errs.Count -gt 0) { throw "parse errors: $errs" }
foreach ($n in 'Test-PathEntry', 'Get-PathWithout') {
    $f = $ast.Find({ param($a) $a -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $a.Name -eq $n }, $true)
    . ([scriptblock]::Create($f.Extent.Text))
}
$d = 'C:\Users\u\AppData\Local\Programs\naparnik'
Write-Output (Test-PathEntry '%LOCALAPPDATA%\Programs\naparnik' $d)
Write-Output (Test-PathEntry 'c:\users\U\appdata\local\programs\NAPARNIK\' $d)
Write-Output (Test-PathEntry '%LOCALAPPDATA%\Programs\naparnik2' $d)
Write-Output ((Get-PathWithout "C:\a;%LOCALAPPDATA%\Programs\naparnik;;$d\;C:\b" $d) -join '|')
"#;
    let out = Command::new(pwsh)
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!("& {{ {probe} }} '{}'", install_ps1().display()))
        .env("LOCALAPPDATA", "C:\\Users\\u\\AppData\\Local")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<&str> = stdout.lines().map(str::trim).collect();
    assert_eq!(lines, ["True", "True", "False", "C:\\a|C:\\b"], "{stdout}");
}

/// `install.ps1` split into its top-level lines and its functions (name, body lines); a function
/// starts with `function <Name>` in column 0 and ends at a `}` alone in column 0. Comment lines
/// are left out.
fn ps1_structure(text: &str) -> (Vec<&str>, Vec<(String, Vec<&str>)>) {
    let mut top = Vec::new();
    let mut functions: Vec<(String, Vec<&str>)> = Vec::new();
    let mut current: Option<(String, Vec<&str>)> = None;
    for line in text.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        if let Some((_, body)) = &mut current {
            if line == "}" {
                functions.extend(current.take());
            } else {
                body.push(line);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("function ") {
            let name = rest
                .split(['(', ' ', '{'])
                .next()
                .unwrap_or_default()
                .to_owned();
            current = Some((name, Vec::new()));
            continue;
        }
        top.push(line);
    }
    assert!(current.is_none(), "a function of install.ps1 is not closed");
    (top, functions)
}

fn calls(line: &str, names: &[String]) -> bool {
    names.iter().any(|n| line.contains(n.as_str()))
}

/// The functions with one of `tokens`, directly or through another one (a fixpoint).
fn functions_touching(functions: &[(String, Vec<&str>)], tokens: &[&str]) -> Vec<String> {
    let mut touching: Vec<String> = Vec::new();
    loop {
        let before = touching.len();
        for (name, body) in functions {
            if !touching.contains(name)
                && body
                    .iter()
                    .any(|l| tokens.iter().any(|t| l.contains(t)) || calls(l, &touching))
            {
                touching.push(name.clone());
            }
        }
        if touching.len() == before {
            return touching;
        }
    }
}

/// With `-NoPath` no code that reads or writes the registry, announces the change or sets
/// the session PATH is reachable: every such line is inside a function; those functions (and the
/// ones calling them) are called only from each other and from top-level lines that start with
/// `if (-not $NoPath)`. The script never asks anything or opens a window (it runs over ssh).
#[test]
fn install_ps1_no_path_reaches_no_registry_code() {
    let text = std::fs::read_to_string(install_ps1()).unwrap();
    assert!(text.contains("[switch]$NoPath"), "no -NoPath switch");
    for banned in [
        "Read-Host",
        "Start-Process",
        "PromptForChoice",
        "-Confirm",
        "MessageBox",
        "Out-GridView",
        "pause",
    ] {
        assert!(
            !text.to_lowercase().contains(&banned.to_lowercase()),
            "{banned} in install.ps1"
        );
    }
    let (top, functions) = ps1_structure(&text);
    let tokens = [
        "HKCU:",
        "-LiteralPath $Key",
        "Registry::",
        "SendMessageTimeout",
        "Set-ItemProperty",
        "SetEnvironmentVariable",
        "$env:Path",
    ];
    let touching = functions_touching(&functions, &tokens);
    for needed in [
        "Add-ToUserPath",
        "Remove-FromUserPath",
        "Get-UserPath",
        "Set-UserPath",
    ] {
        assert!(
            touching.iter().any(|n| n == needed),
            "{needed}: {touching:?}"
        );
    }
    assert!(
        !touching.iter().any(|n| n == "Remove-OldCopy"),
        "{touching:?}"
    );
    // Printed advice (Write-Host) is not code, and the default of the tests' parameter only names
    // the key.
    let default_key = r"[string]$EnvironmentKey = 'HKCU:\Environment'";
    for line in top
        .iter()
        .filter(|l| !l.trim_start().starts_with("Write-Host") && l.trim() != default_key)
    {
        assert!(
            !tokens.iter().any(|t| line.contains(t)),
            "PATH state touched at the top level: {line}"
        );
        if calls(line, &touching) {
            assert!(
                line.trim_start().starts_with("if (-not $NoPath) {"),
                "not guarded by -NoPath: {line}"
            );
        }
    }
    // The README names the switch.
    let readme =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md"))
            .unwrap();
    assert!(
        readme.contains("-NoPath"),
        "README does not mention -NoPath"
    );
}

/// A running naparnik.exe (locked by Windows) is renamed aside before the new copy goes in,
/// and the set-aside files are removed by a later run. A failed rename must not blame a running copy.
#[test]
fn install_ps1_replaces_a_running_copy_by_renaming_it() {
    let text = std::fs::read_to_string(install_ps1()).unwrap();
    let (top, _) = ps1_structure(&text);
    let joined = top.join("\n");
    let aside = joined
        .find("Invoke-WithSharingRetry { Move-Item -LiteralPath $dest -Destination $old")
        .expect("the old copy is not renamed");
    let put = joined
        .find("Invoke-WithSharingRetry { Move-Item -LiteralPath $new -Destination $dest")
        .expect("the new copy is not moved in");
    assert!(aside < put, "the old copy must go aside first");
    assert!(joined.contains("Remove-OldCopy"));
    assert!(joined.contains("$(Get-BusyHint) Запустите install.ps1 ещё раз чуть позже."));
    assert!(
        text.contains("Другая программа открыла файл и не даёт его переименовать или удалить.")
    );
    assert!(!text.contains("Закройте их"));
    assert!(!joined.contains("Copy-Item -LiteralPath $Binary -Destination $dest"));
}

/// The quoted text of the first string literal of `line` (`'…'` or `"…"`), if any.
fn first_literal(line: &str) -> Option<&str> {
    let start = line.find(['\'', '"'])?;
    let quote = line[start..].chars().next()?;
    let rest = &line[start + 1..];
    Some(&rest[..rest.find(quote)?])
}

/// Everything the installers print is in one language, Russian: every message line (`printf` /
/// `echo` in install.sh, `Write-Host` / `Write-Error` / `Fail` / `WriteErrorLine` in install.ps1)
/// has Cyrillic.
/// Exceptions: empty lines and indented lines that are a command to copy (the PATH lines).
#[test]
fn the_installers_speak_russian() {
    let cyrillic = |t: &str| t.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    let sh = std::fs::read_to_string(script()).unwrap();
    let ps1 = std::fs::read_to_string(install_ps1()).unwrap();
    let mut checked = 0;
    for (name, text, calls) in [
        ("install.sh", &sh, &["printf ", "echo "][..]),
        (
            "install.ps1",
            &ps1,
            &["Write-Host ", "Write-Error ", "Fail ", "WriteErrorLine("][..],
        ),
    ] {
        for line in text.lines().map(str::trim) {
            if line.starts_with('#') {
                continue;
            }
            // The first literal after the call (`[ -n "$2" ] || { echo "…"; }`).
            let Some(at) = calls.iter().filter_map(|c| line.find(c)).min() else {
                continue;
            };
            let Some(literal) = first_literal(&line[at..]) else {
                continue;
            };
            if literal.is_empty() || literal.starts_with("    ") {
                continue;
            }
            // `printf` with only a format of placeholders (`'%s\n'`) is not a message.
            if literal.trim_start_matches("%s").trim() == "\\n" {
                continue;
            }
            checked += 1;
            assert!(cyrillic(literal), "{name}: not Russian: {line}");
        }
    }
    assert!(checked > 20, "only {checked} message lines found");
}
