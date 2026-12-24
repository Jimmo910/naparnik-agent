//! What a command sees of the host: an empty root with the places it needs, read-only,
//! instead of the whole file system. [`resolve`] finds the places before each command, [`narrow`]
//! puts them into the mounts, [`super::bwrap_args`] turns them into arguments.
//!
//! Shown, when they exist: the system ([`SYSTEM`], every `/lib*`), the tools of the home directory
//! ([`HOME_TOOLS`]) and those the environment names ([`TOOL_VARS`]), the user's skills
//! ([`HOME_SKILLS`], searched for secret names like `readable`), the directories of `PATH` (and
//! what is [`beside`] a `bin`), the program started by its path (an MCP server) and our own (the
//! second layer), the git directory of a worktree or a submodule ([`repo`]), `[sandbox] readable`
//! of the user ([`readable`]).
//! The write roots and the session's `/tmp` are mounted as before. A place behind a link is shown
//! where it really is, and the link is made too (`/bin` -> `usr/bin`). A link in a write root is not
//! followed ([`follow`]): a command could change it and so choose what the next one sees.
//!
//! Nothing here opens what is closed: a place inside a hidden one is left out, a hidden one inside
//! a shown place stays hidden. Secret names (`.env`, `*.key`) are looked for in the project, in
//! `readable` ([`searched`]) and in the directories of `PATH` ([`secrets`]: with their subdirectories
//! in the home, unless they are a known tool's), not in the directories of the system and the tools:
//! these hold hundreds of thousands of files, public certificates and keys of test suites among
//! them.

use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

use super::{BwrapMounts, PRIVATE_DIRS, hide, path_arg, push_unique, rename_guards};
use crate::permissions::is_secret_name;
use crate::sandbox::SandboxPolicy;

mod beside;
mod follow;
mod hint;
pub(in crate::sandbox) mod model_text;
mod repo;
mod secrets;
pub(in crate::sandbox) mod text;

use follow::real_path;
pub use hint::hidden_path;
pub(in crate::sandbox) use repo::{git_above, says_no_repository};

/// The system, besides every `/lib*`. `/etc/resolv.conf` is often a link into `/run`.
pub const SYSTEM: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/etc",
    "/etc/resolv.conf",
    "/opt",
    "/nix",
    "/gnu",
    "/snap",
    "/run/current-system",
    "/home/linuxbrew/.linuxbrew",
    // How many processors a build may use.
    "/sys/devices/system/cpu",
    "/sys/fs/cgroup",
    // Certificates, packages and gems of the distribution, the formats of TeX.
    "/var/lib/ca-certificates",
    "/var/lib/alternatives",
    "/var/lib/dpkg",
    "/var/lib/gems",
    "/var/lib/texmf",
];

/// Links of the root that lead to a directory mounted anyway, or to one worth no more than the
/// link.
const SYSTEM_LINKS: &[&str] = &["/tmp", "/var/tmp", "/var/run", "/var/lock"];

/// Tools, their caches and settings under the home directory.
pub const HOME_TOOLS: &[&str] = &[
    ".asdf",
    ".asdfrc",
    ".bun",
    ".bundle",
    ".cache",
    ".cargo",
    ".conda",
    ".config/fontconfig",
    ".config/git",
    ".config/go",
    ".config/mise",
    ".config/uv",
    ".config/yarn",
    ".deno",
    ".dotnet",
    ".gem",
    ".gitattributes",
    ".gitconfig",
    ".gitconfig.local",
    ".gitignore",
    ".gitignore_global",
    ".goenv",
    ".gradle",
    ".jenv",
    ".julia",
    ".juliaup",
    ".local/bin",
    ".local/lib",
    ".local/pipx",
    ".local/share/fnm",
    ".local/share/gem",
    ".local/share/mise",
    ".local/share/pipx",
    ".local/share/pnpm",
    ".local/share/uv",
    ".local/share/virtualenvs",
    ".m2",
    ".nodenv",
    ".npm",
    ".nuget/packages",
    ".nvm",
    ".opam",
    ".pixi",
    ".pnpm-store",
    ".pyenv",
    ".rbenv",
    ".rustup",
    ".rvm",
    ".sdkman",
    ".tool-versions",
    ".virtualenvs",
    ".volta",
    ".yarn",
    "anaconda3",
    "go/bin",
    "go/pkg",
    "miniconda3",
    "miniforge3",
];

