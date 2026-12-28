//! The write-restricted copy of our token.
//!
//! Windows checks every access of a process with such a token twice: as the user, and, for
//! writing only, as if the process had nothing but the restricting SIDs. So a command reads what
//! the user reads, and writes only where the access list names one of these SIDs: the ones of the
//! write roots, the logon session (the console, the desktop, named objects of the session) and
//! Everyone (`NUL` and what everybody may write anyway). The right to delete the children of a
//! directory does not count as writing here: the user's own is enough (`acl::keep_children`).
//!
//! The token has the low integrity level too: Windows then refuses to change any object without the
//! low label, whatever its access list says, and to attach to the console of another program.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{
    CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, GetLengthSid, GetTokenInformation, LUA_TOKEN,
    PSID, SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY,
    TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenDefaultDacl, TokenGroups,
    TokenIntegrityLevel, TokenRestrictedSids, TokenUser, WRITE_RESTRICTED,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::{acl, label};

const SYSTEM: &str = "S-1-5-18";
/// `SE_GROUP_LOGON_ID`: the group that stands for the logon session.
const LOGON_ID: u32 = 0xC000_0000;
/// `SE_GROUP_INTEGRITY`: the attribute of the SID of a level.
const INTEGRITY: u32 = 0x20;

fn owned(handle: HANDLE) -> OwnedHandle {
    // SAFETY: every caller passes a handle a successful call has just given it, and keeps no copy.
    unsafe { OwnedHandle::from_raw_handle(handle) }
}

fn own_token() -> io::Result<OwnedHandle> {
    open_token(TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT)
}

fn open_token(access: u32) -> io::Result<OwnedHandle> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: the pseudo handle of this process is always valid; the out pointer is valid.
    if unsafe { OpenProcessToken(GetCurrentProcess(), access, &raw mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(owned(token))
}

/// One piece of information about `token`, in memory aligned for its structure.
fn information(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
    let mut size = 0u32;
    // SAFETY: a null buffer of length zero only asks for the size.
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            ptr::null_mut(),
            0,
            &raw mut size,
        );
    }
    let mut buffer = vec![0u64; (size as usize).div_ceil(8).max(1)];
    // SAFETY: `buffer` has at least `size` bytes.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            buffer.as_mut_ptr().cast(),
            size,
            &raw mut size,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buffer)
}

/// A copy of the SID at `sid`.
fn copy_sid(sid: PSID) -> Vec<u8> {
    // SAFETY: callers pass a SID inside token information they hold; its length is what
    // `GetLengthSid` says.
    unsafe {
        let length = GetLengthSid(sid) as usize;
        std::slice::from_raw_parts(sid.cast::<u8>(), length).to_vec()
    }
}

fn user_of(token: &OwnedHandle) -> io::Result<Vec<u8>> {
    let buffer = information(token, TokenUser)?;
    // SAFETY: for `TokenUser` the buffer holds a TOKEN_USER, and is aligned for it.
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    Ok(copy_sid(sid))
}

/// The SID of the user this process runs as.
pub(crate) fn current_user() -> io::Result<Vec<u8>> {
    user_of(&own_token()?)
}

/// Check the restricting SIDs on this process's token, independently of group membership.
pub fn restricted_by(matches: fn(&str) -> bool) -> io::Result<bool> {
    let token = open_token(TOKEN_QUERY)?;
    let buffer = information(&token, TokenRestrictedSids)?;
    let groups = buffer.as_ptr().cast::<TOKEN_GROUPS>();
    // SAFETY: TokenRestrictedSids returns a TOKEN_GROUPS header even for an empty list.
    let count = unsafe { (*groups).GroupCount } as usize;
    if count == 0 {
        return Ok(false);
    }
    // SAFETY: the OS filled the buffer with count entries followed by their SIDs.
    // The buffer stays alive during the entire iteration.
    let entries = unsafe {
        let first = (&raw const (*groups).Groups).cast::<SID_AND_ATTRIBUTES>();
        std::slice::from_raw_parts(first, count)
    };
    Ok(entries
        .iter()
        .any(|entry| acl::sid_text(&copy_sid(entry.Sid)).is_some_and(|sid| matches(&sid))))
}

