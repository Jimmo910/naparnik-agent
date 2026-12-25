//! Windows: what naparnik starts leaves the console of the program as it was, the font and the code pages.
//!
//! The consoles are hidden and belong to the check: that of the test runner is not touched.

use std::fs;
use std::io::{self, Write as _};
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::channel;
use std::time::Duration;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// For the whole check, which takes a few seconds.
const LIMIT: Duration = Duration::from_secs(300);

/// Runs in a hidden console, sets it up, and writes its state to `REPORT`: before, after the test `TEST` of
/// `PROGRAM` (which starts something as naparnik does), and after a PowerShell that shares the console: the
/// control.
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
# Each line at once: after a timeout the file is read as it is.
$report.AutoFlush = $true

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
    $code = Run $env:PROGRAM "--exact $env:TEST --ignored --nocapture"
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

/// The output of `command`; what has not ended within [`LIMIT`] is ended with all it has started.
fn output_in_time(command: &mut Command) -> io::Result<Output> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let id = child.id().to_string();
    let (done, ended) = channel();
    // The thread holds the process until it has ended: `id` is no other one's before that.
    std::thread::spawn(move || done.send(child.wait_with_output()));
    ended.recv_timeout(LIMIT).unwrap_or_else(|_| {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &id])
            .output();
        Err(io::Error::from(io::ErrorKind::TimedOut))
    })
}

/// Runs the ignored test `test` of this test program in consoles with the code pages 866 and 65001 and
/// checks that each is afterwards what it was. `dir` is for the files of the check.
///
/// The code page is what this proves: a hidden console does not show the change of the font that a window
/// does.
pub fn check_console_is_left_alone(dir: &Path, test: &str) -> io::Result<()> {
    let script = dir.join("driver.ps1");
    let file = dir.join("report.txt");
    fs::write(&script, DRIVER)?;
    let mut driver = Command::new("powershell");
    driver
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy"])
        .args(["Bypass", "-File"])
        .arg(&script)
        .env("PROGRAM", std::env::current_exe()?)
        .env("TEST", test)
        .env("REPORT", &file)
        .creation_flags(CREATE_NO_WINDOW);
    let out = output_in_time(&mut driver);
    let report = fs::read_to_string(&file).unwrap_or_default();
    // Not `println!`: the log of a green run too tells what the control did to the font. Before the
    // `?`: after a timeout the log tells how far the check got.
    writeln!(io::stdout(), "\n{report}")?;
    let out = out?;
    let said = format!(
        "{report}\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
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
    Ok(())
}
