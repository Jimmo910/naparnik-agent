//! The sandbox policy as plain data, the same on every OS: what a command may not read, where it
//! may write, whether it has the network. Backends turn it into their own form.

use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{Dirs, PROJECT_DIR, PROJECT_SETTINGS, SandboxSettings, expand_home};
use crate::permissions::{SECRET_NAMES, SecretName, is_secret_name};

use super::{SandboxError, windows};

/// Files and directories under the home directory that hold credentials of other programs (and
/// shell histories, which often hold them too); commands never read or write them.
pub const HOME_SECRETS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".config/gcloud",
    ".kube",
    ".docker/config.json",
    ".netrc",
    ".npmrc",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".git-credentials",
    ".config/gh",
    ".pypirc",
    ".pgpass",
    ".vault-token",
    ".azure",
    ".terraform.d",
    ".m2/settings.xml",
    ".gradle/gradle.properties",
    ".codex",
    ".claude",
    ".config/naparnik",
    ".zsh_history",
    ".bash_history",
    "Library/Keychains",
    ".password-store",
    ".config/op",
    // Browser profiles (saved passwords, cookies). Chrome: chromium.googlesource.com,
    // chromium/src, docs/user_data_dir.md.
    "Library/Application Support/Google/Chrome",
    ".config/google-chrome",
    // Edge: learn.microsoft.com/en-us/microsoft-edge/web-ai/devtools-mcp-server
    // ("User data directory for each Edge channel").
    "Library/Application Support/Microsoft Edge",
    ".config/microsoft-edge",
    // Firefox: support.mozilla.org/kb/profiles-where-firefox-stores-user-data; new Linux
    // profiles since Firefox 147 are under $XDG_CONFIG_HOME/mozilla (its release notes). The
    // Snap and Flatpak packages keep their own home (snapcraft.io/docs/data-locations,
    // docs.flatpak.org/en/latest/conventions.html).
    "Library/Application Support/Firefox",
    ".mozilla/firefox",
    ".config/mozilla/firefox",
    "snap/firefox/common",
    ".var/app/org.mozilla.firefox",
];

/// What Windows programs keep credentials in under `%APPDATA%`, besides the [`HOME_SECRETS`]
/// (AWS, Azure, Docker, npm and git's main files are under the profile on Windows too).
pub const APPDATA_SECRETS: &[&str] = &[
    // cloud.google.com/sdk/docs/configurations.
    "gcloud",
    // cli.github.com/manual/gh_help_environment (GH_CONFIG_DIR).
    "GitHub CLI",
    // learn.microsoft.com, about_PSReadLine ("Command History").
    "Microsoft/Windows/PowerShell/PSReadLine",
    // DPAPI keys and saved credentials: learn.microsoft.com/en-us/fslogix/concepts-container-types
    // (the redirected Protect and Credentials folders).
    "Microsoft/Protect",
    "Microsoft/Credentials",
    // Private keys: learn.microsoft.com/en-us/windows/win32/seccng/key-storage-and-retrieval.
    "Microsoft/Crypto",
    // Credential Manager's vault (learn.microsoft.com, "Cached and Stored Credentials": the
    // Credential Locker, formerly Windows Vault; the page does not name the folder).
    "Microsoft/Vault",
    // The global npmrc, under the prefix %AppData%/npm: docs.npmjs.com, "folders" and "npmrc".
    "npm/etc/npmrc",
    // pip.pypa.io/en/stable/topics/configuration.
    "pip/pip.ini",
    // learn.microsoft.com/en-us/nuget/consume-packages/configuring-nuget-behavior.
    "NuGet/NuGet.Config",
    "NuGet/config",
    // Firefox (support.mozilla.org, as above).
    "Mozilla/Firefox",
];

/// The same under `%LOCALAPPDATA%`.
pub const LOCALAPPDATA_SECRETS: &[&str] = &[
    // As under %APPDATA% (the FSLogix page lists the local Credentials folder too).
    "Microsoft/Credentials",
    "Microsoft/Vault",
    // Chrome and Edge profiles (the pages named at [`HOME_SECRETS`]).
    "Google/Chrome/User Data",
    "Microsoft/Edge/User Data",
    // The AWS SDK store: docs.aws.amazon.com/powershell, "Using AWS Credentials".
    "AWSToolkit/RegisteredAccounts.json",
    // The MSAL token cache of Azure tools: github.com/microsoft/artifacts-credprovider, README.
    ".IdentityService",
];

