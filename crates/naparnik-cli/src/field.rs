//! What the TUI's input field needs from the program: the history file of the project and the
//! external editor (Ctrl+G).

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use naparnik_core::config::{EnvSource, SystemEnv, find_key};
use naparnik_core::input_history::{DraftFile, InputHistory, MAX_ENTRY_BYTES};
use naparnik_core::session::create_private_dir;
use naparnik_core::tool::SCRUBBED_ENV;
use naparnik_core::winpath::resolve_windows_command;
use naparnik_tui::App;
use naparnik_tui::terminal::AdaptiveTerminal;

use crate::context::Context;
use crate::text;

/// Gives the field the sent messages of the project and saves those sent from now on, unless
/// `[tui] history = false`. The API key is never written.
pub fn load_history(ctx: &Context, app: &mut App) {
    if !ctx.config.settings.tui.history {
        return;
    }
    let history = InputHistory::new(
        &ctx.dirs.data,
        &ctx.dirs.original(&ctx.config.project_root),
        ctx.config.settings.sessions.keep_days,
        crate::retention::wall_clock,
    );
    let opened = history.and_then(|history| {
        let entries = history.load()?;
        Ok((history, entries))
    });
    let (mut history, entries) = match opened {
        Ok(opened) => opened,
        Err(e) => {
            app.append_transcript_text(&format!("{}: {e}", text::HISTORY_FAILED));
            return;
        }
    };
    if let Ok(found) = find_key(&ctx.config.settings, &ctx.dirs, &ctx.env()) {
        history = history.with_secret(found.key.expose_secret());
    }
    app.input.set_history(entries);
    let (warn, warnings) = mpsc::sync_channel(1);
    match history_sink(history, warn) {
        Ok(save) => {
            app.input.set_history_sink(Box::new(save));
            app.input.set_history_warnings(warnings);
        }
        Err(e) => app.append_transcript_text(&format!("{}: {e}", text::HISTORY_FAILED)),
    }
}

struct HistoryWriter {
    input: Option<mpsc::SyncSender<String>>,
    done: mpsc::Receiver<()>,
    warn: mpsc::SyncSender<&'static str>,
}

impl HistoryWriter {
    fn enqueue(&self, line: &str) {
        // A slow disk or a full queue leaves the line in this run's history.
        if line.len() <= MAX_ENTRY_BYTES
            && let Some(input) = &self.input
            && input.try_send(line.to_owned()).is_err()
        {
            let _ = self.warn.try_send(text::HISTORY_NOT_SAVED);
        }
    }
}

impl Drop for HistoryWriter {
    fn drop(&mut self) {
        self.input.take();
        if self.done.recv_timeout(Duration::from_secs(1)).is_err() {
            let _ = self.warn.try_send(text::HISTORY_NOT_SAVED);
        }
    }
}

fn history_sink(
    history: InputHistory,
    warn: mpsc::SyncSender<&'static str>,
) -> io::Result<impl FnMut(&str) + Send> {
    let (input, lines) = mpsc::sync_channel::<String>(64);
    let (finished, done) = mpsc::channel();
    let on_error = warn.clone();
    std::thread::Builder::new().spawn(move || {
        for line in lines {
            if history.add(&line).is_err() {
                let _ = on_error.try_send(text::HISTORY_NOT_SAVED);
            }
        }
        let _ = finished.send(());
    })?;
    let writer = HistoryWriter {
        input: Some(input),
        done,
        warn,
    };
    Ok(move |line: &str| writer.enqueue(line))
}

/// Ctrl+G: gives the terminal to the editor with `current` and takes the saved text back. When
/// the editor fails, the field stays as it was and the reason is shown.
pub fn edit_field(terminal: &mut AdaptiveTerminal, app: &mut App, current: &str) -> io::Result<()> {
    let edited = terminal.suspended(app, || edit(&SystemEnv, current))?;
    match edited {
        Ok(new) => app.input.apply_edit(&new),
        Err(message) => app.append_transcript_text(&message),
    }
    Ok(())
}

/// A rule file chosen in `/memory`: the editor opens the file itself. When it fails, the reason
/// is shown.
pub fn edit_file(terminal: &mut AdaptiveTerminal, app: &mut App, path: &Path) -> io::Result<()> {
    if let Err(message) = terminal.suspended(app, || open_file(&SystemEnv, path))? {
        app.append_transcript_text(&message);
    }
    Ok(())
}

fn open_file(env: &dyn EnvSource, path: &Path) -> Result<(), String> {
    // The user's own rules may not exist yet, nor their directory.
    if let Some(dir) = path.parent() {
        create_private_dir(dir).map_err(|e| file_failed(&e))?;
    }
    run_editor(env, path)
}

fn file_failed(e: &io::Error) -> String {
    format!("{}: {e}", text::EDITOR_FILE_FAILED)
}

