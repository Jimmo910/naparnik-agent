//! The macOS backend: `/usr/bin/sandbox-exec -p <profile> -D NAME=path ... -- argv` with a
//! generated Seatbelt (SBPL) profile.
//!
//! The profile text is fixed for a given policy shape; every path goes in as a profile parameter
//! (`-D NAME=VALUE`, read in the profile with `(param "NAME")`), never spliced into the text, so
//! quotes, backslashes, newlines and other characters in paths need no escaping. A path that is
//! not UTF-8 or not absolute is refused ([`SandboxError::UnsafePath`]).
//!
//! Profile semantics (checked on macOS 14.7, `man sandbox-exec`, Apple's `sandbox(7)` and the
//! SBPL profiles under `/System/Library/Sandbox/Profiles`; there is no current official reference,
//! the behaviour below is pinned by the tests in `tests/seatbelt.rs`):
//! - `(deny default)` first, then the allows; for the same operation the LAST matching rule
//!   wins, so every deny comes after the allows it narrows.
//! - `subpath`/`literal` match the resolved path (symlinks followed, `/private/var` for
//!   `/var`, case folded on a case-insensitive volume), also for paths that do not exist yet:
//!   `write_deny` entries like a missing `.naparnik/` stay unwritable.
//! - Settings stay in place. Every directory on the way to them, starting at the outermost
//!   write root, gets a literal `file-write-unlink` denial. The directory that holds the
//!   settings file also gets a literal `file-write-create` denial.
//! - Secret file names are matched by `regex` on the whole path anywhere on the system (another
//!   project's `.env`, `~/certs/server.key`), except under the system and software trees of
//!   [`SYSTEM_TREES`] (public certificate bundles such as `/etc/ssl/cert.pem` live there) that
//!   lie outside the write roots and the directories added to the session.
//! - When a write root contains or equals the home directory, the home write-deny entries
//!   ([`SandboxPolicy::home_write_deny`]: shell profiles, autostart, `~/.gitconfig`, `~/bin`, ...)
//!   are denied for writing, also when they do not exist yet. Every directory between a write
//!   root and a denied home entry or secret ([`home_deny_dirs`]) is itself unwritable (not its
//!   contents), so it cannot be renamed away and back with the entry changed in between.
//! - Secrets are denied `file-read-data` (contents) and every write; metadata stays readable so
//!   `ls -l`, `git status` and the like keep working. Hard links (`ln`) and clones (`cp -c`) of a
//!   secret are refused too (the source is checked), and `defaults write` cannot write a
//!   preferences file outside the write roots through `cfprefsd` (pinned by tests).
//! - Git metadata ([`super::git`]): writes to `config`, `config.worktree`, `commondir`,
//!   `info/attributes`, `hooks/`, `modules/`, `worktrees/` inside any `.git`, and any write to a
//!   path named `.git` itself (creating, renaming, removing it), are denied by name (`regex`),
//!   so nested repositories and ones that do not exist yet are covered; the rest of `.git`
//!   (index, objects, refs) stays writable for `git add` and `git commit`. No file named `HEAD`
//!   may be written anywhere except `.git/logs/HEAD`, and `objects`, `refs`, `logs` of a `.git`
//!   and the directories below `refs` and `logs` cannot be renamed or removed (`vnode-type
//!   DIRECTORY` with `file-write-unlink`; a rename checks its source that way): no bare
//!   repository can be planted ([`super::git::HEAD`]). A directory that already holds a file
//!   named `HEAD` outside `.git` (a test fixture) gets the `.git` entry rules by literal paths
//!   and cannot be moved ([`heads`]).
//! - Devices: writes and `ioctl` only on `/dev/null`, `/dev/zero`, `/dev/random`,
//!   `/dev/urandom`, `/dev/stdout`, `/dev/stderr`, `/dev/fd/*` and `/dev/dtracehelper`; terminal
//!   devices (`/dev/tty*`, `/dev/pty*`) cannot even be opened for reading, so a command cannot
//!   read the user's keystrokes, write to the terminal or push input into it (`TIOCSTI`). The
//!   process owner also starts every command in a new session without a controlling terminal.
//!   Limitation: a pseudo-terminal a command opens for itself (`script`, `expect`) is unusable.
//! - The probe ([`SandboxBackend::probe_policy`]) runs `/usr/bin/true` under the session's own
//!   profile, so a profile this macOS does not accept makes the sandbox unavailable (with the
//!   error of `sandbox-exec`) instead of failing every command. A probe that does not end in
//!   time is another matter: every command is refused ([`starts`]).

mod heads;
mod names;
mod starts;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use starts::Failed;

use super::git::{GIT_DIR, GIT_KEEP_DIRS, GIT_KEEP_TREES, GIT_WRITE_DENY, HEAD, HEAD_LOG};
use super::{Availability, ProbeRunner, SandboxBackend, SandboxError, SandboxPolicy};
use crate::permissions::SecretName;
use crate::text;

/// The backend's name ([`SandboxBackend::name`]); the denial hint for git keys on it.
pub const NAME: &str = "seatbelt";

