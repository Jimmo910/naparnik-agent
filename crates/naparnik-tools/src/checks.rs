//! Checks after edits (`[[checks]]` of the settings): after a successful `edit_file` /
//! `write_file` on a path matching a check's glob, the check runs and its exit code and output
//! are appended to the tool result, so the model sees them in the same round.
//!
//! - The glob is matched against the path relative to the project root, with `/`; files outside
//!   the project are never checked.
//! - The command is an argument list, never a shell string. `{path}` anywhere in an argument
//!   (`{path}`, `--file={path}`) is replaced by the absolute path of the file, `{dir}` by that of
//!   its directory; the argument stays one argument whatever the path contains.
//! - A check runs in the project root with the scrubbed environment and the process-tree kill of
//!   `run_command`. Its exit code, a timeout or a spawn failure never turn the edit into an error.
//! - A check that fails in the sandbox gets the hint of `run_command` (a path the sandbox hides, a
//!   denial).
//! - Checks from the project file run only in a trusted project. Otherwise they are skipped and
//!   the first edit they would have checked emits one [`Event::Warning`] per session (per
//!   [`Checks`] value).
//! - The activity line: [`Event::ToolOutputDelta`] of the edit call when a check starts and ends.
//! - Several matching checks run one after another, in settings order.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use globset::GlobMatcher;
use naparnik_core::config::{CHECK_DIR_PLACEHOLDER, CHECK_PATH_PLACEHOLDER, Check, CheckOrigin};
use naparnik_core::protocol::{Event, Risk};
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutcome, ToolOutput, ToolSpec};
use serde_json::Value;

use crate::command::check;
use crate::fs::{normalize, slash_path};
use crate::{model_text, text};

/// A check whose glob cannot be compiled (the settings loader refuses such entries first).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{} {glob:?}: {message}", text::CHECK_BAD_GLOB)]
pub struct ChecksError {
    pub glob: String,
    pub message: String,
}

#[derive(Debug)]
struct Entry {
    check: Check,
    matcher: GlobMatcher,
}

/// The checks of a session. Shared by `edit_file` and `write_file` (wrapped in [`Checked`]).
#[derive(Debug)]
pub struct Checks {
    entries: Vec<Entry>,
    project_trusted: bool,
    /// The project is in `trusted_projects`, but its settings file changed since the trust
    /// (`LoadedConfig::trust_change`): the warning names that instead of "not trusted".
    trust_changed: bool,
    /// The warning about skipped project checks was emitted.
    warned: AtomicBool,
}

impl Checks {
    /// `checks` from the settings; project checks run only when `project_trusted`.
    pub fn new(checks: &[Check], project_trusted: bool) -> Result<Self, ChecksError> {
        let entries = checks
            .iter()
            .map(|check| {
                let matcher = Check::matcher(&check.glob).map_err(|e| ChecksError {
                    glob: check.glob.clone(),
                    message: e.kind().to_string(),
                })?;
                Ok(Entry {
                    check: check.clone(),
                    matcher,
                })
            })
            .collect::<Result<Vec<_>, ChecksError>>()?;
        Ok(Self {
            entries,
            project_trusted,
            trust_changed: false,
            warned: AtomicBool::new(false),
        })
    }

