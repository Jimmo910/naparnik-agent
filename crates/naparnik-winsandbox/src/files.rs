//! The access list (DACL) and the integrity label of files and directories, and what kind of volume they
//! lie on.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, Prefix};
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorControl, LABEL_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
    GetFileInformationByHandle, GetVolumeInformationW, GetVolumePathNameW, READ_CONTROL, WRITE_DAC,
    WRITE_OWNER,
};

use crate::acl::{self, Rule};
use crate::label::{self, Label, Labels};
use crate::{token, wide};

/// `GetDriveTypeW`: a network drive.
const DRIVE_REMOTE: u32 = 4;
/// `GetVolumeInformationW`: the file system keeps access lists.
const FILE_PERSISTENT_ACLS: u32 = 8;

/// Memory the system allocated for us.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a call whose result is freed with `LocalFree`, and only
        // here; null is allowed.
        unsafe { LocalFree(self.0) };
    }
}

/// Error codes returned by value (`GetNamedSecurityInfoW` and its kin).
fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        return Ok(());
    }
    Err(io::Error::from_raw_os_error(code.cast_signed()))
}

/// The security descriptor of `path` with its access list and its integrity labels.
struct Descriptor {
    memory: Local,
    dacl: *mut ACL,
    /// Only the labels: the rest of this list takes a privilege.
    sacl: *mut ACL,
}

impl Descriptor {
    fn of(path: &Path) -> io::Result<Self> {
        let name = wide(path.as_os_str())?;
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut sacl: *mut ACL = ptr::null_mut();
        let mut memory: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `name` ends with a zero; the out pointers are valid for the call, the ones we do
        // not ask for are null.
        let code = unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &raw mut dacl,
                &raw mut sacl,
                &raw mut memory,
            )
        };
        let memory = Local(memory);
        check(code)?;
        Ok(Self { memory, dacl, sacl })
    }

    /// The access list as bytes; `None`: there is none, the object is open to everybody.
    fn acl(&self) -> Option<Vec<u8>> {
        // SAFETY: `dacl` is null or points into the descriptor we own.
        unsafe { list_bytes(self.dacl) }
    }

    fn labels(&self) -> io::Result<Labels> {
        // SAFETY: `sacl` is null or points into the descriptor we own.
        let list = unsafe { list_bytes(self.sacl) };
        list.map_or_else(|| Ok(Labels::default()), |list| Labels::read(&list))
    }

    /// The object inherits nothing from its directory.
    fn is_protected(&self) -> io::Result<bool> {
        let (mut control, mut revision) = (0u16, 0u32);
        // SAFETY: the descriptor is valid while `memory` lives; both out pointers are valid.
        let ok = unsafe {
            GetSecurityDescriptorControl(self.memory.0, &raw mut control, &raw mut revision)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(control & SE_DACL_PROTECTED != 0)
    }
}

/// A copy of the list at `list`; `None` for a null pointer.
///
/// # Safety
/// `list` is null or points to a whole ACL.
unsafe fn list_bytes(list: *const ACL) -> Option<Vec<u8>> {
    if list.is_null() {
        return None;
    }
    // SAFETY: the caller passes a whole ACL; it is `AclSize` bytes long, its header included.
    let bytes = unsafe {
        std::slice::from_raw_parts(list.cast::<u8>(), usize::from((*list).AclSize)).to_vec()
    };
    Some(bytes)
}

/// How a path is protected now.
struct State {
    list: Vec<u8>,
    /// `list` without the right a run that was cut short has left there ([`relabel`]).
    settled: Vec<u8>,
    protected: bool,
    labels: Labels,
    directory: bool,
}

impl State {
    /// `None`: no access list, open to everybody.
    fn of(path: &Path) -> io::Result<Option<Self>> {
        let descriptor = Descriptor::of(path)?;
        let Some(list) = descriptor.acl() else {
            return Ok(None);
        };
        let directory = path.is_dir();
        let settled = if label::has_right(&list)? {
            label::without_right(&list, directory)?
        } else {
            list.clone()
        };
        Ok(Some(Self {
            list,
            settled,
            protected: descriptor.is_protected()?,
            labels: descriptor.labels()?,
            directory,
        }))
    }