/// Under `%USERPROFILE%`, the places only Windows adds to the [`HOME_SECRETS`].
pub const WINDOWS_PROFILE_SECRETS: &[&str] = &[
    // git-credential-store's second file (git-scm.com/docs/git-credential-store).
    ".config/git/credentials",
    // pip's legacy per-user file (pip.pypa.io, as above).
    "pip/pip.ini",
];

/// The directories of a Windows profile (`%USERPROFILE%`, `%APPDATA%`, `%LOCALAPPDATA%`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsDirs {
    pub profile: PathBuf,
    pub appdata: PathBuf,
    pub local_appdata: PathBuf,
}

impl WindowsDirs {
    /// The secret places of Windows programs under these directories: what the path guard denies
    /// besides [`protected_with_home_secrets`]. The command sandbox of Windows hides nothing.
    pub fn secrets(&self) -> Vec<PathBuf> {
        [
            (&self.profile, WINDOWS_PROFILE_SECRETS),
            (&self.appdata, APPDATA_SECRETS),
            (&self.local_appdata, LOCALAPPDATA_SECRETS),
        ]
        .into_iter()
        .flat_map(|(base, list)| list.iter().map(move |rel| base.join(rel)))
        .collect()
    }
}

/// Files and directories under the home directory that decide what runs later outside the
/// sandbox (shell profiles, autostart, git settings, the user's program directories): commands
/// may not write them even when a write root contains them (a project root at or above the home
/// directory or at `~/.config`, `[sandbox] writable = ["~"]` or `["~/.cargo"]`). The program's
/// own config and data directories are denied through [`SandboxPolicy::read_deny`].
pub const HOME_WRITE_DENY: &[&str] = &[
    ".zshrc",
    ".zprofile",
    ".zshenv",
    ".bashrc",
    ".bash_profile",
    ".profile",
    ".config/fish",
    "Library/LaunchAgents",
    ".config/autostart",
    ".config/systemd",
    ".gitconfig",
    ".config/git",
    ".ssh",
    "bin",
    ".local/bin",
    ".cargo/bin",
    // More startup files, cargo's config (`build.rustc-wrapper` runs a program),
    // the Python user site (`.pth` files and `usercustomize` run at every start of Python:
    // `~/Library/Python/X.Y/...` on macOS, `~/.local/lib/pythonX.Y/...` on Linux) and the
    // startup files of editors and tmux.
    ".bash_login",
    ".bash_logout",
    ".zlogin",
    ".zlogout",
    ".cargo/config.toml",
    ".cargo/config",
    ".gitconfig.local",
    "Library/Python",
    ".local/lib",
    ".vimrc",
    ".vim",
    ".config/nvim",
    ".emacs",
    ".emacs.el",
    ".emacs.d",
    ".config/emacs",
    ".tmux.conf",
    ".config/tmux",
];

/// Paths under the project root commands may not write to although the root is writable (they
/// change what the program itself runs through the project settings). Git metadata has its own rules
/// for every repository under the write roots ([`super::git`]).
pub const PROJECT_WRITE_DENY: &[&str] = &[PROJECT_DIR, PROJECT_SETTINGS];

/// Variables a sandboxed command does not inherit (sockets of agents, buses and displays outside
/// the sandbox; well-known tokens), unless named in `[sandbox] env_pass`.
pub const HIDDEN_ENV: &[&str] = &[
    // Database credentials and application secrets by their usual names.
    "DATABASE_URL",
    "MYSQL_PWD",
    "PGPASSWORD",
    "SECRET_KEY_BASE",
    "DBUS_SESSION_BUS_ADDRESS",
    "SSH_AUTH_SOCK",
    "GPG_AGENT_INFO",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "DOCKER_HOST",
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "NPM_TOKEN",
    "TMUX",
    "TMUX_TMPDIR",
    "STY",
    "SCREENDIR",
    "KITTY_LISTEN_ON",
    "NVIM",
    "NVIM_LISTEN_ADDRESS",
    "EMACS_SERVER_FILE",
];

/// Name endings of variables a sandboxed command does not inherit (credentials by convention).
pub const HIDDEN_ENV_SUFFIXES: &[&str] = &[
    "_TOKEN",
    "_SECRET",
    "_SECRET_KEY",
    "_PASSWORD",
    "_PASSWD",
    "_API_KEY",
    "_ACCESS_KEY",
];