/// `current` after the user's editor; the error is the message to show.
fn edit(env: &dyn EnvSource, current: &str) -> Result<String, String> {
    let draft = DraftFile::create(current).map_err(|e| file_failed(&e))?;
    run_editor(env, draft.path())?;
    draft.read().map_err(|e| file_failed(&e))
}

/// The user's editor on `path`, until it ends.
fn run_editor(env: &dyn EnvSource, path: &Path) -> Result<(), String> {
    let words = editor_words(env, cfg!(windows));
    let Some((program, args)) = words.split_first() else {
        return Err(text::EDITOR_EMPTY.to_owned());
    };
    let mut command = Command::new(program_path(env, program));
    command.args(args).arg(path);
    for name in SCRUBBED_ENV {
        command.env_remove(name);
    }
    let modes = TerminalModes::save();
    let status = command.status();
    modes.restore();
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{}: {program}: {status}", text::EDITOR_FAILED)),
        Err(e) => Err(format!("{}: {program}: {e}", text::EDITOR_NOT_STARTED)),
    }
}

/// The editor and its arguments: `$VISUAL`, then `$EDITOR`, then notepad on Windows and `vi`
/// elsewhere. No shell: the value is split at spaces, quotes keep a path with spaces whole.
fn editor_words(env: &dyn EnvSource, windows: bool) -> Vec<String> {
    let value = ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|name| env.var(name))
        .find(|value| !value.trim().is_empty());
    match value {
        // A path with spaces written without quotes.
        Some(value) if Path::new(&value).is_file() => vec![value],
        Some(value) => split_words(&value, windows),
        None => vec![if windows { "notepad" } else { "vi" }.to_owned()],
    }
}

/// `value` split at white space outside quotes; `'` is a quote only where it is not part of a
/// Windows path.
fn split_words(value: &str, windows: bool) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in value.chars() {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && (c == '"' || (c == '\'' && !windows)) {
            quote = Some(c);
            word.get_or_insert_default();
        } else if quote.is_none() && c.is_whitespace() {
            words.extend(word.take());
        } else {
            word.get_or_insert_default().push(c);
        }
    }
    words.extend(word);
    words
}

/// On Windows the program is looked up as a shell does (`code` is `code.cmd`).
fn program_path(env: &dyn EnvSource, program: &str) -> PathBuf {
    let found = cfg!(windows)
        .then(|| {
            let path = env.var("PATH");
            let pathext = env.var("PATHEXT");
            resolve_windows_command(program, path.as_deref(), pathext.as_deref(), &|p| {
                p.is_file()
            })
        })
        .flatten();
    found.unwrap_or_else(|| PathBuf::from(program))
}

/// The terminal's modes as they are before the editor: one that crashed may leave its own (no
/// echo, no line editing), which raw mode would then restore at the exit. Unix only; on Windows
/// leaving raw mode switches the console's line input back on.
struct TerminalModes(Option<String>);

impl TerminalModes {
    fn save() -> Self {
        let saved = cfg!(unix)
            .then(|| stty(&["-g"]))
            .flatten()
            .map(|out| out.trim().to_owned());
        Self(saved)
    }

    fn restore(&self) {
        if let Some(saved) = &self.0 {
            let _ = stty(&[saved]);
        }
    }
}

/// `stty` on the program's terminal; `None` when it fails (no terminal).
pub(crate) fn stty(args: &[&str]) -> Option<String> {
    try_stty(|path| {
        let output = Command::new(path)
            .args(args)
            .stdin(Stdio::inherit())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    })
}

