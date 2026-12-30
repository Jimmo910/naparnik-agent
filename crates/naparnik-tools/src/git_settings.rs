//! The settings of a repository name programs. What a git that the program starts itself (`/diff`, the
//! copies of a repository) is given so that they do not run: [`FIXED_SETTINGS`], the filter drivers
//! and the hooks of the settings switched off by name, and no fetch of missing objects.
//!
//! [`LIST_SETTINGS`] lists the settings, [`switched_off`] makes the `-c` settings of that list. A name
//! may have any byte but a line feed and has to be passed back exactly, so the list is read as bytes.
//! [`check_length`] looks at all the `-c` settings before git gets them. A second list, from a git
//! that has them, shows [`check_in_force`] whether it has taken them.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// A partial clone gets missing objects from its remote by the settings of the repository. Git from
/// 2.45.1 on (and the security releases of older versions) knows the first variable. The second
/// lists the protocols allowed, and git itself has none of that name.
pub const NO_FETCH_ENV: [(&str, &str); 2] =
    [("GIT_NO_LAZY_FETCH", "1"), ("GIT_ALLOW_PROTOCOL", "none")];

/// The `-c` setting for a git that does not know the first of [`NO_FETCH_ENV`]: `git fetch`, the
/// only one to read it, refuses the value before it connects anywhere.
pub const NO_FETCH_SETTING: &str = "fetch.parallel=-1";

/// The `-c` setting that leaves the environment of what git starts as it is: on Windows git takes
/// out the variables named here, by default this one alone. Other systems do not read it.
pub const KEEP_ENV_SETTING: &str = "core.unsetenvvars=PERL5LIB";

/// The `-c` setting for a git that is to find no hook files: a place that is no directory and cannot
/// become one. On Windows that is a name with a `<`, which no file system takes there.
pub const NO_HOOKS_SETTING: &str = if cfg!(windows) {
    "core.hooksPath=C:/<none>"
} else {
    "core.hooksPath=/dev/null"
};

/// The `-c` settings of every git the program starts itself.
pub const FIXED_SETTINGS: [&str; 6] = [
    "core.fsmonitor=false",
    // Git for Windows 2.33 to 2.35 looks at this one first. Others do not know it.
    "core.useBuiltinFSMonitor=false",
    NO_HOOKS_SETTING,
    NO_FETCH_SETTING,
    KEEP_ENV_SETTING,
    // microsoft/git has a program of its own to get missing objects. Others do not know the setting.
    "core.useGvfsHelper=false",
];

/// The git command for [`switched_off`]; it runs nothing. It lists the values too: some versions of
/// git-lfs find extensions there. All settings, not `--get-regexp`, which depends on the locale.
/// `--show-scope` needs git 2.26. The origin is for [`crate::git_include`].
pub const LIST_SETTINGS: [&str; 5] = [
    "config",
    "--null",
    "--show-scope",
    "--show-origin",
    "--list",
];

/// How many bytes the `-c` settings of one git may take together ([`written`]). Git keeps them all in
/// one variable, and systems limit its length. An ordinary repository needs a few hundred.
const MAX_LENGTH: usize = 8_000;

/// The scope of what `-c` sets.
const COMMAND_SCOPE: &[u8] = b"command";

/// The scopes of `--show-scope` that are the user's own. Any other is the repository's.
const USER_SCOPES: [&[u8]; 3] = [b"global", b"system", COMMAND_SCOPE];

/// The settings of git-lfs that only the user may give it: the programs of its extensions and the
/// directory it writes to.
const LFS_SETTINGS: [&str; 2] = ["lfs.extension.", "lfs.storage"];

/// Names a program that tells microsoft/git which files are on the disk. Without it a repository made
/// for that shows wrong changes, so it is not switched off.
const VIRTUAL_FILES: &[u8] = b"core.virtualfilesystem";

