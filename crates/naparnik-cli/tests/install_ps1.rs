//! `scripts/install.ps1` run for real on Windows, `-InstallDir` in a temporary directory: updating
//! and uninstalling while the installed program runs, with `-NoPath`, so no registry value is
//! written ("Running" is the installed `naparnik login` waiting for a key on a piped stdin); and
//! the PATH entry, written to a registry key of the test's own (`-EnvironmentKey`), never to the
//! user's PATH. Every scenario runs under Windows PowerShell and, where installed, `PowerShell` 7.
//! Tests that check Russian messages request UTF-8.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ffi::OsStr;
use std::io::Write as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// `FILE_SHARE_READ`: others may read the file, not rename or delete it.
const SHARE_READ: u32 = 1;
const SHARING_VIOLATION: i32 = 32;

#[test]
fn the_quick_start_and_installer_describe_the_same_sandbox_default() {
    let quick_start = include_str!("../../../scripts/quickstart/windows.txt");
    let installer = include_str!("../../../scripts/install.ps1");
    let default = "По умолчанию песочница команд в Windows выключена";
    assert!(quick_start.contains(default));
    assert!(installer.contains(default));
}

/// A rename needs DELETE access. Probe it without moving the file or stopping the running copy.
fn rename_access(path: &Path) -> std::io::Result<()> {
    const DELETE: u32 = 0x0001_0000;
    std::fs::OpenOptions::new()
        .access_mode(DELETE)
        .open(path)
        .map(drop)
}

/// Wait for handles without `FILE_SHARE_DELETE` to close before checking deferred cleanup.
fn wait_for_rename(path: &Path) {
    retry_sharing_violation(path, || rename_access(path));
}

