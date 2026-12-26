//! Diagnostics from staging an agent's copy and walking a named copy.
mod model_text;

use super::git::{Git, failure};
use super::{Change, Error, Result, fields, utf8};
use std::collections::HashMap;
use std::process::Output;

pub(super) const NAMED: usize = 10;
const UNREADABLE: &str = "warning: could not open directory '";
const NO_COMMIT: &str = "' does not have a commit checked out";
const REPORT_BYTES: usize = 4096;

#[derive(Debug, Default)]
pub struct Staging {
    pub nested: Directories,
    pub unreadable: Directories,
    pub other: String,
}

/// Exact names only. A directory whose name could not be recovered is counted in `more`.
#[derive(Debug, Default)]
pub struct Directories {
    pub shown: Vec<String>,
    pub more: usize,
}

impl Directories {
    fn push(&mut self, path: Option<&str>) {
        if let Some(path) = path
            && self.shown.len() < NAMED
        {
            self.shown.push(path.to_owned());
        } else {
            self.more += 1;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.shown.is_empty() && self.more == 0
    }

    pub fn quoted(&self) -> String {
        let names: Vec<_> = self.shown.iter().map(|s| format!("{s:?}")).collect();
        names.join(", ")
    }
}

/// One NUL-delimited entry of the staged diff's numstat output.
pub(super) fn change(record: &[u8]) -> Result<Change> {
    let mut parts = utf8(record)?.splitn(3, '\t');
    let invalid = || Error::Git("invalid numstat".into());
    let mut count = || match parts.next() {
        Some("-") => Ok(None),
        Some(s) => s.parse().map(Some).map_err(|_| invalid()),
        None => Err(invalid()),
    };
    Ok(Change {
        added: count()?,
        removed: count()?,
        path: parts.next().ok_or_else(invalid)?.to_owned(),
    })
}

pub(super) fn skipped_directory(stderr: &[u8]) -> bool {
    stderr
        .split(|&byte| byte == b'\n')
        .any(|line| line.starts_with(UNREADABLE.as_bytes()))
}

/// Only a failed add needs ls-files. The files it could stage are already in the temporary
/// index, so the other directories are candidates for its refusals.
pub(super) async fn check(
    git: &Git<'_>,
    output: &Output,
    deadline: impl Future<Output = ()>,
) -> Result<()> {
    let unreadable = skipped_directory(&output.stderr);
    if output.status.success() && !unreadable {
        return Ok(());
    }
    let message = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() && message.contains(NO_COMMIT) {
        let args = ["ls-files", "--others", "--exclude-standard", "-z"];
        let listing = tokio::select! {
            biased;
            () = deadline => None,
            result = git.run(&args) => match result {
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                other => other.ok(),
            },
        };
        return Err(refusal(&message, listing.as_deref()));
    }
    if !unreadable {
        return Err(match failure(&output.stderr) {
            Error::Git(text) => Error::Git(shortened(text)),
            other => other,
        });
    }
    Err(refusal(&message, Some(b"")))
}

/// Git's error uses %s, regardless of core.quotePath. It keeps tabs and line feeds but prints
/// other ASCII controls as '?'. Two different names can give the same message.
fn candidates(paths: &[u8]) -> HashMap<String, Option<&str>> {
    let mut names = HashMap::new();
    for field in fields(paths) {
        let Ok(path) = std::str::from_utf8(field) else {
            continue;
        };
        let Some(name) = path.strip_suffix('/') else {
            continue;
        };
        let hidden = |c: char| c.is_ascii_control() && !matches!(c, '\n' | '\t');
        let printed = name.replace(hidden, "?");
        names
            .entry(printed)
            .and_modify(|it| *it = None)
            .or_insert(Some(name));
    }
    names
}

/// Look through embedded newlines only for a complete match with a known path. Git's reporting
/// buffer is 4096 bytes. An unmatched diagnostic must not swallow the next error.
fn nested<'a>(
    message: &'a str,
    names: Option<&HashMap<String, Option<&'a str>>>,
) -> Option<(Option<&'a str>, &'a str)> {
    let text = message.strip_prefix("error: '")?;
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        end += line.len();
        if end > REPORT_BYTES {
            break;
        }
        let record = text[..end].trim_end_matches(['\r', '\n']);
        if let Some(path) = record.strip_suffix(NO_COMMIT) {
            let key = path.trim_end_matches('/');
            let Some(names) = names else {
                let rest = &text[end..];
                let name = fallback(&text[..end], key, rest);
                return Some((name, rest));
            };
            if !key.contains('\u{fffd}')
                && let Some(name) = names.get(key)
            {
                return Some((*name, &text[end..]));
            }
            if end == line.len() {
                return Some((None, &text[end..]));
            }
        }
    }
    None
}