/// The user's skills under the home directory: their texts send the model to scripts beside them.
const HOME_SKILLS: &str = ".agents/skills";

/// Closed inside [`HOME_TOOLS`], besides [`crate::sandbox::HOME_SECRETS`]: what browsers and
/// programs with an account keep there.
const HOME_CLOSED: &[&str] = &[
    ".bundle/config",
    ".cache/BraveSoftware",
    ".cache/chromium",
    ".cache/google-chrome",
    ".cache/huggingface/token",
    ".cache/huggingface/stored_tokens",
    ".cache/microsoft-edge",
    ".cache/mozilla",
    ".cache/thumbnails",
    // A channel address may hold a token.
    ".conda/.condarc",
    ".conda/condarc",
    ".config/git/credentials",
    ".dotnet/corefx/cryptography/x509stores",
    ".gem/credentials",
    ".julia/servers",
    ".local/share/gem/credentials",
    ".local/share/uv/credentials",
    ".m2/settings-security.xml",
    "anaconda3/.condarc",
    "anaconda3/condarc",
    "miniconda3/.condarc",
    "miniconda3/condarc",
    "miniforge3/.condarc",
    "miniforge3/condarc",
];

/// Closed in every directory of [`TOOL_VARS`]: what cargo keeps in `CARGO_HOME`.
const TOOL_CLOSED: &[&str] = &["credentials", "credentials.toml"];

/// What is shown of a `GOPATH`: its `src` holds the user's own projects.
const GO_SHOWN: &[&str] = &["bin", "pkg"];

/// Variables that name the directory of a tool installed elsewhere.
pub const TOOL_VARS: &[&str] = &[
    "CARGO_HOME",
    "RUSTUP_HOME",
    "GOPATH",
    "GOROOT",
    "GOMODCACHE",
    "NVM_DIR",
    "PYENV_ROOT",
    "SDKMAN_DIR",
    "VIRTUAL_ENV",
    "JAVA_HOME",
    "DOTNET_ROOT",
];

/// The directories the environment names by [`TOOL_VARS`] (`lookup` reads one variable).
pub fn tool_dirs(lookup: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let named = |name: &&str| {
        let value = lookup(name).unwrap_or_default();
        let dirs = std::env::split_paths(&value).filter(|dir| dir.is_absolute());
        if *name == "GOPATH" {
            dirs.flat_map(|dir| under(&dir, GO_SHOWN)).collect()
        } else {
            dirs.collect::<Vec<_>>()
        }
    };
    TOOL_VARS.iter().flat_map(named).collect()
}

/// The places of one command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct View {
    /// (target, link): links to make.
    pub links: Vec<(PathBuf, PathBuf)>,
    /// Directories that are there although nothing in them may be shown (the home directory).
    pub dirs: Vec<PathBuf>,
    /// Existing files and directories, bound read-only.
    pub shown: Vec<PathBuf>,
    /// Existing paths in them to hide, besides what the policy hides.
    pub closed: Vec<PathBuf>,
    /// Directories of `PATH` or of the user's skills left out: too many entries to look for secret
    /// names in.
    pub too_big: Vec<PathBuf>,
}

impl View {
    /// The whole file system.
    pub fn whole() -> Self {
        Self {
            shown: vec![PathBuf::from("/")],
            ..Self::default()
        }
    }

    pub fn is_whole(&self) -> bool {
        self.shown.iter().any(|path| path == Path::new("/"))
    }
}

/// What became of an entry of `[sandbox] readable`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readable {
    /// Shown at this canonical path.
    Shown(PathBuf),
    /// `/`, the home directory or one above it, written so: the view is wide again.
    Wide(PathBuf),
    Missing,
    /// A link on the way lies where commands may write.
    Linked,
    /// Inside a place that is always closed, or with a secret name.
    Closed,
    /// It only leads to `/` or to the home directory.
    LeadsWide,
    /// In the host's `/tmp` or `/var/tmp`: commands have their own.
    Private,
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn inside(path: &Path, places: &[PathBuf]) -> bool {
    places.iter().any(|place| path.starts_with(place))
}

