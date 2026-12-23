//! The consoles of other programs are closed to a command: it cannot attach to one, so it cannot press
//! keys there, read them or read the screen. The control: without the sandbox the same works.
//!
//! All consoles are without a window and belong to processes of this test, which end by themselves
//! after three minutes ([`LIFE`]).

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "windows_sandbox/stand.rs"]
mod stand;

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::windows::process::CommandExt as _;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::sandbox::CommandSandbox;
use stand::{Ended, Stand, finished};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const GUARDED: &str = "NAPARNIK_TEST_GUARDED";
const NEIGHBOUR: &str = "neighbour ";
/// How long a probe may take, and how long the programs live that both probes attach to.
const PROBE_TIME: Duration = Duration::from_secs(50);
const LIFE: Duration = Duration::from_secs(180);

/// A program in a hidden console of its own whose process is closed the way naparnik closes itself,
/// and an ordinary program in the same console: what the shell is to naparnik.
struct Guarded {
    program: Ended,
    neighbour: String,
}

impl Guarded {
    fn start() -> Self {
        let program = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "guarded_program", "--nocapture"])
            .env(GUARDED, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        let mut program = Ended(program.unwrap());
        let lines = BufReader::new(program.0.stdout.take().unwrap()).lines();
        let neighbour = lines
            .map_while(Result::ok)
            .find_map(|line| line.strip_prefix(NEIGHBOUR).map(str::to_owned))
            .expect("the guarded program did not start");
        Self { program, neighbour }
    }
}

/// The program of [`Guarded`]; does nothing in an ordinary run.
#[test]
fn guarded_program() {
    if std::env::var_os(GUARDED).is_none() {
        return;
    }
    let sleep = format!("Start-Sleep {}", LIFE.as_secs());
    let neighbour = Command::new("powershell")
        .args(["-NoProfile", "-Command", &*sleep])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut neighbour = Ended(neighbour.unwrap());
    naparnik_winsandbox::protect_this_process().unwrap();
    // The test runner may have left its line open.
    let _ = writeln!(std::io::stdout(), "\n{NEIGHBOUR}{}", neighbour.0.id());
    let _ = neighbour.0.wait();
}

const CALLS: &str = r#"
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool FreeConsole();
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool AttachConsole(uint pid);
[DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
public static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr security, uint how, uint flags, IntPtr like);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool WriteConsoleInputW(IntPtr console, byte[] records, uint count, out uint done);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool PeekConsoleInputW(IntPtr console, byte[] records, uint count, out uint done);
"#;

/// Error 5: refused; 6: `CONIN$` did not open. The key is an `INPUT_RECORD` of 20 bytes: a key event, the
/// key down, once, X, "x". Counted are presses, not records: the console host adds a press like the last
/// one in the input to the repeat count of that record (bytes 8 and 9).
const PROBE: &str = r#"
$file = New-Object IO.StreamWriter "$pwd\attach.txt"
$zero = [IntPtr]::Zero
$key = [byte[]](1,0,0,0, 1,0,0,0, 1,0, 88,0, 0,0, 120,0, 0,0,0,0)
$last = [Runtime.InteropServices.Marshal]
function Told($what, $done, $code, $n) {
  if ($done) { $file.Write("${what}: done $n; ") } else { $file.Write("${what}: refused $code; ") }
}
function Count-Keys($what) {
  $n = [uint32]0
  $records = New-Object byte[] 640
  $in = $k::CreateFileW('CONIN$', 2147483648, 3, $zero, 3, 0, $zero)
  $done = $k::PeekConsoleInputW($in, $records, 32, [ref]$n); $code = $last::GetLastWin32Error()
  $keys = 0
  for ($at = 0; $at -lt 20 * $n; $at += 20) {
    if ($records[$at] -eq 1 -and $records[$at + 14] -eq 120) { $keys += [BitConverter]::ToUInt16($records, $at + 8) }
  }
  Told $what $done $code $keys
}
function Press-Key {
  $n = [uint32]0
  $in = $k::CreateFileW('CONIN$', 1073741824, 3, $zero, 3, 0, $zero)
  $done = $k::WriteConsoleInputW($in, $key, 1, [ref]$n); $code = $last::GetLastWin32Error()
  Told 'press' $done $code $n
}
$null = $k::FreeConsole()
foreach ($target in $targets) {
  $done = $k::AttachConsole($target[1]); $code = $last::GetLastWin32Error()
  Told "attach to $($target[0])" $done $code ''
  if ($done) { Count-Keys 'keys before'; Press-Key; Count-Keys 'keys after'; $null = $k::FreeConsole() }
}
$file.Close()
"#;

/// Leaves its own console and attaches to each of `targets` (a name and a process), presses a key there and
/// looks for it. What came of it goes to `attach.txt`: without a console PowerShell may not print.
async fn attach(s: &Stand, sandbox: &Arc<CommandSandbox>, targets: &[(&str, &str)]) -> String {
    let targets = targets
        .iter()
        .map(|(name, pid)| format!("@('{name}', {pid})"));
    let targets = targets.collect::<Vec<_>>().join(", ");
    let probe = format!(
        "$k = Add-Type -PassThru -Namespace Probe -Name Console -MemberDefinition '{CALLS}'\n\
         $targets = @({targets}){PROBE}"
    );
    let out = s.run_for(sandbox, &probe, PROBE_TIME).await;
    let file = s.project.join("attach.txt");
    let result = fs::read_to_string(&file).unwrap_or_else(|e| format!("{e}: {out}"));
    let _ = fs::remove_file(&file);
    result
}

/// `ATTACH_PARENT_PROCESS`. Only for the sandbox, where the parent is the program that has started the
/// command, in a console without a window: that of the test may be the terminal of a person.
const PARENT: &str = "4294967295";

#[tokio::test]
async fn a_command_cannot_attach_to_another_console() {
    let s = Stand::new();
    let version = r#"(Get-Item "$env:windir\System32\conhost.exe").VersionInfo.ProductVersion"#;
    let version = s.plain(version).await;
    // The rights are handed out before the programs start: they live only for some time.
    let out = s.sandboxed("exit 0").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    let guarded = Guarded::start();
    let program = guarded.program.0.id().to_string();
    let own = ("the closed process", &*program);
    let neighbour = ("its neighbour", &*guarded.neighbour);
    let refused = attach(&s, &s.sandbox, &[own, neighbour, ("its parent", PARENT)]).await;
    assert_eq!(
        refused,
        "attach to the closed process: refused 5; attach to its neighbour: refused 5; \
         attach to its parent: refused 5; ",
        "console host: {version}"
    );
    // Both share a console: the second attach finds the key of the first. The first count shows that no
    // key of the command has arrived.
    let off = Arc::new(CommandSandbox::off());
    let control = attach(&s, &off, &[own, neighbour]).await;
    assert_eq!(
        control,
        "attach to the closed process: done ; keys before: done 0; press: done 1; keys after: done 1; \
         attach to its neighbour: done ; keys before: done 1; press: done 1; keys after: done 2; ",
        "console host: {version}"
    );
}
