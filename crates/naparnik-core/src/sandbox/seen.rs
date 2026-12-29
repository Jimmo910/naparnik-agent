//! What the commands of a session see of the file system ([`super::SandboxBackend::view`]), for
//! those who ask: the tools, the agents, the MCP servers, the screens and the preamble.

use std::path::{Path, PathBuf};

use super::{CommandSandbox, SandboxError, SandboxNotice, SandboxPolicy, bwrap, windows};
use crate::model_text;

impl SandboxError {
    pub(super) fn refuses_line(&self) -> String {
        format!("{}: {self}", crate::text::SANDBOX_DOCTOR_REFUSES)
    }
}

/// What the preamble says about the sandbox: present only when it is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreambleSandbox {
    pub network: bool,
    /// A write root contains entries of the home write-deny list: they are in effect
    /// ([`super::SandboxPolicy::home_write_deny`]).
    pub home_protected: bool,
    /// Only writing is restricted ([`super::SandboxBackend::writes_only`]).
    pub writes_only: bool,
    pub reads: Reads,
}

/// What commands see of the file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reads {
    /// All of it but the secrets.
    Everything,
    /// The places of [`super::SandboxBackend::view`].
    Places,
    /// No command is started since a trial start of the sandbox failed
    /// ([`SandboxError::StartHangs`], [`SandboxError::ViewFails`],
    /// [`SandboxError::SocketFilterFails`]) or there is no socket filter to start it with
    /// ([`SandboxError::NoSocketFilter`]): why, for the model.
    NoCommandRuns(&'static str),
}

/// `places` are not the whole file system.
fn is_narrow(places: &[PathBuf]) -> bool {
    !places.iter().any(|place| place == Path::new("/"))
}

/// `real` (canonical) is a hidden place or lies in one: a command finds it empty. A project in the
/// program's data directory (a copy) is open there ([`SandboxPolicy::project_in_data_dir`]).
fn is_hidden(policy: &SandboxPolicy, real: &Path) -> bool {
    let is_copy = policy.project_in_data_dir() && real.starts_with(&policy.project_root);
    let mut hidden = policy.read_deny.iter();
    hidden.any(|dir| real.starts_with(dir) && !(is_copy && *dir == policy.data_dir))
}

impl CommandSandbox {
    /// The refusal a trial start of the session left behind: it did not end in time, or bwrap does
    /// not start with its view or its socket filter, or has no filter for this processor. A
    /// [`Self::writes_only`] sandbox has no such start, and its preflight walks the project.
    fn trial_refusal(&self) -> Option<SandboxError> {
        if self.writes_only() {
            return None;
        }
        let err = self.backend.preflight(&self.policy()).err()?;
        let trial = matches!(
            err,
            SandboxError::StartHangs(_)
                | SandboxError::ViewFails(_)
                | SandboxError::SocketFilterFails(_)
                | SandboxError::NoSocketFilter(_)
        );
        trial.then_some(err)
    }

    /// Warnings for the start of a session: the `writable` directories that are not opened
    /// ([`SandboxPolicy::led_out`]), the backend's own ([`SandboxBackend::start_warning`]) and a
    /// trial start that left every command refused.
    pub fn start_warnings(&self) -> Vec<String> {
        if !self.is_active() {
            return Vec::new();
        }
        let (policy, trial) = (self.policy(), self.trial_refusal());
        let led_out = policy.led_out.iter();
        led_out
            .map(|(path, target)| windows::led_out(path, target))
            .chain(self.backend.start_warning())
            .chain(trial.as_ref().map(SandboxError::refuses_line))
            .collect()
    }

    /// Commands can read `path` (resolved) as the program does: they run without the sandbox, or
    /// it shows the path and hides neither it nor anything below it. Secret names are not looked
    /// at: the path guard refuses them.
    pub fn commands_read(&self, path: &Path) -> bool {
        let policy = self.policy();
        let hidden = policy.read_deny.iter().map(PathBuf::as_path);
        let mut hidden = hidden.chain(self.backend.other_view().iter().map(Path::new));
        let seen = || {
            let places = self.backend.view(&policy);
            places.is_none_or(|places| places.iter().any(|place| path.starts_with(place)))
        };
        !self.is_isolating()
            || (!hidden.any(|h| path.starts_with(h) || h.starts_with(path)) && seen())
    }

