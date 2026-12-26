//! File tools: `read_file`, `list_dir`, `glob`, `grep`, `edit_file`, `write_file`.
//!
//! All file system work runs on the blocking pool; long walks check the cancellation token.

pub(crate) mod args;
mod edit;
pub(crate) mod encoding;
mod grep_page;
mod kind;
mod pdf;
pub(crate) mod read;
mod search;

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use naparnik_core::permissions::PathVerdict;
use naparnik_core::tool::{PathAccess, RegistryError, Tool, ToolContext, ToolOutput, ToolRegistry};
use serde_json::Value;

use crate::checks::{Checked, Checks};
use crate::{model_text, text};

pub use edit::{EditFile, WriteFile};
pub use kind::is_picture_file;
pub use naparnik_core::display::diff::HIDDEN_IN_CUT;
pub use read::{ListDir, ReadFile};
pub use search::{Glob, Grep};

/// Longest line `read_file` shows whole, in characters.
pub const MAX_LINE_CHARS: usize = 2000;
/// Most lines `read_file` returns per call.
pub const MAX_READ_LINES: usize = 2000;
/// Largest PDF `read_file` opens, in bytes: more than a text, a PDF carries its pictures and fonts.
pub const MAX_PDF_BYTES: u64 = 32 * 1024 * 1024;
/// Most pages of a PDF `read_file` returns per call.
pub const MAX_PDF_PAGES: usize = 20;
/// Most paths `glob` (and entries `list_dir`) return.
pub const MAX_PATHS: usize = 1000;
/// Most lines of one page of `grep` (the line that names the next `offset` not counted).
pub const MAX_GREP_LINES: usize = 500;
/// Most lines of the diff in `edit_file` / `write_file` results.
pub const MAX_DIFF_LINES: usize = 200;

/// Registers the six file tools.
pub fn register_file_tools(registry: &mut ToolRegistry) -> Result<(), RegistryError> {
    register_file_tools_with_checks(registry, None)
}

/// Registers the six file tools; with `checks` (when not empty) `edit_file` and `write_file`
/// run the matching checks after a successful edit ([`crate::checks`]).
#[expect(clippy::needless_pass_by_value)] // gates: existing offender
pub fn register_file_tools_with_checks(
    registry: &mut ToolRegistry,
    checks: Option<Arc<Checks>>,
) -> Result<(), RegistryError> {
    let checked = |tool: Arc<dyn Tool>| -> Arc<dyn Tool> {
        match &checks {
            Some(checks) if !checks.is_empty() => Arc::new(Checked::new(tool, Arc::clone(checks))),
            _ => tool,
        }
    };
    registry.register(Arc::new(ReadFile))?;
    registry.register(Arc::new(ListDir))?;
    registry.register(Arc::new(Glob))?;
    registry.register(Arc::new(Grep))?;
    registry.register(checked(Arc::new(EditFile)))?;
    registry.register(checked(Arc::new(WriteFile)))?;
    Ok(())
}

/// `path` with `.` and `..` removed lexically (no file system access).
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let popped =
                    matches!(out.components().next_back(), Some(Component::Normal(_))) && out.pop();
                if !popped && !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// A relative path joined with `/` whatever the platform.
pub(crate) fn slash_path(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// `path` relative to the project root (with `/`) when inside it, else absolute.
pub(crate) fn display_path(path: &Path, ctx: &ToolContext) -> String {
    let abs = normalize(&ctx.resolve(path));
    let root = normalize(&ctx.project_root);
    match abs.strip_prefix(&root) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".to_owned(),
        Ok(rel) => slash_path(rel),
        Err(_) => abs.display().to_string(),
    }
}

/// The `path` argument (or `default` when optional and absent), as given.
fn path_arg(args: &Value, default: Option<&str>) -> Option<PathBuf> {
    match args.get("path").and_then(Value::as_str) {
        Some(p) if !p.is_empty() => Some(PathBuf::from(p)),
        _ => default.map(PathBuf::from),
    }
}

pub(crate) fn summary_of(args: &Value, ctx: &ToolContext, default: Option<&str>) -> String {
    path_arg(args, default).map_or_else(String::new, |p| display_path(&p, ctx))
}

