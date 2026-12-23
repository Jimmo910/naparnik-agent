//! Integrity labels as bytes, and the marks by which we know later what to put back. No Windows call
//! here, so it is tested on every OS.
//!
//! A command runs at the low integrity level: whatever an access list allows, it changes only what
//! has the low label. An object without a label counts as medium, the level of ordinary programs. So
//! a write root gets the low label, passed on to what lies below, and what stays closed inside gets
//! the medium one, by which other programs of the low level cannot change it either.
//!
//! A label is an entry of a list of its own (the SACL): kind, flags, size, mask and a SID with one
//! number, the level. It says nothing about who has set it. That is in the access list of the same object,
//! as entries that deny something to SIDs nobody has: [`mark`] keeps the label from before ours, and
//! [`right`] comes with a mark that the right next to it was added by us. Both go with the other entries of
//! the sandbox, and are there also after a crash, and when the directory has another name.

use std::io;

use crate::acl::{
    self, ALLOW, CONTAINER_INHERIT, DENY, INHERIT_ONLY, INHERITED, OBJECT_INHERIT, Rule,
};

/// `SYSTEM_MANDATORY_LABEL_ACE_TYPE`.
const LABEL: u8 = 0x11;
/// `SYSTEM_MANDATORY_LABEL_NO_WRITE_UP`: who has a lower level may not change the object.
const NO_WRITE_UP: u32 = 1;
/// Passed on to files and directories below, and by them further on ...
const BELOW: u8 = OBJECT_INHERIT | CONTAINER_INHERIT;
/// ... unless this is there too (`NO_PROPAGATE_INHERIT_ACE`).
const NO_FURTHER: u8 = 4;
/// The levels of a program with few rights and of an ordinary one.
pub(crate) const LOW: u32 = 0x1000;
const MEDIUM: u32 = 0x2000;
/// The right to change the owner, and with it the label.
const WRITE_OWNER: u32 = 0x0008_0000;

/// The SIDs of the sandbox (`naparnik_core::sandbox::windows::is_ours`) with one number more. That of a
/// write root has two numbers there, a [`mark`] has five, the mark of [`right`] at least three: after
/// its own come those of the user's SID.
const LABEL_MARK: &str = "S-1-5-21-1851879521-1919838571-1-";
const RIGHT_MARK: &str = "S-1-5-21-1851879521-1919838571-2-";
/// What every SID starts with.
const SID: &str = "S-1-";

/// The SID of `level`.
pub(crate) fn level_sid(level: u32) -> Vec<u8> {
    let mut sid = vec![1, 1, 0, 0, 0, 0, 0, 16];
    sid.extend(level.to_le_bytes());
    sid
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Label {
    level: u32,
    flags: u8,
    mask: u32,
}

impl Label {
    /// The label `rule` puts on the path itself; `None`: none.
    pub(crate) fn of(rule: Rule, directory: bool) -> Option<Self> {
        let level = match rule {
            Rule::Write => LOW,
            Rule::ReadOnly => MEDIUM,
            Rule::Keep | Rule::Contents => return None,
        };
        Some(Self {
            level,
            flags: if directory { BELOW } else { 0 },
            mask: NO_WRITE_UP,
        })
    }

    pub(crate) fn entry(self) -> Vec<u8> {
        acl::entry(LABEL, self.flags, self.mask, &level_sid(self.level))
    }

    fn read(entry: &[u8]) -> Option<Self> {
        // Eight bytes, then a SID with one number.
        if entry.len() != 20 || entry[9] != 1 {
            return None;
        }
        let number = |at: usize| Some(u32::from_le_bytes(entry[at..at + 4].try_into().ok()?));
        Some(Self {
            level: number(16)?,
            flags: entry[1],
            mask: number(4)?,
        })
    }

    fn is_passed_on(self) -> bool {
        self.flags & (BELOW | NO_FURTHER) == BELOW
    }

    /// With this label in force the object is as `wanted` would make it.
    fn is_enough_for(self, wanted: Self) -> bool {
        let level = if wanted.level == LOW {
            self.level <= LOW
        } else {
            self.level >= wanted.level && self.mask & NO_WRITE_UP != 0
        };
        level && (self.is_passed_on() || !wanted.is_passed_on())
    }
}

impl std::fmt::Display for Label {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { level, flags, mask } = self;
        write!(f, " label {level:#x} flags {flags:#x} mask {mask:#x}")
    }
}