/// The SID of the logon session; `None` for a token without one.
fn logon_session(token: &OwnedHandle) -> io::Result<Option<Vec<u8>>> {
    let buffer = information(token, TokenGroups)?;
    let groups = buffer.as_ptr().cast::<TOKEN_GROUPS>();
    // SAFETY: for `TokenGroups` the buffer holds a TOKEN_GROUPS followed by `GroupCount` entries,
    // and is aligned for it; `buffer` outlives the slice.
    let groups = unsafe {
        let first = (&raw const (*groups).Groups).cast::<SID_AND_ATTRIBUTES>();
        std::slice::from_raw_parts(first, (*groups).GroupCount as usize)
    };
    let session = groups.iter().find(|g| g.Attributes & LOGON_ID == LOGON_ID);
    Ok(session.map(|g| copy_sid(g.Sid)))
}

/// Our token with writing left only to `sids` (at least one), without privileges, without the
/// rights of an administrator and at the low integrity level. Without that level there is no token.
pub(crate) fn restricted(sids: &[String]) -> io::Result<OwnedHandle> {
    let bytes = |text: &str| acl::sid_bytes(text).ok_or(io::ErrorKind::InvalidInput);
    let own = own_token()?;
    let mut allowed = Vec::new();
    for sid in sids {
        allowed.push(bytes(sid)?);
    }
    let first = allowed
        .first()
        .cloned()
        .ok_or(io::ErrorKind::InvalidInput)?;
    allowed.extend(logon_session(&own)?);
    allowed.push(acl::EVERYONE.to_vec());
    let allowed: Vec<Vec<u32>> = allowed.iter().map(|sid| acl::aligned(sid)).collect();
    let restricting: Vec<SID_AND_ATTRIBUTES> = allowed
        .iter()
        .map(|sid| SID_AND_ATTRIBUTES {
            Sid: sid.as_ptr().cast::<c_void>().cast_mut(),
            Attributes: 0,
        })
        .collect();
    let count = u32::try_from(restricting.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: `restricting` holds `count` entries whose SIDs live in `allowed` for the whole call;
    // the lists we do not use are null with length zero.
    let ok = unsafe {
        CreateRestrictedToken(
            own.as_raw_handle(),
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN | WRITE_RESTRICTED,
            0,
            ptr::null(),
            0,
            ptr::null(),
            count,
            restricting.as_ptr(),
            &raw mut token,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = owned(token);
    let objects = [user_of(&own)?, bytes(SYSTEM)?, first];
    set_default_list(&token, &objects)?;
    lower_integrity(&token)?;
    Ok(token)
}

/// Gives `token` the low integrity level, unless ours is as low or lower.
fn lower_integrity(token: &OwnedHandle) -> io::Result<()> {
    let buffer = information(token, TokenIntegrityLevel)?;
    // SAFETY: for `TokenIntegrityLevel` the buffer holds a TOKEN_MANDATORY_LABEL, and is aligned for
    // it.
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid };
    let sid = copy_sid(sid);
    let level = sid.last_chunk::<4>().ok_or(io::ErrorKind::InvalidData)?;
    if u32::from_le_bytes(*level) <= label::LOW {
        return Ok(());
    }
    let low = acl::aligned(&label::level_sid(label::LOW));
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: low.as_ptr().cast::<c_void>().cast_mut(),
            Attributes: INTEGRITY,
        },
    };
    let size = u32::try_from(size_of_val(&label)).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: `label` is a TOKEN_MANDATORY_LABEL of `size` bytes that points to a whole SID; both
    // live for the call, which copies them.
    let ok = unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            TokenIntegrityLevel,
            (&raw const label).cast(),
            size,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// What the command makes without an access list of its own (pipes, events, processes) is open to
/// `sids`: without one of the restricting SIDs there, its own children could not write to a pipe
/// it made for them.
fn set_default_list(token: &OwnedHandle, sids: &[Vec<u8>]) -> io::Result<()> {
    let entries: Vec<Vec<u8>> = sids.iter().map(|sid| acl::allow(acl::ALL, sid)).collect();
    let mut list = acl::list(&entries)?;
    let default = TOKEN_DEFAULT_DACL {
        DefaultDacl: list.as_mut_ptr().cast(),
    };
    let size = u32::try_from(size_of_val(&default)).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: `default` is a TOKEN_DEFAULT_DACL of `size` bytes that points to a whole ACL; both
    // live for the call, which copies them.
    let ok = unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            TokenDefaultDacl,
            (&raw const default).cast(),
            size,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