fn try_stty(run: impl FnMut(&str) -> Option<String>) -> Option<String> {
    [
        "/bin/stty",
        "/usr/bin/stty",
        "/run/current-system/sw/bin/stty",
    ]
    .into_iter()
    .find_map(run)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn terminal_settings_use_the_available_system_utility() {
        let output = try_stty(|path| (path == "/usr/bin/stty").then(|| "ok".into()));
        assert_eq!(output.as_deref(), Some("ok"));
        let output =
            try_stty(|path| (path == "/run/current-system/sw/bin/stty").then(|| "ok".into()));
        assert_eq!(output.as_deref(), Some("ok"));
        assert!(try_stty(|_| None).is_none());
    }

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn a_locked_history_does_not_hold_up_input_and_flushes_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let open =
            || InputHistory::new(tmp.path(), tmp.path(), 0, crate::retention::wall_clock).unwrap();
        let history = open();
        let lock = std::fs::File::create(history.file().with_extension("lock")).unwrap();
        lock.lock().unwrap();
        let (warn, warnings) = mpsc::sync_channel(1);
        let mut save = history_sink(open(), warn).unwrap();
        // The lock is released only after both calls return. Inline writes would time out.
        save("first");
        save("second");
        assert!(history.load().unwrap().is_empty());
        drop(lock);
        drop(save);
        assert_eq!(history.load().unwrap(), ["first", "second"]);
        assert!(warnings.try_recv().is_err());
    }

    #[test]
    fn a_failed_history_write_warns_without_echoing_input() {
        let tmp = tempfile::tempdir().unwrap();
        let history =
            InputHistory::new(tmp.path(), tmp.path(), 0, crate::retention::wall_clock).unwrap();
        std::fs::create_dir(history.file().with_extension("lock")).unwrap();
        let (warn, warnings) = mpsc::sync_channel(1);
        let mut save = history_sink(history, warn).unwrap();
        save("first");
        save("second");
        drop(save);
        assert_eq!(warnings.try_recv().unwrap(), text::HISTORY_NOT_SAVED);
        assert!(warnings.try_recv().is_err());
    }

    #[test]
    fn a_full_history_queue_warns_without_blocking() {
        let (warn, warnings) = mpsc::sync_channel(1);
        let (input, _lines) = mpsc::sync_channel(1);
        let (finished, done) = mpsc::channel();
        let writer = HistoryWriter {
            input: Some(input),
            done,
            warn,
        };
        writer.enqueue("first");
        assert!(warnings.try_recv().is_err());
        writer.enqueue("second");
        assert_eq!(warnings.try_recv().unwrap(), text::HISTORY_NOT_SAVED);
        finished.send(()).unwrap();
    }

    #[test]
    fn visual_then_editor_then_the_systems_own() {
        let both = env(&[("VISUAL", "code --wait"), ("EDITOR", "nano")]);
        assert_eq!(editor_words(&both, false), ["code", "--wait"]);
        let empty = env(&[("VISUAL", "  "), ("EDITOR", "nano -w")]);
        assert_eq!(editor_words(&empty, false), ["nano", "-w"]);
        assert_eq!(editor_words(&env(&[]), false), ["vi"]);
        assert_eq!(editor_words(&env(&[]), true), ["notepad"]);
    }

    #[test]
    fn quotes_keep_a_path_with_spaces_and_no_shell_reads_the_value() {
        assert_eq!(
            split_words("\"C:\\Program Files\\ed.exe\"  -n \"\" $HOME;x", true),
            ["C:\\Program Files\\ed.exe", "-n", "", "$HOME;x"]
        );
        assert_eq!(
            split_words("'/opt/my ed/bin' -c 'set tw=72'", false),
            ["/opt/my ed/bin", "-c", "set tw=72"]
        );
        assert_eq!(split_words("C:\\it's\\ed", true), ["C:\\it's\\ed"]);
    }

    /// A real program as the editor: it gets the text in a file, what it saves comes back and
    /// the file is gone; a failing one changes nothing.
    #[test]
    fn a_real_editor_changes_the_text_and_the_file_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let seen = tmp.path().join("seen");
        let script = if cfg!(windows) {
            let path = tmp.path().join("ed.cmd");
            let body = format!(
                "@echo off\r\ncopy /y %1 \"{}\" >nul\r\necho added>> %1\r\n",
                seen.display()
            );
            std::fs::write(&path, body).unwrap();
            format!("\"{}\"", path.display())
        } else {
            let path = tmp.path().join("ed.sh");
            let body = format!(
                "cp \"$1\" '{}'\necho \"$1\" > '{}.path'\nls -l \"$1\" > '{}.mode'\n\
                 echo added >> \"$1\"\n",
                seen.display(),
                seen.display(),
                seen.display()
            );
            std::fs::write(&path, body).unwrap();
            format!("sh '{}'", path.display())
        };
        // A rule file is opened itself.
        let rules = tmp.path().join("memory/id/MEMORY.md");
        std::fs::create_dir_all(rules.parent().unwrap()).unwrap();
        std::fs::write(&rules, "правило\n").unwrap();
        open_file(&env(&[("EDITOR", &script)]), &rules).unwrap();
        let saved = std::fs::read_to_string(&rules).unwrap();
        assert_eq!(saved.replace("\r\n", "\n"), "правило\nadded\n");
        let new = edit(&env(&[("EDITOR", &script)]), "первая\n").unwrap();
        assert_eq!(std::fs::read_to_string(&seen).unwrap(), "первая\n");
        assert_eq!(new.replace("\r\n", "\n"), "первая\nadded");
        #[cfg(unix)]
        {
            let used = std::fs::read_to_string(tmp.path().join("seen.path")).unwrap();
            assert!(!Path::new(used.trim()).exists(), "{used}");
            let mode = std::fs::read_to_string(tmp.path().join("seen.mode")).unwrap();
            assert!(mode.starts_with("-rw-------"), "{mode}");
        }
        let failing = if cfg!(windows) {
            "cmd /c exit 3"
        } else {
            "false"
        };
        let error = edit(&env(&[("EDITOR", failing)]), "x").unwrap_err();
        assert!(error.starts_with(text::EDITOR_FAILED), "{error}");
        let error = edit(&env(&[("EDITOR", "no-such-editor-here")]), "x").unwrap_err();
        assert!(error.starts_with(text::EDITOR_NOT_STARTED), "{error}");
    }
}
