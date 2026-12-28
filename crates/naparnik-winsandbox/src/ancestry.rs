//! Parent PIDs from one process snapshot, with a creation-time check for PID reuse.

use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{FILETIME, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

// The three kernel32 calls and PROCESSENTRY32W of tlhelp32.h. Keep the same
// windows-sys feature set as the other process operations.
#[repr(C)]
struct Entry {
    size: u32,
    usage: u32,
    pid: u32,
    default_heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    program: [u16; 260],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> HANDLE;
    fn Process32FirstW(snapshot: HANDLE, entry: *mut Entry) -> i32;
    fn Process32NextW(snapshot: HANDLE, entry: *mut Entry) -> i32;
}

/// Process IDs only. No executable names or arguments leave the snapshot.
pub fn parents() -> Option<HashMap<u32, u32>> {
    const TH32CS_SNAPPROCESS: u32 = 2;
    // SAFETY: scalar arguments only. The process ID is ignored for this flag.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return None;
    }
    // SAFETY: the snapshot is a new handle closed by CloseHandle, now owned here.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    let handle = snapshot.as_raw_handle();
    // SAFETY: Entry contains only integers and an integer array, all valid at zero.
    let mut entry: Entry = unsafe { std::mem::zeroed() };
    entry.size = u32::try_from(size_of::<Entry>()).ok()?;
    let mut parents = HashMap::new();
    // SAFETY: snapshot is live and entry is a writable buffer with dwSize set.
    let mut more = unsafe { Process32FirstW(handle, &raw mut entry) };
    while more != 0 {
        parents.insert(entry.pid, entry.parent);
        // SAFETY: same snapshot and buffer as for Process32FirstW.
        more = unsafe { Process32NextW(handle, &raw mut entry) };
    }
    Some(parents)
}

/// Creation time of this instance of the process in Windows file time units.
pub fn created(pid: u32) -> Option<u64> {
    // SAFETY: scalar arguments only, request limited query access.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: OpenProcess returned a new process handle, closed once on drop.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the process handle is live and all four outputs point to distinct FILETIMEs.
    let ok = unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &raw mut start,
            &raw mut end,
            &raw mut kernel,
            &raw mut user,
        )
    };
    (ok != 0).then(|| (u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime))
}
