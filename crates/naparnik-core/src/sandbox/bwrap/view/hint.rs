//! After a failed command: a path in its output that exists on the host but not in the view.

use std::path::{Component, Path, PathBuf};

use super::{
    HOME_CLOSED, canonical, has_secret_name, inside, is_closed, is_wide, model_text, real_path,
    shown_as, text, under,
};
use crate::sandbox::{SandboxNotice, SandboxPolicy};

/// Paths of one output looked at, at most.
const MAX_PATHS: usize = 200;

/// Directories of many programs, never suggested.
const SHARED: &[&str] = &["/var", "/var/lib", "/mnt", "/media"];

/// The first path in `output` that a command does not see because of the view alone, and the
/// setting that opens it. `places`: what commands see; `other`: what they see otherwise than the
/// host. The path is only looked up, never read.
///
/// A command can print any path, so the setting names that very path and no directory above it, and
/// nothing is said about a closed place, one that holds a closed one or a secret name. The path is
/// written as in the output: its real one would tell where a link leads.
pub fn hidden_path(
    policy: &SandboxPolicy,
    places: &[PathBuf],
    other: &[&str],
    output: &str,
) -> Option<SandboxNotice> {
    let home = policy.home.as_deref().map(canonical);
    let is_hidden = |path: &Path| {
        !inside(path, places)
            && !places.iter().any(|place| place.starts_with(path))
            && !other.iter().any(|dir| path.starts_with(dir))
    };
    let found = |name| {
        let (path, real) = on_host(policy, name)?;
        let may_tell = |path: &Path| may_suggest(policy, home.as_deref(), path);
        (is_hidden(&real) && may_tell(&real) && may_tell(&path)).then_some((name, path))
    };
    let (name, path) = named(output).find_map(found)?;
    let open = shown_as(&path, home.as_deref());
    // Both go into the model's context, `open` also into a line of the user's settings.
    let is_plain = |c: char| !c.is_control() && c != '"' && c != '\\';
    let mut chars = name.chars().chain(open.chars());
    chars.all(is_plain).then(|| SandboxNotice {
        model: model_text::hidden_path(name, &open),
        screen: text::hidden_path(name, &open),
    })
}

/// `path` may be named as one to open.
fn may_suggest(policy: &SandboxPolicy, home: Option<&Path>, path: &Path) -> bool {
    let closed = home.map(|home| under(home, HOME_CLOSED));
    let mut closed = policy.read_deny.iter().chain(closed.iter().flatten());
    !is_wide(path, home)
        && !SHARED.iter().any(|shared| path == Path::new(shared))
        && !closed.any(|closed| closed.starts_with(path))
        && !is_closed(policy, path)
        && !has_secret_name(path)
}

/// The words of `output` that look like a path outside the directory of the command.
fn named(output: &str) -> impl Iterator<Item = &str> {
    let is_end = |c: char| c.is_whitespace() || "\"'`,;:()[]{}<>=|\u{2018}\u{2019}".contains(c);
    let words = output
        .split(is_end)
        .map(|word| word.trim_end_matches('.'))
        .filter(|word| {
            ["/", "~/", "../"]
                .iter()
                .any(|start| word.starts_with(start))
        });
    words.take(MAX_PATHS)
}

/// The existing path `name` stands for: written out without `..`, and the real one.
fn on_host(policy: &SandboxPolicy, name: &str) -> Option<(PathBuf, PathBuf)> {
    let path = match name.strip_prefix("~/") {
        Some(rest) => policy.home.as_ref()?.join(rest),
        // An absolute one stays as it is.
        None => policy.project_root.join(name),
    };
    let mut plain = PathBuf::new();
    for part in path.components() {
        if part == Component::ParentDir {
            plain.pop();
        } else {
            plain.push(part);
        }
    }
    let real = real_path(&path, &policy.write_roots)?;
    // After a link `..` leads elsewhere than it looks.
    let is_same = real_path(&plain, &policy.write_roots).as_ref() == Some(&real);
    is_same.then_some((plain, real))
}
