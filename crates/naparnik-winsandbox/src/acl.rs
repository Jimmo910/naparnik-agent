//! Access lists as bytes: reading the entries of an ACL and building a new one. No Windows call
//! here, so it is tested on every OS.
//!
//! Layout (winnt.h): an ACL is a header of 8 bytes (revision, 0, size: u16, count: u16, 0: u16) and
//! its entries. An allow or deny entry is its type, its flags, its size (u16), the mask (u32) and
//! the SID: revision, number of parts, the authority (6 bytes, big-endian), the parts (u32 each).
//! Numbers are little-endian.

use std::io;

const ACL_HEADER: usize = 8;
const ACE_HEADER: usize = 8;
pub(crate) const ALLOW: u8 = 0;
pub(crate) const DENY: u8 = 1;

/// Entry flags: files and directories below inherit it; it does not count for the directory itself; it was
/// inherited.
pub(crate) const OBJECT_INHERIT: u8 = 1;
pub(crate) const CONTAINER_INHERIT: u8 = 2;
pub(crate) const INHERIT_ONLY: u8 = 8;
pub(crate) const INHERITED: u8 = 16;

const DELETE: u32 = 0x0001_0000;
/// Read, write and run (`FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE`). Without
/// `DELETE`, and never with `FILE_DELETE_CHILD`: that right on a directory removes any file in it,
/// also one that denies its own removal. Never the right to change the access list or the owner.
const READ_WRITE: u32 = 0x0012_01BF;
/// Write and append data, attributes and extended attributes, delete children, delete, change the
/// access list, change the owner.
const ANY_CHANGE: u32 = 0x000D_0156;
/// What lets a command put something else in the place of a directory or of a closed file in it:
/// delete (rename), delete children, change the access list, change the owner. We never allow it,
/// but the project may allow it to everybody, and Everyone is one of the SIDs of a command. Denied on
/// the directory alone: its files are removed by the right to delete that they have themselves.
const REPLACE: u32 = 0x000D_0040;
/// `FILE_DELETE_CHILD`.
const DELETE_CHILD: u32 = 0x40;
/// Everyone (`S-1-1-0`).
pub(crate) const EVERYONE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
/// `GENERIC_WRITE`, as an entry that is only passed on may still have it.
const GENERIC_WRITE: u32 = 0x4000_0000;
/// Every right (`GENERIC_ALL`).
pub(crate) const ALL: u32 = 0x1000_0000;

/// What our entries say about a path, for one SID of ours and, against removal, for Everyone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// A write root: everything in it may be changed and removed; the directory itself as with
    /// [`Rule::Keep`].
    Write,
    /// Neither the file or directory nor anything in it may be changed.
    ReadOnly,
    /// The directory itself may not be removed or renamed, its access list and owner stay, and it
    /// does not help to remove a file in it that denies its own removal.
    Keep,
    /// A directory outside the write roots, with everything below: what a command may not remove
    /// itself it does not remove by the user's right on the directory either. The directory also
    /// gets the entry of [`Rule::Keep`] for our SID: a command may not write there anyway, but by it
    /// `sandbox clean` knows the ban when the directory has another name or no record.
    Contents,
}

impl Rule {
    /// The entries of the rule for `sid`.
    pub(crate) fn entries(self, sid: &[u8], directory: bool) -> Vec<Vec<u8>> {
        let below = OBJECT_INHERIT | CONTAINER_INHERIT;
        match self {
            Self::Write => vec![
                entry(DENY, 0, REPLACE, sid),
                keep_children(0),
                entry(ALLOW, 0, READ_WRITE, sid),
                entry(ALLOW, below | INHERIT_ONLY, READ_WRITE | DELETE, sid),
            ],
            Self::ReadOnly if directory => vec![
                entry(DENY, below, ANY_CHANGE, sid),
                keep_children(CONTAINER_INHERIT),
            ],
            Self::ReadOnly => vec![entry(DENY, 0, ANY_CHANGE, sid)],
            Self::Keep => vec![entry(DENY, 0, REPLACE, sid), keep_children(0)],
            Self::Contents => vec![
                entry(DENY, 0, REPLACE, sid),
                keep_children(CONTAINER_INHERIT),
            ],
        }
    }
}