/// Name beginnings of variables a sandboxed command does not inherit.
pub const HIDDEN_ENV_PREFIXES: &[&str] = &["AWS_"];

/// `files` (the key file and `api_key_file`) and the [`HOME_SECRETS`] under `home`: what the file
/// tools' path guard denies like secrets ([`crate::permissions::PermissionPolicy::new`]). It is
/// the same list the sandbox hides from commands, so with a project root at or above the home
/// directory `read_file`, `grep` and `glob` do not read `~/.ssh/config` either.
pub fn protected_with_home_secrets(files: &[PathBuf], home: Option<&Path>) -> Vec<PathBuf> {
    let mut out = files.to_vec();
    if let Some(home) = home {
        out.extend(HOME_SECRETS.iter().map(|rel| home.join(rel)));
    }
    out
}

/// `name` is one of [`HIDDEN_ENV`] or has a prefix of [`HIDDEN_ENV_PREFIXES`] or an ending of
/// [`HIDDEN_ENV_SUFFIXES`]; ASCII case ignored (`github_token` too).
pub fn is_hidden_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    HIDDEN_ENV.contains(&upper.as_str())
        || HIDDEN_ENV_PREFIXES.iter().any(|p| upper.starts_with(p))
        || HIDDEN_ENV_SUFFIXES.iter().any(|s| upper.ends_with(s))
}

/// Everything a backend needs. Paths are absolute and canonical where they exist (macOS:
/// `/private/var/...`), as they were when the policy was built; a path that does not exist yet
/// is kept as given.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// The project root (canonical).
    pub project_root: PathBuf,
    /// The home directory as given: programs find it by this path.
    pub home: Option<PathBuf>,
    /// `[sandbox] readable` of the user file with `~` expanded, not canonical: more places a command
    /// sees where the view is narrow ([`super::bwrap::view`]).
    pub readable: Vec<PathBuf>,
    /// Directories of tools the environment names ([`super::bwrap::view::TOOL_VARS`]), seen too.
    pub tool_dirs: Vec<PathBuf>,
    /// Directories the user added to the project for this session (canonical, from
    /// [`crate::permissions::PermissionPolicy::add_root`]): write roots with the rules of the
    /// project (secrets, settings, git).
    pub extra_roots: Vec<PathBuf>,
    /// Secret file names denied for reading anywhere under the project root, also through
    /// symlinks: the same forms the file tools deny ([`crate::permissions::SECRET_NAMES`]). A
    /// backend that can match names (Seatbelt: `regex`) uses them directly; one that needs
    /// concrete paths (bwrap) calls [`SandboxPolicy::project_secrets`] at spawn time.
    pub secret_names: &'static [SecretName],
    /// Files and directories denied for reading (and writing), in this order: the
    /// [`HOME_SECRETS`] under the home directory, the program's config and data directories, the
    /// protected files (the key file and `api_key_file`). They may not exist.
    pub read_deny: Vec<PathBuf>,
    /// Directories commands may write to: the project root, the system temp directory, then
    /// `[sandbox] writable` of the user file with `~` expanded.
    pub write_roots: Vec<PathBuf>,
    /// The system temp directory among them. Empty in a default policy.
    pub temp_dir: PathBuf,
    /// Paths inside the write roots that stay read-only ([`PROJECT_WRITE_DENY`] under the project
    /// root). They may not exist.
    pub write_deny: Vec<PathBuf>,
    /// Directories outside the write roots whose contents a command must not remove or rename: the
    /// program's config and data directories, and the original of the copy a code agent works in.
    /// Only the Windows sandbox needs them ([`super::windows::Plan::kept`]): in the others a path
    /// that is not writable cannot be removed either. They may not exist.
    pub delete_deny: Vec<PathBuf>,
    /// The places searched for repositories whose `.git`, with the directories it leads to
    /// (`gitdir:`, `commondir`), is protected by a backend that needs concrete paths (bwrap,
    /// [`super::git::git_entries`]): the project root, the `[sandbox] writable` directories and
    /// those added to the project, of the system temp directory only what
    /// [`SandboxPolicy::search_git_in`] names. On Windows they are the write roots
    /// ([`windows::plan`]). Empty: no git rules there (a default policy).
    pub git_roots: Vec<PathBuf>,
    /// `.git` entries outside [`SandboxPolicy::git_roots`]: the directories they lead to are
    /// protected like those of the entries found there ([`super::git::linked_dirs`]). They may not
    /// exist.
    pub linked_git: Vec<PathBuf>,
    /// `[sandbox] writable` directories left out of the write roots, each with where it led when the
    /// policy was built ([`windows::leads_out_of`]; only for the Windows sandbox).
    pub led_out: Vec<(PathBuf, PathBuf)>,
    /// The [`HOME_WRITE_DENY`] entries a write root contains ([`home_write_deny`]), each as it
    /// is under the home directory and, when it is a symlink, also its target. Empty in the
    /// usual case of a project below the home directory that holds none of them. They may not
    /// exist.
    pub home_write_deny: Vec<PathBuf>,
    /// Paths as given, not canonical: the program's config and data directories, the protected
    /// files, and the [`HOME_SECRETS`] and [`HOME_WRITE_DENY`] entries under the home directory;
    /// the names the next start of the program (or the user's shell and tools) reads them by.
    /// bwrap protects a path at its canonical target only, so it refuses commands while a
    /// symlink inside a write root lies on the way to one of them (`~/.config` a link into a
    /// dotfiles directory could be replaced by a directory of the command's own).
    pub symlink_free: Vec<PathBuf>,
    /// The program's data directory (canonical; hidden from commands through
    /// [`SandboxPolicy::read_deny`]): bwrap makes the session's private `/tmp` in it (never
    /// inside a write root). Empty in a default policy: bwrap then refuses commands.
    pub data_dir: PathBuf,
    /// Commands may use the network.
    pub network: bool,
    /// The user switched the Windows sandbox on (`[sandbox] windows`, [`super::windows`]).
    pub windows: bool,
    /// Variables let through although [`is_hidden_env`] matches them (`[sandbox] env_pass` of
    /// the user file), exact names.
    pub env_pass: Vec<String>,
}