    /// The same, but a list with only our entries would lock everybody out: without one it is an error.
    fn with_list(path: &Path) -> io::Result<Self> {
        let none = "no access list (open to everybody)";
        Self::of(path)?.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, none))
    }

    fn was_cut_short(&self) -> bool {
        self.list != self.settled
    }

    /// Nothing is missing for `label`.
    fn has_label(&self, label: Label) -> bool {
        !self.was_cut_short() && self.labels.fit(label)
    }
}

/// Sets the access list of `path`. Windows then gives the inheritable entries to everything below.
fn write(path: &Path, list: &[u32], protected: bool) -> io::Result<()> {
    let name = wide(path.as_os_str())?;
    let mut what = DACL_SECURITY_INFORMATION;
    if protected {
        what |= PROTECTED_DACL_SECURITY_INFORMATION;
    }
    // SAFETY: `name` ends with a zero; `list` is a whole ACL built by `acl`, aligned to four bytes;
    // the parts that `what` does not name are null.
    check(unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            what,
            ptr::null_mut(),
            ptr::null_mut(),
            list.as_ptr().cast(),
            ptr::null(),
        )
    })
}

/// Sets the integrity label of `path` itself, `None`: none. Windows then gives it to everything below
/// that the user may set the label of.
fn write_label(path: &Path, label: Option<Label>) -> io::Result<()> {
    let name = wide(path.as_os_str())?;
    let entries: Vec<Vec<u8>> = label.into_iter().map(Label::entry).collect();
    let list = acl::list(&entries)?;
    // SAFETY: `name` ends with a zero; `list` is a whole ACL built by `acl`, aligned to four bytes;
    // the parts not named are null.
    check(unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null(),
            list.as_ptr().cast(),
        )
    })
}

/// The integrity label could not be set: the error of Windows.
#[derive(Debug)]
struct NotLabelled(io::Error);

impl std::fmt::Display for NotLabelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for NotLabelled {}

/// `error`, given back by [`apply`], is about the integrity label, not the access list.
pub fn is_about_label(error: &io::Error) -> bool {
    let inner = error.get_ref();
    inner.is_some_and(<dyn std::error::Error + Send + Sync>::is::<NotLabelled>)
}

/// Gives `path` the access list `list`, and then `label` as the label of its own. That takes the
/// right to change the owner, which "Modify" does not include, but an owner may give it to himself.
/// So when the user lacks it, `list` has it in addition until the label is set, for what lies below too,
/// and a mark by which it is known after a crash ([`label::right`]). When the label cannot be
/// set, the access list is as before. `set_label`: [`write_label`], but for tests.
fn relabel(
    path: &Path,
    now: &State,
    list: &[u8],
    label: Option<Label>,
    set_label: SetLabel<'_>,
) -> io::Result<()> {
    let lacks = now.was_cut_short() || open_with(path, WRITE_OWNER).is_err();
    let first = if lacks {
        acl::with(list, &label::right(&token::current_user()?, now.directory)?)?
    } else {
        acl::aligned(list)
    };
    write(path, &first, now.protected)?;
    let set = set_label(path, label);
    let last = if set.is_ok() { list } else { &now.settled };
    let settled = take_back(path, last, &acl::bytes(&first));
    set.map_err(|e| io::Error::new(e.kind(), NotLabelled(e)))?;
    settled
}

/// How a label is set.
type SetLabel<'a> = &'a dyn Fn(&Path, Option<Label>) -> io::Result<()>;

/// Takes the step from the access list `before` to `after` back, in the list `path` has now: Windows
/// gives a label to a large tree for seconds, and the user may have changed the list meanwhile.
fn take_back(path: &Path, before: &[u8], after: &[u8]) -> io::Result<()> {
    if before == after {
        return Ok(());
    }
    let now = Descriptor::of(path)?;
    let Some(list) = now.acl() else {
        return Ok(());
    };
    let list = acl::taken_back(&list, before, after)?;
    write(path, &list, now.is_protected()?)
}

/// `path` has everything that [`apply`] would set.
pub fn is_set(path: &Path, sid: &str, rule: Rule) -> io::Result<bool> {
    let sid = acl::sid_bytes(sid).ok_or(io::ErrorKind::InvalidInput)?;
    let now = State::with_list(path)?;
    let label = Label::of(rule, now.directory);
    Ok(label.is_none_or(|label| now.has_label(label))
        && acl::has(&now.list, &rule.entries(&sid, now.directory))?)
}