fn retry_sharing_violation(path: &Path, mut operation: impl FnMut() -> std::io::Result<()>) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while let Err(error) = operation() {
        assert!(
            error.raw_os_error() == Some(SHARING_VIOLATION) && Instant::now() < deadline,
            "cannot access {}: {error}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `powershell.exe` (5.1) and, when present, `pwsh.exe` from PATH.
fn powershells() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found: Vec<PathBuf> = ["powershell.exe", "pwsh.exe"]
        .iter()
        .filter_map(|name| {
            std::env::split_paths(&path)
                .map(|dir| dir.join(name))
                .find(|candidate| candidate.is_file())
        })
        .collect();
    assert!(!found.is_empty(), "no PowerShell in PATH");
    // Not captured by the test harness: the CI log shows which editions ran.
    writeln!(std::io::stderr(), "install.ps1 runs under {found:?}").unwrap();
    found
}

/// A process of the installed program; ended by its handle when the test is done with it.
struct Running(Child);

impl Running {
    fn id(&self) -> u32 {
        self.0.id()
    }

    fn assert_running(&mut self) {
        assert!(self.0.try_wait().unwrap().is_none(), "the program ended");
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let ended = self.0.wait();
        if !std::thread::panicking() {
            ended.expect("wait for the installed program to exit");
        }
    }
}

struct Setup {
    tmp: tempfile::TempDir,
    shell: PathBuf,
    dir: PathBuf,
}

impl Setup {
    fn new(shell: &Path) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("install dir");
        Self {
            tmp,
            shell: shell.to_owned(),
            dir,
        }
    }

    fn dest(&self) -> PathBuf {
        self.dir.join("naparnik.exe")
    }

    /// A distinct build of the program: the real one with `tag` appended (still runs).
    fn build(&self, tag: &str) -> PathBuf {
        let dir = self.tmp.path().join(tag);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("naparnik.exe");
        let mut bytes = std::fs::read(env!("CARGO_BIN_EXE_naparnik")).unwrap();
        bytes.extend_from_slice(tag.as_bytes());
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn script(&self, args: &[&OsStr]) -> Output {
        self.script_env(&[], args)
    }

    /// [`Setup::script`] with more variables. The user's own settings and key variables are never
    /// seen: `%APPDATA%` is a temporary directory.
    fn script_env(&self, envs: &[(&str, &OsStr)], args: &[&OsStr]) -> Output {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install.ps1");
        Command::new(&self.shell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
            ])
            .arg("-File")
            .arg(script)
            .arg("-NoPath")
            .arg("-InstallDir")
            .arg(&self.dir)
            .args(args)
            // Inherited from another PowerShell edition it breaks the module loading.
            .env_remove("PSModulePath")
            .env_remove("NAPARNIK_API_KEY")
            .env_remove("NAPARNIK_API_KEY_FILE")
            .env_remove("NAPARNIK_CONFIG_DIR")
            .env("APPDATA", self.tmp.path().join("appdata"))
            .envs(envs.iter().copied())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// Installs `binary`, expects success and the installed version as the last line.
    fn install(&self, binary: &Path) -> Output {
        self.install_env(&[], binary)
    }

    fn install_env(&self, envs: &[(&str, &OsStr)], binary: &Path) -> Output {
        let out = self.script_env(envs, &["-Binary".as_ref(), binary.as_os_str()]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "installing {} with {}: {}",
            binary.display(),
            self.shell.display(),
            show(&out)
        );
        assert_eq!(read(&self.dest()), read(binary), "{}", show(&out));
        let version = Command::new(self.dest()).arg("--version").output().unwrap();
        assert!(version.status.success(), "{}", show(&version));
        let version = String::from_utf8(version.stdout).unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let last = stdout.lines().rfind(|line| !line.trim().is_empty());
        assert_eq!(last, Some(version.trim()), "{}", show(&out));
        out
    }

    fn uninstall(&self) -> Output {
        self.script(&["-Uninstall".as_ref()])
    }

    /// Starts the installed program; it waits for the end of its stdin.
    fn start(&self) -> Running {
        let child = Command::new(self.dest())
            .arg("login")
            .env_remove("NAPARNIK_API_KEY")
            .env("NAPARNIK_CONFIG_DIR", self.tmp.path().join("config"))
            .env("NAPARNIK_DATA_DIR", self.tmp.path().join("data"))
            .env("NAPARNIK_WORKMATE_HOME", self.tmp.path().join("home"))
            // Keeps the proxy settings of this computer out.
            .env("HTTPS_PROXY", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut running = Running(child);
        running.assert_running();
        running
    }

    /// The names in the install directory, sorted.
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

fn show(out: &Output) -> String {
    format!(
        "{:?}\n{}\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The error names the process by number, followed by its start time.
fn assert_fails_naming(out: &Output, process: &Running) {
    assert_eq!(out.status.code(), Some(1), "{}", show(out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!(" {} (", process.id())),
        "process {} is not named: {}",
        process.id(),
        show(out)
    );
}

/// An invented key: the installer only looks whether a key is there and never prints it.
const FAKE_KEY: &str = "nk-test-installer-0000";

/// Installs and returns stdout; the key is nowhere in the output.
fn install_output(setup: &Setup, envs: &[(&str, &OsStr)], binary: &Path) -> String {
    let out = setup.install_env(envs, binary);
    assert!(!show(&out).contains(FAKE_KEY), "{}", show(&out));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

// Only ASCII is compared: the key help names portal.1c.ru, the line about the variable names it,
// and every closing line has ": naparnik " after its first word.
fn assert_asks_for_a_key(stdout: &str) {
    assert!(stdout.contains("portal.1c.ru"), "{stdout}");
    assert!(stdout.contains(": naparnik login"), "{stdout}");
}

fn assert_key_is_there(stdout: &str, from_variable: bool) {
    assert!(!stdout.contains("portal.1c.ru"), "{stdout}");
    assert!(!stdout.contains("naparnik login"), "{stdout}");
    assert!(stdout.contains(": naparnik "), "{stdout}");
    let named = stdout.contains("NAPARNIK_API_KEY");
    assert_eq!(named, from_variable, "{stdout}");
}

fn save_key(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, FAKE_KEY).unwrap();
}

/// An update does not ask for a key that is already there.
#[test]
fn a_key_that_is_there_is_not_asked_for_again() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let v1 = setup.build("v1");
        let config = setup.tmp.path().join("config dir");
        let key_file = setup.tmp.path().join("own key");
        let config_dir = [("NAPARNIK_CONFIG_DIR", config.as_os_str())];
        let own_file = [("NAPARNIK_API_KEY_FILE", key_file.as_os_str())];
        assert_asks_for_a_key(&install_output(&setup, &[], &v1));
        for blank in ["", "  "] {
            let envs = [("NAPARNIK_API_KEY", OsStr::new(blank))];
            assert_asks_for_a_key(&install_output(&setup, &envs, &v1));
        }
        let envs = [("NAPARNIK_API_KEY", OsStr::new(FAKE_KEY))];
        assert_key_is_there(&install_output(&setup, &envs, &v1), true);

        save_key(&setup.tmp.path().join("appdata/naparnik/api_key"));
        assert_key_is_there(&install_output(&setup, &[], &v1), false);
        // The variables move the key: the file in %APPDATA% is not the one then.
        assert_asks_for_a_key(&install_output(&setup, &config_dir, &v1));
        assert_asks_for_a_key(&install_output(&setup, &own_file, &v1));
        save_key(&config.join("api_key"));
        save_key(&key_file);
        assert_key_is_there(&install_output(&setup, &config_dir, &v1), false);
        assert_key_is_there(&install_output(&setup, &own_file, &v1), false);
    }
}

/// `bytes` with every `from` replaced by the equally long `to`.
fn patched(mut bytes: Vec<u8>, from: &str, to: &str) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let mut found = 0;
    for at in 0..=bytes.len() - from.len() {
        if bytes[at..].starts_with(from.as_bytes()) {
            bytes[at..at + to.len()].copy_from_slice(to.as_bytes());
            found += 1;
        }
    }
    assert!(found > 0, "no {from:?} in the program");
    bytes
}

/// The update names both versions; an installed copy that does not run stops nothing.
#[test]
fn an_update_names_the_old_version_when_there_is_one() {
    let now = naparnik_core::VERSION;
    let before = format!("9{}", &now[1..]);
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let (old, new, same) = (setup.build("v1"), setup.build("v2"), setup.build("v3"));
        let bytes = patched(read(&old), &format!("{now} ("), &format!("{before} ("));
        std::fs::write(&old, bytes).unwrap();
        assert!(!install_output(&setup, &[], &old).contains(" -> "));
        let update = install_output(&setup, &[], &new);
        assert!(update.contains(&format!(": {before} -> {now}")), "{update}");
        let again = install_output(&setup, &[], &same);
        assert!(!again.contains(" -> "), "{again}");
        assert!(again.contains(&format!(" {now} ")), "{again}");
        let dest = setup.dest();
        retry_sharing_violation(&dest, || std::fs::write(&dest, "not a program"));
        let repaired = install_output(&setup, &[], &new);
        assert!(!repaired.contains(" -> "), "{repaired}");
    }
}

#[test]
fn a_failed_first_install_removes_only_its_own_empty_directory() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let broken = setup.tmp.path().join("broken.exe");
        std::fs::write(&broken, "not a program").unwrap();
        let fail = || {
            let out = setup.script(&["-Binary".as_ref(), broken.as_os_str()]);
            assert_eq!(out.status.code(), Some(1), "{}", show(&out));
        };
        fail();
        assert!(!setup.dir.exists());
        std::fs::create_dir(&setup.dir).unwrap();
        fail();
        assert!(setup.dir.is_dir());
        assert!(setup.files().is_empty());

        let setup = Setup::new(&shell);
        let hooks = r"
function Copy-Item($LiteralPath, $Destination) {
    [IO.File]::WriteAllText((Join-Path $env:NK_DIR 'mine'), 'keep')
    throw 'copy interrupted'
}";
        let out = run_with_hooks(&setup, &broken, hooks);
        assert!(!out.status.success(), "{}", show(&out));
        assert_eq!(read(&setup.dir.join("mine")), b"keep");
    }
}

#[test]
fn a_bad_candidate_leaves_the_working_program_in_place() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let v1 = setup.build("v1");
        setup.install(&v1);
        let broken = setup.tmp.path().join("naparnik.exe");
        std::fs::write(&broken, "not a program").unwrap();
        // The test harness is executable but rejects --version.
        for candidate in [broken, std::env::current_exe().unwrap()] {
            let out = setup.script(&["-Binary".as_ref(), candidate.as_os_str()]);
            assert_eq!(out.status.code(), Some(1), "{}", show(&out));
            assert!(show(&out).contains("Windows"), "{}", show(&out));
            assert_eq!(read(&setup.dest()), read(&v1));
            assert_eq!(setup.files(), ["naparnik.exe"]);
        }
    }
}

#[test]
fn a_failed_retry_preserves_the_only_copy_after_an_interruption() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let v1 = setup.build("v1");
        setup.install(&v1);
        let old = setup.dir.join("naparnik.exe.old");
        retry_sharing_violation(&setup.dest(), || std::fs::rename(setup.dest(), &old));
        let legacy = setup.dir.join("naparnik.exe.new");
        std::fs::write(&legacy, "locked").unwrap();
        let _hold = hold_for_reading(&legacy);
        // With a private staging name the retry gets as far as validation.
        let broken = setup.tmp.path().join("naparnik.exe");
        std::fs::write(&broken, "not a program").unwrap();
        let out = setup.script(&["-Binary".as_ref(), broken.as_os_str()]);
        assert_eq!(out.status.code(), Some(1), "{}", show(&out));
        assert_eq!(read(&setup.dest()), read(&v1));
        assert_eq!(setup.files(), ["naparnik.exe", "naparnik.exe.new"]);
    }
}