/// What [`SandboxPolicy::build`] reads.
#[derive(Debug, Clone, Copy)]
pub struct PolicyInputs<'a> {
    pub project_root: &'a Path,
    /// The home directory; `None`: no home secrets and `~` in `writable` is skipped.
    pub home: Option<&'a Path>,
    /// The program's own directories (both denied for reading).
    pub dirs: &'a Dirs,
    /// The key file and `api_key_file` (as for [`crate::permissions::PermissionPolicy::new`]).
    pub protected_files: &'a [PathBuf],
    /// The system temp directory (`std::env::temp_dir()` for real runs).
    pub temp_dir: &'a Path,
    pub settings: &'a SandboxSettings,
}

/// Bounds of [`SandboxPolicy::project_secrets`]: past either the sandbox is refused rather than
/// started with secrets left readable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanLimits {
    /// Directory entries looked at, at most.
    pub max_entries: usize,
    /// Secret paths found, at most.
    pub max_found: usize,
}

impl Default for ScanLimits {
    fn default() -> Self {
        Self {
            max_entries: 300_000,
            max_found: 1_000,
        }
    }
}

/// `path` canonicalised when it exists, otherwise as it is.
fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn push_unique(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.contains(&path) {
        list.push(path);
    }
}

/// The [`HOME_WRITE_DENY`] entries under `home` (canonical) that one of `write_roots` contains
/// (not only when a write root holds the whole home; `writable = ["~/.cargo"]` holds
/// `~/.cargo/bin`, a project at `~/.config` holds `~/.config/fish`): each path as it is and,
/// when it resolves elsewhere (a symlink into a dotfiles repository), its target too, so neither
/// the link nor the file it points to can be changed. An entry counts when a write root contains
/// the path or its target.
pub fn home_write_deny(home: &Path, write_roots: &[PathBuf]) -> Vec<PathBuf> {
    let writable = |path: &Path| write_roots.iter().any(|root| path.starts_with(root));
    let mut out = Vec::new();
    for rel in HOME_WRITE_DENY {
        let path = home.join(rel);
        let target = canonical(&path);
        if writable(&path) || writable(&target) {
            push_unique(&mut out, path);
            push_unique(&mut out, target);
        }
    }
    out
}