/// Puts the entries of `rule` for the SID `sid` and its integrity label on `path`; `false`: they were
/// there. `again`: set both even so, for the case that giving them to what lies below was cut short.
pub fn apply(path: &Path, sid: &str, rule: Rule, again: bool) -> io::Result<bool> {
    apply_by(path, sid, rule, again, &write_label)
}

fn apply_by(
    path: &Path,
    sid: &str,
    rule: Rule,
    again: bool,
    set_label: SetLabel<'_>,
) -> io::Result<bool> {
    let sid = acl::sid_bytes(sid).ok_or(io::ErrorKind::InvalidInput)?;
    let now = State::with_list(path)?;
    let wanted = rule.entries(&sid, now.directory);
    let label = Label::of(rule, now.directory);
    let label = label.filter(|label| again || !now.has_label(*label));
    if !again && label.is_none() && acl::has(&now.list, &wanted)? {
        return Ok(false);
    }
    if label.is_none() {
        write(path, &acl::with(&now.list, &wanted)?, now.protected)?;
        return Ok(true);
    }
    let list = label::with_mark(&now.settled, &now.labels, now.directory)?;
    let list = acl::bytes(&acl::with(&list, &wanted)?);
    relabel(path, &now, &list, label, set_label)?;
    Ok(true)
}

/// Everybody may change `path`, which lies in a directory closed for `sid`, all the same: by an entry of its
/// own. `false`: the ban from above is enough.
pub fn is_open(path: &Path, sid: &str) -> io::Result<bool> {
    let sid = acl::sid_bytes(sid).ok_or(io::ErrorKind::InvalidInput)?;
    acl::open_to_everybody(&State::with_list(path)?.list, &sid)
}

/// Puts [`Rule::ReadOnly`] for `sid` on `path` when it [`is_open`]; `false`: it is not.
pub fn close_if_open(path: &Path, sid: &str) -> io::Result<bool> {
    Ok(is_open(path, sid)? && apply(path, sid, Rule::ReadOnly, false)?)
}

/// Takes the entries set on `path` itself whose SID is `ours` away, and the ban for Everyone we set
/// with them; `recorded`: that one also when it stands alone. Before them our integrity label goes, and the
/// one from before comes back. What `path` has inherited goes too when the directory above does not pass
/// it on: it was moved out of a write root, or had a second name there (a hard link) that is gone.
/// `false`: there was nothing of ours.
pub fn remove(path: &Path, ours: &dyn Fn(&str) -> bool, recorded: bool) -> io::Result<bool> {
    remove_by(path, ours, recorded, &write_label)
}

fn remove_by(
    path: &Path,
    ours: &dyn Fn(&str) -> bool,
    recorded: bool,
    set_label: SetLabel<'_>,
) -> io::Result<bool> {
    let Some(mut now) = State::of(path)? else {
        return Ok(false);
    };
    // An inherited label does not say whose it is; an entry of ours next to it does.
    let is_known = recorded || acl::names(&now.list, ours)?;
    let mut label = label::to_put_back(&now.settled, &now.labels, now.directory)?;
    if label.is_none() && is_known && is_left_behind(path, &now)? {
        label = Some(None);
        if !recorded {
            now = keep_known(path, &now)?;
        }
    }
    if let Some(label) = label {
        relabel(path, &now, &now.settled, label, set_label)?;
        // That took a while: the user may have changed the list.
        let Some(after) = State::of(path)? else {
            return Ok(true);
        };
        now = after;
    }
    if let Some(new) = without_ours(path, &now.settled, ours, recorded)? {
        write(path, &new, now.protected)?;
        return Ok(true);
    }
    if now.was_cut_short() {
        write(path, &acl::aligned(&now.settled), now.protected)?;
        return Ok(true);
    }
    Ok(label.is_some())
}

/// Puts the mark of our label on `path` as an entry of its own, and gives its state after that. Nobody has
/// recorded `path`, only inherited entries tell that its label is ours, and Windows may take those away with
/// any new access list. When the label cannot be set then, the mark stays, and the next `clean` knows it.
fn keep_known(path: &Path, now: &State) -> io::Result<State> {
    let list = label::with_mark(&now.settled, &now.labels, now.directory)?;
    write(path, &acl::aligned(&list), now.protected)?;
    State::with_list(path)
}

