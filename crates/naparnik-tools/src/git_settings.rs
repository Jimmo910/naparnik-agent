//! The settings of a repository name programs. What a git that the program starts itself is given so
//! that they do not run: the filter drivers and the hooks of the settings switched off by name, and
//! no fetch of missing objects.
//!
//! [`LIST_SETTINGS`] lists the settings, [`switched_off`] makes the `-c` settings of that list. A name
//! may have any byte but a line feed and has to be passed back exactly, so the list is read as bytes.

use std::collections::HashSet;

/// A partial clone gets missing objects from its remote by the settings of the repository. Git from
/// 2.45.1 on (and the security releases of older versions) knows the first variable. The second
/// lists the protocols allowed, and git itself has none of that name.
pub const NO_FETCH_ENV: [(&str, &str); 2] =
    [("GIT_NO_LAZY_FETCH", "1"), ("GIT_ALLOW_PROTOCOL", "none")];

/// The `-c` setting for a git that does not know the first of [`NO_FETCH_ENV`]: `git fetch`, the
/// only one to read it, refuses the value before it connects anywhere.
pub const NO_FETCH_SETTING: &str = "fetch.parallel=-1";

/// The git command for [`switched_off`]; it runs nothing. It lists the values too: some versions of
/// git-lfs find extensions there. All settings, not `--get-regexp`, which depends on the locale.
/// `--show-scope` needs git 2.26.
pub const LIST_SETTINGS: [&str; 4] = ["config", "--null", "--show-scope", "--list"];

/// The scopes of `--show-scope` that are the user's own. Any other is the repository's.
const USER_SCOPES: [&[u8]; 3] = [b"global", b"system", b"command"];

/// The settings of the extensions of git-lfs.
const LFS_EXTENSION: &[u8] = b"lfs.extension.";

/// Why git is not to be started.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    /// `filter.<name>` or `hook.<name>` that a `-c` option cannot name exactly: it is not UTF-8, or
    /// has a `=`, where git ends the name.
    #[error("git settings: {0} cannot be switched off by name")]
    Name(String),
    #[error("git settings: unexpected listing")]
    Listing,
}

/// One setting of the list.
struct Entry<'a> {
    scope: &'a [u8],
    /// The key, then the value after a line feed if there is one.
    text: &'a [u8],
}

impl<'a> Entry<'a> {
    fn of_user(&self) -> bool {
        USER_SCOPES.contains(&self.scope)
    }

    /// `filter.<name>` or `hook.<name>` of a key with such a name.
    fn driver(&self) -> Option<&'a [u8]> {
        let key = self.text.split(|&byte| byte == b'\n').next()?;
        let name = &key[..key.iter().rposition(|&byte| byte == b'.')?];
        (name.starts_with(b"filter.") || name.starts_with(b"hook.")).then_some(name)
    }

    /// Whether git-lfs may take an extension from it. Some versions read the list by lines.
    fn extends_lfs(&self) -> bool {
        self.text.split(|&byte| byte == b'\n').any(|line| {
            line.get(..LFS_EXTENSION.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(LFS_EXTENSION))
        })
    }
}

fn entries(listing: &[u8]) -> Result<Vec<Entry<'_>>, SettingsError> {
    if listing.is_empty() {
        return Ok(Vec::new());
    }
    let listing = listing.strip_suffix(b"\0").ok_or(SettingsError::Listing)?;
    let fields: Vec<&[u8]> = listing.split(|&byte| byte == 0).collect();
    fields
        .chunks(2)
        .map(|pair| match *pair {
            [scope, text] => Ok(Entry { scope, text }),
            _ => Err(SettingsError::Listing),
        })
        .collect()
}

/// The settings (`<key>=<value>`, one for each `-c`) that switch off every filter driver and hook the
/// repository defines, in the order of `listing`, the output of [`LIST_SETTINGS`]. A setting of `-c`
/// is read last and wins.
///
/// The user's own stay on. But git-lfs, a filter of the user, runs the extensions the repository
/// sets: when there are any, the user's filters are switched off too.
pub fn switched_off(listing: &[u8]) -> Result<Vec<String>, SettingsError> {
    let entries = entries(listing)?;
    let extended = entries.iter().any(|it| !it.of_user() && it.extends_lfs());
    let mut seen = HashSet::new();
    let mut settings = Vec::new();
    for entry in &entries {
        let Some(name) = entry.driver() else {
            continue;
        };
        let kept = entry.of_user() && !(extended && name.starts_with(b"filter."));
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

#[cfg(test)]
mod tests;