/// The `[sandbox] writable` directories (canonical), and those the Windows sandbox does not open
/// ([`SandboxPolicy::led_out`]).
fn writable(
    inputs: &PolicyInputs<'_>,
    project_root: &Path,
) -> (Vec<PathBuf>, Vec<(PathBuf, PathBuf)>) {
    let on_windows = cfg!(windows) && inputs.settings.windows;
    let (mut open, mut led_out) = (Vec::new(), Vec::new());
    let paths = inputs.settings.writable.iter();
    let paths: Vec<PathBuf> = paths
        .filter_map(|path| expand_home(path, inputs.home))
        .collect();
    let mut roots = vec![project_root.to_path_buf()];
    roots.extend(paths.iter().cloned());
    for path in paths {
        let target = on_windows.then(|| windows::leads_out_of(&roots, &path));
        match target.flatten() {
            Some(target) => led_out.push((path, target)),
            None => open.push(canonical(&path)),
        }
    }
    (open, led_out)
}

/// `root` (a project root) is the home directory or one of its parents: the whole home is
/// writable for commands but for the [`HOME_WRITE_DENY`] entries (the session warns about it).
pub fn root_covers_home(root: &Path, home: &Path) -> bool {
    canonical(home).starts_with(canonical(root))
}

/// The state of [`SandboxPolicy::secrets_and_sockets`].
#[derive(Default)]
struct Walk {
    /// Directories still to enter.
    stack: Vec<PathBuf>,
    /// Entries looked at.
    seen: usize,
    secrets: Vec<PathBuf>,
    sockets: Vec<PathBuf>,
}

impl Walk {
    /// Adds `secret`, once; `Err` past [`ScanLimits::max_found`].
    fn keep_secret(
        &mut self,
        secret: Option<PathBuf>,
        limits: ScanLimits,
    ) -> Result<(), SandboxError> {
        let Some(secret) = secret.filter(|path| !self.secrets.contains(path)) else {
            return Ok(());
        };
        if self.secrets.len() == limits.max_found {
            return Err(SandboxError::TooManySecrets {
                limit: limits.max_found,
            });
        }
        self.secrets.push(secret);
        Ok(())
    }
}

impl SandboxPolicy {
    /// The policy of a session.
    pub fn build(inputs: PolicyInputs<'_>) -> Self {
        let project_root = canonical(inputs.project_root);
        let home = inputs.home.map(canonical);
        let mut read_deny = Vec::new();
        if let Some(home) = &home {
            for rel in HOME_SECRETS {
                push_unique(&mut read_deny, canonical(&home.join(rel)));
            }
        }
        for path in [&inputs.dirs.config, &inputs.dirs.data]
            .into_iter()
            .chain(inputs.protected_files)
        {
            push_unique(&mut read_deny, canonical(path));
        }
        let delete_deny = vec![canonical(&inputs.dirs.config), canonical(&inputs.dirs.data)];
        let mut write_roots = vec![project_root.clone()];
        push_unique(&mut write_roots, canonical(inputs.temp_dir));
        let mut git_roots = vec![project_root.clone()];
        let (writable, led_out) = writable(&inputs, &project_root);
        for path in writable {
            push_unique(&mut write_roots, path.clone());
            push_unique(&mut git_roots, path);
        }
        let readable = inputs.settings.readable.iter();
        let readable = readable.filter_map(|path| expand_home(path, inputs.home));
        let write_deny = PROJECT_WRITE_DENY
            .iter()
            .map(|rel| project_root.join(rel))
            .collect();
        let home_write_deny = home
            .as_deref()
            .map(|home| home_write_deny(home, &write_roots))
            .unwrap_or_default();
        let mut symlink_free = vec![inputs.dirs.config.clone(), inputs.dirs.data.clone()];
        symlink_free.extend(inputs.protected_files.iter().cloned());
        if let Some(home) = &home {
            let home_entries = HOME_SECRETS.iter().chain(HOME_WRITE_DENY);
            symlink_free.extend(home_entries.map(|rel| home.join(rel)));
        }
        Self {
            project_root,
            home: inputs.home.map(Path::to_path_buf),
            readable: readable.collect(),
            tool_dirs: Vec::new(),
            extra_roots: Vec::new(),
            secret_names: SECRET_NAMES,
            read_deny,
            write_roots,
            temp_dir: canonical(inputs.temp_dir),
            write_deny,
            delete_deny,
            git_roots,
            linked_git: Vec::new(),
            led_out,
            home_write_deny,
            symlink_free,
            data_dir: canonical(&inputs.dirs.data),
            network: inputs.settings.network,
            windows: inputs.settings.windows,
            env_pass: inputs.settings.env_pass.clone(),
        }
    }