/// The access list `list` of `path` without our entries, set there or left behind; `None`: there are none.
fn without_ours(
    path: &Path,
    list: &[u8],
    ours: &dyn Fn(&str) -> bool,
    recorded: bool,
) -> io::Result<Option<Vec<u32>>> {
    let own = acl::without(list, ours, recorded)?;
    let rest = own.as_deref().map(acl::bytes);
    let rest = rest.as_deref().unwrap_or(list);
    if !acl::names(rest, ours)? {
        return Ok(own);
    }
    let above = path.parent().map(Descriptor::of).transpose()?;
    let above = above.and_then(|above| above.acl());
    let above = above.map_or_else(|| acl::list(&[]).map(|none| acl::bytes(&none)), Ok)?;
    Ok(acl::without_stray(rest, &above, ours)?.or(own))
}

/// The label of `path` came from a write root and stayed when that one was cleaned: with an access list of
/// its own the user may lack the right to set it, and a file may not lie below that root any more.
fn is_left_behind(path: &Path, now: &State) -> io::Result<bool> {
    let Some(above) = path.parent() else {
        return Ok(false);
    };
    // Most objects have no label at all: nothing is asked about the directory above.
    Ok(now.labels.is_left_behind(&Labels::default())
        && now.labels.is_left_behind(&Descriptor::of(above)?.labels()?))
}

/// We may change the access list of `path` (opened for it, nothing changed).
pub fn can_change(path: &Path) -> io::Result<()> {
    open_with(path, READ_CONTROL | WRITE_DAC)
}

/// The user has the rights `access` to `path` (opened with them, nothing changed).
fn open_with(path: &Path, access: u32) -> io::Result<()> {
    OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map(drop)
}

/// Opens the directory `path` so that nobody can rename or remove it while the handle is open: we
/// do not share the right to delete. An access list cannot do that: the right to delete children on
/// the directory above is enough for it, and that one is not ours. Its files are not concerned.
pub fn hold(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        // Windows compares the sharing only of handles that may read, write or delete.
        .access_mode(FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

/// How many names the file `path` has (hard links). A link in its place counts by itself.
pub fn names(path: &Path) -> io::Result<u32> {
    let file = OpenOptions::new()
        // Enough to ask about the file, also when others have it open.
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    Ok(information(&file)?.nNumberOfLinks)
}

/// Whether two open handles refer to the same file on the same volume.
pub fn same_file(first: &File, second: &File) -> io::Result<bool> {
    let a = information(first)?;
    let b = information(second)?;
    Ok(a.dwVolumeSerialNumber == b.dwVolumeSerialNumber
        && a.nFileIndexHigh == b.nFileIndexHigh
        && a.nFileIndexLow == b.nFileIndexLow)
}

fn information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut about = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open while `file` lives; `about` is valid.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut about) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(about)
}

/// The access list of `path` as text (SDDL), and after it each integrity label.
pub fn sddl(path: &Path) -> io::Result<String> {
    let descriptor = Descriptor::of(path)?;
    let mut text: *mut u16 = ptr::null_mut();
    let mut length = 0u32;
    // SAFETY: the descriptor is valid while `descriptor` lives; both out pointers are valid.
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor.memory.0,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &raw mut text,
            &raw mut length,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let text = Local(text.cast());
    // SAFETY: the call succeeded, so `text` points to `length` UTF-16 units, the zero included.
    let units = unsafe { std::slice::from_raw_parts(text.0.cast::<u16>(), length as usize) };
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    let labels = descriptor.labels()?.0;
    let labels: String = labels.iter().map(ToString::to_string).collect();
    Ok(String::from_utf16_lossy(&units[..end]) + &labels)
}

/// The volume of a path, as far as access lists go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Volume {
    /// A local volume that keeps access lists (NTFS, ReFS).
    Local,
    /// A network drive.
    Network,
    /// FAT, exFAT and the like: no access lists.
    NoAccessLists,
}