/// Without a listing there is no way to reconstruct a lossy or split name. Require
/// a whole record and a clear boundary before the next diagnostic.
fn fallback<'a>(record: &str, name: &'a str, rest: &str) -> Option<&'a str> {
    let line = record.strip_suffix('\n')?;
    let line = line.strip_suffix('\r').unwrap_or(line);
    if name.is_empty()
        || name.contains(['?', '\u{fffd}'])
        || line.contains(['\n', '\r'])
        || (!rest.is_empty() && !diagnostic(rest))
    {
        return None;
    }
    Some(name)
}

fn diagnostic(line: &str) -> bool {
    ["warning: ", "error: ", "fatal: ", "hint: "]
        .iter()
        .any(|s| line.starts_with(*s))
}

/// A name can contain the delimiter followed by a line break. A tracked file's
/// "path: Permission denied" cannot end such a name.
fn another_ending(rest: &str) -> bool {
    rest.lines()
        .take_while(|line| !diagnostic(line))
        .any(|line| line.contains("/': "))
}

/// An unreadable directory has no entry in ls-files. Count a lossy or truncated name without
/// presenting it as a path.
fn directory(warning: &str) -> (Option<&str>, &str) {
    let mut end = 0;
    for line in warning.split_inclusive('\n') {
        if end > 0 && diagnostic(line) {
            break;
        }
        end += line.len();
        if end > REPORT_BYTES {
            break;
        }
        if let Some((path, _)) = warning[..end].rsplit_once("': ") {
            let name = path.trim_end_matches('/');
            let rest = &warning[end..];
            let known =
                !name.is_empty() && !name.contains(['?', '\u{fffd}']) && !another_ending(rest);
            return (known.then_some(name), rest);
        }
    }
    (None, warning.split_once('\n').map_or("", |(_, rest)| rest))
}

pub(super) fn refusal(message: &str, paths: Option<&[u8]>) -> Error {
    let problem = diagnostics(message, paths);
    if problem.nested.is_empty() && problem.unreadable.is_empty() {
        return Error::Git(problem.other);
    }
    Error::Staging(Box::new(problem))
}

pub(super) fn unreadable(stderr: &[u8]) -> Directories {
    diagnostics(&String::from_utf8_lossy(stderr), Some(b"")).unreadable
}

pub(super) fn walk_cause(stderr: &[u8]) -> String {
    let message = String::from_utf8_lossy(stderr);
    let mut lines: Vec<_> = message.lines().filter(|line| is_cause(line)).collect();
    if lines.is_empty() {
        lines.extend(message.lines().filter(|line| !line.starts_with(UNREADABLE)));
    } else if lines.len() > NAMED {
        lines.sort_by_key(|line| !line.starts_with("fatal: "));
    }
    shortened(lines.join("\n")).replace('\n', " ")
}

fn diagnostics<'a>(mut message: &'a str, paths: Option<&'a [u8]>) -> Staging {
    let names = paths.map(candidates);
    let mut problem = Staging::default();
    let mut other = Vec::new();
    while !message.is_empty() {
        if let Some((path, rest)) = nested(message, names.as_ref()) {
            problem.nested.push(path);
            message = rest;
            continue;
        }
        if let Some(warning) = message.strip_prefix(UNREADABLE) {
            let (path, rest) = directory(warning);
            problem.unreadable.push(path);
            message = rest;
        } else {
            let (line, rest) = message.split_once('\n').unwrap_or((message, ""));
            other.push(line.trim_end_matches('\r'));
            message = rest;
        }
    }
    if !problem.nested.is_empty() || !problem.unreadable.is_empty() {
        other.retain(|line| is_cause(line));
    }
    problem.other = shortened(other.join("\n"));
    problem
}

fn is_cause(line: &str) -> bool {
    line.starts_with("error: ") || line.starts_with("fatal: ")
}

/// `git add` has a line or two for each file that it cannot add. Of a long `message` these are the
/// first lines and how many more there are. The causes go first: before them may be many warnings.
fn shortened(message: String) -> String {
    let count = message.lines().count();
    if count <= NAMED {
        return message;
    }
    let (mut lines, others): (Vec<&str>, Vec<&str>) =
        message.lines().partition(|line| is_cause(line));
    lines.extend(others);
    lines.truncate(NAMED);
    format!("{}\n... more lines: {}", lines.join("\n"), count - NAMED)
}
