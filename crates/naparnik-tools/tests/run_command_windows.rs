//! A command leaves the console of the program as it was: the font and the code pages. And its Russian
//! output is right although its own console has the code page of the system.
//!
//! The consoles are hidden and belong to this test: that of the test runner is not touched.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io::Write as _;
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

use naparnik_core::config::{Check, CheckOrigin};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome, ToolRegistry};
use naparnik_tools::{Checks, RunCommand};
use serde_json::json;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Runs in a hidden console, sets it up, and writes its state to `REPORT`: before, after `PROGRAM` (which
/// runs commands as naparnik does), and after a PowerShell that shares the console: the control.
///
/// The font is a `CONSOLE_FONT_INFOEX` of 84 bytes: size, index, width and height (at 8 and 10), family
/// (12), weight (16), name (20).
const DRIVER: &str = r#"
$ErrorActionPreference = 'Stop'
$k = Add-Type -PassThru -Namespace Probe -Name Console -MemberDefinition @'
[DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
public static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr security, uint how, uint flags, IntPtr like);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool GetCurrentConsoleFontEx(IntPtr console, bool maximum, byte[] font);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool SetCurrentConsoleFontEx(IntPtr console, bool maximum, byte[] font);
[DllImport("kernel32.dll")]
public static extern uint GetConsoleCP();
[DllImport("kernel32.dll")]
public static extern uint GetConsoleOutputCP();
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool SetConsoleCP(uint page);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool SetConsoleOutputCP(uint page);
'@
$last = [Runtime.InteropServices.Marshal]
$zero = [IntPtr]::Zero
$screen = $k::CreateFileW('CONOUT$', 3221225472, 3, $zero, 3, 0, $zero)
$report = New-Object IO.StreamWriter $env:REPORT

function Check($done, $what) {
  if (-not $done) { throw "${what}: error $($last::GetLastWin32Error())" }
}
function Set-State($page) {
  Check ($k::SetConsoleCP($page)) 'SetConsoleCP'
  Check ($k::SetConsoleOutputCP($page)) 'SetConsoleOutputCP'
  $font = New-Object byte[] 84
  $font[0] = 84; $font[10] = 16; $font[12] = 54; $font[16] = 144; $font[17] = 1
  $name = [Text.Encoding]::Unicode.GetBytes('Consolas')
  [Array]::Copy($name, 0, $font, 20, $name.Length)
  Check ($k::SetCurrentConsoleFontEx($screen, $false, $font)) 'SetCurrentConsoleFontEx'
}
function Write-State($when) {
  $font = New-Object byte[] 84
  $font[0] = 84
  Check ($k::GetCurrentConsoleFontEx($screen, $false, $font)) 'GetCurrentConsoleFontEx'
  $name = [Text.Encoding]::Unicode.GetString($font, 20, 64).Split([char]0)[0]
  $size = "$([BitConverter]::ToInt16($font, 8))x$([BitConverter]::ToInt16($font, 10))"
  $report.WriteLine("$when=$($k::GetConsoleCP()) $($k::GetConsoleOutputCP()) $name $size")
}
function Run($program, $arguments) {
  $start = New-Object Diagnostics.ProcessStartInfo $program, $arguments
  $start.UseShellExecute = $false
  $process = [Diagnostics.Process]::Start($start)
  $process.WaitForExit()
  $process.ExitCode
}

try {
  foreach ($page in 866, 65001) {
    Set-State $page
    Write-State "$page before"
    $code = Run $env:PROGRAM '--exact commands_in_this_console --ignored --nocapture'
    Write-State "$page after"
    $report.WriteLine("$page exit=$code")
    $null = Run 'powershell' '-NoProfile -NonInteractive -Command "[Console]::OutputEncoding = [Text.Encoding]::UTF8"'
    Write-State "$page control"
  }
} catch {
  $report.WriteLine("failed=$_")
} finally {
  $report.Close()
}
"#;

/// The value of the line `name=value`.
fn value<'a>(report: &'a str, name: &str) -> Option<&'a str> {
    let mut lines = report.lines();
    lines.find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
}

#[test]
fn a_command_leaves_the_console_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("driver.ps1");
    let file = dir.path().join("report.txt");
    fs::write(&script, DRIVER).unwrap();
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy"])
        .args(["Bypass", "-File"])
        .arg(&script)
        .env("PROGRAM", std::env::current_exe().unwrap())
        .env("REPORT", &file)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .unwrap();
    let report = fs::read_to_string(&file).unwrap_or_default();
    let said = format!(
        "{report}\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    // Not `println!`: the log of a green run too tells what the control did to the font.
    let _ = writeln!(std::io::stdout(), "\n{report}");
    for page in ["866", "65001"] {
        let state = |when: &str| value(&report, &format!("{page} {when}"));
        assert_eq!(state("exit"), Some("0"), "{said}");
        assert!(state("before").is_some(), "{said}");
        assert_eq!(state("before"), state("after"), "{said}");
    }
    // Once per code page: a name that matches no test would end well too.
    assert_eq!(said.matches("1 passed").count(), 2, "{said}");
    // The control: a program that shares the console does change it, and that is seen.
    let control = value(&report, "866 control");
    assert!(
        control.is_some_and(|state| state.starts_with("866 65001 ")),
        "{said}"
    );
}

/// The output of `command` run by `run_command`.
async fn output_of(dir: &Path, command: &str) -> String {
    let ctx = ToolContext::new(dir.to_path_buf(), dir.to_path_buf());
    let args = json!({"command": command, "timeout_sec": 60});
    let out = RunCommand.run(args, &ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    out.text.replace("\r\n", "\n")
}

/// What `command` prints as a check after an edit: a program started without a shell.
async fn check_says(dir: &Path, command: &[&str]) -> String {
    let check = Check {
        glob: "**/*.bsl".to_owned(),
        command: command.iter().map(|&part| part.to_owned()).collect(),
        timeout_sec: 60,
        max_output: 4000,
        origin: CheckOrigin::User,
    };
    let checks = Arc::new(Checks::new(&[check], false).unwrap());
    let mut tools = ToolRegistry::new();
    let outputs = Default::default();
    naparnik_tools::register_all_with_checks(&mut tools, Some(checks), &outputs).unwrap();
    let ctx = ToolContext::new(dir.to_path_buf(), dir.to_path_buf());
    let args = json!({"path": "Module.bsl", "content": "x"});
    let out = tools.get("write_file").unwrap().run(args, &ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    out.text
}

#[tokio::test]
#[ignore = "run by a_command_leaves_the_console_as_it_was in a console of its own"]
async fn commands_in_this_console() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    for command in ["echo привет", "cmd /c echo привет"] {
        let out = output_of(dir, command).await;
        assert!(out.starts_with("exit code: 0\n"), "{command}: {out}");
        assert!(out.contains("привет"), "{command}: {out}");
    }
    // Stdin is empty: nobody is waited for.
    let paused = output_of(dir, "cmd /c pause; echo after").await;
    assert!(paused.ends_with("after\n"), "{paused}");

    let utf8 = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; 'привет'";
    let said = check_says(dir, &["powershell", "-NoProfile", "-Command", utf8]).await;
    assert!(said.contains("привет"), "{said}");
    // The page of a Russian Windows, whatever the page of this one is.
    let oem = "chcp 866 >nul & echo привет";
    let dir = tempfile::tempdir().unwrap();
    let said = check_says(dir.path(), &["cmd", "/d", "/c", oem]).await;
    assert!(said.contains("привет"), "{said}");
}