#[test]
fn without_a_record_the_most_recent_marked_copy_wins() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let (v1, v2) = (setup.build("v1"), setup.build("v2"));
        setup.install(&v1);
        let older = setup.dir.join("naparnik.exe.old");
        let newer = setup.dir.join("naparnik.exe.old.2");
        // Keep the first backup outside the directory until the second install finishes.
        let parked = setup.tmp.path().join("parked");
        retry_sharing_violation(&setup.dest(), || std::fs::rename(setup.dest(), &parked));
        setup.install(&v2);
        retry_sharing_violation(&setup.dest(), || std::fs::rename(setup.dest(), &newer));
        std::fs::rename(parked, &older).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&older)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        let missing = setup.tmp.path().join("missing.exe");
        let out = setup.script(&["-Binary".as_ref(), missing.as_os_str()]);
        assert_eq!(out.status.code(), Some(1), "{}", show(&out));
        assert_eq!(read(&setup.dest()), read(&v2));
        assert_eq!(read(&older), read(&v1));
    }
}

#[test]
fn recovery_retries_a_busy_backup() {
    // Signal the actual retry, independent of shell startup. Leave file access and hashing intact.
    let hooks = r"
function Start-Sleep([int]$Milliseconds) {
    [IO.File]::WriteAllText((Join-Path $env:NK_DIR 'retry'), 'waiting')
    Microsoft.PowerShell.Utility\Start-Sleep -Milliseconds $Milliseconds
}";
    for shell in powershells() {
        let setup = Setup::new(&shell);
        std::fs::create_dir(&setup.dir).unwrap();
        let original = setup.build("original");
        // A .saved file can only be restored through the recorded digest.
        let backup = setup.dir.join("naparnik.exe.saved");
        std::fs::copy(&original, &backup).unwrap();
        let hash = powershell(
            &shell,
            &[("NK_BACKUP", backup.as_os_str())],
            "(Get-FileHash -LiteralPath $env:NK_BACKUP).Hash",
        );
        let record = setup
            .dir
            .join("naparnik.1.00000000000000000000000000000000.new.exe.restore");
        std::fs::write(record, format!("naparnik.exe.saved {hash}")).unwrap();
        let hold = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&backup)
            .unwrap();
        let retry = setup.dir.join("retry");
        let missing = setup.tmp.path().join("missing.exe");
        let out = std::thread::scope(|scope| {
            let run = scope.spawn(|| run_with_hooks(&setup, &missing, hooks));
            let deadline = Instant::now() + Duration::from_secs(30);
            while !retry.exists() && !run.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            let retried = retry.exists();
            std::thread::sleep(Duration::from_secs(1));
            drop(hold);
            let out = run.join().unwrap();
            assert!(
                retried,
                "no retry under {}: {}",
                shell.display(),
                show(&out)
            );
            out
        });
        assert_eq!(out.status.code(), Some(1), "{}", show(&out));
        assert!(!backup.exists(), "{}", show(&out));
        assert_eq!(read(&setup.dest()), read(&original));
    }
}

#[test]
fn an_unmarked_backup_is_restored_before_checking_the_archive() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        std::fs::create_dir(&setup.dir).unwrap();
        let v1 = setup.build("v1");
        let foreign = setup.dir.join("naparnik.exe.old");
        std::fs::write(&foreign, "mine").unwrap();
        let missing = setup.tmp.path().join("missing.exe");
        let retry = || setup.script(&["-Binary".as_ref(), missing.as_os_str()]);
        let out = retry();
        assert_eq!(out.status.code(), Some(1), "{}", show(&out));
        assert!(show(&out).contains("naparnik.exe.old"), "{}", show(&out));
        assert!(!setup.dest().exists());

        std::fs::copy(&v1, setup.dir.join("naparnik.exe.old.2")).unwrap();
        let out = retry();
        assert_eq!(out.status.code(), Some(1), "{}", show(&out));
        assert_eq!(read(&setup.dest()), read(&v1));
        assert_eq!(read(&foreign), b"mine");
        assert_eq!(setup.files(), ["naparnik.exe", "naparnik.exe.old"]);
    }
}

fn run_with_hooks(setup: &Setup, binary: &Path, hooks: &str) -> Output {
    let script = script_path();
    let envs = [
        ("NK_SCRIPT", script.as_os_str()),
        ("NK_DIR", setup.dir.as_os_str()),
        ("NK_BINARY", binary.as_os_str()),
        ("APPDATA", setup.tmp.path().as_os_str()),
    ];
    let code =
        format!("{hooks}\n& $env:NK_SCRIPT -NoPath -InstallDir $env:NK_DIR -Binary $env:NK_BINARY");
    shell_output(&setup.shell, &envs, &code)
}

#[test]
fn cleanup_warns_about_copies_with_reserved_names() {
    let utf8 = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)";
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let binary = setup.build("v1");
        setup.install(&binary);
        let copy = setup.dir.join("naparnik.exe.old");
        std::fs::copy(setup.dest(), &copy).unwrap();
        let out = run_with_hooks(&setup, &binary, utf8);
        assert!(out.status.success(), "{}", show(&out));
        let message = show(&out);
        assert!(
            message.lines().any(|line| {
                line.contains("naparnik.exe.old")
                    && line.contains("Установщик сам создаёт")
                    && line.contains("личные копии")
            }),
            "{message}"
        );
    }
}

#[test]
fn the_sandbox_hint_names_the_default_and_the_status_command() {
    // With a key set, the login instructions cannot supply the mention of doctor.
    let hooks = format!(
        "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n\
         $env:NAPARNIK_API_KEY = '{FAKE_KEY}'"
    );
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let out = run_with_hooks(&setup, &setup.build("v1"), &hooks);
        assert!(out.status.success(), "{}", show(&out));
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(
            stdout.contains("По умолчанию песочница команд в Windows выключена"),
            "{stdout}"
        );
        assert!(stdout.contains("naparnik doctor"), "{stdout}");
    }
}

#[test]
fn a_staged_copy_that_cannot_be_flushed_never_replaces_the_program() {
    // Permit reading, executing, renaming and deleting the copy, but no write handle for a flush.
    let hooks = r"
function Copy-Item($LiteralPath, $Destination) {
    Microsoft.PowerShell.Management\Copy-Item -LiteralPath $LiteralPath -Destination $Destination
    $global:hold = [IO.File]::Open($Destination, 'Open', 'Read', 'Read, Delete')
    Write-Host 'holding-staged-file'
}";
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let v1 = setup.build("v1");
        setup.install(&v1);
        let out = run_with_hooks(&setup, &setup.build("v2"), hooks);
        assert!(show(&out).contains("holding-staged-file"), "{}", show(&out));
        assert!(!out.status.success(), "{}", show(&out));
        assert_eq!(read(&setup.dest()), read(&v1));
        assert_eq!(setup.files(), ["naparnik.exe"]);
    }
}

