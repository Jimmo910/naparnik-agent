//! `glob` and `grep`: walks that respect `.gitignore` (crate `ignore`).

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use globset::{GlobBuilder, GlobMatcher};
use ignore::{DirEntry, WalkBuilder};
use naparnik_core::protocol::Risk;
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutput, ToolSpec};
use regex::RegexBuilder;
use serde_json::{Value, json};

use super::grep_page::{self, Mode, View};
use super::{MAX_PATHS, args, blocking, missing_dir, read_access, slash_path, summary_of};
use crate::{model_text, text};

/// Most context lines around a `grep` match.
const MAX_CONTEXT: usize = 20;

/// A directory the walk does not enter: a protected place (`~/.ssh`, the program's files), so
/// nothing in it is read or listed.
fn closed_dir(ctx: &ToolContext, entry: &DirEntry) -> bool {
    entry.file_type().is_some_and(|t| t.is_dir()) && ctx.is_protected(entry.path())
}

/// A walker over `root`: `.gitignore` (also outside a git repository), `.ignore`, hidden files
/// included, `.git` and the closed directories skipped, sorted by name, symlinks not followed.
fn walker(ctx: &ToolContext, root: &Path) -> ignore::Walk {
    let ctx = ctx.clone();
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(move |e| e.file_name() != ".git" && !closed_dir(&ctx, e))
        .sort_by_file_name(|a, b| a.cmp(b));
    builder.build()
}

/// The files the [`walker`] finds, each with its path relative to `root` (`/` separators); the
/// error is the answer to a cancelled call. Symlinks are not followed (their type is not `file`), so
/// the path is the file.
fn files_under(ctx: &ToolContext, root: &Path) -> Result<Vec<(PathBuf, String)>, ToolOutput> {
    let mut files = Vec::new();
    for entry in walker(ctx, root) {
        if ctx.cancel.is_cancelled() {
            return Err(ToolOutput::error(model_text::CANCELLED));
        }
        let file = entry
            .ok()
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()));
        let Some(path) = file.map(DirEntry::into_path) else {
            continue;
        };
        let rel = path.strip_prefix(root).map(slash_path);
        if let Ok(rel) = rel {
            files.push((path, rel));
        }
    }
    Ok(files)
}

/// A file name pattern that ignores case. globset matches bytes and its `case_insensitive` folds
/// ASCII letters only, so the pattern and the path are compared lower-cased (also Cyrillic).
struct NameGlob(GlobMatcher);

impl NameGlob {
    fn new(pattern: &str) -> Result<Self, String> {
        let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
        GlobBuilder::new(&lower(pattern))
            .literal_separator(true)
            .build()
            .map(|g| Self(g.compile_matcher()))
            .map_err(|e| model_text::bad_glob(&e))
    }

    fn is_match(&self, path: &str) -> bool {
        self.0.is_match(lower(path))
    }
}

