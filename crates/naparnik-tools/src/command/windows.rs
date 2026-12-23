//! The sandbox backend of Windows (`[sandbox] windows = true`). What to open and what to close is
//! decided in [`naparnik_core::sandbox::windows`], the Windows calls are in `naparnik_winsandbox`;
//! here they come together:
//!
//! - [`backend`]: before a command, sets the access lists and wraps the command into a start of
//!   our own program with [`CHILD_ARG`];
//! - [`child`]: that start: makes the restricted token, runs the command under it and passes its
//!   exit code on. So the job, the output and the timeout stay those of every command
//!   ([`super::process`]): the child is in the job like everything it starts;
//! - [`open_files`]: what is open to everybody inside a closed directory is closed too;
//! - [`records`]: which directories got entries, for `naparnik sandbox clean` ([`clean`]).

mod backend;
mod child;
mod clean;
mod open_files;
mod records;

pub use backend::WindowsBackend;
pub use child::child_main;
pub use clean::{Cleaned, clean};

/// The first argument of the program started to run one command. Not a command for people: started
/// by hand it only runs a program with fewer rights than it would have anyway.
const CHILD_ARG: &str = "__windows-sandbox-child";

/// `args` are those of a start [`WindowsBackend`] has made for a command.
pub(super) fn is_start(args: &[String]) -> bool {
    args.first().is_some_and(|first| first == CHILD_ARG)
}