/// The labels of an object, its own ones before the inherited ones, as Windows has them.
#[derive(Debug, Default)]
pub(crate) struct Labels(pub(crate) Vec<Label>);

impl Labels {
    pub(crate) fn read(list: &[u8]) -> io::Result<Self> {
        let all = acl::entries(list).ok_or_else(acl::bad_list)?;
        let labels = all.into_iter().filter(|entry| entry[0] == LABEL);
        let read: Option<Vec<Label>> = labels.map(Label::read).collect();
        read.map(Self).ok_or_else(acl::bad_list)
    }

    /// The one set on the object itself.
    fn own(&self) -> Option<Label> {
        let mut all = self.0.iter().copied();
        all.find(|label| label.flags & INHERITED == 0)
    }

    /// Windows goes by the first one that counts for the object.
    fn in_force(&self) -> Option<Label> {
        let mut all = self.0.iter().copied();
        all.find(|label| label.flags & INHERIT_ONLY == 0)
    }

    /// Nothing has to be done for `wanted`. An object without any label counts as medium, but the
    /// low one of the write root may reach it later.
    pub(crate) fn fit(&self, wanted: Label) -> bool {
        let now = self.in_force();
        now.is_some_and(|now| now.is_enough_for(wanted))
    }

    /// The label of its own is one that a rule of the sandbox sets.
    fn is_ours(&self, directory: bool) -> bool {
        let set = [Rule::Write, Rule::ReadOnly].map(|rule| Label::of(rule, directory));
        self.own().is_some_and(|own| set.contains(&Some(own)))
    }

    /// The low label came from a directory above and `above`, the labels of that directory, passes none
    /// on: we could not take this one away with the others, for want of the right.
    pub(crate) fn is_left_behind(&self, above: &Self) -> bool {
        let low = |label: &Label| label.level <= LOW;
        let from = |label: &Label| low(label) && label.flags & BELOW != 0;
        self.own().is_none()
            && self.in_force().is_some_and(|label| low(&label))
            && !above.0.iter().any(from)
    }
}

/// An entry that does nothing and only tells us something.
fn note(sid: &str) -> io::Result<Vec<u8>> {
    let sid = acl::sid_bytes(sid).ok_or(io::ErrorKind::InvalidInput)?;
    Ok(acl::entry(DENY, 0, WRITE_OWNER, &sid))
}

/// The mark for an object that had the label `before` of its own.
fn mark(before: Option<Label>) -> io::Result<Vec<u8>> {
    let [there, level, flags, mask] =
        before.map_or([0; 4], |l| [1, l.level, u32::from(l.flags), l.mask]);
    note(&format!("{LABEL_MARK}{there}-{level}-{flags}-{mask}"))
}

/// What a [`mark`] says; `None`: `entry` is none.
fn marked(entry: &[u8]) -> Option<Option<Label>> {
    let sid = acl::own_sid(entry)?;
    let numbers = sid.strip_prefix(LABEL_MARK)?.split('-');
    let numbers: Vec<u32> = numbers.map(|n| n.parse().ok()).collect::<Option<_>>()?;
    match *numbers.as_slice() {
        [0, _, _, _] => Some(None),
        [1, level, flags, mask] => Some(Some(Label {
            level,
            flags: u8::try_from(flags).ok()?,
            mask,
        })),
        _ => None,
    }
}

/// What the mark in the access list `list` says; `None`: there is none, so the label is not ours.
fn before(list: &[u8]) -> io::Result<Option<Option<Label>>> {
    let all = acl::entries(list).ok_or_else(acl::bad_list)?;
    Ok(all.into_iter().find_map(marked))
}

/// The access list `list` with the mark that goes with a label of ours. A label set by somebody else
/// after an earlier one of ours is the one to be put back.
pub(crate) fn with_mark(list: &[u8], labels: &Labels, directory: bool) -> io::Result<Vec<u8>> {
    let first = match before(list)? {
        Some(before) if labels.is_ours(directory) => before,
        _ => labels.own(),
    };
    let rest = acl::bytes(&acl::except(list, &|entry| marked(entry).is_some())?);
    Ok(acl::bytes(&acl::with(&rest, &[mark(first)?])?))
}

