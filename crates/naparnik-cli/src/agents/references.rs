//! The `path:line` references of an agent's answer, checked against the project's files.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use naparnik_core::permissions::PathVerdict;
use naparnik_core::tool::{ReadTracker, Tool, ToolContext, ToolOutcome};
use naparnik_tools::fs::ReadFile;
use serde_json::json;

/// References looked up in one answer; the rest count as not verified.
const MAX_CHECKED: usize = 200;

/// `path:line`, `path:first-last` or `path:line:column`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Reference {
    path: String,
    first: usize,
    last: usize,
}

/// The references of an answer, each counted once.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Checked {
    pub(super) verified: usize,
    /// No such file in the project, or no such line in it.
    pub(super) missing: Vec<String>,
}

pub(super) async fn check(answer: &str, ctx: &ToolContext) -> Checked {
    let mut checked = Checked::default();
    for (n, reference) in find(answer).into_iter().enumerate() {
        if n < MAX_CHECKED && exists(&reference, ctx).await {
            checked.verified += 1;
        } else {
            let Reference { path, first, last } = reference;
            checked.missing.push(if first == last {
                format!("{path}:{first}")
            } else {
                format!("{path}:{first}-{last}")
            });
        }
    }
    checked
}

fn find(answer: &str) -> Vec<Reference> {
    let mut seen = HashSet::new();
    answer
        .split(|c: char| c.is_whitespace() || "`\"'()[]<>{}|,;*".contains(c))
        .filter_map(parse)
        .filter(|reference| seen.insert(reference.clone()))
        .collect()
}

fn parse(word: &str) -> Option<Reference> {
    let word = word.trim_end_matches(|c: char| !c.is_ascii_digit());
    let (mut path, mut lines) = word.rsplit_once(':')?;
    // `path:line:column`: the number before the last one is the line.
    if let Some((before, line)) = path.rsplit_once(':')
        && line_range(line).is_some()
    {
        (path, lines) = (before, line);
    }
    let (first, last) = line_range(lines)?;
    let named = path.chars().any(char::is_alphabetic) && path.contains(['.', '/', '\\']);
    (named && !path.contains("//")).then(|| Reference {
        path: path.to_owned(),
        first,
        last,
    })
}

/// `12` or `10-20` (also with an en dash).
fn line_range(lines: &str) -> Option<(usize, usize)> {
    let (first, last) = lines
        .split_once(['-', '\u{2013}'])
        .unwrap_or((lines, lines));
    Some((first.parse().ok()?, last.parse().ok()?))
}

/// The file is inside the project (also through links), is not a secret, and has these lines.
/// The path may be relative to the project root or to the current directory.
async fn exists(reference: &Reference, ctx: &ToolContext) -> bool {
    if reference.first == 0 || reference.first > reference.last {
        return false;
    }
    let mut bases = vec![&ctx.project_root];
    if ctx.cwd != ctx.project_root {
        bases.push(&ctx.cwd);
    }
    for base in bases {
        let inside = ctx
            .path_guard
            .check(Path::new(&reference.path), base, false)
            == PathVerdict::Inside;
        if inside && has_line(reference, base, ctx).await {
            return true;
        }
    }
    false
}

/// Asks `read_file` for the last line, so that a line is what the agent's own tool counts as one.
async fn has_line(reference: &Reference, base: &Path, ctx: &ToolContext) -> bool {
    let ctx = ToolContext {
        cwd: base.to_path_buf(),
        // The main model has not read this file.
        read_tracker: Arc::new(ReadTracker::new()),
        ..ctx.clone()
    };
    let args = json!({"path": reference.path, "offset": reference.last, "limit": 1});
    let output = ReadFile.run(args, &ctx).await;
    output.status == ToolOutcome::Ok && output.text.starts_with(&format!("{}\t", reference.last))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_are_found_in_prose_code_and_links() {
        let shown: Vec<(String, usize, usize)> = find(
            "Смотри `src/a.rs:12`, (src/b.rs:3-7). [код](lib/c.bsl:5) и C:\\p\\d.rs:9; src/a.rs:12, \
             e.rs:4:17: Модули/Общий.bsl:8. В 12:30 http://localhost:8080 и x:1, 1.5:2 - не ссылки.",
        )
        .into_iter()
        .map(|r| (r.path, r.first, r.last))
        .collect();
        let expected = [
            ("src/a.rs", 12, 12),
            ("src/b.rs", 3, 7),
            ("lib/c.bsl", 5, 5),
            ("C:\\p\\d.rs", 9, 9),
            ("e.rs", 4, 4),
            ("Модули/Общий.bsl", 8, 8),
        ];
        assert_eq!(
            shown,
            expected.map(|(path, first, last)| (path.to_owned(), first, last))
        );
    }

    #[tokio::test]
    async fn only_existing_lines_of_project_files_are_verified() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.rs"), "one\ntwo\n").unwrap();
        std::fs::write(root.join("sub/b.rs"), "one\r\ntwo\r\nthree").unwrap();
        std::fs::write(root.join("empty.rs"), "").unwrap();
        std::fs::write(root.join(".env"), "A=1\n").unwrap();
        std::fs::write(root.join("../outside.rs"), "one\n").unwrap();
        let ctx = ToolContext::new(root.join("sub"), root);
        let checked = check(
            "a.rs:1 a.rs:2 a.rs:3 a.rs:0 a.rs:1-2 a.rs:2-1 sub/b.rs:3 b.rs:3 b.rs:4 empty.rs:1 \
             .env:1 ../outside.rs:1 no.rs:1 ./sub:1",
            &ctx,
        )
        .await;
        assert_eq!(checked.verified, 5);
        assert_eq!(
            checked.missing,
            [
                "a.rs:3",
                "a.rs:0",
                "a.rs:2-1",
                "b.rs:4",
                "empty.rs:1",
                ".env:1",
                "../outside.rs:1",
                "no.rs:1",
                "./sub:1"
            ]
        );
        assert_eq!(ctx.read_tracker.get(&ctx.project_root.join("a.rs")), None);
    }
}