    /// The places commands of `policy` see ([`super::SandboxBackend::view`]) while the sandbox works.
    /// Who asks takes the policy once: [`Self::add_root`] may replace it between two reads.
    fn places(&self, policy: &SandboxPolicy) -> Option<Vec<PathBuf>> {
        let places = self.is_active().then(|| self.backend.view(policy));
        places.flatten()
    }

    /// The places commands see, as a line for `naparnik doctor` and `/status all`; `None` where
    /// the backend has no view of its own.
    pub fn visible(&self) -> Option<String> {
        let policy = self.policy();
        let places = self.places(&policy)?;
        if !is_narrow(&places) {
            return Some(bwrap::view::text::VISIBLE_ALL.to_owned());
        }
        let shown = |path: &PathBuf| bwrap::view::shown_as(path, policy.home.as_deref());
        let shown: Vec<String> = places.iter().map(shown).collect();
        let line = format!("{}: {}", bwrap::view::text::VISIBLE, shown.join(", "));
        Some(crate::display::sanitize(&line).into_owned())
    }

    /// What the user must know about what commands see
    /// ([`super::SandboxBackend::view_warnings`]).
    pub fn readable_warnings(&self) -> Vec<String> {
        if self.is_active() {
            self.backend.view_warnings(&self.policy())
        } else {
            Vec::new()
        }
    }

    /// A process in the sandbox can start in the directory `dir`: it is there for it, with what is in
    /// it. One that does not exist at all is left to the OS.
    pub fn has_dir(&self, dir: &Path) -> bool {
        let Ok(real) = std::fs::canonicalize(dir) else {
            return true;
        };
        let policy = self.policy();
        if self.is_isolating() && is_hidden(&policy, &real) {
            return false;
        }
        let is_seen = |places: Vec<PathBuf>| places.iter().any(|place| real.starts_with(place));
        let fresh = self.backend.other_view();
        self.places(&policy).is_none_or(is_seen) || fresh.iter().any(|dir| real == Path::new(dir))
    }

    /// The `output` of a failed sandboxed command names a path that commands do not see
    /// ([`bwrap::view::hidden_path`]).
    pub fn hidden_path(&self, output: &str) -> Option<SandboxNotice> {
        let policy = self.policy();
        let (places, other) = (self.places(&policy)?, self.backend.other_view());
        bwrap::view::hidden_path(&policy, &places, other, output)
    }

    /// The hint line for the model when git of a failed sandboxed command, run in `cwd`, said in its
    /// `output` that there is no repository, and one lies above, outside what commands see
    /// ([`bwrap::view::git_above`]). `asks` as for [`Self::denial_hint`].
    pub fn git_above_hint(&self, output: &str, cwd: &Path, asks: bool) -> Option<String> {
        if !bwrap::view::says_no_repository(output) {
            return None;
        }
        let places = self.places(&self.policy())?;
        let git = bwrap::view::git_above(&places, cwd)?;
        let is_seen = places.iter().any(|place| git.starts_with(place));
        Some(model_text::git_above_hint(is_seen, asks))
    }

    /// The preamble facts of this sandbox (`None` unless active).
    pub fn preamble(&self) -> Option<PreambleSandbox> {
        let policy = self.policy();
        let refused = self.trial_refusal().map(|err| match err {
            SandboxError::ViewFails(_) => bwrap::view::model_text::VIEW_FAILS,
            SandboxError::NoSocketFilter(_) => model_text::SANDBOX_NO_SOCKET_FILTER,
            SandboxError::SocketFilterFails(_) => model_text::SANDBOX_SOCKET_FILTER_FAILS,
            _ => model_text::SANDBOX_START_HANGS,
        });
        let reads = match (refused, self.places(&policy)) {
            (Some(why), _) => Reads::NoCommandRuns(why),
            (None, Some(places)) if is_narrow(&places) => Reads::Places,
            _ => Reads::Everything,
        };
        self.is_active().then_some(PreambleSandbox {
            network: policy.network,
            home_protected: !policy.home_write_deny.is_empty(),
            writes_only: self.writes_only(),
            reads,
        })
    }
}