#[test]
fn stopping_before_the_second_rename_rolls_back_immediately() {
    // exit unwinds finally without throwing a catchable error.
    let hooks = r"
function Move-Item($LiteralPath, $Destination) {
    if ($LiteralPath -like '*.new.exe') {
        Write-Host 'stopping-before-put'
        exit 73
    }
    Microsoft.PowerShell.Management\Move-Item -LiteralPath $LiteralPath -Destination $Destination
}";
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let v1 = setup.build("v1");
        setup.install(&v1);
        let out = run_with_hooks(&setup, &setup.build("v2"), hooks);
        assert!(show(&out).contains("stopping-before-put"), "{}", show(&out));
        assert_eq!(read(&setup.dest()), read(&v1));
        assert_eq!(setup.files(), ["naparnik.exe"]);
    }
}

#[test]
fn abrupt_exit_restores_the_exact_backup_even_without_streams_or_an_archive() {
    // Simulate a volume without streams. End only the test shell, before Move-Item
    // returns to the script and without unwinding any finally blocks.
    let hooks = r"
function Set-Content($LiteralPath, $Stream, $Value) {
    if ($Stream) { return }
    throw 'unexpected write'
}
function Move-Item($LiteralPath, $Destination) {
    Microsoft.PowerShell.Management\Move-Item -LiteralPath $LiteralPath -Destination $Destination
    [Environment]::Exit(74)
}";
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let (v1, v2, v3) = (setup.build("v1"), setup.build("v2"), setup.build("v3"));
        setup.install(&v1);
        let older = setup.dir.join("naparnik.exe.old");
        retry_sharing_violation(&setup.dest(), || std::fs::rename(setup.dest(), &older));
        std::fs::write(setup.dest(), read(&v2)).unwrap();
        let out = run_with_hooks(&setup, &v3, hooks);
        assert_eq!(out.status.code(), Some(74), "{}", show(&out));
        assert!(!setup.dest().exists());
        assert_eq!(read(&setup.dir.join("naparnik.exe.old.2")), read(&v2));
        let missing = setup.tmp.path().join("missing.exe");
        let retry = setup.script(&["-Binary".as_ref(), missing.as_os_str()]);
        assert_eq!(retry.status.code(), Some(1), "{}", show(&retry));
        assert_eq!(read(&setup.dest()), read(&v2));
        assert_eq!(read(&older), read(&v1));
        setup.install(&v3);
        assert_eq!(setup.files(), ["naparnik.exe"]);
    }
}

#[test]
fn failed_rollback_keeps_both_copies_until_recovery() {
    let hooks = r"
function Move-Item($LiteralPath, $Destination) {
    if ($Destination -like '*\naparnik.exe') { throw 'blocked' }
    Microsoft.PowerShell.Management\Move-Item -LiteralPath $LiteralPath -Destination $Destination
}";
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let (v1, v2) = (setup.build("v1"), setup.build("v2"));
        setup.install(&v1);
        let out = run_with_hooks(&setup, &v2, hooks);
        assert!(!out.status.success(), "{}", show(&out));
        assert!(!setup.dest().exists());
        let files = setup.files();
        let staged = files.iter().find(|s| s.ends_with(".new.exe")).unwrap();
        assert!(show(&out).contains(staged), "{}", show(&out));
        assert_eq!(read(&setup.dir.join(staged)), read(&v2));
        assert_eq!(read(&setup.dir.join("naparnik.exe.old")), read(&v1));
        let retry = setup.install(&v1);
        assert!(
            show(&retry).contains("naparnik.exe.old"),
            "{}",
            show(&retry)
        );
        assert_eq!(setup.files(), ["naparnik.exe"]);
    }
}

#[test]
fn an_unblock_error_does_not_replace_the_version_check() {
    let hooks = r"
function Unblock-File {
    [CmdletBinding()] param([string]$LiteralPath)
    Write-Error 'no streams'
}";
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let v1 = setup.build("v1");
        for _ in 0..2 {
            let out = run_with_hooks(&setup, &v1, hooks);
            assert!(out.status.success(), "{}", show(&out));
            assert_eq!(read(&setup.dest()), read(&v1));
        }
        let bad = setup.tmp.path().join("bad.exe");
        std::fs::write(&bad, "incomplete").unwrap();
        let out = run_with_hooks(&setup, &bad, hooks);
        assert!(!out.status.success(), "{}", show(&out));
        assert_eq!(read(&setup.dest()), read(&v1));
    }
}

#[test]
fn uninstall_accepts_a_damaged_copy_only_with_matching_contents() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let binary = setup.build("v1");
        setup.install(&binary);
        let dest = setup.dest();
        retry_sharing_violation(&dest, || std::fs::write(&dest, "truncated"));
        let uninstall = || {
            setup.script(&[
                "-Uninstall".as_ref(),
                "-Binary".as_ref(),
                binary.as_os_str(),
            ])
        };
        let out = uninstall();
        assert_eq!(out.status.code(), Some(1), "{}", show(&out));
        assert_eq!(read(&dest), b"truncated");
        std::fs::write(&binary, "truncated").unwrap();
        let out = uninstall();
        assert_eq!(out.status.code(), Some(0), "{}", show(&out));
        assert!(setup.files().is_empty());

        // Model a marked file that cannot be started. The archive is no longer there.
        std::fs::write(&dest, "blocked").unwrap();
        let code = r"
$ErrorActionPreference = 'Stop'
$hash = (Get-FileHash -LiteralPath $env:NK_DEST).Hash
Set-Content -LiteralPath $env:NK_DEST -Stream naparnik.installer -Value $hash -Encoding ASCII -NoNewline";
        powershell(&shell, &[("NK_DEST", dest.as_os_str())], code);
        let out = setup.uninstall();
        assert_eq!(out.status.code(), Some(0), "{}", show(&out));
        assert!(setup.files().is_empty());
    }
}

#[test]
fn a_lock_on_the_old_staging_name_does_not_block_installation() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        std::fs::create_dir(&setup.dir).unwrap();
        let legacy = setup.dir.join("naparnik.exe.new");
        std::fs::write(&legacy, "mine").unwrap();
        let _hold = hold_for_reading(&legacy);
        setup.install(&setup.build("v1"));
        assert_eq!(read(&legacy), b"mine");
        assert_eq!(setup.files(), ["naparnik.exe", "naparnik.exe.new"]);
    }
}