fn lower(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// The result of a search in `root`, which is not a directory: missing, or something else.
fn no_dir(ctx: &ToolContext, root: &Path, path: &str) -> ToolOutput {
    if matches!(root.try_exists(), Ok(false)) {
        return missing_dir(ctx, path);
    }
    ToolOutput::error(model_text::dir_not_found(path)).with_display(text::dir_not_found(path))
}

/// `glob(pattern, path?)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Glob;

#[async_trait]
impl Tool for Glob {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "glob".into(),
            description: model_text::GLOB_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string"},
                },
                "required": ["pattern"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn paths(&self, args: &Value, _ctx: &ToolContext) -> Vec<PathAccess> {
        read_access(args, Some("."))
    }

    fn summary(&self, args: &Value, ctx: &ToolContext) -> String {
        summary_of(args, ctx, Some("."))
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let parsed = (|| {
            Ok::<_, String>((
                args::req_nonempty(&args, "pattern")?,
                args::opt_nonempty(&args, "path")?.unwrap_or_else(|| ".".to_owned()),
            ))
        })();
        let (pattern, path) = match parsed {
            Ok(p) => p,
            Err(e) => return ToolOutput::error(e),
        };
        let ctx = ctx.clone();
        blocking(move || glob(&ctx, &pattern, &path)).await
    }
}

fn glob(ctx: &ToolContext, pattern: &str, path: &str) -> ToolOutput {
    let matcher = match NameGlob::new(pattern) {
        Ok(m) => m,
        Err(e) => return ToolOutput::error(e),
    };
    let root = ctx.resolve(Path::new(path));
    if !root.is_dir() {
        return no_dir(ctx, &root, path);
    }
    let files = match files_under(ctx, &root) {
        Ok(files) => files,
        Err(cancelled) => return cancelled,
    };
    let names = files.into_iter().map(|(_, rel)| rel);
    let mut found: Vec<String> = names.filter(|rel| matcher.is_match(rel)).collect();
    if found.is_empty() {
        return ToolOutput::ok(model_text::NOTHING_FOUND);
    }
    found.sort();
    let extra = found.len().saturating_sub(MAX_PATHS);
    found.truncate(MAX_PATHS);
    let mut out = found.join("\n");
    if extra > 0 {
        out.push('\n');
        out.push_str(&model_text::more_items(extra));
    }
    ToolOutput::ok(out)
}

/// `grep(pattern, path?, glob?, ignore_case?, context?, output_mode?, offset?)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Grep;

struct GrepArgs {
    pattern: String,
    path: String,
    glob: Option<String>,
    ignore_case: bool,
    view: View,
}

fn grep_args(args: &Value) -> Result<GrepArgs, String> {
    let mode = args::opt_nonempty(args, "output_mode")?;
    Ok(GrepArgs {
        pattern: args::req_nonempty(args, "pattern")?,
        path: args::opt_nonempty(args, "path")?.unwrap_or_else(|| ".".to_owned()),
        glob: args::opt_nonempty(args, "glob")?,
        ignore_case: args::opt_bool(args, "ignore_case")?.unwrap_or(false),
        view: View {
            mode: Mode::parse(mode.as_deref())?,
            offset: args::opt_count(args, "offset")?.unwrap_or(0),
            context: args::opt_count(args, "context")?
                .unwrap_or(0)
                .min(MAX_CONTEXT),
        },
    })
}

#[async_trait]
impl Tool for Grep {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "grep".into(),
            description: model_text::GREP_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string"},
                    "glob": {"type": "string"},
                    "ignore_case": {"type": "boolean"},
                    "context": {"type": "integer", "minimum": 0, "maximum": MAX_CONTEXT},
                    "output_mode": {"type": "string", "enum": ["content", "files", "count"]},
                    "offset": {"type": "integer", "minimum": 0},
                },
                "required": ["pattern"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn paths(&self, args: &Value, _ctx: &ToolContext) -> Vec<PathAccess> {
        read_access(args, Some("."))
    }

    fn summary(&self, args: &Value, ctx: &ToolContext) -> String {
        summary_of(args, ctx, Some("."))
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let args = match grep_args(&args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::error(e),
        };
        let ctx = ctx.clone();
        blocking(move || grep(&ctx, &args)).await
    }
}

/// Files to search under a directory and their relative names.
fn grep_files(
    ctx: &ToolContext,
    root: &Path,
    path: &str,
    filter: Option<(&NameGlob, bool)>,
) -> Result<Vec<(PathBuf, String)>, ToolOutput> {
    if !root.is_dir() {
        return Err(no_dir(ctx, root, path));
    }
    let mut files = files_under(ctx, root)?;
    // Secret files (by the policy's own guard) are never searched; names stay visible to
    // `glob` and `list_dir`.
    files.retain(|(file, rel)| {
        filter.is_none_or(|(glob, by_path)| selects(glob, by_path, rel)) && !ctx.is_secret(file)
    });
    Ok(files)
}

/// `glob` takes the file `rel`: its whole path with `by_path`, else its name.
fn selects(glob: &NameGlob, by_path: bool, rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    glob.is_match(if by_path { rel } else { name })
}

fn grep(ctx: &ToolContext, args: &GrepArgs) -> ToolOutput {
    let regex = match RegexBuilder::new(&args.pattern)
        .case_insensitive(args.ignore_case)
        .build()
    {
        Ok(r) => r,
        Err(e) => return ToolOutput::error(model_text::bad_regex(&e)),
    };
    let matcher = match args.glob.as_deref().map(NameGlob::new).transpose() {
        Ok(m) => m,
        Err(e) => return ToolOutput::error(e),
    };
    let by_path = args.glob.as_deref().is_some_and(|g| g.contains('/'));
    let root = ctx.resolve(Path::new(&args.path));
    if root.is_file() {
        // The policy denies an explicit secret path before the call; this is a second line.
        if ctx.is_secret(&root) {
            return ToolOutput::error(model_text::secret_file(&args.path));
        }
        let file = (root, slash_path(Path::new(&args.path)));
        return grep_page::report(ctx, &regex, &[file], args.view, true);
    }
    let files = match grep_files(
        ctx,
        &root,
        &args.path,
        matcher.as_ref().map(|m| (m, by_path)),
    ) {
        Ok(f) => f,
        Err(out) => return out,
    };
    grep_page::report(ctx, &regex, &files, args.view, false)
}
