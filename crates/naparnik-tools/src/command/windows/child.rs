//! The program started to run one command: `naparnik <CHILD_ARG> <temp> <sid,sid,...> <program>
//! <arguments...>`.

use std::ffi::OsString;
use std::io::{self, Write as _};
use std::path::Path;

use super::CHILD_ARG;
use crate::command::go_env;
use crate::command::model_text;
use crate::command::process::{SystemLookup, argv_program, env_var, env_vars};
use crate::command::windows_line::{Started, started};

/// The exit code when the command was not started.
const NOT_STARTED: i32 = 126;

/// Runs the command when this process was started for one and gives its exit code; `None`: an
/// ordinary start of the program. Call first in `main`.
pub fn child_main() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != CHILD_ARG {
        return None;
    }
    let args: Option<Vec<String>> = args.map(|arg| arg.into_string().ok()).collect();
    Some(match run(&args.unwrap_or_default()) {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{}: {e}", model_text::SANDBOX_NOT_STARTED);
            NOT_STARTED
        }
    })
}

fn run(args: &[String]) -> io::Result<i32> {
    let [temp, sids, program, args @ ..] = args else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let found = argv_program(program, &std::env::current_dir()?, true, &SystemLookup);
    if !found.is_file() {
        let what = format!("{}: {program}", model_text::PROGRAM_NOT_FOUND);
        return Err(io::Error::new(io::ErrorKind::NotFound, what));
    }
    let system = env_var("SystemRoot").unwrap_or_default();
    let Started { program, line } = started(&found, args, Path::new(&system))?;
    let sids: Vec<String> = sids.split(',').map(str::to_owned).collect();
    let code = naparnik_winsandbox::run(&program, line.as_ref(), &variables(temp), &sids)?;
    Ok(code.cast_signed())
}

/// Our environment with the session's temp directory and Go's cache in it.
fn variables(temp: &str) -> Vec<(OsString, OsString)> {
    let is_temp = |name: &OsString| {
        ["TEMP", "TMP"]
            .iter()
            .any(|temp| name.eq_ignore_ascii_case(temp))
    };
    let mut out: Vec<_> = env_vars().filter(|(name, _)| !is_temp(name)).collect();
    out.extend(["TEMP", "TMP"].map(|name| (name.into(), temp.into())));
    let go_cache = go_env::build_cache(env_var(go_env::VAR).as_deref(), Some(Path::new(temp)));
    out.extend(go_cache.map(|(name, dir)| (name.into(), dir.into())));
    // Windows wants the variables sorted without regard to case.
    out.sort_by_key(|(name, _)| name.to_ascii_uppercase());
    out
}