fn in_private_tmp(path: &Path) -> bool {
    PRIVATE_DIRS.iter().any(|(_, dir)| path.starts_with(dir))
}

/// `path` is `/`, the home directory or one above it.
fn is_wide(path: &Path, home: Option<&Path>) -> bool {
    path.parent().is_none() || home.is_some_and(|home| home.starts_with(path))
}

/// `path` or a directory above it has a secret name.
fn has_secret_name(path: &Path) -> bool {
    path.components().any(|part| match part {
        Component::Normal(name) => is_secret_name(&name.to_string_lossy()),
        _ => false,
    })
}

/// `path` (canonical) lies in a place that is closed whatever is shown.
fn is_closed(policy: &SandboxPolicy, path: &Path) -> bool {
    let home = policy.home.as_deref().map(canonical);
    inside(path, &policy.read_deny)
        || home.is_some_and(|home| inside(path, &under(&home, HOME_CLOSED)))
}

/// The paths of `list` under `dir`.
fn under(dir: &Path, list: &[&str]) -> Vec<PathBuf> {
    list.iter().map(|rel| dir.join(rel)).collect()
}

/// What the entry `path` of [`SandboxPolicy::readable`] opens.
pub fn readable(policy: &SandboxPolicy, path: &Path) -> Readable {
    let Some(real) = real_path(path, &policy.write_roots) else {
        return if path.is_absolute() && path.exists() {
            Readable::Linked
        } else {
            Readable::Missing
        };
    };
    let home = policy.home.as_deref().map(canonical);
    if is_wide(&real, home.as_deref()) {
        let is_written = real == path || policy.home.as_deref() == Some(path);
        return if is_written {
            Readable::Wide(real)
        } else {
            Readable::LeadsWide
        };
    }
    if in_private_tmp(&real) {
        Readable::Private
    } else if is_closed(policy, &real) || has_secret_name(&real) {
        Readable::Closed
    } else {
        Readable::Shown(real)
    }
}

/// What the user must know about `[sandbox] readable`, a line for each entry, and about the
/// directories that `view` leaves out ([`View::too_big`]).
pub fn warnings(policy: &SandboxPolicy, view: &View) -> Vec<String> {
    let line = |path: &PathBuf| {
        let why = match readable(policy, path) {
            Readable::Shown(_) => return None,
            Readable::Wide(_) => text::READABLE_WIDE,
            Readable::Missing => text::READABLE_MISSING,
            Readable::Linked => text::READABLE_LINKED,
            Readable::Closed => text::READABLE_CLOSED,
            Readable::LeadsWide => text::READABLE_LEADS_WIDE,
            Readable::Private => text::READABLE_PRIVATE,
        };
        Some(text::readable_entry(path, why))
    };
    let left_out = view.too_big.iter().filter(|dir| !inside(dir, &view.shown));
    let left_out = left_out.map(|dir| text::too_big(dir, secrets::MAX_ENTRIES));
    let readable = policy.readable.iter().filter_map(line);
    readable.chain(left_out).collect()
}

/// The directories of `[sandbox] readable` whose secret names are looked for: not the wide ones
/// (the warning says so), nor one inside the project or another of them.
pub(in crate::sandbox) fn searched(policy: &SandboxPolicy) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for path in &policy.readable {
        if let Readable::Shown(real) = readable(policy, path)
            && policy.project_of(&real).is_none()
        {
            push_unique(&mut dirs, real);
        }
    }
    let all = dirs.clone();
    dirs.retain(|dir| {
        !all.iter()
            .any(|other| other != dir && dir.starts_with(other))
    });
    dirs
}

/// Collects the places of a [`View`].
struct Places<'a> {
    policy: &'a SandboxPolicy,
    /// Canonical.
    home: Option<PathBuf>,
    view: View,
}

