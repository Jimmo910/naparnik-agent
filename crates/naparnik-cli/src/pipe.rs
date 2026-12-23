//! A stdout or stderr that its reader closed early (`naparnik doctor | head -3`, PowerShell
//! `naparnik doctor | Select-Object -First 3`). Rust ignores SIGPIPE, so the next `println!` /
//! `eprintln!` fails with EPIPE (Windows: ERROR_NO_DATA or ERROR_BROKEN_PIPE) and panics. Such a
//! panic is not a bug of the command: the program ends without the panic message, with
//! [`crate::errors::EXIT_ERROR`] instead of the panic code 101.

use std::any::Any;

/// Installs a panic hook in front of the current one that stays silent for a closed-pipe panic
/// ([`is_closed_pipe`]); every other panic is reported by the previous hook as before.
pub fn quiet_closed_pipe_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !is_closed_pipe(info.payload()) {
            previous(info);
        }
    }));
}

/// Whether a panic payload is the failure of `print!`/`println!`/`eprint!`/`eprintln!` on a
/// closed pipe.
pub fn is_closed_pipe(payload: &(dyn Any + Send)) -> bool {
    payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .is_some_and(is_closed_pipe_message)
}

/// The text of std's panic (`failed printing to stdout: <io error>`) with the error of a closed
/// pipe: EPIPE (32) on Unix, ERROR_BROKEN_PIPE (109) and ERROR_NO_DATA (232) on Windows. The
/// numbers are matched, not the system's (possibly translated) description.
fn is_closed_pipe_message(text: &str) -> bool {
    let printing = text.starts_with("failed printing to stdout")
        || text.starts_with("failed printing to stderr");
    let code = if cfg!(windows) {
        ["(os error 109)", "(os error 232)"].as_slice()
    } else {
        ["(os error 32)"].as_slice()
    };
    printing && code.iter().any(|c| text.ends_with(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_print_on_a_closed_pipe_counts() {
        let epipe = if cfg!(windows) {
            "failed printing to stdout: The pipe is being closed. (os error 232)"
        } else {
            "failed printing to stdout: Broken pipe (os error 32)"
        };
        assert!(is_closed_pipe(&epipe.to_owned()));
        assert!(is_closed_pipe(&epipe.replace("stdout", "stderr")));
        let payload: &(dyn Any + Send) = &epipe;
        assert!(is_closed_pipe(payload));
        // Another write error, another panic, another payload type.
        assert!(!is_closed_pipe(
            &"failed printing to stdout: No space left on device (os error 28)".to_owned()
        ));
        assert!(!is_closed_pipe(
            &"index out of bounds (os error 32)".to_owned()
        ));
        assert!(!is_closed_pipe(&42_u8));
    }
}
