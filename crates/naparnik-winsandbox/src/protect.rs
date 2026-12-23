//! Our own process closed to the other processes of the user.
//!
//! A write-restricted command is not stopped from reading, and the memory of a process of the same
//! user can be read: the key and the conversation are there. So the access list of the process
//! leaves the user only what a task manager needs: to see that it runs and to end it. The entry for
//! OWNER RIGHTS takes away the owner's silent right to change the list back.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Security::Authorization::{SE_KERNEL_OBJECT, SetSecurityInfo};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::{acl, token};

const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";
const OWNER_RIGHTS: &str = "S-1-3-4";

/// `READ_CONTROL`.
const READ_LIST: u32 = 0x0002_0000;
/// `SYNCHRONIZE | READ_CONTROL | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE`.
const SEE_AND_END: u32 = 0x0012_1001;

/// Closes this process as described above. Handles that are open already stay as they are.
pub fn protect_this_process() -> io::Result<()> {
    let sid = |text: &str| acl::sid_bytes(text).ok_or(io::ErrorKind::InvalidInput);
    let list = acl::list(&[
        acl::allow(acl::ALL, &sid(SYSTEM)?),
        acl::allow(acl::ALL, &sid(ADMINISTRATORS)?),
        acl::allow(SEE_AND_END, &token::current_user()?),
        acl::allow(READ_LIST, &sid(OWNER_RIGHTS)?),
    ])?;
    // SAFETY: the pseudo handle of this process is always valid; `list` is a whole ACL, aligned to
    // four bytes; the parts not named are null.
    let code = unsafe {
        SetSecurityInfo(
            GetCurrentProcess(),
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            list.as_ptr().cast(),
            ptr::null(),
        )
    };
    if code == ERROR_SUCCESS {
        return Ok(());
    }
    Err(io::Error::from_raw_os_error(code.cast_signed()))
}