/// The program (part of every macOS since 10.5, deprecated but present).
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Output fragments of git when the profile refused to write `HEAD` (not every such message
/// carries the OS error): a denial for [`SandboxBackend::denial_markers`].
const HEAD_DENIAL_MARKERS: &[&str] = &[
    "couldn't set 'HEAD'",
    "unable to update HEAD",
    "unable to write symref for HEAD",
];

/// A refusal for the enclosing directory takes priority over errors in its git metadata.
pub(super) fn git_denial(output: &str) -> bool {
    (output.contains(GIT_DIR) || output.contains("HEAD")) && !output.lines().any(directory_denial)
}

fn directory_denial(line: &str) -> bool {
    let Some(("mv" | "rm" | "rmdir" | "mkdir" | "ln" | "cp", message)) =
        line.trim_start().split_once(':')
    else {
        return false;
    };
    super::DENIAL_MARKERS.iter().any(|m| message.contains(m))
        && !message
            .split(['/', ' ', '\t', '\'', '"', ':'])
            .any(|part| matches!(part, GIT_DIR | "HEAD"))
}

/// How much of the probe's error output goes into the reason.
const PROBE_REASON_CHARS: usize = 200;

/// The profile [`SeatbeltBackend::probe`] runs `/usr/bin/true` under.
pub const PROBE_PROFILE: &str = "(version 1)(allow default)";

/// The program the probes run under a profile.
const PROBE_PROGRAM: &str = "/usr/bin/true";

/// The devices a command may write to and `ioctl` (no terminals: `/dev/tty*` stays closed).
const DEVICE_LITERALS: &[&str] = &[
    "/dev/null",
    "/dev/zero",
    "/dev/random",
    "/dev/urandom",
    "/dev/stdout",
    "/dev/stderr",
    "/dev/dtracehelper",
];

/// Mach services every command may look up: user and group lookup, notifications, logging,
/// preferences, per-user temp and cache directories (`confstr(_CS_DARWIN_USER_TEMP_DIR)`),
/// process information (`ps`).
const MACH_SERVICES: &[&str] = &[
    "com.apple.bsd.dirhelper",
    "com.apple.cfprefsd.agent",
    "com.apple.cfprefsd.daemon",
    "com.apple.diagnosticd",
    "com.apple.logd",
    "com.apple.system.logger",
    "com.apple.system.notification_center",
    "com.apple.system.opendirectoryd.libinfo",
    "com.apple.system.opendirectoryd.membership",
    "com.apple.sysmond",
];

/// Mach services added with `network = true`: name resolution and certificate checks (TLS;
/// without `TrustEvaluationAgent` `curl https://...` fails with "unable to get local issuer
/// certificate", checked on macOS 14.7). The keychain (`com.apple.SecurityServer`) stays closed.
const NETWORK_MACH_SERVICES: &[&str] = &[
    "com.apple.SystemConfiguration.DNSConfiguration",
    "com.apple.SystemConfiguration.configd",
    "com.apple.dnssd.service",
    "com.apple.networkd",
    "com.apple.ocspd",
    "com.apple.trustd",
    "com.apple.trustd.agent",
    "com.apple.TrustEvaluationAgent",
];

/// The network rules of `network = true`: IP only (TCP and UDP out, listening and accepting on
/// IP), plus the system's name resolver socket. Unix-domain sockets stay closed:
/// `(allow network*)` let a command connect to the servers of a terminal multiplexer or an
/// editor outside the sandbox (tmux in `/tmp`, nvim and emacs in the per-user temp directory)
/// and have them run commands (checked on macOS 14.7: DNS, `curl https://...` and TCP to
/// 127.0.0.1 work with these rules, a Unix socket in `/tmp` is refused).
const NETWORK_RULES: &str = "(allow network-outbound (remote ip))\n\
     (allow network-inbound (local ip))\n\
     (allow network-bind (local ip))\n\
     (allow network-outbound (literal \"/private/var/run/mDNSResponder\"))\n";

/// Trees the secret-name rule does not apply in: the operating system and installed software
/// (readable by every user anyway; they hold public certificate bundles named `*.pem`). Fixed
/// paths as the kernel resolves them (`/etc` is `/private/etc`).
pub const SYSTEM_TREES: &[&str] = &[
    "/System",
    "/usr",
    "/bin",
    "/sbin",
    "/Library",
    "/Applications",
    "/opt",
    "/private/etc",
];

/// Parameter names (`-D NAME=...`).
const PARAM_ROOT: &str = "PROJECT_ROOT";
const PARAM_WRITE: &str = "WRITE_ROOT_";
const PARAM_ADDED: &str = "ADDED_SECRET_";
const PARAM_WRITE_DENY: &str = "WRITE_DENY_";
const PARAM_WRITE_DENY_DIR: &str = "WRITE_DENY_DIR_";
const PARAM_READ_DENY: &str = "READ_DENY_";
const PARAM_DATA: &str = "DATA_DIR";
const PARAM_HOME_DENY: &str = "HOME_DENY_";
const PARAM_HOME_DENY_DIR: &str = "HOME_DENY_DIR_";

/// A generated profile: the text and the values of its parameters, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub text: String,
    pub params: Vec<(String, String)>,
}

/// `path` as a parameter value: absolute and UTF-8, otherwise refused.
fn param_value(path: &Path) -> Result<String, SandboxError> {
    match path.to_str() {
        Some(value) if path.is_absolute() && !value.is_empty() => Ok(value.to_owned()),
        _ => Err(SandboxError::UnsafePath(path.to_path_buf())),
    }
}

/// `text` (a lowercase secret-name form) as a case-insensitive SBPL regex fragment.
fn regex_fragment(form: &str) -> Result<String, SandboxError> {
    let mut out = String::new();
    for c in form.chars() {
        match c {
            'a'..='z' => {
                out.push('[');
                out.push(c);
                out.push(c.to_ascii_uppercase());
                out.push(']');
            }
            '0'..='9' | '_' | '-' | '~' => out.push(c),
            '.' => out.push_str("\\."),
            _ => {
                return Err(SandboxError::Other(format!(
                    "{}: {form}",
                    text::SEATBELT_BAD_SECRET_FORM
                )));
            }
        }
    }
    Ok(out)
}

/// The regex of one secret-name form: a path component of that form, the last one or a
/// directory on the way (a directory with a secret name is denied whole).
fn secret_regex(form: SecretName) -> Result<String, SandboxError> {
    let body = match form {
        SecretName::Exact(t) => names::component(t)?,
        SecretName::Prefix(t) => format!("{}[^/]*", names::component(t)?),
        SecretName::Suffix(t) => format!("[^/]*{}", names::component(t)?),
    };
    Ok(names::regex(&format!("/{body}(/|$)")))
}

/// The regexes of the git rules ([`super::git`]), for every `.git` anywhere (outside the write
/// roots nothing is writable anyway): the `.git` entry itself (create, rename, remove, as a
/// directory or a `gitdir:` file), each entry of [`GIT_WRITE_DENY`] inside a `.git` with
/// everything under it, and the directories on the way to a deeper entry (`info`: moved away and
/// back it would bring a new `attributes` along). Letter case is ignored (APFS folds it).
fn git_regexes() -> Result<Vec<String>, SandboxError> {
    let git = names::component(GIT_DIR)?;
    let mut out = vec![names::regex(&format!("/{git}$"))];
    for entry in GIT_WRITE_DENY {
        let parts = entry
            .split('/')
            .map(names::component)
            .collect::<Result<Vec<_>, _>>()?;
        for depth in 1..parts.len() {
            out.push(names::regex(&format!(
                "/{git}/{}$",
                parts[..depth].join("/")
            )));
        }
        out.push(names::regex(&format!("/{git}/{}(/|$)", parts.join("/"))));
    }
    Ok(out)
}