/// Denies everybody to remove what is in a directory by the right on the directory. Windows asks
/// the extra SIDs of a write-restricted token only about the rights that count as writing, and
/// `FILE_DELETE_CHILD` is not among them: an entry for our SID does not stop a command whose user
/// has that right. The user still removes a file by the right to delete it; one whose own list does
/// not give that right stays.
fn keep_children(flags: u8) -> Vec<u8> {
    entry(DENY, flags, DELETE_CHILD, &EVERYONE)
}

pub(crate) fn entry(kind: u8, flags: u8, mask: u32, sid: &[u8]) -> Vec<u8> {
    let size = u16::try_from(ACE_HEADER + sid.len()).unwrap_or(u16::MAX);
    let mut out = vec![kind, flags];
    out.extend(size.to_le_bytes());
    out.extend(mask.to_le_bytes());
    out.extend(sid);
    out
}

/// An entry that allows `mask` to `sid`, for the object alone.
pub(crate) fn allow(mask: u32, sid: &[u8]) -> Vec<u8> {
    entry(ALLOW, 0, mask, sid)
}

/// `S-1-5-21-…` as bytes; `None` when it is not a SID.
pub(crate) fn sid_bytes(text: &str) -> Option<Vec<u8>> {
    let mut parts = text.strip_prefix("S-1-")?.split('-');
    let authority: u64 = parts.next()?.parse().ok()?;
    let subs: Vec<u32> = parts.map(|p| p.parse().ok()).collect::<Option<_>>()?;
    if subs.is_empty() || subs.len() > 15 || authority >= 1 << 48 {
        return None;
    }
    let mut out = vec![1, u8::try_from(subs.len()).ok()?];
    out.extend(&authority.to_be_bytes()[2..]);
    out.extend(subs.iter().flat_map(|sub| sub.to_le_bytes()));
    Some(out)
}

/// The SID at the start of `bytes` as `S-1-…`.
pub(crate) fn sid_text(bytes: &[u8]) -> Option<String> {
    let count = usize::from(*bytes.get(1)?);
    let mut authority = [0u8; 8];
    authority[2..].copy_from_slice(bytes.get(2..8)?);
    let mut out = format!("S-1-{}", u64::from_be_bytes(authority));
    for sub in bytes.get(8..8 + count * 4)?.as_chunks::<4>().0 {
        out.push('-');
        out.push_str(&u32::from_le_bytes(*sub).to_string());
    }
    Some(out)
}

pub(crate) fn bad_list() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "malformed access list")
}

fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

/// The entries of `acl`, in order.
pub(crate) fn entries(acl: &[u8]) -> Option<Vec<&[u8]>> {
    let count = read_u16(acl, 4)?;
    let mut at = ACL_HEADER;
    let mut out = Vec::new();
    for _ in 0..count {
        let size = usize::from(read_u16(acl, at + 2)?);
        if size < 4 {
            return None;
        }
        out.push(acl.get(at..at + size)?);
        at += size;
    }
    Some(out)
}

/// The SID of an entry that allows or denies, set on the object itself or inherited.
fn sid_of(entry: &[u8]) -> Option<String> {
    let plain = entry[0] == ALLOW || entry[0] == DENY;
    plain.then(|| sid_text(entry.get(ACE_HEADER..)?))?
}

/// The SID of an entry set on the object itself (not inherited) that allows or denies.
pub(crate) fn own_sid(entry: &[u8]) -> Option<String> {
    let set_here = entry[1] & INHERITED == 0;
    set_here.then(|| sid_of(entry))?
}

