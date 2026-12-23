//! A hook for the tests of `[[hooks]]` on every OS. Its arguments are actions, done in order:
//!
//! - `log FILE`: appends stdin to `FILE`;
//! - `say TEXT`: prints `{"text": TEXT}`;
//! - `refuse REASON`: prints `REASON` to stderr and exits with 2;
//! - `fail MESSAGE`: the same with 3;
//! - `sleep SECONDS`;
//! - `run FILE`: does the actions in `FILE`, one word per line (a script of the project).

use std::io::{self, Read as _, Write as _};
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    match act(std::env::args().skip(1).collect()) {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(io::stderr(), "hook-test-program: {e}");
            ExitCode::FAILURE
        }
    }
}

fn act(words: Vec<String>) -> io::Result<ExitCode> {
    let mut words = words.into_iter();
    while let (Some(action), Some(value)) = (words.next(), words.next()) {
        match action.as_str() {
            "log" => log(&value)?,
            "say" => writeln!(io::stdout(), "{}", serde_json::json!({"text": value}))?,
            "refuse" => return end(&value, 2),
            "fail" => return end(&value, 3),
            "sleep" => std::thread::sleep(Duration::from_secs(value.parse().unwrap_or(0))),
            "run" => {
                let script = std::fs::read_to_string(value)?;
                return act(script.lines().map(str::to_owned).collect());
            }
            _ => return end("unknown action", 1),
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn log(file: &str) -> io::Result<()> {
    let mut input = Vec::new();
    io::stdin().read_to_end(&mut input)?;
    let mut options = std::fs::OpenOptions::new();
    options
        .create(true)
        .append(true)
        .open(file)?
        .write_all(&input)
}

fn end(message: &str, code: u8) -> io::Result<ExitCode> {
    writeln!(io::stderr(), "{message}")?;
    Ok(ExitCode::from(code))
}