/// The rules against a bare repository ([`super::git::HEAD`]): no file named `HEAD`
/// may be written anywhere but `.git/logs/HEAD`, and the directories of [`GIT_KEEP_DIRS`] and
/// those below [`GIT_KEEP_TREES`] in any `.git` cannot be renamed or removed.
fn head_rules() -> Result<String, SandboxError> {
    let git = names::component(GIT_DIR)?;
    let head = names::regex(&format!("/{}$", names::component(HEAD)?));
    let log_git = regex_fragment(GIT_DIR)?;
    let log = HEAD_LOG
        .split('/')
        .map(regex_fragment)
        .collect::<Result<Vec<_>, _>>()?
        .join("/");
    let mut keep = Vec::new();
    for dir in GIT_KEEP_DIRS {
        keep.push(names::regex(&format!("/{git}/{}$", names::component(dir)?)));
    }
    for dir in GIT_KEEP_TREES {
        keep.push(names::regex(&format!("/{git}/{}/", names::component(dir)?)));
    }
    Ok(format!(
        "(deny file-write* (require-all (regex {head}) \
         (require-not (regex #\"/{log_git}/{log}$\"))))\n\
         (deny file-write-unlink (require-all (vnode-type DIRECTORY) (regex {})))\n",
        keep.join(" ")
    ))
}

/// Keep the outermost write root and every directory down to the parent of each settings path.
/// The literal unlink rule covers renames and removals, leaving the contents writable.
fn write_deny_parents(policy: &SandboxPolicy) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for path in &policy.write_deny {
        let Some(root) = policy.setting_root(path) else {
            continue;
        };
        for dir in path
            .ancestors()
            .skip(1)
            .take_while(|dir| dir.starts_with(root))
        {
            if !out.iter().any(|p| p == dir) {
                out.push(dir.to_path_buf());
            }
        }
    }
    out
}

/// Reserve the name of each settings file's parent, using its existing literal parameter.
fn reserve_settings_dirs(policy: &SandboxPolicy, parents: &[PathBuf], text: &mut String) {
    let dirs = policy
        .write_deny
        .iter()
        .filter(|path| names::setting_base(path, crate::config::PROJECT_SETTINGS).is_some())
        .filter_map(|path| path.parent());
    for dir in dirs {
        if let Some(i) = parents.iter().position(|p| p == dir) {
            text.push_str(&format!(
                "(deny file-write-create (literal (param \"{PARAM_WRITE_DENY_DIR}{i}\")))\n"
            ));
        }
    }
}

/// The directories that hold a home write-deny entry or a read-deny entry (a secret) and lie
/// inside a write root (the root itself included): renaming one of them would move the entry to
/// a path the profile does not deny, so they are not writable themselves (their contents are).
/// Empty for the usual policy (a project below the home directory, no write root above a secret).
fn home_deny_dirs(policy: &SandboxPolicy) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for path in policy.home_write_deny.iter().chain(&policy.read_deny) {
        for dir in path.ancestors().skip(1) {
            let inside = policy.write_roots.iter().any(|root| dir.starts_with(root));
            if inside && !out.iter().any(|p| p == dir) {
                out.push(dir.to_path_buf());
            }
        }
    }
    out
}

/// `(KIND (param "NAME0")) (KIND (param "NAME1")) ...` for `paths`, recording the parameters.
fn filters(
    kind: &str,
    name: &str,
    paths: &[PathBuf],
    params: &mut Vec<(String, String)>,
) -> Result<String, SandboxError> {
    let mut out = String::new();
    for (i, path) in paths.iter().enumerate() {
        let key = format!("{name}{i}");
        out.push_str(&format!(" ({kind} (param \"{key}\"))"));
        params.push((key, param_value(path)?));
    }
    Ok(out)
}

/// ` (literal "/dev/null") ... (regex #"^/dev/fd/")`: the devices of [`DEVICE_LITERALS`] and the
/// descriptors of the process.
fn devices() -> String {
    let mut out: String = DEVICE_LITERALS
        .iter()
        .map(|d| format!(" (literal \"{d}\")"))
        .collect();
    out.push_str(" (regex #\"^/dev/fd/\")");
    out
}