/// The label an object of ours gets back (`Some(None)`: none of its own); `None`: the present one is not
/// ours, or it is the one from before.
pub(crate) fn to_put_back(
    list: &[u8],
    labels: &Labels,
    directory: bool,
) -> io::Result<Option<Option<Label>>> {
    let ours = labels.is_ours(directory);
    Ok(before(list)?.filter(|before| ours && *before != labels.own()))
}

/// The entry that lets `user` set the label of an object and of what lies below, and its mark. The mark
/// names the user: another one may have to take the entry away.
pub(crate) fn right(user: &[u8], directory: bool) -> io::Result<[Vec<u8>; 2]> {
    let flags = if directory { BELOW } else { 0 };
    let entry = acl::entry(ALLOW, flags, WRITE_OWNER, user);
    let name = acl::sid_text(user).ok_or(io::ErrorKind::InvalidInput)?;
    let numbers = name.strip_prefix(SID).ok_or(io::ErrorKind::InvalidInput)?;
    Ok([entry, note(&format!("{RIGHT_MARK}{numbers}"))?])
}

/// The user in the mark of a [`right`]; `None`: `entry` is none.
fn user_of_right(entry: &[u8]) -> Option<Vec<u8>> {
    let sid = acl::own_sid(entry)?;
    let numbers = sid.strip_prefix(RIGHT_MARK)?;
    acl::sid_bytes(&format!("{SID}{numbers}"))
}

/// The users whose [`right`] we have added to the access list `list`: a run was cut short.
fn users_with_right(list: &[u8]) -> io::Result<Vec<Vec<u8>>> {
    let all = acl::entries(list).ok_or_else(acl::bad_list)?;
    Ok(all.into_iter().filter_map(user_of_right).collect())
}

/// The access list `list` has a [`right`] that we have added.
pub(crate) fn has_right(list: &[u8]) -> io::Result<bool> {
    Ok(!users_with_right(list)?.is_empty())
}

