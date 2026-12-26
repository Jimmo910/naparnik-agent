//! SBPL patterns for the fixed protected components. Paths supplied by the user are parameters.

use super::{SandboxError, SandboxPolicy, param_value, regex_fragment};
use crate::names::{HFS_IGNORED, SHORT_NAMES, protected_key};
use crate::sandbox::PROJECT_WRITE_DENY;
use std::path::Path;

/// SBPL reads short raw literals and joins them into one expression before compiling the regex.
pub(super) fn regex(mut pattern: &str) -> String {
    const CHUNK: usize = 384;
    if pattern.len() <= CHUNK {
        return format!("#\"{pattern}\"");
    }
    let mut out = String::from("(string-append");
    while pattern.len() > CHUNK {
        let mut end = pattern.floor_char_boundary(CHUNK);
        if pattern[..end].ends_with('\\') {
            end -= 1;
        }
        let (chunk, rest) = pattern.split_at(end);
        out.push_str(&format!(" #\"{chunk}\""));
        pattern = rest;
    }
    out.push_str(&format!(" #\"{pattern}\")"));
    out
}

fn letters(form: &str, gap: &str) -> Result<String, SandboxError> {
    Ok(form
        .chars()
        .map(|c| regex_fragment(&c.to_string()))
        .collect::<Result<Vec<_>, _>>()?
        .join(gap))
}

/// Spell out whole UTF-8 sequences as alternatives, including the ligature in `config`.
fn spelling(form: &str, gap: &str) -> Result<String, SandboxError> {
    let mut out = letters(form, gap)?;
    for alternate in ["\u{fb01}", "\u{212a}", "\u{17f}", "\u{131}"] {
        let key = protected_key(alternate);
        if form.contains(key.as_ref()) {
            let plain = letters(&key, gap)?;
            out = out.replace(&plain, &format!("({plain}|{alternate})"));
        }
    }
    Ok(out)
}

pub(super) fn component(form: &str) -> Result<String, SandboxError> {
    let ignored = HFS_IGNORED
        .iter()
        .map(char::to_string)
        .collect::<Vec<_>>()
        .join("|");
    let gap = format!("({ignored})*");
    let mut body = spelling(form, &gap)?;
    for &(short, long) in SHORT_NAMES {
        if form == long || (long == ".env" && form == ".env.") {
            let mut alias = spelling(short, &gap)?;
            if form == ".env." {
                alias.push_str(&gap);
                alias.push_str("\\.");
            }
            body = format!("({body}|{alias})");
        }
    }
    Ok(format!("{gap}{body}({ignored}|[. ])*(:[^/]*)?"))
}

pub(super) fn setting_base<'a>(mut path: &'a Path, rel: &str) -> Option<&'a Path> {
    for name in rel.rsplit('/') {
        if protected_key(&path.file_name()?.to_string_lossy()) != name {
            return None;
        }
        path = path.parent()?;
    }
    Some(path)
}

/// Match just below the specified root. The subpath selects the root, the anchored pattern
/// counts its components. No character of the root path is part of a regular expression.
pub(super) fn settings(
    policy: &SandboxPolicy,
    text: &mut String,
    params: &mut Vec<(String, String)>,
) -> Result<(), SandboxError> {
    let roots = policy.project_roots().chain(&policy.restricted_roots);
    for (i, root) in roots.enumerate() {
        let key = format!("SETTINGS_ROOT_{i}");
        let depth = "/[^/]+".repeat(root.iter().count().saturating_sub(1));
        let mut paths = Vec::new();
        for rel in PROJECT_WRITE_DENY {
            let denied = policy
                .write_deny
                .iter()
                .any(|path| setting_base(path, rel) == Some(root.as_path()));
            if !denied {
                continue;
            }
            let mut name = format!("^{depth}");
            let mut parts = rel.split('/').peekable();
            while let Some(part) = parts.next() {
                name.push('/');
                name.push_str(&component(part)?);
                if parts.peek().is_some() {
                    let parent = regex(&format!("{name}$"));
                    text.push_str(&format!(
                        "(deny file-write-create file-write-unlink (require-all \
                         (subpath (param \"{key}\")) (regex {parent})))\n"
                    ));
                }
            }
            paths.push(regex(&format!("{name}(/|$)")));
        }
        if !paths.is_empty() {
            let paths = paths.join(" ");
            text.push_str(&format!(
                "(deny file-write* (require-all (subpath (param \"{key}\")) (regex {paths})))\n"
            ));
            params.push((key, param_value(root)?));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_keep_the_original_root() {
        let path = Path::new("proj/.wor\u{212a}mate/\u{17f}ettings_naparnik.toml");
        let base = setting_base(path, crate::config::PROJECT_SETTINGS);
        assert_eq!(base, Some(Path::new("proj")));
        assert_eq!(setting_base(path, ".naparnik"), None);
    }

    #[test]
    fn raw_chunks_reconstruct_one_pattern() {
        let pattern = format!(
            "{}\\.{}",
            "a".repeat(383),
            component("config.worktree").unwrap()
        );
        let joined = regex(&pattern);
        let parts = joined
            .strip_prefix("(string-append #\"")
            .unwrap()
            .strip_suffix("\")")
            .unwrap();
        let chunks: Vec<_> = parts.split("\" #\"").collect();
        assert!(
            chunks
                .iter()
                .all(|part| part.len() <= 384 && !part.ends_with('\\'))
        );
        assert_eq!(chunks.concat(), pattern);
    }

    #[test]
    fn patterns_keep_boundaries_and_use_whole_alternatives() {
        let key = component(".key").unwrap();
        assert!(key.contains("([kK]|\u{212a})"));
        assert!(key.contains("\u{200c}|\u{200d}"));
        assert!(key.ends_with("|[. ])*(:[^/]*)?"));
        assert!(component("config").unwrap().contains("|\u{fb01})"));
        assert!(component("hooks").unwrap().contains("([sS]|\u{17f})"));
        assert!(component(".git").unwrap().contains('~'));
        assert!(component("bad/name").is_err());
    }
}
