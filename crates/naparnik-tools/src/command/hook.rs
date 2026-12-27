//! Running one hook: like a check ([`super::check::execute`]), with its input on stdin and its
//! stderr apart from stdout.

use std::fs::File;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::Path;
use std::time::Duration;

use naparnik_core::tool::ToolContext;

use super::check::{Failure, execute};
use super::process::{Ending, Finished, RunError, Streams};
use super::{output, status_line};
use crate::text;

/// The stdout buffer holds four bytes per character on each side (512,000 bytes in all).
const STDOUT_CHARS: usize = 64_000;
/// The most bytes of stderr looked at.
const STDERR_BYTES: u64 = 16_000;

/// A hook that exited.
#[derive(Debug)]
pub(crate) struct HookRun {
    /// `None`: ended by a signal.
    pub(crate) code: Option<i32>,
    /// `exit code: 1`.
    pub(crate) status: String,
    /// Complete output for JSON parsing, or the byte limit it exceeded.
    pub(crate) stdout: Result<String, usize>,
    pub(crate) stderr: String,
}

/// Runs `argv` in `cwd` with `input` on stdin. The error (Russian, for the screen): it did not
/// start, did not end in time or was stopped.
pub(crate) async fn run(
    argv: &[String],
    cwd: &Path,
    timeout: Duration,
    input: &[u8],
    ctx: &ToolContext,
) -> Result<HookRun, String> {
    let not_started = |e: &io::Error| format!("{}: {e}", text::HOOK_NOT_STARTED);
    let stdin = input_file(input).map_err(|e| not_started(&e))?;
    let mut stderr = tempfile::tempfile().map_err(|e| not_started(&e))?;
    let streams = Streams {
        stdin: &stdin,
        stderr: &stderr,
    };
    let (result, _) = execute(argv, cwd, timeout, STDOUT_CHARS, Some(streams), ctx).await;
    let ran = result.map_err(|failure| match failure {
        Failure::Refused(refusal) => refusal.screen,
        Failure::Start(RunError::Pipe(e) | RunError::Spawn(e) | RunError::Wait(e)) => {
            not_started(&e)
        }
    })?;
    let finished = ran.finished;
    let status = exit_status(&finished, timeout)?;
    Ok(HookRun {
        code: status.code(),
        status: status_line(status),
        stdout: finished.output.whole(output::decode),
        stderr: read_start(&mut stderr).unwrap_or_default(),
    })
}

fn exit_status(finished: &Finished, timeout: Duration) -> Result<std::process::ExitStatus, String> {
    match finished.ending {
        Ending::Exited(status) => Ok(status),
        Ending::TimedOut => Err(text::hook_timed_out(timeout.as_secs())),
        Ending::Cancelled => Err(text::HOOK_CANCELLED.to_owned()),
    }
}

/// A nameless temporary file with `input`, to be read from the start.
fn input_file(input: &[u8]) -> io::Result<File> {
    let mut file = tempfile::tempfile()?;
    file.write_all(input)?;
    file.seek(SeekFrom::Start(0))?;
    Ok(file)
}

/// The start of what was written to `file`, trimmed.
fn read_start(file: &mut File) -> io::Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.take(STDERR_BYTES).read_to_end(&mut bytes)?;
    Ok(output::decode(&bytes).trim().to_owned())
}