impl Places<'_> {
    /// Shows `path` at its canonical path `real`, with a link when they differ. A path bwrap cannot
    /// be given is left out: it would refuse every command.
    fn show(&mut self, path: &Path, real: PathBuf) {
        if path_arg(&real).is_err() {
            return;
        }
        self.link(path, &real);
        push_unique(&mut self.view.shown, real);
    }

    /// The link from `path` to `real`, spelled as on the host where that leads there directly.
    fn link(&mut self, path: &Path, real: &Path) {
        if path == real {
            return;
        }
        let spelled = fs::read_link(path).ok().filter(|target| {
            path.parent()
                .is_some_and(|parent| parent.join(target) == real)
        });
        let target = spelled.unwrap_or_else(|| real.to_path_buf());
        self.view.links.push((target, path.to_path_buf()));
    }

    /// The real path of `path` when it may be shown: it exists, no command chose it, it is not
    /// closed and does not hold the home directory.
    fn allowed(&self, path: &Path) -> Option<PathBuf> {
        let real = real_path(path, &self.policy.write_roots)?;
        let is_shut = is_wide(&real, self.home.as_deref()) || is_closed(self.policy, &real);
        (!is_shut).then_some(real)
    }

    fn add(&mut self, path: &Path) {
        if let Some(real) = self.allowed(path) {
            self.show(path, real);
        }
    }

    /// A directory the environment names by one of [`TOOL_VARS`].
    fn add_tool(&mut self, dir: &Path) {
        if !in_private_tmp(dir) && !has_secret_name(dir) {
            self.add(dir);
            self.view.closed.extend(under(dir, TOOL_CLOSED));
        }
    }

    fn system(&mut self) {
        let libs = fs::read_dir("/").into_iter().flatten().flatten();
        let libs = libs.filter(|entry| entry.file_name().as_encoded_bytes().starts_with(b"lib"));
        let libs = libs.map(|entry| entry.path());
        for path in SYSTEM.iter().map(PathBuf::from).chain(libs) {
            if let Ok(real) = fs::canonicalize(&path)
                && real.parent().is_some()
                && !is_closed(self.policy, &real)
            {
                self.show(&path, real);
            }
        }
        for path in SYSTEM_LINKS.iter().map(Path::new) {
            if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()) {
                self.link(path, &canonical(path));
            }
        }
    }

    fn home_tools(&mut self) {
        let Some(home) = self.home.clone().filter(|home| home.parent().is_some()) else {
            return;
        };
        let policy = self.policy;
        if let Some(given) = &policy.home {
            self.link(given, &home);
        }
        for path in under(&home, HOME_TOOLS) {
            self.add(&path);
        }
        let skills = home.join(HOME_SKILLS);
        if let Some(real) = self.allowed(&skills) {
            self.show_searched(&skills, &real, true);
        }
        self.view.closed.extend(under(&home, HOME_CLOSED));
        self.view.dirs.push(home);
    }

    /// Shows `dir`, really at `real`, but for the secret names in it ([`secrets::in_dir`]); `false`:
    /// too much to look through, it is left out.
    fn show_searched(&mut self, dir: &Path, real: &Path, is_deep: bool) -> bool {
        let Some(secrets) = secrets::in_dir(real, is_deep, secrets::MAX_ENTRIES) else {
            push_unique(&mut self.view.too_big, real.to_path_buf());
            return false;
        };
        self.view.closed.extend(secrets);
        self.show(dir, real.to_path_buf());
        true
    }

    /// A directory of programs, and what is [`beside`] it when it is the `bin` of an installation
    /// of its own (not `~/bin`, not `~/.local/bin`).
    fn add_bin(&mut self, dir: &Path) {
        if !dir.is_absolute() || is_windows_drive(dir) {
            return;
        }
        let Some(real) = self.allowed(dir) else {
            return;
        };
        if in_private_tmp(&real) || has_secret_name(&real) {
            return;
        }
        if real.starts_with("/usr") {
            self.show(dir, real);
            return;
        }
        if !self.show_searched(dir, &real, self.is_users(&real)) {
            return;
        }
        let Some(base) = real.parent().filter(|_| real.ends_with("bin")) else {
            return;
        };
        if !is_wide(base, self.home.as_deref()) && !base.ends_with(".local") {
            for path in beside::paths(&real, base, self.home.as_deref()) {
                self.add(&path);
            }
        }
    }

    /// `real` lies in the home directory, but neither in a place shown already (the known tools and
    /// what was searched before) nor in a write root (the project is searched anyway).
    fn is_users(&self, real: &Path) -> bool {
        let home = self.home.as_deref();
        home.is_some_and(|home| real.starts_with(home))
            && !inside(real, &self.view.shown)
            && !inside(real, &self.policy.write_roots)
    }

    /// The program of a command, when it is named by its path.
    fn add_program(&mut self, program: &Path) {
        if !program.is_absolute() || in_private_tmp(program) || has_secret_name(program) {
            return;
        }
        self.add(program);
        let real = real_path(program, &self.policy.write_roots);
        for path in std::iter::once(program).chain(real.as_deref()) {
            if let Some(dir) = path.parent() {
                self.add_bin(dir);
            }
        }
    }
}