/// Why git is not to be started.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    /// `filter.<name>` or `hook.<name>` that a `-c` option cannot name exactly: it is not UTF-8, or
    /// has a `=`, where git ends the name.
    #[error("git settings: {0} cannot be switched off by name")]
    Name(String),
    /// `filter.<name>` of the repository, for a git whose files would be wrong without it.
    #[error("git settings: the repository defines {0}")]
    Filter(String),
    /// The repository includes this file: what git finds there may change after the check, or would be
    /// another file in a copy ([`crate::git_include`]).
    #[error("git settings: the repository includes {0}")]
    Include(String),
    /// Includes exceed the count, depth or path length limit in [`crate::git_include`].
    #[error("git settings: too many includes, too deep or too long a path")]
    ManyIncludes,
    /// The repository keeps its settings in this directory ([`crate::git_place`]), or the way there
    /// leads through this place.
    #[error("git settings: they are not in the .git of the project but in {}", .0.display())]
    Elsewhere(PathBuf),
    /// A link in place of a file with settings.
    #[error("git settings: {} is a link", .0.display())]
    Linked(PathBuf),
    /// This file with settings, an included one too, or one that leads to them has another name (a
    /// hard link).
    #[error("git settings: {} has another name (a hard link)", .0.display())]
    Shared(PathBuf),
    /// How many names this file has is not known: what the system said instead is `error`.
    #[error("git settings: the names of {} are not known: {}", .file.display(), .error)]
    Unread { file: PathBuf, error: String },
    /// Git is told to read this file with the settings of the work tree, and it is not there
    /// ([`crate::git_dirs::WorktreeSettings`]).
    #[error("git settings: extensions.worktreeConfig is set, but there is no {}", .0.display())]
    NoWorktreeFile(PathBuf),
    /// The common directory of the repository is in the directory for temporary files
    /// ([`crate::git_place::check_temp`]).
    #[error("git settings: they are in the temporary directory: {}", .0.display())]
    Temporary(PathBuf),
    /// A directory or file of the repository settings is on another network drive.
    #[error("git settings: they are on a network drive: {}", .0.display())]
    Network(PathBuf),
    /// The disk holding the settings could not be confirmed as local.
    #[error("git settings: could not confirm a local disk at {}", .0.display())]
    UnknownDisk(PathBuf),
    /// The include as written in the settings and the path checked along the way.
    #[error("git settings: could not confirm a local disk at {} for include {file}", .path.display())]
    UnknownIncludeDisk { file: String, path: PathBuf },
    /// The repository sets `core.virtualfilesystem`.
    #[error("git settings: the repository sets core.virtualfilesystem")]
    VirtualFiles,
    #[error("git settings: unexpected listing")]
    Listing,
    /// More than [`check_length`] allows.
    #[error("git settings: too many to pass to git")]
    TooLong,
    /// The setting git has not taken.
    #[error("git settings: {0} is not in force")]
    NotInForce(String),
}

/// One setting of the list.
pub(crate) struct Entry<'a> {
    scope: &'a [u8],
    /// `file:` and the path as git has put it together, or what else it comes from.
    origin: &'a [u8],
    /// The key, then the value after a line feed if there is one.
    text: &'a [u8],
}

impl<'a> Entry<'a> {
    pub(crate) fn of_user(&self) -> bool {
        USER_SCOPES.contains(&self.scope)
    }

    /// Whether it comes from `-c`.
    pub(crate) fn of_command(&self) -> bool {
        self.scope == COMMAND_SCOPE
    }

    /// The file it is in. `None` also for a path that is not UTF-8.
    pub(crate) fn file(&self) -> Option<&'a str> {
        std::str::from_utf8(self.origin.strip_prefix(b"file:")?).ok()
    }

    pub(crate) fn text(&self) -> &'a [u8] {
        self.text
    }

    pub(crate) fn key(&self) -> &'a [u8] {
        let end = self.text.iter().position(|&byte| byte == b'\n');
        &self.text[..end.unwrap_or(self.text.len())]
    }

    /// `None`: a key alone, which is something else than an empty value.
    pub(crate) fn value(&self) -> Option<&'a [u8]> {
        self.text.get(self.key().len() + 1..)
    }

    /// Whether it includes another file, also under a condition. Git lists it in any case: when the
    /// file is not there, and when the condition does not hold.
    pub(crate) fn includes(&self) -> bool {
        let key = self.key();
        key == b"include.path" || (key.starts_with(b"includeif.") && key.ends_with(b".path"))
    }

    /// The refusal of a setting that [includes](Self::includes) a file.
    pub(crate) fn refused_include(&self) -> SettingsError {
        let file = String::from_utf8_lossy(self.value().unwrap_or(self.key()));
        SettingsError::Include(file.into_owned())
    }

    fn sets_virtual_files(&self) -> bool {
        !self.of_user() && self.key() == VIRTUAL_FILES && self.value() != Some(b"")
    }

    /// `filter.<name>` or `hook.<name>` of a key with such a name.
    pub(crate) fn driver(&self) -> Option<&'a [u8]> {
        let key = self.key();
        let name = &key[..key.iter().rposition(|&byte| byte == b'.')?];
        (name.starts_with(b"filter.") || name.starts_with(b"hook.")).then_some(name)
    }

    /// Whether git-lfs may take one of [`LFS_SETTINGS`] from it. Some versions read the list by
    /// lines, and the oldest lower the case of all letters: of those outside ASCII only `U+0130`
    /// becomes one of these names.
    fn concerns_lfs(&self) -> bool {
        self.text.split(|&byte| byte == b'\n').any(|line| {
            let line = String::from_utf8_lossy(line).replace('\u{130}', "i");
            let line = line.to_ascii_lowercase();
            LFS_SETTINGS.iter().any(|start| line.starts_with(start))
        })
    }
}

