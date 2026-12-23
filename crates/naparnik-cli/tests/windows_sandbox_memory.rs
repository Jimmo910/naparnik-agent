//! The memory of the program is closed to its commands. A file of its own: the first command
//! closes the process of the test, and the control needs it open.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "windows_sandbox/stand.rs"]
mod stand;

use std::io::Write as _;

use stand::Stand;

/// Rights to a process that let one read it, change it or take over its handles:
/// `PROCESS_CREATE_THREAD`, `VM_OPERATION`, `VM_READ`, `VM_WRITE`, `DUP_HANDLE`, `CREATE_PROCESS`,
/// `SET_INFORMATION`, `QUERY_INFORMATION`, `SUSPEND_RESUME`, and `WRITE_DAC` and `WRITE_OWNER`,
/// which give the rest.
const RIGHTS: [u32; 11] = [
    0x2, 0x8, 0x10, 0x20, 0x40, 0x80, 0x200, 0x400, 0x800, 0x4_0000, 0x8_0000,
];

/// Asks Windows for each of [`RIGHTS`] to process `pid` and for its list of modules, which is read
/// from its memory. The list through the method, not the property: PowerShell turns the error of a
/// property into `$null`, and `@($null).Count` is 1. The same list of the command itself ("itself")
/// shows whether .NET can read one at all.
fn probe(pid: u32) -> String {
    let rights = RIGHTS.map(|right| right.to_string()).join(", ");
    format!(
        "{}; \
         foreach ($one in @('modules', {pid}), @('itself', $PID)) {{ \
           try {{ \"$($one[0]): $([Diagnostics.Process]::GetProcessById($one[1]).get_Modules().Count)\" }} \
           catch {{ $e = $_.Exception.GetBaseException(); \
             \"$($one[0]): refused $($e.NativeErrorCode) $($e.GetType().Name): $($e.Message)\" }} }}; \
         $me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent(); \
         \"administrator: $($me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator))\"",
        stand::open(&rights, pid)
    )
}

fn measured(line: &str) {
    let _ = writeln!(std::io::stderr(), "MEASURED: {line}");
}

/// Windows opened the process for none of [`RIGHTS`]. The error number of a right is only printed:
/// PowerShell may call Windows itself before we ask for it. Nor is that of the list of modules asked
/// for: at the low integrity level the error of .NET comes without one.
fn assert_closed(out: &str) {
    for right in RIGHTS {
        let refused = format!("right {right}: refused");
        assert!(out.lines().any(|line| line.starts_with(&refused)), "{out}");
    }
    assert!(out.contains("modules: refused"), "{out}");
}

#[tokio::test]
async fn a_command_cannot_read_or_change_the_program() {
    let s = Stand::new();
    let pid = std::process::id();
    let control = s.plain(&probe(pid)).await;
    for right in RIGHTS {
        let open = format!("right {right}: open");
        assert!(
            control.lines().any(|line| line.trim() == open),
            "control: {control}"
        );
    }
    assert!(
        control.contains("modules: ") && !control.contains("modules: refused"),
        "control: {control}"
    );
    let out = s.sandboxed(&probe(pid)).await;
    measured(&format!("this program, in the sandbox: {out}"));
    assert_closed(&out);
    assert!(out.contains("administrator: False"), "{out}");
    // README says that a command may be able to end the program, so the right to do that
    // (`PROCESS_TERMINATE`) is only measured; nothing is ended.
    let end = s.sandboxed(&stand::open("1", pid)).await;
    assert!(end.contains("right 1: "), "{end}");
    measured(&format!("the right to end this program: {end}"));
    // Also for a command without the sandbox from now on, unless it runs as administrator: the
    // access list leaves administrators everything.
    let out = s.plain(&probe(pid)).await;
    if out.contains("administrator: False") {
        assert_closed(&out);
        assert!(out.contains("modules: refused 5"), "{out}");
    } else {
        measured(&format!("as administrator: {out}"));
    }
}