    /// The project's settings file changed since the user trusted it: the warning about skipped
    /// project checks says so.
    #[must_use]
    pub fn with_trust_changed(mut self, changed: bool) -> Self {
        self.trust_changed = changed;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Runs the checks matching `path` (the `path` argument of a successful edit) and returns
    /// what to append to the tool result and to its display; `None` when no check ran.
    async fn after_edit(&self, path: &str, ctx: &ToolContext) -> Option<(String, String)> {
        let abs = normalize(&ctx.resolve(Path::new(path)));
        let rel = relative_to_root(&abs, &ctx.project_root)?;
        let (mut appended, mut shown) = (String::new(), String::new());
        let mut skipped = false;
        for entry in self.entries.iter().filter(|e| e.matcher.is_match(&rel)) {
            if entry.check.origin == CheckOrigin::Project && !self.project_trusted {
                skipped = true;
                continue;
            }
            let (model, screen) = run_one(&entry.check, &abs, ctx).await;
            appended.push_str(&model);
            shown.push_str(&screen);
        }
        if skipped && !self.warned.swap(true, Ordering::Relaxed) {
            ctx.emit(Event::Warning {
                message: if self.trust_changed {
                    text::CHECKS_TRUST_CHANGED
                } else {
                    text::CHECKS_UNTRUSTED
                }
                .to_owned(),
            });
        }
        (!appended.is_empty()).then_some((appended, shown))
    }
}

/// `abs` relative to the project root with `/`; tried lexically, then with both paths
/// canonicalised (a symlinked root, `/tmp` vs `/private/tmp`). `None` outside the project.
fn relative_to_root(abs: &Path, root: &Path) -> Option<String> {
    let lexical = normalize(root);
    if let Ok(rel) = abs.strip_prefix(&lexical) {
        return Some(slash_path(rel));
    }
    let canon = |p: &Path| std::fs::canonicalize(p).ok();
    let (abs, root): (PathBuf, PathBuf) = (canon(abs)?, canon(root)?);
    abs.strip_prefix(&root).ok().map(slash_path)
}

/// `{path}` and `{dir}` replaced in every argument; each stays one argument.
fn command_for(check: &Check, file: &Path) -> Vec<String> {
    let dir = file.parent().unwrap_or(file).to_string_lossy();
    let file = file.to_string_lossy();
    // Split first: a placeholder inside a name of the inserted paths is not replaced again.
    let filled = |arg: &String| {
        let parts = arg.split(CHECK_PATH_PLACEHOLDER);
        let parts: Vec<String> = parts
            .map(|part| part.replace(CHECK_DIR_PLACEHOLDER, &dir))
            .collect();
        parts.join(&*file)
    };
    check.command.iter().map(filled).collect()
}

/// The command line for people and the model (arguments with spaces in double quotes).
pub(crate) fn display_command(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            if arg.is_empty() || arg.chars().any(char::is_whitespace) {
                format!("\"{arg}\"")
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Runs one check and renders its block for the tool result (English, for the model) and for
/// the display (Russian, for the screen).
async fn run_one(check: &Check, file: &Path, ctx: &ToolContext) -> (String, String) {
    let argv = command_for(check, file);
    let shown = display_command(&argv);
    let delta = |text: String| {
        if let Some(call_id) = &ctx.call_id {
            ctx.emit(Event::ToolOutputDelta {
                call_id: call_id.clone(),
                text,
            });
        }
    };
    delta(text::check_started(&shown));
    let max_chars = check.max_output.min(ctx.limits.max_output_chars);
    let run = check::run(
        &argv,
        &ctx.project_root,
        Duration::from_secs(check.timeout_sec),
        max_chars,
        ctx,
    )
    .await;
    delta(text::check_finished(&run.shown_head));
    let block = |header: String, head: &str| {
        let mut block = header + head;
        if !run.output.is_empty() {
            block.push('\n');
            block.push_str(&run.output);
        }
        block
    };
    let mut model = block(model_text::check_header(&shown), &run.head);
    if let Some(hint) = &run.hint {
        // The screen has its part already, as a notice.
        model.push('\n');
        model.push_str(hint);
    }
    (model, block(text::check_header(&shown), &run.shown_head))
}

/// `edit_file` / `write_file` followed by the checks of the edited path.
pub struct Checked {
    inner: Arc<dyn Tool>,
    checks: Arc<Checks>,
}

impl Checked {
    /// `inner` must take the edited file as its `path` argument.
    pub fn new(inner: Arc<dyn Tool>, checks: Arc<Checks>) -> Self {
        Self { inner, checks }
    }
}

#[async_trait]
impl Tool for Checked {
    fn spec(&self) -> ToolSpec {
        self.inner.spec()
    }

    fn risk(&self, args: &Value, ctx: &ToolContext) -> Risk {
        self.inner.risk(args, ctx)
    }

    fn paths(&self, args: &Value, ctx: &ToolContext) -> Vec<PathAccess> {
        self.inner.paths(args, ctx)
    }

    fn summary(&self, args: &Value, ctx: &ToolContext) -> String {
        self.inner.summary(args, ctx)
    }

    fn preview(&self, args: &Value, ctx: &ToolContext) -> Option<String> {
        self.inner.preview(args, ctx)
    }

    fn must_ask(&self, args: &Value, ctx: &ToolContext) -> Option<String> {
        self.inner.must_ask(args, ctx)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let path = args
            .get("path")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .map(str::to_owned);
        let mut output = self.inner.run(args, ctx).await;
        if output.status != ToolOutcome::Ok {
            return output;
        }
        let Some(path) = path else {
            return output;
        };
        if let Some((appended, shown)) = self.checks.after_edit(&path, ctx).await {
            // Without a display of its own the screen showed the text: keep it, with the
            // check block in Russian.
            let display = output.display.get_or_insert_with(|| output.text.clone());
            display.push_str(&shown);
            output.text.push_str(&appended);
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(command: &[&str]) -> Check {
        Check {
            glob: "**/*.bsl".into(),
            command: command.iter().map(|s| (*s).to_owned()).collect(),
            timeout_sec: 30,
            max_output: 4000,
            origin: CheckOrigin::User,
        }
    }

    #[test]
    fn path_is_substituted_inside_arguments() {
        let argv = command_for(
            &check(&["lint", "{path}", "--file={path}", "-q"]),
            Path::new("/p/a b.bsl"),
        );
        assert_eq!(argv, ["lint", "/p/a b.bsl", "--file=/p/a b.bsl", "-q"]);
        assert_eq!(
            display_command(&argv),
            "lint \"/p/a b.bsl\" \"--file=/p/a b.bsl\" -q"
        );
    }

    #[test]
    fn dir_is_the_directory_of_the_file() {
        let argv = command_for(
            &check(&["lint", "{dir}", "--src={dir}", "{path}"]),
            Path::new("/p/Общий модуль {path}/Module.bsl"),
        );
        let dir = "/p/Общий модуль {path}";
        let expected = [
            "lint",
            dir,
            "--src=/p/Общий модуль {path}",
            "/p/Общий модуль {path}/Module.bsl",
        ];
        assert_eq!(argv, expected);
    }

    #[cfg(windows)]
    #[test]
    fn dir_of_a_windows_path_keeps_its_form() {
        let file = Path::new(r"C:\Мои базы\Модуль\Module.bsl");
        let argv = command_for(&check(&["{dir}"]), file);
        assert_eq!(argv, [r"C:\Мои базы\Модуль"]);
    }

    #[test]
    fn only_paths_inside_the_project_are_relative() {
        let root = Path::new("/p");
        assert_eq!(
            relative_to_root(Path::new("/p/src/a.bsl"), root).as_deref(),
            Some("src/a.bsl")
        );
        assert_eq!(relative_to_root(Path::new("/q/a.bsl"), root), None);
    }
}