/// An entry of `acl`, set there or inherited, is for a SID of `ours`: the sandbox was here.
pub(crate) fn names(acl: &[u8], ours: &dyn Fn(&str) -> bool) -> io::Result<bool> {
    let there = entries(acl).ok_or_else(bad_list)?;
    let is_ours = |e: &&[u8]| sid_of(e).is_some_and(|sid| ours(&sid));
    Ok(there.iter().any(is_ours))
}

/// `acl` has every entry of `wanted`.
pub(crate) fn has(acl: &[u8], wanted: &[Vec<u8>]) -> io::Result<bool> {
    let there = entries(acl).ok_or_else(bad_list)?;
    Ok(wanted.iter().all(|w| there.contains(&w.as_slice())))
}

/// `entry` allows or denies (`kind`) something to `sid`.
fn is_for(entry: &[u8], kind: u8, sid: &[u8]) -> bool {
    let its = entry.get(ACE_HEADER..);
    entry[0] == kind && its.is_some_and(|its| its.starts_with(sid))
}

/// `acl` lets everybody change the object, or what lies below it, and no ban for `sid` comes first.
/// Windows takes the entries in order, those of the object itself before the inherited ones: a ban
/// on the directory above does not count for a file with such an entry of its own.
pub(crate) fn open_to_everybody(acl: &[u8], sid: &[u8]) -> io::Result<bool> {
    for entry in entries(acl).ok_or_else(bad_list)? {
        let mask = entry.get(4..8).and_then(|mask| mask.try_into().ok());
        let mask = mask.map_or(0, u32::from_le_bytes);
        if is_for(entry, DENY, sid) && mask & ANY_CHANGE == ANY_CHANGE {
            return Ok(false);
        }
        if is_for(entry, ALLOW, &EVERYONE) && mask & (ANY_CHANGE | GENERIC_WRITE | ALL) != 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `acl` with `wanted` added where Windows expects them: denying entries first, allowing ones after
/// the other entries of the object itself and before the inherited ones. Those already there are
/// not added twice.
pub(crate) fn with(acl: &[u8], wanted: &[Vec<u8>]) -> io::Result<Vec<u32>> {
    let there = entries(acl).ok_or_else(bad_list)?;
    let new = |kind: u8| {
        let fresh = wanted.iter().map(Vec::as_slice);
        fresh.filter(move |w| w[0] == kind)
    };
    let missing = |w: &&[u8]| !there.contains(w);
    let own = there.iter().take_while(|e| e[1] & INHERITED == 0).count();
    let mut all: Vec<&[u8]> = new(DENY).filter(missing).collect();
    all.extend(&there[..own]);
    all.extend(new(ALLOW).filter(missing));
    all.extend(&there[own..]);
    build(acl[0], &all)
}

/// `acl` without the entries that are `gone`.
pub(crate) fn except(acl: &[u8], gone: &dyn Fn(&[u8]) -> bool) -> io::Result<Vec<u32>> {
    let there = entries(acl).ok_or_else(bad_list)?;
    let kept: Vec<&[u8]> = there.into_iter().filter(|e| !gone(e)).collect();
    build(acl[0], &kept)
}

/// `acl` without the entries of the object itself whose SID is `ours` and the [`keep_children`] set
/// with them; `None`: there are none. Every rule that sets it denies the same right to our SID too: next
/// to other entries of ours, such as the mark of a label, it is the user's own. `recorded`: we are known
/// to have set entries here, so a [`keep_children`] that stands alone is taken for ours too: the user has
/// deleted our entry for the SID by hand.
pub(crate) fn without(
    acl: &[u8],
    ours: &dyn Fn(&str) -> bool,
    recorded: bool,
) -> io::Result<Option<Vec<u32>>> {
    let there = entries(acl).ok_or_else(bad_list)?;
    let is_ours = |e: &[u8]| own_sid(e).is_some_and(|sid| ours(&sid));
    let with_ours = [keep_children(0), keep_children(CONTAINER_INHERIT)];
    // The lowest byte of the mask has `FILE_DELETE_CHILD`; what we allow never does.
    let comes_with_ban = |e: &[u8]| is_ours(e) && u32::from(e[4]) & DELETE_CHILD != 0;
    let children_too = recorded || there.iter().any(|e| comes_with_ban(e));
    let goes = |e: &[u8]| is_ours(e) || (children_too && with_ours.iter().any(|w| w == e));
    let kept: Vec<&[u8]> = there.iter().copied().filter(|e| !goes(e)).collect();
    if kept.len() == there.len() {
        return Ok(None);
    }
    build(acl[0], &kept).map(Some)
}

/// `acl` without the inherited entries for `ours` that `above`, the list of the directory above, does
/// not pass on, and the inherited [`keep_children`] with them; `None`: there are none. A file keeps
/// them when it is moved out of a write root, or loses the name it had there (a hard link).
pub(crate) fn without_stray(
    acl: &[u8],
    above: &[u8],
    ours: &dyn Fn(&str) -> bool,
) -> io::Result<Option<Vec<u32>>> {
    let there = entries(acl).ok_or_else(bad_list)?;
    let above = entries(above).ok_or_else(bad_list)?;
    let below = OBJECT_INHERIT | CONTAINER_INHERIT;
    let is_stray = |entry: &[u8]| {
        let passes_it_on = |other: &&[u8]| {
            other[1] & below != 0
                && other[0] == entry[0]
                && other.get(ACE_HEADER..) == entry.get(ACE_HEADER..)
        };
        entry[1] & INHERITED != 0 && !above.iter().any(passes_it_on)
    };
    let is_ours = |e: &[u8]| is_stray(e) && sid_of(e).is_some_and(|sid| ours(&sid));
    if !there.iter().any(|e| is_ours(e)) {
        return Ok(None);
    }
    let ban = keep_children(CONTAINER_INHERIT | INHERITED);
    except(acl, &|e| is_ours(e) || (e == ban && is_stray(e))).map(Some)
}

/// The list `now` with the step from `before` to `after` taken back: what the step has added goes, what
/// it took away is there again, and the rest stays, also what somebody else has changed since.
pub(crate) fn taken_back(now: &[u8], before: &[u8], after: &[u8]) -> io::Result<Vec<u32>> {
    let before = entries(before).ok_or_else(bad_list)?;
    let after = entries(after).ok_or_else(bad_list)?;
    let lost = before.iter().filter(|e| !after.contains(e));
    let lost: Vec<Vec<u8>> = lost.map(|e| e.to_vec()).collect();
    let is_added = |e: &[u8]| after.contains(&e) && !before.contains(&e);
    with(&bytes(&except(now, &is_added)?), &lost)
}

/// A new list of `entries`.
pub(crate) fn list(entries: &[Vec<u8>]) -> io::Result<Vec<u32>> {
    let entries: Vec<&[u8]> = entries.iter().map(Vec::as_slice).collect();
    build(2, &entries)
}

/// The list as whole numbers: Windows wants it aligned to four bytes.
fn build(revision: u8, entries: &[&[u8]]) -> io::Result<Vec<u32>> {
    let size = ACL_HEADER + entries.iter().map(|e| e.len()).sum::<usize>();
    let too_long = || io::Error::new(io::ErrorKind::InvalidData, "the access list is too long");
    let size = u16::try_from(size).map_err(|_| too_long())?;
    let count = u16::try_from(entries.len()).map_err(|_| too_long())?;
    let mut bytes = vec![revision, 0];
    bytes.extend(size.to_le_bytes());
    bytes.extend(count.to_le_bytes());
    bytes.extend([0, 0]);
    bytes.extend(entries.iter().copied().flatten());
    Ok(aligned(&bytes))
}

/// `bytes`, padded with zeros, aligned to four bytes.
pub(crate) fn aligned(bytes: &[u8]) -> Vec<u32> {
    let word = |chunk: &[u8]| {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        u32::from_ne_bytes(word)
    };
    bytes.chunks(4).map(word).collect()
}

/// The bytes of a list made here.
pub(crate) fn bytes(list: &[u32]) -> Vec<u8> {
    let mut out: Vec<u8> = list.iter().flat_map(|word| word.to_ne_bytes()).collect();
    out.truncate(read_u16(&out, 2).map_or(0, usize::from));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: &str = "S-1-5-21-1-2-3-4";
    const USER: &str = "S-1-5-21-9-8-7-1001";

    fn sid(text: &str) -> Vec<u8> {
        sid_bytes(text).unwrap()
    }

    /// A list as a project has it: an entry of its own for the user, then two inherited ones.
    fn usual() -> Vec<u8> {
        let inherited = |text: &str| entry(ALLOW, INHERITED | OBJECT_INHERIT, ALL, &sid(text));
        let own = entry(ALLOW, 0, ALL, &sid(USER));
        bytes(&list(&[own, inherited("S-1-5-18"), inherited(USER)]).unwrap())
    }

    #[test]
    fn sids_are_read_and_written() {
        for text in [
            "S-1-1-0",
            "S-1-5-18",
            "S-1-5-32-544",
            OURS,
            "S-1-5-21-4294967295-0-1-2",
        ] {
            assert_eq!(sid_text(&sid(text)).as_deref(), Some(text));
        }
        assert_eq!(sid("S-1-5-18"), [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0]);
        for bad in [
            "",
            "S-1-5",
            "S-1-5-",
            "S-1-5-x",
            "S-1-5-4294967296",
            "S-2-5-18",
        ] {
            assert_eq!(sid_bytes(bad), None, "{bad}");
        }
    }

    /// Denying entries come first, allowing ones before the inherited ones; a second time changes
    /// nothing; taking ours away gives the list there was before.
    #[test]
    fn our_entries_go_in_order_and_come_out_again() {
        let before = usual();
        let wanted = Rule::Write.entries(&sid(OURS), true);
        assert!(!has(&before, &wanted).unwrap());
        let with_ours = bytes(&with(&before, &wanted).unwrap());
        assert!(has(&with_ours, &wanted).unwrap());
        let shape: Vec<(u8, u8)> = entries(&with_ours)
            .unwrap()
            .iter()
            .map(|e| (e[0], e[1]))
            .collect();
        let inherited = INHERITED | OBJECT_INHERIT;
        assert_eq!(
            shape,
            [
                (DENY, 0),
                (DENY, 0),
                (ALLOW, 0),
                (ALLOW, 0),
                (ALLOW, 11),
                (ALLOW, inherited),
                (ALLOW, inherited)
            ]
        );
        assert_eq!(bytes(&with(&with_ours, &wanted).unwrap()), with_ours);
        let ours = |sid: &str| sid == OURS;
        for recorded in [false, true] {
            let after = without(&with_ours, &ours, recorded).unwrap().unwrap();
            assert_eq!(bytes(&after), before);
            assert_eq!(without(&before, &ours, recorded).unwrap(), None);
        }
    }

    /// The right of the user on a directory removes nothing closed in it; what lies deeper in a
    /// closed directory too, and files do not get the entry.
    #[test]
    fn everybody_is_denied_to_delete_children() {
        assert_eq!(sid_text(&EVERYONE).as_deref(), Some("S-1-1-0"));
        for (rule, flags) in [
            (Rule::Write, 0),
            (Rule::Keep, 0),
            (Rule::ReadOnly, CONTAINER_INHERIT),
            (Rule::Contents, CONTAINER_INHERIT),
        ] {
            let wanted = entry(DENY, flags, 0x40, &EVERYONE);
            assert!(rule.entries(&sid(OURS), true).contains(&wanted), "{rule:?}");
        }
        assert_eq!(Rule::ReadOnly.entries(&sid(OURS), false).len(), 1);
    }

    /// An own entry for everybody comes before the inherited ban, and after one of our own. Reading
    /// opens nothing, nor does an entry for another account.
    #[test]
    fn an_own_entry_for_everybody_opens_a_file() {
        let ours = sid(OURS);
        let ban = entry(DENY, INHERITED | OBJECT_INHERIT, ANY_CHANGE, &ours);
        let inherited = entry(ALLOW, INHERITED | OBJECT_INHERIT, ALL, &EVERYONE);
        let open = |list_of: &[Vec<u8>]| {
            let acl = bytes(&list(list_of).unwrap());
            open_to_everybody(&acl, &ours).unwrap()
        };
        assert!(!open(&[ban.clone(), inherited.clone()]));
        assert!(open(&[inherited]), "moved here, without the ban");
        for mask in [0x001F_01FF, ALL, GENERIC_WRITE, DELETE, 0x2] {
            let own = [allow(mask, &EVERYONE), ban.clone()];
            assert!(open(&own), "{mask:x}");
            let acl = bytes(&list(&own).unwrap());
            for directory in [true, false] {
                let wanted = Rule::ReadOnly.entries(&ours, directory);
                let closed = bytes(&with(&acl, &wanted).unwrap());
                assert!(!open_to_everybody(&closed, &ours).unwrap(), "{mask:x}");
            }
        }
        assert!(!open(&[allow(0x0012_00A9, &EVERYONE), ban.clone()]));
        assert!(!open(&[allow(ALL, &sid(USER)), ban]));
    }

    /// The ban on a directory we only keep is known without a record, by our entry next to it,
    /// which allows nothing.
    #[test]
    fn a_ban_on_the_contents_is_known_by_our_entry() {
        let before = usual();
        let wanted = Rule::Contents.entries(&sid(OURS), true);
        assert!(wanted.iter().all(|e| e[0] == DENY));
        let with_ours = bytes(&with(&before, &wanted).unwrap());
        let after = without(&with_ours, &|sid| sid == OURS, false).unwrap();
        assert_eq!(bytes(&after.unwrap()), before);
    }

    /// Without an entry of ours next to it the ban is the user's own, unless we have a record of the
    /// directory (the user has deleted our entry); then only one exactly like ours goes, and not
    /// what is inherited.
    #[test]
    fn a_ban_that_stands_alone_goes_from_a_recorded_directory() {
        let ours = |sid: &str| sid == OURS;
        let user = entry(ALLOW, 0, ALL, &sid(USER));
        for flags in [0, CONTAINER_INHERIT] {
            let alone = bytes(&list(&[keep_children(flags), user.clone()]).unwrap());
            assert_eq!(without(&alone, &ours, false).unwrap(), None);
            let after = without(&alone, &ours, true).unwrap().unwrap();
            assert_eq!(
                bytes(&after),
                bytes(&list(std::slice::from_ref(&user)).unwrap())
            );
        }
        for other in [
            entry(DENY, 0, DELETE_CHILD | DELETE, &EVERYONE),
            entry(DENY, 0, DELETE_CHILD, &sid(USER)),
            keep_children(CONTAINER_INHERIT | INHERITED),
        ] {
            let alone = bytes(&list(&[other]).unwrap());
            assert_eq!(without(&alone, &ours, true).unwrap(), None);
        }
    }

    /// Inherited entries of ours go when the directory above does not pass them on, with the ban for
    /// Everyone; those of others and those it does pass on stay.
    #[test]
    fn inherited_entries_nobody_passes_on_go() {
        let ours = |sid: &str| sid == OURS;
        let below = OBJECT_INHERIT | CONTAINER_INHERIT;
        let foreign = entry(DENY, INHERITED | CONTAINER_INHERIT, DELETE, &EVERYONE);
        let own = [
            entry(DENY, INHERITED | below, ANY_CHANGE, &sid(OURS)),
            keep_children(INHERITED | CONTAINER_INHERIT),
            entry(ALLOW, INHERITED, READ_WRITE, &sid(OURS)),
        ];
        let rest = entry(ALLOW, INHERITED | below, ALL, &sid(USER));
        let mut all = vec![foreign.clone()];
        all.extend(own);
        all.push(rest.clone());
        let stray = bytes(&list(&all).unwrap());
        let clean = bytes(&list(&[foreign, rest]).unwrap());
        assert!(names(&stray, &ours).unwrap() && !names(&clean, &ours).unwrap());
        let nothing = bytes(&list(&[]).unwrap());
        for above in [&nothing, &usual()] {
            let after = without_stray(&stray, above, &ours).unwrap().unwrap();
            assert_eq!(bytes(&after), clean);
            assert_eq!(without_stray(&clean, above, &ours).unwrap(), None);
        }
        assert_eq!(without_stray(&stray, &nothing, &|_| false).unwrap(), None);
        let mut root = Rule::Write.entries(&sid(OURS), true);
        root.extend(Rule::ReadOnly.entries(&sid(OURS), true));
        let root = bytes(&list(&root).unwrap());
        assert_eq!(without_stray(&stray, &root, &ours).unwrap(), None);
        assert_eq!(without_stray(&root, &nothing, &ours).unwrap(), None, "own");
    }

    /// Only the step is taken back, not what the user has granted and taken away meanwhile.
    #[test]
    fn a_step_is_taken_back_from_a_list_that_has_changed() {
        let [old, new, theirs] = [1, 2, 3].map(|n| entry(DENY, 0, n, &sid(OURS)));
        let user = entry(ALLOW, 0, ALL, &sid(USER));
        let of = |all: [&Vec<u8>; 2]| bytes(&list(&all.map(Clone::clone)).unwrap());
        let (before, after) = (of([&old, &user]), of([&new, &user]));
        let back = |now: &[u8]| bytes(&taken_back(now, &before, &after).unwrap());
        assert_eq!(back(&after), before);
        assert_eq!(back(&of([&new, &theirs])), of([&old, &theirs]));
    }

    /// No rule gives the right to change the access list, the owner, or to delete children.
    #[test]
    fn the_masks_leave_the_access_list_alone() {
        let (delete_child, write_dac, write_owner) = (0x40, 0x4_0000, 0x8_0000);
        for never in [delete_child, write_dac, write_owner] {
            assert_eq!((READ_WRITE | DELETE) & never, 0);
            assert_ne!(ANY_CHANGE & never, 0);
        }
        assert_eq!(READ_WRITE & DELETE, 0);
        assert_eq!(REPLACE, DELETE | delete_child | write_dac | write_owner);
        // What reading needs is not denied: read data, attributes and the list, run, wait.
        assert_eq!(ANY_CHANGE & 0x0012_00A9, 0);
        let file = Rule::ReadOnly.entries(&sid(OURS), false);
        assert_eq!(file[0][1], 0);
        // These rules deny it for the directory itself only, not for what is in it.
        for rule in [Rule::Keep, Rule::Write, Rule::Contents] {
            let entries = rule.entries(&sid(OURS), true);
            let first = &entries[0];
            assert_eq!(first[..2], [DENY, 0]);
            assert_eq!(first[4..8], REPLACE.to_le_bytes());
        }
    }

    #[test]
    fn a_malformed_or_endless_list_is_an_error() {
        let mut cut = usual();
        cut.truncate(20);
        assert!(has(&cut, &[]).is_err());
        let many = vec![allow(ALL, &sid(USER)); 2000];
        assert!(list(&many).is_err());
        assert_eq!(aligned(&[1, 0, 0, 0, 2]).len(), 2);
    }
}