#[test]
fn a_second_installer_cannot_replace_the_first_installers_copy() {
    // Start a second process at a known point in the first install, without timing assumptions.
    let code = r"
$ErrorActionPreference = 'Stop'
function Unblock-File([string]$LiteralPath) {
    $ErrorActionPreference = 'Continue'
    & $env:NK_SHELL -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $env:NK_SCRIPT -NoPath -InstallDir $env:NK_DIR -Binary $env:NK_SECOND 2>&1 | Out-Null
    Write-Host ('second=' + $LASTEXITCODE)
}
& $env:NK_SCRIPT -NoPath -InstallDir $env:NK_DIR -Binary $env:NK_FIRST
";
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let (first, second) = (setup.build("first"), setup.build("second"));
        let script = script_path();
        let envs = [
            ("NK_SCRIPT", script.as_os_str()),
            ("NK_SHELL", shell.as_os_str()),
            ("NK_DIR", setup.dir.as_os_str()),
            ("NK_FIRST", first.as_os_str()),
            ("NK_SECOND", second.as_os_str()),
            ("APPDATA", setup.tmp.path().as_os_str()),
        ];
        let out = powershell(&shell, &envs, code);
        assert!(out.contains("second=1"), "{out}");
        assert_eq!(read(&setup.dest()), read(&first));
        assert_eq!(setup.files(), ["naparnik.exe"]);
    }
}

#[test]
fn unrelated_files_survive_replacement_and_uninstall() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        std::fs::create_dir(&setup.dir).unwrap();
        let names = [
            "naparnik.123.0123456789abcdef0123456789abcde.new.exe",
            "naparnik.exe.new",
            "naparnik.exe.old",
            "naparnik.exe.old.2",
            "naparnik.exe.saved",
        ];
        for name in names {
            std::fs::write(setup.dir.join(name), name).unwrap();
        }
        let other = std::env::current_exe().unwrap();
        std::fs::copy(&other, setup.dest()).unwrap();
        let out = setup.uninstall();
        assert_eq!(out.status.code(), Some(1), "{}", show(&out));
        assert_eq!(read(&setup.dest()), read(&other));
        let out = setup.install(&setup.build("v1"));
        assert!(
            show(&out).contains("naparnik.exe.saved.2"),
            "{}",
            show(&out)
        );
        let out = setup.uninstall();
        assert_eq!(out.status.code(), Some(0), "{}", show(&out));
        assert_eq!(read(&setup.dir.join("naparnik.exe.saved.2")), read(&other));
        for name in names {
            assert_eq!(read(&setup.dir.join(name)), name.as_bytes());
        }
    }
}

fn with_version(setup: &Setup, version: &str) -> PathBuf {
    let path = setup.build(version);
    let now = naparnik_core::VERSION;
    let padded = format!("{version:width$} (", width = now.len());
    let bytes = patched(read(&path), &format!("{now} ("), &padded);
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn only_a_release_downgrade_warns_about_settings() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let earlier = with_version(&setup, "0.3.70");
        let later = with_version(&setup, "0.3.71");
        let dev = with_version(&setup, "0.3.0-dev");
        let warns = |path: &Path| install_output(&setup, &[], path).contains("config.toml");
        assert!(!warns(&earlier));
        assert!(!warns(&later));
        assert!(warns(&earlier));
        assert!(!warns(&dev));
    }
}

#[test]
fn two_updates_in_a_row_while_the_first_program_runs() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let (v1, v2, v3, v4) = (
            setup.build("v1"),
            setup.build("v2"),
            setup.build("v3"),
            setup.build("v4"),
        );
        setup.install(&v1);
        // Not names of the installer: never touched.
        std::fs::write(setup.dir.join("naparnik.exe.old.bak"), "mine").unwrap();
        std::fs::write(setup.dir.join("naparnik.exe.old.1"), "mine").unwrap();
        let mut first = setup.start();
        setup.install(&v2);
        let mut second = setup.start();
        setup.install(&v3);
        let mut third = setup.start();
        setup.install(&v4);
        first.assert_running();
        second.assert_running();
        third.assert_running();
        assert_eq!(read(&setup.dir.join("naparnik.exe.old")), read(&v1));
        assert_eq!(read(&setup.dir.join("naparnik.exe.old.2")), read(&v2));
        assert_eq!(read(&setup.dir.join("naparnik.exe.old.3")), read(&v3));

        // The programs ended: the next run, even with nothing to replace, removes their files.
        drop((first, second, third));
        for suffix in ["old", "old.2", "old.3"] {
            wait_for_rename(&setup.dir.join(format!("naparnik.exe.{suffix}")));
        }
        setup.install(&v4);
        assert_eq!(
            setup.files(),
            ["naparnik.exe", "naparnik.exe.old.1", "naparnik.exe.old.bak"]
        );
    }
}

/// Allow version and hash checks, but block the rename.
fn hold_for_reading(path: &Path) -> std::fs::File {
    let hold = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ)
        .open(path)
        .unwrap();
    assert_eq!(
        rename_access(path).unwrap_err().raw_os_error(),
        Some(SHARING_VIOLATION)
    );
    hold
}

#[test]
fn a_brief_lock_does_not_interrupt_an_update() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let (v1, v2) = (setup.build("v1"), setup.build("v2"));
        setup.install(&v1);
        let size = v2.metadata().unwrap().len();
        let hold = hold_for_reading(&setup.dest());
        std::thread::scope(|scope| {
            let update = scope.spawn(|| setup.install(&v2));
            // Start the delay at the copy, independent of PowerShell startup time.
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut staged = false;
            while !update.is_finished() && Instant::now() < deadline {
                if let Some(new) = setup
                    .files()
                    .iter()
                    .filter(|name| name.starts_with("naparnik.") && name.ends_with(".new.exe"))
                    .map(|name| setup.dir.join(name))
                    .find(|path| path.metadata().is_ok_and(|m| m.len() == size))
                {
                    std::thread::sleep(Duration::from_secs(1));
                    staged = new.is_file();
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            drop(hold);
            update.join().unwrap();
            assert!(
                staged,
                "installer did not keep the staged copy while locked"
            );
        });
        assert_eq!(setup.files(), ["naparnik.exe"]);
    }
}

#[test]
fn a_failed_replacement_keeps_the_old_program_and_names_the_process() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let (v1, v2) = (setup.build("v1"), setup.build("v2"));
        setup.install(&v1);
        let mut program = setup.start();
        let hold = hold_for_reading(&setup.dest());
        let started = Instant::now();
        let out = setup.script(&["-Binary".as_ref(), v2.as_os_str()]);
        assert_fails_naming(&out, &program);
        assert!(
            started.elapsed() >= Duration::from_secs(5),
            "{}",
            show(&out)
        );
        program.assert_running();
        assert_eq!(read(&setup.dest()), read(&v1));
        assert_eq!(setup.files(), ["naparnik.exe"]);
        drop(hold);
        wait_for_rename(&setup.dest());
        program.assert_running();
    }
}

