//! Starting a program under the write-restricted token.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    WAIT_FAILED,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    OpenProcess, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

use crate::{token, wide};

/// `GetExitCodeProcess` of a process that has not ended.
const STILL_ACTIVE: u32 = 259;

/// Our standard handles, made inheritable.
fn standard_handles() -> io::Result<[HANDLE; 3]> {
    let mut out = [ptr::null_mut(); 3];
    let ids = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    for (slot, id) in out.iter_mut().zip(ids) {
        // SAFETY: takes no pointers.
        let handle = unsafe { GetStdHandle(id) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::ErrorKind::NotConnected.into());
        }
        // SAFETY: a standard handle of this process, not closed anywhere here.
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(io::Error::last_os_error());
        }
        *slot = handle;
    }
    Ok(out)
}

/// The start attribute "these handles and no others are inherited".
struct OnlyHandles {
    memory: Vec<usize>,
    /// Windows keeps a pointer to this list until the process is started.
    handles: Vec<HANDLE>,
}

impl OnlyHandles {
    fn new(standard: &[HANDLE; 3]) -> io::Result<Self> {
        // The same handle twice is refused by Windows.
        let mut handles: Vec<HANDLE> = Vec::new();
        for handle in standard {
            if !handles.contains(handle) {
                handles.push(*handle);
            }
        }
        let mut size = 0usize;
        // SAFETY: a null list only asks for the size.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &raw mut size) };
        let mut memory = vec![0usize; size.div_ceil(size_of::<usize>()).max(1)];
        let list = memory.as_mut_ptr().cast();
        // SAFETY: `memory` has at least `size` bytes.
        if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &raw mut size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // From here on `Drop` ends the list. Moving the vectors does not move what they point to.
        let out = Self { memory, handles };
        // SAFETY: the list is initialised with room for one attribute; the value points to the
        // handles, which `out` keeps.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                out.handles.as_ptr().cast(),
                size_of_val(out.handles.as_slice()),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(out)
    }
}

impl Drop for OnlyHandles {
    fn drop(&mut self) {
        // SAFETY: `memory` holds an initialised list (`new` makes the value only then).
        unsafe { DeleteProcThreadAttributeList(self.memory.as_mut_ptr().cast()) };
    }
}

/// `name=value` pairs, each ended by a zero, and one more zero at the end.
fn environment_block(variables: &[(OsString, OsString)]) -> io::Result<Vec<u16>> {
    let mut out = Vec::new();
    for (name, value) in variables {
        let line: Vec<u16> = name
            .encode_wide()
            .chain([u16::from(b'=')])
            .chain(value.encode_wide())
            .collect();
        if line.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        out.extend(line);
        out.push(0);
    }
    if out.is_empty() {
        out.push(0);
    }
    out.push(0);
    Ok(out)
}

/// Runs `program` with the command line `line` (its own name first) in our working directory with
/// the environment `variables`, writing allowed only to `sids`; waits for its end and gives its
/// exit code. It inherits our standard handles and no other handle, and stays in our job.
pub fn run(
    program: &Path,
    line: &OsStr,
    variables: &[(OsString, OsString)],
    sids: &[String],
) -> io::Result<u32> {
    let token = token::restricted(sids)?;
    let program = wide(program.as_os_str())?;
    let mut line = wide(line)?;
    let environment = environment_block(variables)?;
    let standard = standard_handles()?;
    let mut only = OnlyHandles::new(&standard)?;
    let mut start = STARTUPINFOEXW::default();
    start.StartupInfo.cb =
        u32::try_from(size_of::<STARTUPINFOEXW>()).map_err(|_| io::ErrorKind::InvalidInput)?;
    start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [
        start.StartupInfo.hStdInput,
        start.StartupInfo.hStdOutput,
        start.StartupInfo.hStdError,
    ] = standard;
    start.lpAttributeList = only.memory.as_mut_ptr().cast();
    let mut made = PROCESS_INFORMATION::default();
    // SAFETY: the strings end with a zero and `line` is writable, as the call requires; the
    // environment block ends with two; `start` is a STARTUPINFOEXW of the size it says, as the flag
    // tells, and `only` keeps its attribute list for the call.
    let ok = unsafe {
        CreateProcessAsUserW(
            token.as_raw_handle(),
            program.as_ptr(),
            line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            environment.as_ptr().cast(),
            ptr::null(),
            (&raw const start).cast(),
            &raw mut made,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded: both handles are ours, and nothing else closes them.
    let (process, _thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(made.hProcess),
            OwnedHandle::from_raw_handle(made.hThread),
        )
    };
    // SAFETY: `process` is an open process handle.
    if unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) } == WAIT_FAILED {
        return Err(io::Error::last_os_error());
    }
    exit_code(&process)
}

fn exit_code(process: &OwnedHandle) -> io::Result<u32> {
    let mut code = 0u32;
    // SAFETY: `process` is an open process handle; the out pointer is valid.
    if unsafe { GetExitCodeProcess(process.as_raw_handle(), &raw mut code) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(code)
}

/// A process with this number runs now (one we may not ask about counts as running).
pub fn is_running(pid: u32) -> bool {
    // SAFETY: takes no pointers.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        let denied = io::Error::last_os_error().raw_os_error();
        return denied == Some(ERROR_ACCESS_DENIED.cast_signed());
    }
    // SAFETY: the call gave us this handle; nothing else closes it.
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    exit_code(&process).is_ok_and(|code| code == STILL_ACTIVE)
}