/// `/mnt/c/...`: a drive of Windows under WSL. Its programs do not start in the sandbox, and its
/// directories in `PATH` are slow to read.
fn is_windows_drive(dir: &Path) -> bool {
    let mut parts = dir.strip_prefix("/mnt").into_iter().flat_map(Path::iter);
    parts.next().is_some_and(|name| name.len() == 1)
}

/// The places for `policy` now: `path_dirs` are the directories of `PATH`, `own` is our program,
/// `program` the one to start.
pub fn resolve(
    policy: &SandboxPolicy,
    path_dirs: &[PathBuf],
    own: Option<&Path>,
    program: Option<&Path>,
) -> View {
    let mut places = Places {
        policy,
        home: policy.home.as_deref().map(canonical),
        view: View::default(),
    };
    places.system();
    places.home_tools();
    for dir in &policy.tool_dirs {
        places.add_tool(dir);
    }
    for dir in path_dirs {
        places.add_bin(dir);
    }
    if let Some(own) = own {
        places.add(own);
    }
    if let Some(program) = program {
        places.add_program(program);
    }
    for git in policy
        .project_roots()
        .filter_map(|root| repo::git_dir(root))
    {
        places.add(&git);
    }
    for path in &policy.readable {
        if let Readable::Shown(real) | Readable::Wide(real) = readable(policy, path) {
            places.show(path, real);
        }
    }
    places.view
}

/// Puts `view` into `mounts` (complete but for the view) and drops what has no place in it: mounting
/// over a path that is not shown would make it appear.
pub fn narrow(mounts: &mut BwrapMounts, mut view: View) {
    for path in std::mem::take(&mut view.closed) {
        if let Ok(path) = fs::canonicalize(path) {
            hide(mounts, path);
        }
    }
    let all = view.shown.clone();
    view.shown.retain(|path| {
        !all.iter()
            .any(|other| other != path && path.starts_with(other))
            && !inside(path, &mounts.write_roots)
            && !inside(path, &mounts.hidden_dirs)
            && !mounts.hidden_files.contains(path)
    });
    let mut places = view.shown.clone();
    places.extend(mounts.write_roots.iter().cloned());
    places.extend(mounts.private_tmp.iter().map(|(_, dest)| dest.clone()));
    mounts.read_only.retain(|path| inside(path, &places));
    mounts.hidden_files.retain(|path| inside(path, &places));
    // One around a write root closes that too, as it always did.
    let roots = &mounts.write_roots;
    mounts
        .hidden_dirs
        .retain(|path| inside(path, &places) || roots.iter().any(|root| root.starts_with(path)));
    view.dirs.retain(|path| !inside(path, &places));
    places.extend(["/dev", "/proc"].map(PathBuf::from));
    view.links = links(std::mem::take(&mut view.links), &places);
    mounts.view = view;
    mounts.guards = rename_guards(mounts);
}

/// The links to make: parents first, none twice, none where a mount or another link leads already.
fn links(mut all: Vec<(PathBuf, PathBuf)>, places: &[PathBuf]) -> Vec<(PathBuf, PathBuf)> {
    all.sort_by_key(|(_, link)| link.components().count());
    let mut out: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (target, link) in all {
        let is_there = inside(&link, places) || out.iter().any(|(_, made)| link.starts_with(made));
        if !is_there && path_arg(&link).is_ok() && target.to_str().is_some() {
            out.push((target, link));
        }
    }
    out
}

/// The places as the user reads them: the home directory as `~`.
pub fn shown_as(path: &Path, home: Option<&Path>) -> String {
    let home = home.map(canonical);
    match home.and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests;