pub(crate) fn read_access(args: &Value, default: Option<&str>) -> Vec<PathAccess> {
    path_arg(args, default)
        .map(PathAccess::Read)
        .into_iter()
        .collect()
}

fn write_access(args: &Value) -> Vec<PathAccess> {
    path_arg(args, None)
        .map(PathAccess::Write)
        .into_iter()
        .collect()
}

/// `message` for the model about the missing `path`; for an absolute path outside the project,
/// with where the project is. Looks at the file system: only for a call that may already.
fn with_project_hint(ctx: &ToolContext, path: &str, message: String) -> String {
    let named = Path::new(path);
    if !named.is_absolute() || ctx.path_guard.check(named, &ctx.cwd, false) != PathVerdict::Outside
    {
        return message;
    }
    let hint = model_text::project_hint(&ctx.project_root, &ctx.cwd);
    format!("{message}\n{hint}")
}

/// The file `path` of a read does not exist.
pub(crate) fn missing_file(ctx: &ToolContext, path: &str) -> ToolOutput {
    let model = with_project_hint(ctx, path, model_text::not_found(path));
    ToolOutput::missing(model, text::not_found(path))
}

/// The directory `path` of a list or a search does not exist.
pub(crate) fn missing_dir(ctx: &ToolContext, path: &str) -> ToolOutput {
    let model = with_project_hint(ctx, path, model_text::dir_not_found(path));
    ToolOutput::missing(model, text::dir_not_found(path))
}

/// The file `path` of an edit does not exist: a failed change, shown as one.
fn missing_for_edit(ctx: &ToolContext, path: &str) -> ToolOutput {
    let model = with_project_hint(ctx, path, model_text::not_found_for_edit(path));
    ToolOutput::error(model).with_display(text::not_found(path))
}

/// Runs blocking file work off the async threads.
pub(crate) async fn blocking<F>(work: F) -> ToolOutput
where
    F: FnOnce() -> ToolOutput + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| ToolOutput::error(model_text::INTERNAL))
}

/// Lines of `\n`-separated text; a final newline does not start an extra line.
pub(crate) fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    body.split('\n').collect()
}

/// `line` cut to `max` characters with a marker naming the full length.
fn cut_line(line: &str, max: usize) -> String {
    let start = first_chars(line, max);
    if start.len() == line.len() {
        return line.to_owned();
    }
    format!("{start}{}", model_text::line_cut(chars(line)))
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The first `most` characters of `text`.
fn first_chars(text: &str, most: usize) -> &str {
    let end = text.char_indices().nth(most);
    &text[..end.map_or(text.len(), |(at, _)| at)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_display() {
        assert_eq!(
            normalize(Path::new("/p/a/../b/./c")),
            PathBuf::from("/p/b/c")
        );
        assert_eq!(normalize(Path::new("../x")), PathBuf::from("../x"));
        assert_eq!(normalize(Path::new("/..")), PathBuf::from("/"));
        let root = PathBuf::from(if cfg!(windows) { r"C:\p" } else { "/p" });
        let ctx = ToolContext::new(root.join("sub"), root.clone());
        assert_eq!(display_path(Path::new("a/b.txt"), &ctx), "sub/a/b.txt");
        assert_eq!(display_path(Path::new(".."), &ctx), ".");
        let outside = root.parent().unwrap().join("etc").join("x");
        assert_eq!(
            display_path(Path::new("../../etc/x"), &ctx),
            outside.display().to_string()
        );
        assert_eq!(display_path(&root.join("z"), &ctx), "z");
    }

    #[test]
    fn lines_and_cuts() {
        assert_eq!(split_lines(""), Vec::<&str>::new());
        assert_eq!(split_lines("a\nb\n"), ["a", "b"]);
        assert_eq!(split_lines("a\n\nb"), ["a", "", "b"]);
        assert_eq!(cut_line("абв", 3), "абв");
        let cut = cut_line("абвг", 3);
        assert!(cut.starts_with("абв…") && cut.contains('4'), "{cut}");
    }
}