/// The access list `list` without it, whoever the user was.
pub(crate) fn without_right(list: &[u8], directory: bool) -> io::Result<Vec<u8>> {
    let mut gone = Vec::new();
    for user in users_with_right(list)? {
        gone.extend(right(&user, directory)?);
    }
    let rest = acl::except(list, &|entry| gone.iter().any(|ours| ours == entry))?;
    Ok(acl::bytes(&rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "S-1-5-21-9-8-7-1001";
    const OURS: &str = "S-1-5-21-1851879521-1919838571-";

    fn list(entries: &[Vec<u8>]) -> Vec<u8> {
        acl::bytes(&acl::list(entries).unwrap())
    }

    fn labels(all: &[Label]) -> Labels {
        let entries: Vec<Vec<u8>> = all.iter().map(|label| label.entry()).collect();
        let read = Labels::read(&list(&entries)).unwrap();
        assert_eq!(read.0, all);
        read
    }

    fn label(level: u32, flags: u8) -> Label {
        let mask = NO_WRITE_UP;
        Label { level, flags, mask }
    }

    fn user() -> Vec<u8> {
        acl::sid_bytes(USER).unwrap()
    }

    /// The access list of a project: the user may change it, by an inherited entry.
    fn usual() -> Vec<u8> {
        list(&[acl::entry(ALLOW, INHERITED | BELOW, 0x0013_01BF, &user())])
    }

    #[test]
    fn a_label_is_written_as_windows_has_it() {
        let low = Label::of(Rule::Write, true).unwrap();
        assert_eq!(
            low.entry(),
            [
                0x11, 3, 20, 0, 1, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 16, 0, 0x10, 0, 0
            ]
        );
        assert_eq!(
            acl::sid_text(&level_sid(LOW)).as_deref(),
            Some("S-1-16-4096")
        );
        assert_eq!(low.to_string(), " label 0x1000 flags 0x3 mask 0x1");
        assert_eq!(Label::of(Rule::ReadOnly, false), Some(label(MEDIUM, 0)));
        for rule in [Rule::Keep, Rule::Contents] {
            assert_eq!(Label::of(rule, true), None);
        }
        assert!(Labels::read(&list(&[])).unwrap().0.is_empty());
        let mut broken = low.entry();
        broken[9] = 2;
        assert!(Labels::read(&list(&[broken])).is_err());
    }

    #[test]
    fn what_is_enough_is_left_alone() {
        let low = Label::of(Rule::Write, true).unwrap();
        let closed = Label::of(Rule::ReadOnly, true).unwrap();
        let none = labels(&[]);
        assert!(!none.fit(low) && !none.fit(closed));
        let inherited = labels(&[label(LOW, BELOW | INHERITED)]);
        assert!(inherited.fit(low) && !inherited.fit(closed));
        let both = labels(&[closed, label(LOW, BELOW | INHERITED)]);
        assert!(both.fit(closed) && !both.fit(low), "the own one counts");
        for flags in [0, OBJECT_INHERIT, BELOW | NO_FURTHER, BELOW | INHERIT_ONLY] {
            assert!(!labels(&[label(LOW, flags)]).fit(low), "{flags}");
        }
        assert!(labels(&[label(LOW, INHERITED)]).fit(Label::of(Rule::Write, false).unwrap()));
        let no_ban = Label { mask: 2, ..closed };
        assert!(!labels(&[no_ban]).fit(closed));
    }

    /// The label from before survives also when ours is set a second time, and when the run was cut short.
    #[test]
    fn the_label_from_before_comes_back() {
        let ours = Label::of(Rule::Write, true).unwrap();
        let others = [
            None,
            Some(label(MEDIUM, 0)),
            Some(label(MEDIUM, BELOW)),
            Some(label(LOW, OBJECT_INHERIT)),
            Some(ours),
        ];
        for before in others {
            let had = labels(before.as_slice());
            let first = with_mark(&usual(), &had, true).unwrap();
            assert_eq!(to_put_back(&first, &had, true).unwrap(), None, "cut short");
            let set = labels(&[ours]);
            let again = with_mark(&first, &set, true).unwrap();
            assert_eq!(again, first);
            let back = to_put_back(&again, &set, true).unwrap();
            assert_eq!(back, (before != Some(ours)).then_some(before));
            let gone = acl::without(&again, &|sid| sid.starts_with(OURS), false);
            assert_eq!(acl::bytes(&gone.unwrap().unwrap()), usual());
        }
    }

    /// Without a mark a label is never ours, and one the user has set after ours stays.
    #[test]
    fn a_label_of_the_user_is_not_taken_for_ours() {
        let ours = labels(&[Label::of(Rule::Write, true).unwrap()]);
        assert_eq!(to_put_back(&usual(), &ours, true).unwrap(), None);
        let marked = with_mark(&usual(), &labels(&[]), true).unwrap();
        let new = labels(&[label(MEDIUM, 0)]);
        assert_eq!(to_put_back(&marked, &new, true).unwrap(), None);
        let again = with_mark(&marked, &new, true).unwrap();
        let back = to_put_back(&again, &ours, true).unwrap();
        assert_eq!(back, Some(Some(label(MEDIUM, 0))));
        // The SID of a write root is no mark.
        for root in ["1-7", "1-0", "2-5"] {
            let sid = acl::sid_bytes(&format!("{OURS}{root}")).unwrap();
            let entry = acl::entry(DENY, 0, WRITE_OWNER, &sid);
            assert_eq!(super::marked(&entry), None, "{root}");
            assert!(!has_right(&list(&[entry])).unwrap(), "{root}");
        }
    }

    #[test]
    fn a_label_nobody_passes_on_is_left_behind() {
        let inherited = labels(&[label(LOW, INHERITED)]);
        assert!(inherited.is_left_behind(&labels(&[])));
        assert!(!inherited.is_left_behind(&labels(&[label(LOW, BELOW)])));
        for other in [&[][..], &[label(LOW, 0)], &[label(MEDIUM, INHERITED)]] {
            assert!(!labels(other).is_left_behind(&labels(&[])));
        }
    }

    /// The right goes with its mark, and only then: the same entry of the user stays. Who takes it away
    /// need not be the user it was for.
    #[test]
    fn the_added_right_goes_again() {
        let work_account = "S-1-12-1-4294967295-2-3-4";
        for sid in [USER, work_account, "S-1-5-18"] {
            let sid = acl::sid_bytes(sid).unwrap();
            for directory in [true, false] {
                let right = right(&sid, directory).unwrap();
                let with = acl::bytes(&acl::with(&usual(), &right).unwrap());
                assert!(has_right(&with).unwrap() && !has_right(&usual()).unwrap());
                let without = without_right(&with, directory).unwrap();
                assert_eq!(without, usual());
                let of_the_user = list(&right[..1]);
                assert!(!has_right(&of_the_user).unwrap());
                assert_eq!(without_right(&of_the_user, directory).unwrap(), of_the_user);
            }
        }
    }
}