    /// Adds a directory of the user's choice to the project ([`SandboxPolicy::extra_roots`]).
    pub fn add_root(&mut self, dir: &Path, home: Option<&Path>) {
        push_unique(&mut self.extra_roots, dir.to_path_buf());
        push_unique(&mut self.write_roots, dir.to_path_buf());
        push_unique(&mut self.git_roots, dir.to_path_buf());
        for rel in PROJECT_WRITE_DENY {
            push_unique(&mut self.write_deny, dir.join(rel));
        }
        if let Some(home) = home {
            self.home_write_deny = home_write_deny(&canonical(home), &self.write_roots);
        }
    }

    /// Repositories in `dir`, a directory these commands get no rights to (one the session has added,
    /// for a code agent), are searched for where the commands may write anyway: the part of `dir` in
    /// the system temp directory joins [`SandboxPolicy::git_roots`]. The `.git` of a `dir` outside it
    /// may lead there (a worktree): it joins [`SandboxPolicy::linked_git`]. Nothing else changes. The
    /// other write roots are git roots already. There is no such part on Windows (there the git roots
    /// are what commands may write to, [`windows::plan`]) and where commands get a temp directory of
    /// their own ([`super::bwrap::PRIVATE_DIRS`]).
    pub fn search_git_in(&mut self, dir: &Path) {
        let temp = &self.temp_dir;
        let is_private = |(_, dest): &(&str, &str)| temp == Path::new(dest);
        if cfg!(windows)
            || !self.write_roots.contains(temp)
            || super::bwrap::PRIVATE_DIRS.iter().any(is_private)
        {
            return;
        }
        let dir = canonical(dir);
        if dir.starts_with(temp) {
            push_unique(&mut self.git_roots, dir);
            return;
        }
        if temp.starts_with(&dir) {
            push_unique(&mut self.git_roots, temp.clone());
        }
        push_unique(&mut self.linked_git, dir.join(super::git::GIT_DIR));
    }

    /// Commands see `dir` too, the user's choice in another setting than `readable`: not when it is
    /// closed, the home directory or one above it.
    pub fn show_dir(&mut self, dir: PathBuf) {
        use super::bwrap::view::{Readable, readable};
        if matches!(readable(self, &dir), Readable::Shown(_)) {
            push_unique(&mut self.readable, dir);
        }
    }

