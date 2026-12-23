//! `commands/<name>.md`: a slash command `/name arguments`; the text, with `{{ARGUMENTS}}`
//! filled in, is sent as the user's message.

use std::path::Path;

use super::files::{self, SourceGuard};
use super::{COMMANDS_DIR, CommandFile, Level, text};
use crate::display::is_unsafe;

/// The command files of one `.workmate` directory.
pub(super) fn load(
    level: Level,
    dir: &Path,
    guard: &SourceGuard,
    warnings: &mut Vec<String>,
) -> Vec<CommandFile> {
    texts(level, &dir.join(COMMANDS_DIR), guard, warnings)
}

/// The `<name>.md` files of `dir`, in name order. A file whose name cannot be typed in a
/// command, an empty or unreadable one, or one `guard` refuses is skipped with a warning.
pub(super) fn texts(
    level: Level,
    dir: &Path,
    guard: &SourceGuard,
    warnings: &mut Vec<String>,
) -> Vec<CommandFile> {
    let mut out = Vec::new();
    for path in files::entries(dir, warnings) {
        let is_md = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"));
        if !is_md || !path.is_file() {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            warnings.push(text::problem(&path, text::PROBLEM_BAD_NAME));
            continue;
        };
        if !valid_name(name) {
            warnings.push(text::problem(&path, text::PROBLEM_BAD_NAME));
            continue;
        }
        if let Some(refused) = guard.refusal(&path, level == Level::Project) {
            warnings.push(refused);
            continue;
        }
        match files::read_text(&path) {
            Ok(text) => out.push(CommandFile {
                name: name.to_owned(),
                level,
                path: path.clone(),
                text,
            }),
            Err(problem) => warnings.push(text::problem(&path, &problem.describe())),
        }
    }
    out
}

/// A name that can follow the slash: not empty, no white space, no slash, and no invisible or
/// bidi character: it goes to the model and the screen.
pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c == '/' || is_unsafe(c))
}

/// `{{ARGUMENTS}}` -> `args`; `{{ARGUMENTS|or "value"}}` -> `args`, or `value` when `args` is
/// empty. Every other `{{...}}` is left as it is; inserted text is never scanned again.
pub fn expand_arguments(template: &str, args: &str) -> String {
    let mut out = String::with_capacity(template.len() + args.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        match placeholder(&after[..end], args) {
            Some(value) => {
                out.push_str(value);
                rest = &after[end + 2..];
            }
            None => {
                out.push_str("{{");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The value of one `{{inner}}`, or `None` when it is not an arguments placeholder.
fn placeholder<'a>(inner: &'a str, args: &'a str) -> Option<&'a str> {
    let inner = inner.trim();
    if inner == "ARGUMENTS" {
        return Some(args);
    }
    let fallback = inner.strip_prefix("ARGUMENTS")?.trim_start();
    let fallback = fallback.strip_prefix('|')?.trim_start();
    let fallback = fallback.strip_prefix("or")?.trim_start();
    let value = fallback.strip_prefix('"')?.strip_suffix('"')?;
    Some(if args.is_empty() { value } else { args })
}