#[test]
fn uninstall_removes_the_program_and_later_its_set_aside_copies() {
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let (v1, v2) = (setup.build("v1"), setup.build("v2"));
        setup.install(&v1);
        let first = setup.start();
        // The installed file itself runs: it stays, the error names the process.
        assert_fails_naming(&setup.uninstall(), &first);
        assert_eq!(read(&setup.dest()), read(&v1));

        setup.install(&v2);
        let out = setup.uninstall();
        assert_eq!(out.status.code(), Some(0), "{}", show(&out));
        assert_eq!(setup.files(), ["naparnik.exe.old"]);

        drop(first);
        wait_for_rename(&setup.dir.join("naparnik.exe.old"));
        let out = setup.uninstall();
        assert_eq!(out.status.code(), Some(0), "{}", show(&out));
        assert!(setup.files().is_empty(), "{}", show(&out));
    }
}

/// Runs `code` in `shell`, with `envs`, and returns its output (in the console code page: only ASCII
/// is compared). `code` has no double quotes: they would have to survive the command line.
fn powershell(shell: &Path, envs: &[(&str, &OsStr)], code: &str) -> String {
    let out = shell_output(shell, envs, code);
    assert_eq!(out.status.code(), Some(0), "{}", show(&out));
    String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
}

fn shell_output(shell: &Path, envs: &[(&str, &OsStr)], code: &str) -> Output {
    Command::new(shell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            code,
        ])
        .env_remove("PSModulePath")
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Define the functions without running the installer.
const FUNCTIONS: &str = r"
$ErrorActionPreference = 'Stop'
$tree = [Management.Automation.Language.Parser]::ParseFile($env:NK_SCRIPT, [ref]$null, [ref]$null)
$isFunction = { param($node) $node -is [Management.Automation.Language.FunctionDefinitionAst] }
foreach ($found in $tree.FindAll($isFunction, $true)) {
    . ([scriptblock]::Create($found.Extent.Text))
}
";

#[test]
fn a_directory_move_is_retried_and_can_fall_back_to_direct_creation() {
    let cases = r"
$dir = $env:NK_DIR
$script:attempts = 0
function Move-InstallDirectory($From, $To) {
    $script:attempts++
    if ([IO.Path]::GetFileName($From) -notmatch '^naparnik\.[0-9a-f]{32}\.tmp$') { throw 'name' }
    if ($script:attempts -eq 1) { throw [IO.IOException]::new('busy', 0x80070020) }
    [IO.Directory]::Move($From, $To)
}
if (-not (New-InstallDirectory) -or $script:attempts -ne 2) { throw 'retry' }
[IO.Directory]::Delete($dir)
function Move-InstallDirectory($From, $To) {
    $script:temporary = $From
    throw [UnauthorizedAccessException]::new()
}
& {
    function Add-Type { throw 'unavailable' }
    if (New-InstallDirectory) { throw 'unverified ownership' }
}
if (-not [IO.Directory]::Exists($dir)) { throw 'fallback' }
if ([IO.Directory]::Exists($script:temporary)) { throw 'cleanup' }
[IO.Directory]::Delete($dir)
if (-not (New-InstallDirectory)) { throw 'direct creation was not reported' }
if (-not [IO.Directory]::Exists($dir)) { throw 'missing directory' }
[IO.Directory]::Delete($dir)
function Move-InstallDirectory($From, $To) {
    # Another process created the target after the initial existence check.
    [IO.Directory]::CreateDirectory($To) | Out-Null
    [IO.Directory]::Move($From, $To)
}
if (New-InstallDirectory) { throw 'claimed an existing directory' }
if (-not [IO.Directory]::Exists($dir)) { throw 'lost an existing directory' }
'ready'
";
    let script = script_path();
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let envs = [
            ("NK_SCRIPT", script.as_os_str()),
            ("NK_DIR", setup.dir.as_os_str()),
        ];
        assert_eq!(
            powershell(&shell, &envs, &format!("{FUNCTIONS}{cases}")),
            "ready"
        );
    }
}

#[test]
fn denied_access_to_the_install_mutex_reports_a_busy_installer() {
    let denied = r"
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$dir = $env:NK_DIR
function New-InstallMutex {
    throw [Exception]::new('constructor', [UnauthorizedAccessException]::new())
}
Enter-InstallLock
";
    let script = script_path();
    for shell in powershells() {
        let setup = Setup::new(&shell);
        let envs = [
            ("NK_SCRIPT", script.as_os_str()),
            ("NK_DIR", setup.dir.as_os_str()),
        ];
        let direct = denied.replace(
            "[Exception]::new('constructor', [UnauthorizedAccessException]::new())",
            "[UnauthorizedAccessException]::new()",
        );
        for hook in [denied, &direct] {
            let out = shell_output(&shell, &envs, &format!("{FUNCTIONS}{hook}"));
            assert_eq!(out.status.code(), Some(1), "{}", show(&out));
            assert!(show(&out).contains("уже идёт установка или удаление"));
        }
    }
}

#[test]
fn a_version_probe_cannot_hold_up_the_installer_indefinitely() {
    let slow = r"
$info = [Diagnostics.ProcessStartInfo]::new($env:NK_SHELL, '-NoProfile -Command Start-Sleep 20')
$timer = [Diagnostics.Stopwatch]::StartNew()
if (Invoke-VersionProbe $info) { throw 'unexpected version' }
if ($timer.Elapsed.TotalSeconds -lt 5 -or $timer.Elapsed.TotalSeconds -ge 15) { throw 'timeout' }
'bounded'
";
    let script = script_path();
    for shell in powershells() {
        let envs = [
            ("NK_SCRIPT", script.as_os_str()),
            ("NK_SHELL", shell.as_os_str()),
        ];
        let out = powershell(&shell, &envs, &format!("{FUNCTIONS}{slow}"));
        assert_eq!(out, "bounded");
    }
}

const BUSY_HINT: &str = r"
function New-Listed($Id, $Path) { [pscustomobject]@{ Id = $Id; Path = $Path; StartTime = Get-Date } }
function Get-Process {
    New-Listed 1001 'C:\a<b|c'
    New-Listed 1002 '   '
    New-Listed 1003 ''
    New-Listed 1004 $null
    New-Listed 1005 'C:\invented other\naparnik.exe'
    New-Listed 4242 'C:\invented dir\naparnik.exe'
}
$dir = 'C:\invented dir'
Get-BusyHint
";

/// A process whose path cannot be taken apart does not end the hint: the one that runs from the
/// install directory is still named, and only it.
#[test]
fn a_process_with_an_odd_path_does_not_spoil_the_hint() {
    let script = script_path();
    for shell in powershells() {
        let code = format!("{FUNCTIONS}{BUSY_HINT}");
        let hint = powershell(&shell, &[("NK_SCRIPT", script.as_os_str())], &code);
        assert!(hint.contains(" 4242 ("), "{hint}");
        for other in 1001..=1005 {
            assert!(!hint.contains(&format!(" {other} (")), "{hint}");
        }
    }
}