/// The volume `path` lies on (also one mounted in a directory).
pub fn volume(path: &Path) -> io::Result<Volume> {
    // `\\server\share`: no question to Windows, which would ask the server.
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
    {
        return Ok(Volume::Network);
    }
    let name = wide(path.as_os_str())?;
    let mut root = vec![0u16; name.len().max(260) + 1];
    let capacity = u32::try_from(root.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: `name` ends with a zero; `root` has room for `capacity` units.
    if unsafe { GetVolumePathNameW(name.as_ptr(), root.as_mut_ptr(), capacity) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let end = root.iter().position(|&u| u == 0).unwrap_or(root.len());
    let text = std::ffi::OsString::from_wide(&root[..end]);
    let text = text.to_string_lossy();
    // `GetDriveTypeW` wants `C:\`, not `\\?\C:\`.
    let plain = text
        .strip_prefix(r"\\?\")
        .filter(|rest| rest.get(1..2) == Some(":"))
        .unwrap_or(&text);
    let root = wide(plain.as_ref())?;
    // SAFETY: `root` ends with a zero.
    if unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_REMOTE {
        return Ok(Volume::Network);
    }
    let mut flags = 0u32;
    // SAFETY: `root` ends with a zero; `flags` is valid; the buffers we do not want are null with
    // length zero.
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut flags,
            ptr::null_mut(),
            0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(if flags & FILE_PERSISTENT_ACLS == 0 {
        Volume::NoAccessLists
    } else {
        Volume::Local
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: &str = "S-1-5-21-1851879521-1919838571-1-2";
    /// How [`sddl`] shows the labels of a write root and of a closed file.
    const LOW: &str = " label 0x1000 flags 0x3 ";
    const CLOSED: &str = " label 0x2000 flags 0x0 ";

    fn ours(sid: &str) -> bool {
        sid.starts_with("S-1-5-21-1851879521-1919838571-")
    }

    /// Nothing is left of the right added for a moment, inherited or not.
    fn is_settled(path: &Path) -> bool {
        let list = sddl(path).unwrap();
        let mut entries = list.split('(');
        let is_there = entries.any(|entry| entry.starts_with("A;") && entry.contains(";WO;"));
        !is_there && !State::with_list(path).unwrap().was_cut_short()
    }

    /// Sets a label as the user does.
    fn label_of_the_user(path: &Path, label: Option<Label>) {
        assert!(label.is_some());
        let now = State::with_list(path).unwrap();
        relabel(path, &now, &now.list, label, &write_label).unwrap();
    }

    fn may_read(sid: &str) -> Vec<u8> {
        acl::allow(0x0012_0089, &acl::sid_bytes(sid).unwrap())
    }

    /// Lets `sid` read `path`, as the user does it with `icacls`.
    fn grant(path: &Path, sid: &str) -> io::Result<()> {
        let now = State::with_list(path)?;
        let list = acl::with(&now.list, &[may_read(sid)])?;
        write(path, &list, now.protected)
    }

    #[test]
    fn the_names_of_a_file_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let (file, other) = (dir.path().join("файл.txt"), dir.path().join("other"));
        let missing = names(&file).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        std::fs::write(&file, "x").unwrap();
        assert_eq!(names(&file).unwrap(), 1);
        std::fs::hard_link(&file, &other).unwrap();
        assert_eq!(names(&file).unwrap(), 2);
    }

    /// Everything a project may hold: our entries and labels reach the files below, and after they are taken
    /// away every access list and label is as it was.
    #[test]
    fn what_was_put_on_a_tree_comes_off_again() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        let file = sub.join("файл.txt");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(&file, "x").unwrap();
        let all = [dir.path(), &sub, &file];
        let lists = || all.map(|p| sddl(p).unwrap());
        let before = lists();
        assert!(apply(dir.path(), OURS, Rule::Write, false).unwrap());
        assert!(apply(&file, OURS, Rule::ReadOnly, false).unwrap());
        assert!(apply(&sub, OURS, Rule::Keep, false).unwrap());
        assert!(!apply(dir.path(), OURS, Rule::Write, false).unwrap());
        assert!(lists().iter().all(|list| list.contains(OURS)));
        assert!(all.iter().all(|path| is_settled(path)), "{:?}", lists());
        assert!(lists()[0].contains(LOW), "{:?}", lists());
        assert!(lists()[1].contains(" label 0x1000 "), "{:?}", lists());
        assert!(lists()[2].contains(CLOSED), "{:?}", lists());
        let rules = [Rule::Write, Rule::Keep, Rule::ReadOnly];
        for (path, rule) in all.into_iter().zip(rules) {
            assert!(is_set(path, OURS, rule).unwrap(), "{rule:?}");
        }
        for path in [&*file, &sub, dir.path()] {
            assert!(remove(path, &ours, false).unwrap());
            assert!(!remove(path, &ours, true).unwrap());
        }
        assert_eq!(lists(), before);
        assert!(apply(dir.path(), OURS, Rule::Contents, false).unwrap());
        assert_ne!(lists()[1], before[1], "it reaches the directory below");
        assert!(remove(dir.path(), &ours, false).unwrap());
        assert_eq!(lists(), before);
    }

    /// A program that ended after it had added the right, before or after the label was set: the next command
    /// finishes, and `clean` takes everything away.
    #[test]
    fn a_run_cut_short_is_finished_or_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let before = sddl(path).unwrap();
        let cut_short = |labelled: bool| {
            let now = State::with_list(path).unwrap();
            let list = label::with_mark(&now.settled, &now.labels, true).unwrap();
            let right = label::right(&token::current_user().unwrap(), true).unwrap();
            write(path, &acl::with(&list, &right).unwrap(), now.protected).unwrap();
            if labelled {
                write_label(path, Label::of(Rule::Write, true)).unwrap();
            }
            assert!(!is_settled(path), "control");
            assert!(!is_set(path, OURS, Rule::Write).unwrap());
        };
        for labelled in [false, true] {
            cut_short(labelled);
            assert!(remove(path, &ours, true).unwrap());
            assert_eq!(sddl(path).unwrap(), before);
            cut_short(labelled);
            assert!(apply(path, OURS, Rule::Write, false).unwrap());
            assert!(is_settled(path) && is_set(path, OURS, Rule::Write).unwrap());
            assert!(remove(path, &ours, true).unwrap());
            assert_eq!(sddl(path).unwrap(), before);
        }
    }

    /// Labels that were there before ours come back.
    #[test]
    fn a_label_of_the_user_survives() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file.txt");
        std::fs::write(&file, "x").unwrap();
        label_of_the_user(dir.path(), Label::of(Rule::ReadOnly, true));
        label_of_the_user(&file, Label::of(Rule::Write, false));
        let lists = || [dir.path(), &file].map(|p| sddl(p).unwrap());
        let before = lists();
        assert!(before[1].contains(" label 0x1000 flags 0x0 "), "{before:?}");
        for again in [false, true, true] {
            apply(&file, OURS, Rule::ReadOnly, again).unwrap();
            apply(dir.path(), OURS, Rule::Write, again).unwrap();
        }
        let set = lists();
        assert!(set[0].contains(LOW) && set[1].contains(CLOSED), "{set:?}");
        for path in [dir.path(), &file] {
            assert!(remove(path, &ours, true).unwrap());
        }
        assert_eq!(lists(), before);
    }

    /// Without the right to set the label nothing is set, and the error says what it is about.
    #[test]
    fn a_directory_that_cannot_be_labelled_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let now = State::with_list(dir.path()).unwrap();
        let ban = acl::entry(acl::DENY, 0, WRITE_OWNER, &token::current_user().unwrap());
        write(
            dir.path(),
            &acl::with(&now.list, &[ban]).unwrap(),
            now.protected,
        )
        .unwrap();
        let before = sddl(dir.path()).unwrap();
        let refused = apply(dir.path(), OURS, Rule::Write, false).unwrap_err();
        assert!(is_about_label(&refused), "{refused:?}");
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(sddl(dir.path()).unwrap(), before);
        let missing = apply(&dir.path().join("missing"), OURS, Rule::Write, false);
        assert!(!is_about_label(&missing.unwrap_err()));
    }

    /// A directory the user has cut off from the inherited rights after it was labelled.
    #[test]
    fn no_label_is_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        let file = sub.join("file.txt");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(&file, "x").unwrap();
        apply(dir.path(), OURS, Rule::Write, false).unwrap();
        let user = token::current_user().unwrap();
        let below = acl::OBJECT_INHERIT | acl::CONTAINER_INHERIT;
        let modify = acl::entry(acl::ALLOW, below, 0x0013_01BF, &user);
        write(&sub, &acl::list(&[modify]).unwrap(), true).unwrap();
        let before = [&sub, &file].map(|p| sddl(p).unwrap());
        assert!(before.iter().all(|list| list.contains(" label 0x1000 ")));
        for path in [dir.path(), &sub, &file] {
            remove(path, &ours, true).unwrap();
        }
        for (path, before) in [&sub, &file].into_iter().zip(before) {
            let list = sddl(path).unwrap();
            assert_eq!(Some(&*list), before.split(" label").next());
        }
    }

    /// What the user changes in the access list while the label is being set stays: when it was set, when
    /// it could not be, and when it is taken away.
    #[test]
    fn a_change_of_the_user_meanwhile_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        // He may not set a label here: the right is added and taken away each time.
        let user = token::current_user().unwrap();
        let below = acl::OBJECT_INHERIT | acl::CONTAINER_INHERIT;
        let modify = acl::entry(acl::ALLOW, below, 0x0013_01BF, &user);
        write(path, &acl::list(&[modify]).unwrap(), true).unwrap();
        assert!(open_with(path, WRITE_OWNER).is_err(), "control");
        let who = ["S-1-5-18", "S-1-5-32-544", "S-1-5-32-545"];
        let has = |count: usize| {
            let wanted = who[..count].iter().map(|sid| may_read(sid));
            let list = State::with_list(path).unwrap().list;
            acl::has(&list, &wanted.collect::<Vec<_>>()).unwrap() && is_settled(path)
        };

        let refused = |path: &Path, _: Option<Label>| -> io::Result<()> {
            grant(path, who[0])?;
            Err(io::ErrorKind::PermissionDenied.into())
        };
        let error = apply_by(path, OURS, Rule::Write, false, &refused).unwrap_err();
        assert!(is_about_label(&error), "{error:?}");
        assert!(has(1), "{}", sddl(path).unwrap());
        assert!(!sddl(path).unwrap().contains(OURS));

        let set = |path: &Path, label: Option<Label>| -> io::Result<()> {
            grant(path, who[1])?;
            write_label(path, label)
        };
        assert!(apply_by(path, OURS, Rule::Write, false, &set).unwrap());
        assert!(has(2), "{}", sddl(path).unwrap());
        assert!(is_set(path, OURS, Rule::Write).unwrap());

        let put_back = |path: &Path, label: Option<Label>| -> io::Result<()> {
            grant(path, who[2])?;
            write_label(path, label)
        };
        assert!(remove_by(path, &ours, true, &put_back).unwrap());
        assert!(has(3), "{}", sddl(path).unwrap());
        let list = sddl(path).unwrap();
        assert!(!list.contains(OURS) && !list.contains(" label "), "{list}");
    }

    /// A file outside with a second name in a write root, and one moved out of it, keep our entries and the
    /// low label when that root is cleaned without them. They are known by the entries, without a record.
    #[test]
    fn what_has_left_a_write_root_is_cleaned_where_it_lies() {
        let dir = tempfile::tempdir().unwrap();
        let (root, outside) = (dir.path().join("root"), dir.path().join("outside"));
        for path in [&root, &outside] {
            std::fs::create_dir(path).unwrap();
        }
        let (linked, moved) = (outside.join("linked.txt"), outside.join("moved.txt"));
        std::fs::write(&linked, "x").unwrap();
        let before = sddl(&linked).unwrap();
        std::fs::hard_link(&linked, root.join("linked.txt")).unwrap();
        std::fs::write(root.join("moved.txt"), "x").unwrap();
        apply(&root, OURS, Rule::Write, false).unwrap();
        std::fs::remove_file(root.join("linked.txt")).unwrap();
        std::fs::rename(root.join("moved.txt"), &moved).unwrap();
        assert!(remove(&root, &ours, true).unwrap());
        for file in [&linked, &moved] {
            let left = sddl(file).unwrap();
            let is_left = left.contains(OURS) && left.contains(" label 0x1000 ");
            assert!(is_left, "control: {left}");
            // The label alone does not say that it is ours.
            assert!(!remove(file, &|_| false, false).unwrap());
            assert_eq!(sddl(file).unwrap(), left);
            // The label cannot be set: the next `clean` must know the file all the same.
            let refused = |_: &Path, _: Option<Label>| -> io::Result<()> {
                Err(io::ErrorKind::PermissionDenied.into())
            };
            for _ in 0..2 {
                let error = remove_by(file, &ours, false, &refused).unwrap_err();
                assert!(is_about_label(&error), "{error:?}");
                let list = State::with_list(file).unwrap().list;
                let sids = acl::entries(&list).unwrap().into_iter();
                let own = sids.filter_map(acl::own_sid).filter(|sid| ours(sid));
                assert_eq!(own.count(), 1, "the mark: {}", sddl(file).unwrap());
                assert!(sddl(file).unwrap().contains(" label 0x1000 "));
                assert!(is_settled(file));
            }
            assert!(remove(file, &ours, false).unwrap());
            assert_eq!(sddl(file).unwrap(), before);
            assert!(!remove(file, &ours, false).unwrap());
        }
    }

    /// The user has denied "Everyone: delete children" on a directory, which then left the write root. The
    /// mark `clean` puts there does not make that ban ours, also when the label goes only the second time.
    #[test]
    fn a_ban_of_the_user_stays_on_a_directory_that_was_moved_out() {
        let dir = tempfile::tempdir().unwrap();
        let ban = acl::entry(acl::DENY, 0, 0x40, &acl::EVERYONE);
        for is_refused_first in [false, true] {
            let root = dir.path().join(format!("root-{is_refused_first}"));
            let moved = dir.path().join(format!("moved-{is_refused_first}"));
            let sub = root.join("sub");
            std::fs::create_dir_all(&sub).unwrap();
            apply(&root, OURS, Rule::Write, false).unwrap();
            let now = State::with_list(&sub).unwrap();
            let list = acl::with(&now.list, std::slice::from_ref(&ban)).unwrap();
            write(&sub, &list, now.protected).unwrap();
            std::fs::rename(&sub, &moved).unwrap();
            assert!(remove(&root, &ours, true).unwrap());
            let left = sddl(&moved).unwrap();
            let is_left = left.contains(OURS) && left.contains(" label 0x1000 ");
            assert!(is_left, "control: {left}");
            if is_refused_first {
                let refused = |_: &Path, _: Option<Label>| -> io::Result<()> {
                    Err(io::ErrorKind::PermissionDenied.into())
                };
                let error = remove_by(&moved, &ours, false, &refused).unwrap_err();
                assert!(is_about_label(&error), "{error:?}");
            }
            assert!(remove(&moved, &ours, false).unwrap());
            let after = State::with_list(&moved).unwrap();
            let text = sddl(&moved).unwrap();
            assert!(
                acl::has(&after.list, std::slice::from_ref(&ban)).unwrap(),
                "{text}"
            );
            assert!(!acl::names(&after.list, &ours).unwrap(), "{text}");
            assert!(!text.contains(" label "), "{text}");
        }
    }

    /// The files in a held directory are replaced and removed as before.
    #[test]
    fn a_held_directory_stays_in_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let (held, moved) = (dir.path().join("held"), dir.path().join("moved"));
        std::fs::create_dir(&held).unwrap();
        let handles = [hold(&held).unwrap(), hold(&held).unwrap()];
        assert!(std::fs::rename(&held, &moved).is_err());
        assert!(std::fs::remove_dir(&held).is_err());
        for name in ["new", "old"] {
            std::fs::write(held.join(name), name).unwrap();
        }
        std::fs::rename(held.join("new"), held.join("old")).unwrap();
        std::fs::remove_file(held.join("old")).unwrap();
        drop(handles);
        std::fs::rename(&held, &moved).unwrap();
    }

    #[test]
    fn a_share_is_a_network_drive() {
        for path in [
            r"\\server.invalid\share\x",
            r"\\?\UNC\server.invalid\share\x",
        ] {
            assert_eq!(volume(Path::new(path)).unwrap(), Volume::Network, "{path}");
        }
    }

    #[test]
    fn the_temp_directory_is_on_a_volume_with_access_lists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        assert_eq!(volume(&path).unwrap(), Volume::Local);
        can_change(&path).unwrap();
        assert!(can_change(&path.join("missing")).is_err());
    }
}
