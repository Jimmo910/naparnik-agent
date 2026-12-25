//! The `-c` settings of the Git for copies. It does not read the settings of the user: those a copy
//! needs are passed to it. No filter works in a copy. A filter of the repository is a refusal:
//! without it Git would write other files into the copy, and other contents into its commits and
//! patches, than the user has. It is one in a file that the settings of the repository include too
//! ([`crate::git_include`]).
use crate::git_settings::{
    Entry, FIXED_SETTINGS, SettingsError, check_in_force, check_length, entries, switched_off,
};
use crate::worktree::{Result, utf8};

/// Besides [`FIXED_SETTINGS`].
const OWN_SETTINGS: [&str; 9] = [
    // Git writes no file whose name some file system takes for `.git`, whatever the repository says.
    "core.protectNTFS=true",
    "core.protectHFS=true",
    // Otherwise Git takes the files of a new copy for unchanged for ever.
    "core.ignoreStat=false",
    "core.quotePath=false",
    "submodule.recurse=false",
    "maintenance.auto=false",
    "gc.auto=0",
    "apply.ignoreWhitespace=no",
    // Only Windows reads it.
    "core.longpaths=true",
];

/// What a copy needs of the settings of the user, unless the repository sets it too.
const PREFERENCES: [&[u8]; 5] = [
    b"core.autocrlf",
    b"core.eol",
    b"core.safecrlf",
    b"core.excludesfile",
    b"core.attributesfile",
];

/// Git takes it from the user alone.
const TRUSTED: &[u8] = b"safe.directory";

/// Those of every Git, before any others.
pub(super) fn fixed<'a>() -> impl Iterator<Item = &'a str> {
    FIXED_SETTINGS.into_iter().chain(OWN_SETTINGS)
}

/// Those after [`fixed`], from a list with the settings of the user.
pub(super) fn of(listing: &[u8]) -> Result<Vec<String>> {
    let listed = entries(listing)?;
    let own = listed.iter().filter(|it| !it.of_user());
    // With an include the first question is where that file lies, and the filter may be in it. No
    // filter gets past [`add`] and [`check`].
    if !own.clone().any(Entry::includes) {
        refuse(own)?;
    }
    let mut settings = switched_off(listing)?;
    settings.retain(|it| is_hook(it));
    settings.extend(preferences(&listed)?);
    check_length(fixed().chain(settings.iter().map(String::as_str)))?;
    Ok(settings)
}

/// Adds to `settings` those that switch off the hooks in `included`, the settings of the included
/// files. The condition of one may hold only for a part of the work.
pub(super) fn add(settings: &mut Vec<String>, included: &[u8]) -> Result<()> {
    refuse(entries(included)?.iter())?;
    for setting in switched_off(included)? {
        if is_hook(&setting) && !settings.contains(&setting) {
            settings.push(setting);
        }
    }
    Ok(check_length(
        fixed().chain(settings.iter().map(String::as_str)),
    )?)
}

/// Whether Git has taken [`fixed`] and the hooks of `settings`, from the list of a Git with them all.
pub(super) fn check(listing: &[u8], settings: &[String]) -> Result<()> {
    refuse(entries(listing)?.iter())?;
    let hooks = settings.iter().map(String::as_str).filter(|it| is_hook(it));
    Ok(check_in_force(listing, fixed().chain(hooks))?)
}

fn is_hook(setting: &str) -> bool {
    setting.starts_with("hook.")
}

/// The first filter of `listed` is an error, and so is an include of the user, which only the first
/// list may have.
fn refuse<'a, 'b: 'a>(mut listed: impl Iterator<Item = &'a Entry<'b>>) -> Result<()> {
    listed
        .find_map(refusal)
        .map_or(Ok(()), |error| Err(error.into()))
}

fn refusal(entry: &Entry<'_>) -> Option<SettingsError> {
    let key = entry.key();
    if key.starts_with(b"filter.") {
        let name = String::from_utf8_lossy(entry.driver().unwrap_or(key));
        return Some(SettingsError::Filter(name.into_owned()));
    }
    (entry.includes() && entry.of_user()).then(|| entry.refused_include())
}

/// A value of the repository is not passed on: Git reads it itself, and it takes no room here.
fn preferences(listed: &[Entry<'_>]) -> Result<Vec<String>> {
    let mut settings = Vec::new();
    for key in PREFERENCES {
        let last = listed.iter().rfind(|it| it.key() == key);
        if let Some(entry) = last.filter(|it| it.of_user()) {
            settings.push(setting(key, entry.value().unwrap_or(b"true"))?);
        }
    }
    for value in trusted(listed) {
        settings.push(setting(TRUSTED, value)?);
    }
    Ok(settings)
}

/// The directories the user trusts, each once. An empty value takes back those before it.
fn trusted<'a>(listed: &[Entry<'a>]) -> Vec<&'a [u8]> {
    let mut directories = Vec::new();
    for entry in listed {
        if !entry.of_user() || entry.key() != TRUSTED {
            continue;
        }
        match entry.value() {
            None | Some(b"") => directories.clear(),
            Some(value) if directories.contains(&value) => {}
            Some(value) => directories.push(value),
        }
    }
    directories
}

fn setting(key: &[u8], value: &[u8]) -> Result<String> {
    Ok(format!("{}={}", utf8(key)?, utf8(value)?))
}

#[cfg(test)]
mod tests;