/// The kind, length and hash of the user's real PATH: enough to see a change, never the value.
const REAL_PATH: &str = "
$key = Get-Item -LiteralPath 'HKCU:\\Environment'
$value = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
$kind = if ($key.GetValueNames() -contains 'Path') { $key.GetValueKind('Path') } else { 'none' }
$bytes = [Text.Encoding]::UTF8.GetBytes($value)
$hash = [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($bytes))
'{0} {1} {2}' -f $kind, $value.Length, $hash
";

/// The user's real PATH as it was; compared when dropped, also after a failed assertion.
struct RealPath {
    shell: PathBuf,
    before: String,
}

impl RealPath {
    fn new(shell: &Path) -> Self {
        Self {
            shell: shell.to_owned(),
            before: powershell(shell, &[], REAL_PATH),
        }
    }
}

impl Drop for RealPath {
    fn drop(&mut self) {
        let after = powershell(&self.shell, &[], REAL_PATH);
        let shown = format!("real PATH before: {}, after: {after}", self.before);
        writeln!(std::io::stderr(), "{shown}").unwrap();
        if !std::thread::panicking() {
            assert_eq!(after, self.before, "the user's real PATH changed");
        }
    }
}

/// A registry key of the test's own under `HKCU:\Software`, removed when dropped.
struct TestKey {
    shell: PathBuf,
    name: String,
}

impl TestKey {
    fn new(setup: &Setup) -> Self {
        let unique = setup.tmp.path().file_name().unwrap().to_str().unwrap();
        let key = Self {
            shell: setup.shell.clone(),
            name: format!(r"HKCU:\Software\naparnik-install-test-{unique}"),
        };
        key.run("New-Item -Path $env:NK_KEY | Out-Null", &[]);
        key
    }

    fn run(&self, code: &str, envs: &[(&str, &OsStr)]) -> String {
        let mut all = vec![("NK_KEY", OsStr::new(&self.name))];
        all.extend_from_slice(envs);
        powershell(&self.shell, &all, code)
    }

    /// Sets the `Path` value as Windows keeps it (`REG_EXPAND_SZ`).
    fn set(&self, value: &str) {
        let code = "Set-ItemProperty -LiteralPath $env:NK_KEY -Name Path -Value $env:NK_VALUE \
                    -Type ExpandString";
        self.run(code, &[("NK_VALUE", OsStr::new(value))]);
    }

    /// The `Path` value as stored: `kind|value`. Through a file (UTF-8), whatever the console's
    /// code page.
    fn path(&self, setup: &Setup) -> String {
        let out = setup.tmp.path().join("value");
        let code = "$key = Get-Item -LiteralPath $env:NK_KEY
$value = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
[IO.File]::WriteAllText($env:NK_OUT, [string]$key.GetValueKind('Path') + '|' + $value)";
        self.run(code, &[("NK_OUT", out.as_os_str())]);
        std::fs::read_to_string(out).unwrap()
    }
}

impl Drop for TestKey {
    fn drop(&mut self) {
        // Never fails: a panic while unwinding would abort the run.
        let code = "Remove-Item -LiteralPath $env:NK_KEY -Recurse -Force -ErrorAction Ignore
exit 0";
        self.run(code, &[]);
    }
}

/// `install.ps1` without `-NoPath` on the test's key, run inside one session to see what it does
/// to that session: its PATH stays and the type that announces a change is never loaded.
const RUN_ON_KEY: &str = "
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
# For an entry written with a variable: the directory spelled as the script spells it.
$paths = $ExecutionContext.SessionState.Path
$env:NK_TEST_ROOT = Split-Path -Parent $paths.GetUnresolvedProviderPathFromPSPath($env:NK_DIR)
$before = $env:Path
& $env:NK_SCRIPT -InstallDir $env:NK_DIR -Binary $env:NK_BINARY -EnvironmentKey $env:NK_KEY \
-Uninstall:([bool]$env:NK_UNINSTALL)
'session-path-unchanged=' + ($env:Path -ceq $before)
'announced=' + [bool]('Naparnik.Win32' -as [type])
";

fn script_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install.ps1")
}

/// Checked before anything runs: a script that does not take the key (an unknown parameter is
/// silently ignored), or that names a key in a registry cmdlet, would change the real PATH.
fn assert_safe_to_run_on_a_test_key() {
    let script = std::fs::read_to_string(script_path()).unwrap();
    assert!(script.contains("[string]$EnvironmentKey = "));
    for line in script.lines().filter(|line| line.contains("-Item")) {
        assert!(!line.contains("HKCU:"), "{line}");
    }
}

fn run_on_key(setup: &Setup, key: &TestKey, binary: &Path, uninstall: bool) -> String {
    let script = script_path();
    let envs = [
        ("NK_SCRIPT", script.as_os_str()),
        ("NK_DIR", setup.dir.as_os_str()),
        ("NK_BINARY", binary.as_os_str()),
        ("NK_KEY", OsStr::new(&key.name)),
        ("NK_UNINSTALL", OsStr::new(if uninstall { "1" } else { "" })),
    ];
    let out = powershell(&setup.shell, &envs, RUN_ON_KEY);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines.contains(&"session-path-unchanged=True"), "{out}");
    assert!(lines.contains(&"announced=False"), "{out}");
    assert_eq!(setup.dest().exists(), !uninstall, "{out}");
    out
}

#[test]
fn unmarked_old_programs_are_cleaned_up_on_install_and_uninstall() {
    assert_safe_to_run_on_a_test_key();
    for shell in powershells() {
        let _real = RealPath::new(&shell);
        let setup = Setup::new(&shell);
        let key = TestKey::new(&setup);
        let (v1, v2) = (setup.build("v1"), setup.build("v2"));
        std::fs::create_dir(&setup.dir).unwrap();
        std::fs::copy(&v2, setup.dest()).unwrap();
        let old = setup.dir.join("naparnik.exe.old");
        std::fs::copy(&v1, &old).unwrap();
        let bad = setup.tmp.path().join("broken.exe");
        std::fs::write(&bad, "incomplete").unwrap();
        let out = setup.script(&["-Binary".as_ref(), bad.as_os_str()]);
        assert!(!out.status.success(), "{}", show(&out));
        assert_eq!(read(&old), read(&v1));
        run_on_key(&setup, &key, &v2, false);
        assert_eq!(setup.files(), ["naparnik.exe"]);
        assert!(key.path(&setup).ends_with(r"\install dir"));
        std::fs::copy(&v1, setup.dir.join("naparnik.exe.old.2")).unwrap();
        run_on_key(&setup, &key, &v2, true);
        assert!(!setup.dir.exists());
        assert_eq!(key.path(&setup), "ExpandString|");
    }
}