/// The output of [`LIST_SETTINGS`].
pub(crate) fn entries(listing: &[u8]) -> Result<Vec<Entry<'_>>, SettingsError> {
    if listing.is_empty() {
        return Ok(Vec::new());
    }
    let listing = listing.strip_suffix(b"\0").ok_or(SettingsError::Listing)?;
    let fields: Vec<&[u8]> = listing.split(|&byte| byte == 0).collect();
    fields
        .chunks(3)
        .map(|entry| match *entry {
            [scope, origin, text] => Ok(Entry {
                scope,
                origin,
                text,
            }),
            _ => Err(SettingsError::Listing),
        })
        .collect()
}

/// The settings (`<key>=<value>`, one for each `-c`) that switch off every filter driver and hook the
/// repository defines, in the order of `listing`, the output of [`LIST_SETTINGS`]. A setting of `-c`
/// is read last and wins.
///
/// The user's own stay on. But git-lfs, a filter of the user, takes [`LFS_SETTINGS`] from the
/// repository: when there are any, the user's filters are switched off too. A repository that sets
/// `core.virtualfilesystem` is refused.
pub fn switched_off(listing: &[u8]) -> Result<Vec<String>, SettingsError> {
    let entries = entries(listing)?;
    if entries.iter().any(Entry::sets_virtual_files) {
        return Err(SettingsError::VirtualFiles);
    }
    let for_lfs = entries.iter().any(|it| !it.of_user() && it.concerns_lfs());
    let mut seen = HashSet::new();
    let mut settings = Vec::new();
    for entry in &entries {
        let Some(name) = entry.driver() else {
            continue;
        };
        let kept = entry.of_user() && !(for_lfs && name.starts_with(b"filter."));
        if !kept && seen.insert(name) {
            settings.extend(off(name)?);
        }
    }
    Ok(settings)
}

/// The settings that switch off `name` (`filter.<name>` or `hook.<name>`). A driver without commands
/// filters nothing; `required` would make that an error.
fn off(name: &[u8]) -> Result<Vec<String>, SettingsError> {
    let name = std::str::from_utf8(name)
        .ok()
        .filter(|name| !name.contains('='))
        .ok_or_else(|| SettingsError::Name(String::from_utf8_lossy(name).into_owned()))?;
    let values: &[&str] = if name.starts_with("hook.") {
        &["enabled=false"]
    } else {
        &["clean=", "smudge=", "process=", "required=false"]
    };
    Ok(values
        .iter()
        .map(|value| format!("{name}.{value}"))
        .collect())
}

/// Refuses more `-c` settings than git is sure to keep. `settings` are all that one git gets, not
/// only those of [`switched_off`].
pub fn check_length<'a>(settings: impl IntoIterator<Item = &'a str>) -> Result<(), SettingsError> {
    let length: usize = settings.into_iter().map(written).sum();
    if length > MAX_LENGTH {
        return Err(SettingsError::TooLong);
    }
    Ok(())
}

/// The bytes of `setting` as git writes it down: `'<key>'='<value>'` and a space, with four for a
/// `'` or a `!`.
fn written(setting: &str) -> usize {
    let quoted = setting.bytes().filter(|it| matches!(it, b'\'' | b'!'));
    setting.len() + 5 + 3 * quoted.count()
}

/// Whether git has taken `settings` (`<key>=<value>`, no key twice). `listing` is the output of
/// [`LIST_SETTINGS`] of a git started with them. Each has to be the last of its key there and to come
/// from `-c`, and whatever [`switched_off`] finds in this list has to be among them.
pub fn check_in_force<'a>(
    listing: &[u8],
    settings: impl IntoIterator<Item = &'a str>,
) -> Result<(), SettingsError> {
    let last: HashMap<&[u8], Entry<'_>> = entries(listing)?
        .into_iter()
        .map(|entry| (entry.key(), entry))
        .collect();
    let settings: Vec<&str> = settings.into_iter().collect();
    for &setting in &settings {
        let (key, value) = setting.split_once('=').unwrap_or((setting, ""));
        let key = listed_key(key);
        let text = format!("{key}\n{value}");
        let taken = last
            .get(key.as_bytes())
            .is_some_and(|it| it.of_command() && it.text == text.as_bytes());
        if !taken {
            return Err(SettingsError::NotInForce(setting.to_owned()));
        }
    }
    let left = switched_off(listing)?
        .into_iter()
        .find(|it| !settings.contains(&it.as_str()));
    left.map_or(Ok(()), |it| Err(SettingsError::NotInForce(it)))
}

/// `key` as git lists it: the section and the last part in lower case, the name between them as it
/// is.
fn listed_key(key: &str) -> String {
    let Some((section, rest)) = key.split_once('.') else {
        return key.to_ascii_lowercase();
    };
    let section = section.to_ascii_lowercase();
    match rest.rsplit_once('.') {
        Some((name, last)) => format!("{section}.{name}.{}", last.to_ascii_lowercase()),
        None => format!("{section}.{}", rest.to_ascii_lowercase()),
    }
}

#[cfg(test)]
mod tests;