fn quoted_list(names: &[&str]) -> String {
    names
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The Seatbelt profile of `policy` (pure: no file system access), without directories holding
/// a `HEAD` ([`profile_with`]).
pub fn profile(policy: &SandboxPolicy) -> Result<Profile, SandboxError> {
    profile_with(policy, &[])
}

/// The Seatbelt profile of `policy` with the rules for `head_dirs` (directories that hold a file
/// named `HEAD` outside `.git`: [`heads`]); pure.
pub fn profile_with(
    policy: &SandboxPolicy,
    head_dirs: &[PathBuf],
) -> Result<Profile, SandboxError> {
    policy.refuse_root_write_root()?;
    let mut params = vec![(PARAM_ROOT.to_owned(), param_value(&policy.project_root)?)];
    let mut text = String::from(
        "(version 1)\n\
         (deny default)\n\
         (allow process-exec process-fork)\n\
         (allow signal (target same-sandbox))\n\
         (allow process-info* (target same-sandbox))\n\
         (allow sysctl-read)\n\
         (allow user-preference-read)\n\
         (allow ipc-posix-sem ipc-posix-shm*)\n\
         (allow pseudo-tty)\n",
    );
    let devices = devices();
    text.push_str(&format!("(allow file-ioctl{devices})\n"));
    text.push_str(&format!(
        "(allow mach-lookup (global-name {}))\n",
        quoted_list(MACH_SERVICES)
    ));
    text.push_str("(allow file-read*)\n");
    text.push_str("(deny file-read-data (regex #\"^/dev/tty\" #\"^/dev/pty\"))\n");
    text.push_str(&format!("(allow file-write*{devices})\n"));
    if !policy.write_roots.is_empty() {
        let roots = filters("subpath", PARAM_WRITE, &policy.write_roots, &mut params)?;
        text.push_str(&format!("(allow file-write*{roots})\n"));
    }
    if policy.network {
        text.push_str(NETWORK_RULES);
        text.push_str(&format!(
            "(allow mach-lookup (global-name {}))\n",
            quoted_list(NETWORK_MACH_SERVICES)
        ));
    }
    if !policy.write_deny.is_empty() {
        let deny = filters("subpath", PARAM_WRITE_DENY, &policy.write_deny, &mut params)?;
        text.push_str(&format!("(deny file-write*{deny})\n"));
        let parents = write_deny_parents(policy);
        if !parents.is_empty() {
            let dirs = filters("literal", PARAM_WRITE_DENY_DIR, &parents, &mut params)?;
            text.push_str(&format!("(deny file-write-unlink{dirs})\n"));
            reserve_settings_dirs(policy, &parents, &mut text);
        }
        names::settings(policy, &mut text, &mut params)?;
    }
    if !policy.git_roots.is_empty() {
        let regexes = git_regexes()?.join(" ");
        text.push_str(&format!("(deny file-write* (regex {regexes}))\n"));
        text.push_str(&head_rules()?);
        text.push_str(&heads::rules(policy, head_dirs, &mut params)?);
    }
    home_rules(policy, &mut text, &mut params)?;
    secret_name_rule(policy, &mut text, &mut params)?;
    read_deny_rules(policy, &mut text, &mut params)?;
    Ok(Profile { text, params })
}

/// The read-deny entries. When the project lies inside the program's data directory (the copy a
/// code agent works in), that directory is closed around the project.
fn read_deny_rules(
    policy: &SandboxPolicy,
    text: &mut String,
    params: &mut Vec<(String, String)>,
) -> Result<(), SandboxError> {
    let around = policy.project_in_data_dir();
    let mut whole = policy.read_deny.clone();
    whole.retain(|path| !around || *path != policy.data_dir);
    if !whole.is_empty() {
        let deny = filters("subpath", PARAM_READ_DENY, &whole, params)?;
        text.push_str(&format!("(deny file-read-data file-write*{deny})\n"));
    }
    if around {
        params.push((PARAM_DATA.to_owned(), param_value(&policy.data_dir)?));
        text.push_str(&format!(
            "(deny file-read-data file-write* (require-all (subpath (param \"{PARAM_DATA}\")) \
             (require-not (subpath (param \"{PARAM_ROOT}\")))))\n"
        ));
    }
    Ok(())
}

/// The home write-deny entries ([`SandboxPolicy::home_write_deny`]) and [`home_deny_dirs`].
fn home_rules(
    policy: &SandboxPolicy,
    text: &mut String,
    params: &mut Vec<(String, String)>,
) -> Result<(), SandboxError> {
    if !policy.home_write_deny.is_empty() {
        let deny = filters("subpath", PARAM_HOME_DENY, &policy.home_write_deny, params)?;
        text.push_str(&format!("(deny file-write*{deny})\n"));
    }
    let dirs = home_deny_dirs(policy);
    if !dirs.is_empty() {
        let dirs = filters("literal", PARAM_HOME_DENY_DIR, &dirs, params)?;
        text.push_str(&format!("(deny file-write*{dirs})\n"));
    }
    Ok(())
}

/// Deny secret names outside system trees and in write roots and added directories within them.
fn secret_name_rule(
    policy: &SandboxPolicy,
    text: &mut String,
    params: &mut Vec<(String, String)>,
) -> Result<(), SandboxError> {
    if policy.secret_names.is_empty() {
        return Ok(());
    }
    let regexes = policy
        .secret_names
        .iter()
        .map(|form| secret_regex(*form))
        .collect::<Result<Vec<_>, _>>()?
        .join(" ");
    let system: String = SYSTEM_TREES
        .iter()
        .map(|tree| format!(" (subpath \"{tree}\")"))
        .collect();
    text.push_str(&format!(
        "(deny file-read-data file-write* (require-all (require-not (require-any{system})) \
         (regex {regexes})))\n"
    ));
    let in_system = |path: &Path| SYSTEM_TREES.iter().any(|tree| path.starts_with(tree));
    let mut exempt_roots: String = policy
        .write_roots
        .iter()
        .enumerate()
        .filter(|(_, root)| in_system(root))
        .map(|(i, _)| format!(" (subpath (param \"{PARAM_WRITE}{i}\"))"))
        .collect();
    let added: Vec<_> = policy
        .added_read_checks
        .iter()
        .filter(|dir| in_system(dir) && !policy.read_deny.iter().any(|p| dir.starts_with(p)))
        .cloned()
        .collect();
    exempt_roots.push_str(&filters("subpath", PARAM_ADDED, &added, params)?);
    if !exempt_roots.is_empty() {
        text.push_str(&format!(
            "(deny file-read-data file-write* (require-all (require-any{exempt_roots}) \
             (regex {regexes})))\n"
        ));
    }
    Ok(())
}

/// The full argument list: `sandbox-exec -p <profile> -D NAME=VALUE ... -- argv`.
pub fn arguments(
    program: &str,
    policy: &SandboxPolicy,
    argv: &[String],
) -> Result<Vec<String>, SandboxError> {
    Ok(profile_arguments(program, profile(policy)?, argv))
}

/// `program -p <profile text> -D NAME=VALUE ... -- argv`.
fn profile_arguments(program: &str, profile: Profile, argv: &[String]) -> Vec<String> {
    let mut out = vec![program.to_owned(), "-p".to_owned(), profile.text];
    for (key, value) in profile.params {
        out.push("-D".to_owned());
        out.push(format!("{key}={value}"));
    }
    out.push("--".to_owned());
    out.extend(argv.iter().cloned());
    out
}

/// The Seatbelt backend.
#[derive(Debug, Clone)]
pub struct SeatbeltBackend {
    /// `sandbox-exec`: always [`SANDBOX_EXEC`], never looked up in `PATH` (a sandboxed command
    /// could plant one there); another path only in this module's tests.
    program: String,
    /// The session's walk for directories holding a `HEAD`.
    heads: Arc<heads::HeadDirs>,
    /// Why, once a trial start at the session's start did not end in time.
    hung: Arc<Mutex<Option<String>>>,
    /// [`SandboxBackend::session_dir`], made in the system temp directory at the first command.
    session: Arc<Mutex<Option<tempfile::TempDir>>>,
}

impl SeatbeltBackend {
    /// Runs [`PROBE_PROGRAM`] under [`PROBE_PROFILE`].
    fn plain_start(&self, runner: &dyn ProbeRunner) -> Result<(), Failed> {
        let argv = [self.program.as_str(), "-p", PROBE_PROFILE, PROBE_PROGRAM].map(str::to_owned);
        let trimmed = |stderr: &str| stderr.trim().to_owned();
        starts::start(&argv, trimmed, runner)
    }

    /// Runs [`PROBE_PROGRAM`] under `profile`; `Err`: the first line of what `sandbox-exec` said
    /// (or the exit status).
    fn run_profile(&self, profile: Profile, runner: &dyn ProbeRunner) -> Result<(), Failed> {
        let argv = profile_arguments(&self.program, profile, &[PROBE_PROGRAM.to_owned()]);
        let first_line = |stderr: &str| stderr.trim().lines().next().unwrap_or("").to_owned();
        starts::start(&argv, first_line, runner)
    }

    fn session(&self) -> MutexGuard<'_, Option<tempfile::TempDir>> {
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Best effort: commands run without the directory too.
    fn make_session_dir(&self, policy: &SandboxPolicy) {
        let mut session = self.session();
        if session.is_none() && policy.write_roots.contains(&policy.temp_dir) {
            let mut builder = tempfile::Builder::new();
            builder.prefix("naparnik-session-");
            *session = builder.tempdir_in(&policy.temp_dir).ok();
        }
    }
}

impl Default for SeatbeltBackend {
    fn default() -> Self {
        Self {
            program: SANDBOX_EXEC.to_owned(),
            heads: Arc::default(),
            hung: Arc::default(),
            session: Arc::default(),
        }
    }
}

impl SandboxBackend for SeatbeltBackend {
    fn name(&self) -> &'static str {
        NAME
    }

    /// `sandbox-exec -p '(version 1)(allow default)' /usr/bin/true` must succeed.
    fn probe(&self, runner: &dyn ProbeRunner) -> Availability {
        if !Path::new(&self.program).is_file() {
            return Availability::Unavailable(format!(
                "{}: {}",
                text::SEATBELT_MISSING,
                self.program
            ));
        }
        match self.plain_start(runner) {
            Ok(()) => Availability::Available,
            Err(Failed::Hung(why) | Failed::AtOnce(why)) => {
                Availability::Unavailable(format!("{}: {why}", text::SEATBELT_PROBE_FAILED))
            }
        }
    }

    /// [`Self::probe`], then `/usr/bin/true` under the session's own profile: a profile this
    /// macOS rejects makes the sandbox unavailable with the reason. A policy that cannot be put
    /// into a profile at all (an unsafe path) stays available: [`Self::wrap`] then refuses every
    /// command with that reason instead of letting it run without the sandbox. A start that does
    /// not end in time refuses every command too ([`starts`]).
    fn probe_policy(&self, policy: &SandboxPolicy, runner: &dyn ProbeRunner) -> Availability {
        if !Path::new(&self.program).is_file() {
            return self.probe(runner);
        }
        self.trial_starts(policy, runner)
    }

    /// The profile with the rules for the directories holding a `HEAD` under the git roots
    /// ([`heads`]: walked at the first command, reused until files change).
    fn wrap(&self, policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        self.refuse_hung()?;
        // The settings of the project may be behind a link ([`SandboxPolicy::is_linked_setting`]).
        let outside = |path: &&PathBuf| policy.setting_root(path).is_none();
        for path in policy.write_deny.iter().filter(outside) {
            if let Some(link) = super::bwrap::symlink_on_the_way(path, &policy.write_roots) {
                return Err(SandboxError::ProtectedSymlink(link));
            }
        }
        let head_dirs = self.heads.get(policy)?;
        let profile = profile_with(policy, &head_dirs)?;
        self.make_session_dir(policy);
        Ok(profile_arguments(&self.program, profile, argv))
    }

    fn session_dir(&self) -> Option<PathBuf> {
        self.session().as_ref().map(|dir| dir.path().to_path_buf())
    }

    fn close(&self) {
        drop(self.session().take());
    }

    fn files_changed(&self) {
        self.heads.invalidate();
    }

    fn preflight(&self, policy: &SandboxPolicy) -> Result<(), SandboxError> {
        self.refuse_hung()?;
        policy.refuse_root_write_root()
    }

    fn denial_markers(&self) -> &'static [&'static str] {
        HEAD_DENIAL_MARKERS
    }

    /// The other names of files: by number, and of the data volume (`canonicalize` keeps them, so
    /// a secret under such a name does not look like one).
    fn other_view(&self) -> &'static [&'static str] {
        &["/.vol", "/System/Volumes"]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::SECRET_NAMES;

    fn sample() -> SandboxPolicy {
        SandboxPolicy {
            project_root: PathBuf::from("/p/proj"),
            extra_roots: Vec::new(),
            restricted_roots: Vec::new(),
            added_read_checks: Vec::new(),
            home: None,
            readable: Vec::new(),
            tool_dirs: Vec::new(),
            delete_deny: Vec::new(),
            secret_names: SECRET_NAMES,
            read_deny: vec![PathBuf::from("/h/.ssh"), PathBuf::from("/h/.netrc")],
            write_roots: vec![PathBuf::from("/p/proj"), PathBuf::from("/private/tmp/t")],
            temp_dir: PathBuf::from("/private/tmp/t"),
            write_deny: vec![PathBuf::from("/p/proj/.naparnik")],
            git_roots: vec![PathBuf::from("/p/proj")],
            linked_git: Vec::new(),
            led_out: Vec::new(),
            home_write_deny: Vec::new(),
            symlink_free: Vec::new(),
            data_dir: PathBuf::from("/h/data"),
            network: false,
            windows: false,
            env_pass: Vec::new(),
        }
    }

    // Seatbelt profiles use Unix absolute paths; keep their fixtures on Unix
    // hosts, including Linux, while testing the real backend on macOS below.
    #[cfg(unix)]
    const BASE: &str = "(version 1)\n\
        (deny default)\n\
        (allow process-exec process-fork)\n\
        (allow signal (target same-sandbox))\n\
        (allow process-info* (target same-sandbox))\n\
        (allow sysctl-read)\n\
        (allow user-preference-read)\n\
        (allow ipc-posix-sem ipc-posix-shm*)\n\
        (allow pseudo-tty)\n\
        (allow file-ioctl (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/random\") \
        (literal \"/dev/urandom\") (literal \"/dev/stdout\") (literal \"/dev/stderr\") \
        (literal \"/dev/dtracehelper\") (regex #\"^/dev/fd/\"))\n\
        (allow mach-lookup (global-name \"com.apple.bsd.dirhelper\" \"com.apple.cfprefsd.agent\" \
        \"com.apple.cfprefsd.daemon\" \"com.apple.diagnosticd\" \"com.apple.logd\" \
        \"com.apple.system.logger\" \"com.apple.system.notification_center\" \
        \"com.apple.system.opendirectoryd.libinfo\" \"com.apple.system.opendirectoryd.membership\" \
        \"com.apple.sysmond\"))\n\
        (allow file-read*)\n\
        (deny file-read-data (regex #\"^/dev/tty\" #\"^/dev/pty\"))\n\
        (allow file-write* (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/random\") \
        (literal \"/dev/urandom\") (literal \"/dev/stdout\") (literal \"/dev/stderr\") \
        (literal \"/dev/dtracehelper\") (regex #\"^/dev/fd/\"))\n\
        (allow file-write* (subpath (param \"WRITE_ROOT_0\")) (subpath (param \"WRITE_ROOT_1\")))\n";

    #[cfg(unix)]
    fn denies() -> String {
        let rules = "(deny file-write* (subpath (param \"WRITE_DENY_0\")))\n\
        (deny file-write-unlink (literal (param \"WRITE_DENY_DIR_0\")))\n\
        (deny file-write* (require-all (subpath (param \"SETTINGS_ROOT_0\")) \
        (regex #\"^/[^/]+/[^/]+/`.naparnik`(/|$)\")))\n\
        (deny file-write* (regex #\"/`.git`$\" \
        #\"/`.git`/`config`(/|$)\" #\"/`.git`/`config.worktree`(/|$)\" \
        #\"/`.git`/`commondir`(/|$)\" #\"/`.git`/`hooks`(/|$)\" \
        #\"/`.git`/`modules`(/|$)\" #\"/`.git`/`worktrees`(/|$)\" \
        #\"/`.git`/`info`$\" #\"/`.git`/`info`/`attributes`(/|$)\" \
        #\"/`.git`/`rebase-merge`(/|$)\" #\"/`.git`/`rebase-apply`(/|$)\" \
        #\"/`.git`/`sequencer`(/|$)\"))\n\
        (deny file-write* (require-all (regex #\"/`head`$\") \
        (require-not (regex #\"/\\.[gG][iI][tT]/[lL][oO][gG][sS]/[hH][eE][aA][dD]$\"))))\n\
        (deny file-write-unlink (require-all (vnode-type DIRECTORY) \
        (regex #\"/`.git`/`objects`$\" #\"/`.git`/`refs`$\" #\"/`.git`/`logs`$\" \
        #\"/`.git`/`refs`/\" #\"/`.git`/`logs`/\")))\n\
        (deny file-read-data file-write* (require-all (require-not (require-any \
        (subpath \"/System\") (subpath \"/usr\") (subpath \"/bin\") (subpath \"/sbin\") \
        (subpath \"/Library\") (subpath \"/Applications\") (subpath \"/opt\") \
        (subpath \"/private/etc\"))) \
        (regex #\"/`.env`(/|$)\" #\"/`.env.`[^/]*(/|$)\" \
        #\"/[^/]*`.pem`(/|$)\" #\"/[^/]*`.key`(/|$)\" \
        #\"/`id_rsa`[^/]*(/|$)\" #\"/`id_ed25519`[^/]*(/|$)\")))\n\
        (deny file-read-data file-write* (subpath (param \"READ_DENY_0\")) \
        (subpath (param \"READ_DENY_1\")))\n";
        let mut out = String::new();
        let mut pieces = rules.split("#\"");
        out.push_str(pieces.next().unwrap());
        for piece in pieces {
            let (template, rest) = piece.split_once('"').unwrap();
            let mut pattern = String::new();
            for (index, part) in template.split('`').enumerate() {
                if index.is_multiple_of(2) {
                    pattern.push_str(part);
                } else {
                    pattern.push_str(&names::component(part).unwrap());
                }
            }
            out.push_str(&names::regex(&pattern));
            out.push_str(rest);
        }
        out
    }

    #[cfg(unix)]
    fn params() -> Vec<(String, String)> {
        [
            ("PROJECT_ROOT", "/p/proj"),
            ("WRITE_ROOT_0", "/p/proj"),
            ("WRITE_ROOT_1", "/private/tmp/t"),
            ("WRITE_DENY_0", "/p/proj/.naparnik"),
            ("WRITE_DENY_DIR_0", "/p/proj"),
            ("SETTINGS_ROOT_0", "/p/proj"),
            ("READ_DENY_0", "/h/.ssh"),
            ("READ_DENY_1", "/h/.netrc"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .to_vec()
    }

    #[cfg(unix)]
    #[test]
    fn protected_name_patterns_use_short_literals() {
        let mut policy = sample();
        policy
            .write_deny
            .push(policy.project_root.join(crate::config::PROJECT_SETTINGS));
        let text = profile(&policy).unwrap().text;
        for literal in text.split("#\"").skip(1) {
            let (value, _) = literal.split_once('"').unwrap();
            assert!(value.len() <= 384, "literal of {} bytes", value.len());
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_profile_of_a_sample_policy_is_exact() {
        let profile = profile(&sample()).unwrap();
        assert_eq!(profile.text, format!("{BASE}{}", denies()));
        assert_eq!(profile.params, params());
    }

    /// The copy of a code agent lies in the data directory: the rest of it stays closed.
    #[cfg(unix)]
    #[test]
    fn a_project_in_the_data_directory_is_left_open() {
        let mut policy = sample();
        policy.project_root = PathBuf::from("/h/data/agents/s/copy");
        policy.read_deny.push(policy.data_dir.clone());
        let profile = profile(&policy).unwrap();
        let end = "(subpath (param \"READ_DENY_1\")))\n\
            (deny file-read-data file-write* (require-all (subpath (param \"DATA_DIR\")) \
            (require-not (subpath (param \"PROJECT_ROOT\")))))\n";
        assert!(profile.text.ends_with(end), "{}", profile.text);
        let data = ("DATA_DIR".to_owned(), "/h/data".to_owned());
        assert!(profile.params.contains(&data), "{:?}", profile.params);
    }

    /// The project root is the home directory: the home write-deny entries are denied
    /// (`subpath`), and every directory from the write root down to a home entry or a secret is
    /// unwritable itself (`literal`: no rename away and back), the root included.
    #[cfg(unix)]
    #[test]
    fn home_rules_deny_the_entries_and_their_directories() {
        let mut policy = sample();
        policy.project_root = PathBuf::from("/h");
        policy.write_roots = vec![PathBuf::from("/h")];
        policy.write_deny = Vec::new();
        policy.read_deny = vec![PathBuf::from("/h/.ssh"), PathBuf::from("/h/.config/gh")];
        policy.home_write_deny = vec![
            PathBuf::from("/h/.zshrc"),
            PathBuf::from("/h/.config/fish"),
            PathBuf::from("/h/Library/LaunchAgents"),
        ];
        let profile = profile(&policy).unwrap();
        let home = "(deny file-write* (subpath (param \"HOME_DENY_0\")) \
            (subpath (param \"HOME_DENY_1\")) (subpath (param \"HOME_DENY_2\")))\n\
            (deny file-write* (literal (param \"HOME_DENY_DIR_0\")) \
            (literal (param \"HOME_DENY_DIR_1\")) (literal (param \"HOME_DENY_DIR_2\")))\n";
        assert!(profile.text.contains(home), "{}", profile.text);
        let secrets = profile.text.find("(require-not (require-any").unwrap();
        assert!(profile.text.find(home).unwrap() < secrets);
        let params: Vec<(&str, &str)> = profile
            .params
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .filter(|(k, _)| k.starts_with("HOME_DENY"))
            .collect();
        assert_eq!(
            params,
            [
                ("HOME_DENY_0", "/h/.zshrc"),
                ("HOME_DENY_1", "/h/.config/fish"),
                ("HOME_DENY_2", "/h/Library/LaunchAgents"),
                ("HOME_DENY_DIR_0", "/h"),
                ("HOME_DENY_DIR_1", "/h/.config"),
                ("HOME_DENY_DIR_2", "/h/Library"),
            ]
        );
        // A secret inside a write root that is not the home (`~/.cargo` writable): its
        // directory is unwritable itself; nothing above the write root is listed.
        let mut cargo = sample();
        cargo.write_roots.push(PathBuf::from("/h/.cargo"));
        cargo
            .read_deny
            .push(PathBuf::from("/h/.cargo/credentials.toml"));
        assert_eq!(home_deny_dirs(&cargo), [PathBuf::from("/h/.cargo")]);
        assert!(home_deny_dirs(&sample()).is_empty());
    }

    /// A project under a system tree (`/opt`, `/usr/local`) is not exempt from the secret
    /// rule: a second rule denies secret names inside that write root (by its parameter); a
    /// project elsewhere adds nothing. A real test would need a directory under `/opt` or
    /// `/usr/local` (root on a clean macOS), so the profile text is checked here.
    #[cfg(unix)]
    #[test]
    fn a_write_root_in_a_system_tree_keeps_the_secret_rule() {
        let mut policy = sample();
        policy.project_root = PathBuf::from("/opt/proj");
        policy.write_roots = vec![
            PathBuf::from("/opt/proj"),
            PathBuf::from("/private/tmp/t"),
            PathBuf::from("/usr/local/cache"),
        ];
        let made = profile(&policy).unwrap();
        let rule = format!(
            "(deny file-read-data file-write* (require-all (require-any \
            (subpath (param \"WRITE_ROOT_0\")) (subpath (param \"WRITE_ROOT_2\"))) \
            (regex {}",
            secret_regex(SecretName::Exact(".env")).unwrap()
        );
        assert!(made.text.contains(&rule), "{}", made.text);
        assert_eq!(made.params[1], ("WRITE_ROOT_0".into(), "/opt/proj".into()));
        assert_eq!(
            made.params[3],
            ("WRITE_ROOT_2".into(), "/usr/local/cache".into())
        );
        assert!(
            !profile(&sample())
                .unwrap()
                .text
                .contains("(require-any (subpath (param")
        );
    }

    #[cfg(unix)]
    #[test]
    fn network_adds_network_and_name_resolution() {
        let mut policy = sample();
        policy.network = true;
        let profile = profile(&policy).unwrap();
        let network = "(allow network-outbound (remote ip))\n\
            (allow network-inbound (local ip))\n\
            (allow network-bind (local ip))\n\
            (allow network-outbound (literal \"/private/var/run/mDNSResponder\"))\n\
            (allow mach-lookup (global-name \"com.apple.SystemConfiguration.DNSConfiguration\" \
            \"com.apple.SystemConfiguration.configd\" \"com.apple.dnssd.service\" \
            \"com.apple.networkd\" \"com.apple.ocspd\" \"com.apple.trustd\" \
            \"com.apple.trustd.agent\" \"com.apple.TrustEvaluationAgent\"))\n";
        assert_eq!(profile.text, format!("{BASE}{network}{}", denies()));
        assert_eq!(profile.params, params());
    }

    #[cfg(unix)]
    #[test]
    fn the_argument_list_passes_paths_as_parameters() {
        let argv = ["sh", "-c", "cat .env"].map(str::to_owned);
        let args = arguments(SANDBOX_EXEC, &sample(), &argv).unwrap();
        let mut expected = vec![
            SANDBOX_EXEC.to_owned(),
            "-p".to_owned(),
            format!("{BASE}{}", denies()),
        ];
        for (k, v) in params() {
            expected.push("-D".to_owned());
            expected.push(format!("{k}={v}"));
        }
        expected.extend(["--", "sh", "-c", "cat .env"].map(str::to_owned));
        assert_eq!(args, expected);
        assert_eq!(
            SeatbeltBackend::default().wrap(&sample(), &argv).unwrap(),
            expected
        );
    }

    /// Quotes, spaces, a newline, Cyrillic, a backslash, parentheses and `=` go through
    /// unchanged as parameter values; the profile text does not change with them.
    #[cfg(unix)]
    #[test]
    fn hostile_paths_are_passed_exactly() {
        let hostile = "/p/пр oj \"q' (x)\\b=c\nnl";
        let mut policy = sample();
        policy.project_root = PathBuf::from(hostile);
        policy.write_roots[0] = PathBuf::from(hostile);
        policy.write_deny = vec![PathBuf::from(format!("{hostile}/.naparnik"))];
        let profile = profile(&policy).unwrap();
        assert!(!profile.text.contains("пр oj"), "{}", profile.text);
        assert_eq!(profile.params[0], ("PROJECT_ROOT".into(), hostile.into()));
        assert_eq!(profile.params[1], ("WRITE_ROOT_0".into(), hostile.into()));
        assert_eq!(
            profile.params[3],
            ("WRITE_DENY_0".into(), format!("{hostile}/.naparnik"))
        );
        let args = arguments(SANDBOX_EXEC, &policy, &["true".to_owned()]).unwrap();
        assert!(args.contains(&format!("PROJECT_ROOT={hostile}")));
    }

    #[cfg(unix)]
    #[test]
    fn relative_or_non_utf8_paths_are_refused() {
        let mut policy = sample();
        policy.write_roots.push(PathBuf::from("relative/dir"));
        assert_eq!(
            profile(&policy),
            Err(SandboxError::UnsafePath(PathBuf::from("relative/dir")))
        );
        let mut policy = sample();
        policy.project_root = PathBuf::new();
        assert_eq!(
            profile(&policy),
            Err(SandboxError::UnsafePath(PathBuf::new()))
        );
        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            let bad = PathBuf::from(OsStr::from_bytes(b"/p/\xff"));
            let mut policy = sample();
            policy.read_deny.push(bad.clone());
            assert_eq!(profile(&policy), Err(SandboxError::UnsafePath(bad)));
        }
    }

    #[test]
    fn secret_forms_outside_the_safe_alphabet_are_refused() {
        assert_eq!(regex_fragment("id_rsa").unwrap(), "[iI][dD]_[rR][sS][aA]");
        assert!(matches!(
            regex_fragment("a\"b"),
            Err(SandboxError::Other(_))
        ));
        assert!(matches!(regex_fragment("a(b"), Err(SandboxError::Other(_))));
    }

    #[test]
    fn write_deny_parents_include_the_root_once() {
        let mut policy = sample();
        policy.write_deny = vec![
            PathBuf::from("/p/proj/a/b/c"),
            PathBuf::from("/p/proj/a/d"),
            PathBuf::from("/elsewhere/x/y"),
            PathBuf::from("/p/proj/top"),
        ];
        assert_eq!(
            write_deny_parents(&policy),
            [
                PathBuf::from("/p/proj/a/b"),
                PathBuf::from("/p/proj/a"),
                PathBuf::from("/p/proj"),
            ]
        );
    }

    /// Answers every probe command with success, except one that contains `fail_on` in its
    /// profile text; records the argument lists.
    #[cfg(unix)]
    struct Recording {
        calls: std::cell::RefCell<Vec<Vec<String>>>,
        fail_on: &'static str,
    }

    #[cfg(unix)]
    impl ProbeRunner for Recording {
        fn run(&self, argv: &[String]) -> std::io::Result<crate::sandbox::ProbeOutput> {
            self.calls.borrow_mut().push(argv.to_vec());
            let fail = argv.get(2).is_some_and(|p| p.contains(self.fail_on));
            Ok(crate::sandbox::ProbeOutput {
                success: !fail,
                status: "exit status: 65".to_owned(),
                stderr: if fail {
                    "sandbox-exec: unbound variable: x at <input string>\n\nBacktrace:\n".to_owned()
                } else {
                    String::new()
                },
            })
        }
    }

    /// The probe runs `/usr/bin/true` under the profile of the session's policy (with its
    /// parameters), not only under `(allow default)`; a rejected profile is "unavailable" with
    /// the first line of the error.
    #[cfg(unix)]
    #[test]
    fn the_probe_runs_the_session_profile_and_reports_a_rejection() {
        let program = std::env::current_exe().unwrap().display().to_string();
        let backend = SeatbeltBackend {
            program: program.clone(),
            ..SeatbeltBackend::default()
        };
        let policy = sample();
        let expected = arguments(&program, &policy, &["/usr/bin/true".to_owned()]).unwrap();
        let ok = Recording {
            calls: std::cell::RefCell::new(Vec::new()),
            fail_on: "no such text",
        };
        assert_eq!(backend.probe_policy(&policy, &ok), Availability::Available);
        let calls = ok.calls.into_inner();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(calls[0][2], PROBE_PROFILE);
        assert_eq!(calls[1], expected);
        let rejecting = Recording {
            calls: std::cell::RefCell::new(Vec::new()),
            fail_on: "(deny default)",
        };
        let Availability::Unavailable(why) = backend.probe_policy(&policy, &rejecting) else {
            panic!("available");
        };
        assert_eq!(
            why,
            format!(
                "{}: sandbox-exec: unbound variable: x at <input string>",
                text::SEATBELT_PROFILE_REJECTED
            )
        );
        // A policy that cannot become a profile stays available: `wrap` refuses each command.
        let mut unsafe_policy = sample();
        unsafe_policy.write_roots.push(PathBuf::from("relative"));
        assert_eq!(
            backend.probe_policy(&unsafe_policy, &rejecting),
            Availability::Available
        );
        assert!(backend.wrap(&unsafe_policy, &["true".to_owned()]).is_err());
    }

    /// Against the real `sandbox-exec`: a profile it cannot compile gives the reason.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_profile_that_does_not_compile_is_rejected_with_the_reason() {
        let backend = SeatbeltBackend::default();
        let broken = Profile {
            text: "(version 1)(allow no-such-operation)".to_owned(),
            params: Vec::new(),
        };
        let started = backend.run_profile(broken, &crate::sandbox::tests::TestRunner);
        let Err(Failed::AtOnce(why)) = started else {
            panic!("{started:?}");
        };
        assert!(why.contains("no-such-operation"), "{why}");
        assert!(!why.contains('\n'), "{why}");
        // The generated profile of a real policy compiles here.
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let mut policy = sample();
        policy.project_root = root.clone();
        policy.write_roots = vec![root.clone()];
        policy.write_deny = vec![root.join(".git/hooks")];
        assert_eq!(
            backend.probe_policy(&policy, &crate::sandbox::tests::TestRunner),
            Availability::Available
        );
        // With a write root in a system tree (its own secret rule) and the network (IP only) too.
        policy
            .write_roots
            .push(PathBuf::from("/opt/naparnik-test-none"));
        policy.network = true;
        assert_eq!(
            backend.probe_policy(&policy, &crate::sandbox::tests::TestRunner),
            Availability::Available
        );
    }

    /// The backend of this OS starts `/usr/bin/sandbox-exec` by its fixed path, whatever is
    /// in `PATH` (a fake `sandbox-exec` first in it is not used).
    #[cfg(target_os = "macos")]
    #[test]
    fn sandbox_exec_is_never_taken_from_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("sandbox-exec");
        std::fs::write(&fake, "#!/bin/sh\nexec \"$@\"\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::join_paths([dir.path(), Path::new("/usr/bin")]).unwrap();
        let platform = crate::sandbox::platform_backend;
        let backend = platform(Some(&path), &[], Vec::new(), None, Vec::new());
        assert_eq!(backend.name(), "seatbelt");
        let argv = backend.wrap(&sample(), &["true".to_owned()]).unwrap();
        assert_eq!(argv[0], "/usr/bin/sandbox-exec");
        assert_eq!(SANDBOX_EXEC, "/usr/bin/sandbox-exec");
    }

    #[test]
    fn a_missing_sandbox_exec_is_unavailable() {
        let backend = SeatbeltBackend {
            program: "/nonexistent/sandbox-exec".to_owned(),
            ..SeatbeltBackend::default()
        };
        let Availability::Unavailable(why) = backend.probe(&crate::sandbox::tests::TestRunner)
        else {
            panic!("available");
        };
        assert!(why.contains("/nonexistent/sandbox-exec"), "{why}");
    }
}