#[test]
fn a_foreign_old_file_is_named_and_keeps_the_directory_in_path() {
    assert_safe_to_run_on_a_test_key();
    for shell in powershells() {
        let _real = RealPath::new(&shell);
        let setup = Setup::new(&shell);
        let key = TestKey::new(&setup);
        let binary = setup.build("v1");
        std::fs::create_dir(&setup.dir).unwrap();
        let other = std::env::current_exe().unwrap();
        let old = setup.dir.join("naparnik.exe.old.3");
        std::fs::copy(&other, &old).unwrap();
        for uninstall in [false, true] {
            let out = run_on_key(&setup, &key, &binary, uninstall);
            let line = out
                .lines()
                .find(|s| s.contains("naparnik.exe.old.3"))
                .unwrap();
            for hint in ["вручную", "каталог", "PATH"] {
                assert!(line.contains(hint), "{out}");
            }
            if uninstall {
                assert!(out.contains("-Uninstall"), "{out}");
            }
            assert_eq!(read(&old), read(&other));
            assert!(key.path(&setup).ends_with(r"\install dir"));
        }
        assert_eq!(setup.files(), ["naparnik.exe.old.3"]);
    }
}

#[test]
fn upgrading_a_running_unmarked_copy_allows_cleanup_and_path_removal() {
    assert_safe_to_run_on_a_test_key();
    for shell in powershells() {
        let _real = RealPath::new(&shell);
        let setup = Setup::new(&shell);
        let key = TestKey::new(&setup);
        let (v1, v2) = (setup.build("v1"), setup.build("v2"));
        std::fs::create_dir(&setup.dir).unwrap();
        std::fs::copy(&v1, setup.dest()).unwrap();
        let mut running = setup.start();
        run_on_key(&setup, &key, &v2, false);
        running.assert_running();
        let old = setup.dir.join("naparnik.exe.old");
        assert_eq!(read(&old), read(&v1));
        drop(running);
        wait_for_rename(&old);
        setup.install(&v2);
        assert_eq!(setup.files(), ["naparnik.exe"]);
        assert!(key.path(&setup).ends_with(r"\install dir"));
        let partial = "naparnik.123.0123456789abcdef0123456789abcdef.new.exe";
        std::fs::write(setup.dir.join(partial), "partial").unwrap();
        run_on_key(&setup, &key, &v2, true);
        assert!(!setup.dir.exists());
        assert_eq!(key.path(&setup), "ExpandString|");
    }
}

#[test]
fn uninstall_keeps_a_shared_directory_in_path() {
    assert_safe_to_run_on_a_test_key();
    for shell in powershells() {
        let _real = RealPath::new(&shell);
        let setup = Setup::new(&shell);
        let key = TestKey::new(&setup);
        let binary = setup.build("v1");
        std::fs::create_dir(&setup.dir).unwrap();
        let other = setup.dir.join("other.exe");
        std::fs::write(&other, "mine").unwrap();
        key.set(r"%SystemRoot%\invented;%NK_TEST_ROOT%\install dir");
        let before = key.path(&setup);
        run_on_key(&setup, &key, &binary, false);
        let out = run_on_key(&setup, &key, &binary, true);
        assert!(out.contains("other.exe"), "{out}");
        assert_eq!(key.path(&setup), before);
        assert_eq!(read(&other), b"mine");
    }
}

#[test]
fn only_an_earlier_copy_in_the_session_path_is_reported() {
    assert_safe_to_run_on_a_test_key();
    for shell in powershells() {
        let _real = RealPath::new(&shell);
        let setup = Setup::new(&shell);
        let key = TestKey::new(&setup);
        let binary = setup.build("v1");
        let other = setup.build("other copy");
        let dir = other.parent().unwrap();
        let script = script_path();
        let install = |first: &Path, second: &Path| {
            let envs = [
                ("NK_SCRIPT", script.as_os_str()),
                ("NK_DIR", setup.dir.as_os_str()),
                ("NK_BINARY", binary.as_os_str()),
                ("NK_UNINSTALL", OsStr::new("")),
                ("NK_FIRST", first.as_os_str()),
                ("NK_SECOND", second.as_os_str()),
            ];
            let code = format!(
                "$env:Path = $env:NK_FIRST + ';' + $env:NK_SECOND + ';' + $env:Path\n{RUN_ON_KEY}"
            );
            key.run(&code, &envs)
        };
        let shadowed = install(dir, &setup.dir);
        let earlier = r"other copy\naparnik.exe";
        assert!(shadowed.contains(earlier), "{shadowed}");
        assert!(shadowed.contains(r"install dir\naparnik.exe"), "{shadowed}");
        assert!(!install(&setup.dir, dir).contains(earlier));
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            [dir.to_owned(), setup.dir.clone()]
                .into_iter()
                .chain(std::env::split_paths(&inherited)),
        )
        .unwrap();
        assert!(!install_output(&setup, &[("PATH", &path)], &binary).contains(earlier));
    }
}

/// The entry is added once, `%VARIABLES%` and the entries of others stay, and uninstalling
/// removes only ours.
#[test]
fn the_path_entry_is_added_once_and_only_ours_is_removed() {
    assert_safe_to_run_on_a_test_key();
    for shell in powershells() {
        let _real = RealPath::new(&shell);
        let setup = Setup::new(&shell);
        let key = TestKey::new(&setup);
        let binary = setup.build("v1");
        let install = || run_on_key(&setup, &key, &binary, false);
        let uninstall = || run_on_key(&setup, &key, &binary, true);

        // No `Path` value yet.
        install();
        let added = key.path(&setup);
        let own = added.strip_prefix("ExpandString|").unwrap().to_owned();
        assert!(own.ends_with(r"\install dir"), "{added}");
        install();
        assert_eq!(key.path(&setup), added);
        uninstall();
        assert_eq!(key.path(&setup), "ExpandString|");

        // Entries of others, one with a variable, one that only begins like ours.
        let others = format!(r"%SystemRoot%\invented;C:\invented tools;{own}2");
        key.set(&others);
        install();
        let both = format!("ExpandString|{others};{own}");
        assert_eq!(key.path(&setup), both);
        install();
        assert_eq!(key.path(&setup), both);
        uninstall();
        assert_eq!(key.path(&setup), format!("ExpandString|{others}"));

        // Ours is there already, written with a variable, another case and a trailing `\`.
        let spelled = r"C:\invented tools;%NK_TEST_ROOT%\Install Dir\;%SystemRoot%\invented";
        key.set(spelled);
        install();
        assert_eq!(key.path(&setup), format!("ExpandString|{spelled}"));
        uninstall();
        assert_eq!(
            key.path(&setup),
            r"ExpandString|C:\invented tools;%SystemRoot%\invented"
        );
    }
}