    /// The project root and the directories added to it.
    pub(super) fn project_roots(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.project_root).chain(&self.extra_roots)
    }

    /// The nearest of the project root and the added directories that contains `path`.
    pub(super) fn project_of(&self, path: &Path) -> Option<&PathBuf> {
        self.project_roots()
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count())
    }

    /// The project lies inside [`SandboxPolicy::data_dir`] (the copy a code agent works in): a
    /// backend hides that directory around the project.
    pub fn project_in_data_dir(&self) -> bool {
        self.project_root != self.data_dir
            && self.data_dir.is_absolute()
            && self.project_root.starts_with(&self.data_dir)
    }

    /// `path` is a write-deny path of the project with a link on the way or in its place. Nothing
    /// is applied from settings behind a link, so there is nothing to protect, and no command is
    /// refused because of it.
    pub(super) fn is_linked_setting(&self, path: &Path) -> bool {
        self.project_of(path).is_some()
            && self.write_deny.iter().any(|deny| deny == path)
            && super::bwrap::symlink_on_the_way(path, &self.write_roots).is_some()
    }

    /// `Err` when a write root is the root of the file system (the project root `/` or
    /// `[sandbox] writable = ["/"]`): commands could write everywhere, and bwrap's recursive
    /// bind of `/` would bring back the host's `/proc` and `/dev` over the sandbox's own. Both
    /// backends refuse every command then.
    pub fn refuse_root_write_root(&self) -> Result<(), SandboxError> {
        let is_root = |root: &PathBuf| root.has_root() && root.parent().is_none();
        if self.write_roots.iter().any(is_root) {
            return Err(SandboxError::RootWriteRoot);
        }
        Ok(())
    }

    /// A sandboxed command does not inherit the variable `name` ([`is_hidden_env`], not in
    /// [`SandboxPolicy::env_pass`]). The program's own key variables
    /// ([`crate::tool::SCRUBBED_ENV`]) are removed from every command anyway.
    pub fn hides_env(&self, name: &str) -> bool {
        is_hidden_env(name) && !self.env_pass.iter().any(|pass| pass == name)
    }

    /// The existing secret files and directories of the project, of the directories added to it and
    /// of those the user made readable ([`super::bwrap::view::searched`]), for a backend that
    /// needs concrete paths (bwrap): every entry whose name is a secret name, and the target of
    /// every symlink whose own name or whose target's name is one (canonical, when it exists and
    /// is not already under [`SandboxPolicy::read_deny`]). Unlike the file tools' walk,
    /// `.gitignore` is not honoured (secrets are usually ignored files) and `.git` is walked
    /// too; symlinks are not followed. A directory with a secret name is listed whole and not
    /// entered. Sorted, without duplicates.
    ///
    /// Past [`ScanLimits`] the result is an error: the caller refuses the sandbox rather than
    /// run the command with secrets left readable.
    pub fn project_secrets(&self, limits: ScanLimits) -> Result<Vec<PathBuf>, SandboxError> {
        self.secrets_and_sockets(limits).map(|(secrets, _)| secrets)
    }

    /// [`Self::project_secrets`] and, from the same walk, the socket files it met (those bwrap can
    /// mask: [`super::bwrap::masks::note_socket`]).
    pub(super) fn secrets_and_sockets(
        &self,
        limits: ScanLimits,
    ) -> Result<(Vec<PathBuf>, Vec<PathBuf>), SandboxError> {
        let mut walk = Walk {
            stack: self.project_roots().cloned().collect(),
            ..Walk::default()
        };
        self.search(&mut walk, limits)?;
        // The sockets there are left to the filter, as everywhere outside the write roots.
        let sockets = std::mem::take(&mut walk.sockets);
        walk.stack = super::bwrap::view::searched(self);
        self.search(&mut walk, limits)?;
        walk.sockets = sockets;
        walk.secrets.sort();
        // An added directory may hold the project.
        walk.sockets.sort();
        walk.sockets.dedup();
        Ok((walk.secrets, walk.sockets))
    }

    /// Looks through the directories of `walk`.
    fn search(&self, walk: &mut Walk, limits: ScanLimits) -> Result<(), SandboxError> {
        while let Some(dir) = walk.stack.pop() {
            // Unreadable for us: unreadable for the command too.
            let entries = fs::read_dir(&dir).into_iter().flatten().flatten();
            for entry in entries {
                self.visit(&entry, walk, limits)?;
            }
        }
        Ok(())
    }

    /// One entry of the walk: a directory to enter, a secret, a socket or none of them.
    fn visit(
        &self,
        entry: &fs::DirEntry,
        walk: &mut Walk,
        limits: ScanLimits,
    ) -> Result<(), SandboxError> {
        walk.seen += 1;
        if walk.seen > limits.max_entries {
            return Err(SandboxError::TooManyEntries {
                limit: limits.max_entries,
            });
        }
        let Ok(kind) = entry.file_type() else {
            return Ok(());
        };
        let path = entry.path();
        super::bwrap::masks::note_socket(kind, &path, &mut walk.sockets);
        let secret = is_secret_name(&entry.file_name().to_string_lossy());
        if kind.is_symlink() {
            return walk.keep_secret(self.linked_secret(&path, secret), limits);
        }
        if secret {
            return walk.keep_secret(Some(path), limits);
        }
        if kind.is_dir() {
            walk.stack.push(path);
        }
        Ok(())
    }

    /// The target of the symlink `link` when it is a secret: by the link's own name (`secret`) or
    /// by the target's, and not already under [`SandboxPolicy::read_deny`].
    fn linked_secret(&self, link: &Path, secret: bool) -> Option<PathBuf> {
        let target = fs::canonicalize(link).ok()?;
        let name = target.file_name().map(std::ffi::OsStr::to_string_lossy);
        let secret = secret || name.is_some_and(|n| is_secret_name(&n));
        let denied = self.read_deny.iter().any(|d| target.starts_with(d));
        (secret && !denied).then_some(target)
    }
}
