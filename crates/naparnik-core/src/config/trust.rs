//! Trust in a project's settings file, pinned to its content.
//!
//! An entry of `trusted_projects` names a project root and the SHA-256 of its
//! settings file as it was when the user trusted it (an absent file counts as an empty
//! one). A file that differs - edited, created by a command, changed by a `git pull` - makes the
//! project untrusted again and the front ends ask the trust question again, naming the top-level
//! sections that changed. An entry without a hash (a bare path, written before trust was pinned)
//! counts as changed.
//!
//! Format of an entry in the user settings:
//! `{ path = "/abs/project", config_sha256 = "<64 hex>", sections = { checks = "<16 hex>", ... } }`;
//! `sections` holds a short hash of every top-level key of the file, only to tell which kinds
//! of settings changed (the whole-file hash is the pin). `files = { "tools/x.mjs" = "<64 hex>" }`
//! pins the files of the project that its hooks and stdio MCP servers name ([`super::pins`]): a
//! changed one stops only the hooks and servers that name it, the project stays trusted.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use super::pins::{FilePins, pin_files};
use super::project::{LEGACY_UNDER_LINK, Source};
use super::{ConfigError, LoadedConfig, SettingsLayer};
use crate::text;

/// Hex digits kept of a section's hash: enough to tell which sections changed; the pin itself is
/// the whole-file hash.
const SECTION_HASH_LEN: usize = 16;

/// One entry of `trusted_projects`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum TrustedProject {
    /// Trusted with the project file of this content.
    Pinned(PinnedProject),
    /// A bare path (before trust was pinned): never trusted, the question is asked again.
    Unpinned(PathBuf),
}

/// A project root trusted with the content of its project file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedProject {
    pub path: PathBuf,
    /// SHA-256 (lower-case hex) of the settings file; of the empty text when it was absent.
    pub config_sha256: String,
    #[serde(default)]
    pub declined: bool,
    /// Absent in versions that pinned only the content.
    pub source: Option<String>,
    /// Short hashes of the file's top-level keys ([`ProjectPin::sections`]).
    #[serde(default)]
    pub sections: BTreeMap<String, String>,
    /// The pinned files of the project ([`ProjectPin::files`]).
    #[serde(default)]
    pub files: FilePins,
}

impl TrustedProject {
    pub fn path(&self) -> &Path {
        match self {
            Self::Pinned(pinned) => &pinned.path,
            Self::Unpinned(path) => path,
        }
    }
}

/// The content of the project file as it was loaded: what "yes" to the trust question pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPin {
    /// SHA-256 (lower-case hex) of the file; of the empty text when it is absent.
    pub sha256: String,
    pub source: String,
    /// Top-level key -> the first [`SECTION_HASH_LEN`] hex digits of the SHA-256 of its value.
    pub sections: BTreeMap<String, String>,
    /// The files of the project that the hooks and stdio MCP servers of the settings file name.
    pub files: FilePins,
}

impl ProjectPin {
    /// The pin of the file text `raw` (`""` for an absent file).
    pub fn of(raw: &str) -> Self {
        let sections = toml::from_str::<toml::Table>(raw)
            .map(|table| {
                table
                    .iter()
                    .map(|(key, value)| {
                        let mut hash = sha256_hex(value.to_string().as_bytes());
                        hash.truncate(SECTION_HASH_LEN);
                        (key.clone(), hash)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            sha256: sha256_hex(raw.as_bytes()),
            source: "workmate".into(),
            sections,
            files: FilePins::new(),
        }
    }
}

/// Why a project listed in `trusted_projects` is not trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustChange {
    /// Listed only by entries without a hash (written before trust was pinned).
    Unpinned,
    /// The file differs from the trusted one: the top-level keys added, removed or changed, in
    /// order (empty: only comments or layout changed).
    Changed(Vec<String>),
}

/// The text of `path`; `None` when it does not exist.
pub(super) fn read_optional(path: &Path) -> Result<Option<String>, ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ConfigError::Read {
            path: path.to_path_buf(),
            message: e.to_string(),
        }),
    }
}

impl LoadedConfig {
    /// The files whose change since the user trusted the project stops its hooks and MCP servers,
    /// sorted.
    pub fn changed_files(&self) -> Vec<String> {
        if self.project_trusted {
            changed_sections(&self.trusted_files, &self.project_pin.files)
        } else {
            Vec::new()
        }
    }

    /// The MCP servers of the project that do not start because of such a file, as `name (file)`.
    pub fn changed_servers(&self) -> Vec<String> {
        let servers = self.settings.mcp_servers.values();
        servers
            .filter(|server| server.enabled && self.project_trusted)
            .filter_map(|server| {
                let file = server.changed_file(&self.project_root, &self.trusted_files)?;
                Some(format!("{} ({file})", server.name))
            })
            .collect()
    }

    pub(super) fn warn_of_changed_files(mut self) -> Self {
        let changed = self.changed_files();
        if !changed.is_empty() {
            let warning = text::pinned_files_changed(&changed.join(", "));
            self.warnings.push(warning);
        }
        self
    }
}

/// The project file `path` ([`super::project::select`]) parsed (`None` when absent) and its pin,
/// from one read: the pin is of exactly the text that was applied.
pub(super) fn read_project(
    path: &Path,
    root: &Path,
    source: Source,
) -> Result<(Option<SettingsLayer>, ProjectPin), ConfigError> {
    let raw = match source {
        Source::Absent => None,
        _ => read_optional(path)?,
    };
    let mut pin = ProjectPin::of(raw.as_deref().unwrap_or_default());
    pin.source = match raw {
        Some(_) => source,
        None => Source::Absent,
    }
    .name()
    .into();
    let layer = raw
        .map(|raw| SettingsLayer::from_text(path, &raw))
        .transpose()?;
    if let Some(layer) = &layer {
        pin.files = pin_files(pinned_commands(layer), root);
    }
    Ok((layer, pin))
}

/// The commands of a project layer whose files the trust pins, with the directories they start
/// in: hooks and the stdio servers that are not switched off.
fn pinned_commands(layer: &SettingsLayer) -> impl Iterator<Item = (Vec<String>, &Path)> {
    let hooks = layer.hooks.iter().flatten();
    let hooks = hooks.map(|hook| (hook.command.clone(), Path::new("")));
    let servers = layer.mcp_servers.iter().flatten();
    let servers = servers.filter(|(_, server)| server.enabled);
    hooks.chain(servers.filter_map(|(_, server)| server.transport.command_line()))
}

/// Whether the project whose file is `pin` is trusted (by the answers in `trusted` about one of
/// `roots`: its own root and, for a copy, that of the original; or for this run by
/// `--trust-project`: `override_trust`); when it is listed but not trusted, why; the files pinned
/// with the trust.
pub(super) fn check(
    trusted: &[TrustedProject],
    use_saved: bool,
    roots: &[PathBuf],
    pin: &ProjectPin,
    override_trust: bool,
) -> (Option<bool>, Option<TrustChange>, FilePins) {
    if override_trust {
        return (Some(true), None, pin.files.clone());
    }
    if !use_saved {
        return (None, None, FilePins::new());
    }
    let roots: Vec<PathBuf> = roots.iter().map(|root| canonical(root)).collect();
    let listed: Vec<&TrustedProject> = trusted
        .iter()
        .filter(|entry| roots.contains(&canonical(entry.path())))
        .collect();
    let mut pinned = listed.iter().filter_map(|entry| match entry {
        TrustedProject::Pinned(pinned) => Some(pinned),
        TrustedProject::Unpinned(_) => None,
    });
    if let Some(saved) = pinned.clone().rev().find(|p| {
        p.config_sha256 == pin.sha256
            && p.source.as_ref().map_or(
                !["workmate", LEGACY_UNDER_LINK].contains(&pin.source.as_str()),
                |s| s == &pin.source,
            )
    }) {
        return (Some(!saved.declined), None, saved.files.clone());
    }
    let change = match pinned.next_back() {
        Some(old) => Some(TrustChange::Changed(changed_sections(
            &old.sections,
            &pin.sections,
        ))),
        None => (!listed.is_empty()).then_some(TrustChange::Unpinned),
    };
    (None, change, FilePins::new())
}

/// The warning's reason for the project entries that were not applied.
pub(super) fn untrusted_reason(change: Option<&TrustChange>) -> &'static str {
    match change {
        Some(_) => text::PROJECT_CHANGED_SINCE_TRUST,
        None => text::PROJECT_NOT_TRUSTED,
    }
}

/// `path` canonicalised when possible.
pub(super) fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The keys whose hash differs between `old` and `new` (added and removed ones too), sorted.
fn changed_sections(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> Vec<String> {
    let mut keys: Vec<String> = old
        .keys()
        .chain(new.keys())
        .filter(|key| old.get(*key) != new.get(*key))
        .cloned()
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::config::{
        Dirs, LoadOptions, LoadedConfig, SettingsLayer, load, project_config_file,
    };
    use std::collections::HashMap;

    /// A `trusted_projects` line pinning `root` to the project file text `project_text`.
    pub(in crate::config) fn trusted_line(root: &Path, project_text: &str) -> String {
        format!(
            "trusted_projects = [{{ path = {:?}, config_sha256 = {:?}, source = \"workmate\" }}]\n",
            root.to_str().unwrap(),
            ProjectPin::of(project_text).sha256
        )
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        dirs: Dirs,
        project: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let dirs = Dirs::from_bases(&tmp.path().join("config"), &tmp.path().join("data"));
            let project = tmp.path().join("project");
            std::fs::create_dir_all(project.join(".git")).unwrap();
            std::fs::create_dir_all(dirs.user_config_file().parent().unwrap()).unwrap();
            Self {
                _tmp: tmp,
                dirs,
                project,
            }
        }

        fn write_project(&self, text: &str) {
            let path = project_config_file(&self.project);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn write_user(&self, text: &str) {
            std::fs::write(self.dirs.user_config_file(), text).unwrap();
        }

        fn load(&self) -> LoadedConfig {
            load(LoadOptions {
                dirs: &self.dirs,
                cwd: &self.project,
                env: &HashMap::new(),
                args: &SettingsLayer::default(),
                trust_project: false,
            })
            .unwrap()
        }
    }

    const WIDENING: &str = "mode = \"full-auto\"\n[permissions]\nallow = [\"run_command\"]\n";

    #[test]
    fn old_pin_applies_only_to_legacy_and_the_old_file_is_never_changed() {
        let f = Fixture::new();
        let old = f.project.join(".naparnik/config.toml");
        std::fs::create_dir(old.parent().unwrap()).unwrap();
        std::fs::write(&old, WIDENING).unwrap();
        f.write_user(&format!(
            "trusted_projects = [{{ path = {:?}, config_sha256 = {:?} }}]\n",
            f.project.to_str().unwrap(),
            ProjectPin::of(WIDENING).sha256
        ));
        let legacy = f.load();
        assert!(legacy.project_trusted);
        assert_eq!(legacy.project_file.path, old);
        assert_eq!(
            legacy.warnings,
            [crate::text::legacy_project_file(
                crate::config::PROJECT_SETTINGS
            )]
        );
        f.write_project(WIDENING);
        let both = f.load();
        assert!(!both.project_trusted);
        assert!(both.warnings.contains(&crate::text::both_project_files(
            crate::config::PROJECT_SETTINGS
        )));
        assert_eq!(both.project_file.path, project_config_file(&f.project));
        f.write_project("mode = \"plan\"\n");
        assert_eq!(f.load().settings.mode, crate::config::PermissionMode::Plan);
        assert_eq!(std::fs::read_to_string(old).unwrap(), WIDENING);
    }

    #[test]
    fn both_answers_expire_when_settings_appear() {
        for yes in [false, true] {
            let f = Fixture::new();
            crate::config::save_trust(
                &f.dirs.user_config_file(),
                &f.project,
                &f.load().project_pin,
                yes,
            )
            .unwrap();
            let saved = f.load();
            assert_eq!((saved.project_trusted, saved.project_declined), (yes, !yes));
            f.write_project("");
            let empty = f.load();
            assert!(!empty.project_trusted && !empty.project_declined);
            f.write_project(&format!("{WIDENING}[mcp_servers.x]\ncommand = \"x\"\n[[checks]]\nglob = \"*\"\ncommand = [\"lint\"]\n"));
            let changed = f.load();
            assert!(!changed.project_trusted && !changed.project_declined);
            assert!(changed.settings.permissions.allow.is_empty());
            assert_eq!(changed.untrusted_servers, ["x (без песочницы): x"]);
            assert_eq!(changed.untrusted_checks, ["lint"]);
        }
    }

    #[test]
    fn an_unchanged_file_is_trusted_and_a_changed_one_is_not() {
        let f = Fixture::new();
        f.write_project(WIDENING);
        f.write_user(&trusted_line(&f.project, WIDENING));
        let loaded = f.load();
        assert!(loaded.project_trusted);
        assert_eq!(loaded.trust_change, None);
        assert_eq!(loaded.settings.permissions.allow, ["run_command"]);
        assert_eq!(loaded.project_pin, ProjectPin::of(WIDENING));

        // A new server and a changed allow list (a git pull, or a command's edit): untrusted,
        // nothing widening applies, the change is named by section.
        let changed = "mode = \"full-auto\"\n[permissions]\nallow = [\"run_command(*)\"]\n\
                       [mcp_servers.x]\ncommand = \"sh\"\n";
        f.write_project(changed);
        f.write_user(&format!(
            "trusted_projects = [{{ path = {:?}, config_sha256 = {:?}, sections = {} }}]\n",
            f.project.to_str().unwrap(),
            ProjectPin::of(WIDENING).sha256,
            inline_sections(&ProjectPin::of(WIDENING).sections),
        ));
        let loaded = f.load();
        assert!(!loaded.project_trusted);
        assert!(loaded.settings.permissions.allow.is_empty());
        assert_eq!(
            loaded.trust_change,
            Some(TrustChange::Changed(vec![
                "mcp_servers".to_owned(),
                "permissions".to_owned()
            ]))
        );
        assert_eq!(loaded.untrusted_servers, ["x (без песочницы): sh"]);
        assert!(
            loaded
                .warnings
                .iter()
                .any(|w| w.contains(crate::text::PROJECT_CHANGED_SINCE_TRUST)),
            "{:?}",
            loaded.warnings
        );

        // Only a comment changed: still untrusted (the pin is the whole file), no section named.
        f.write_project(&format!("# note\n{WIDENING}"));
        let loaded = f.load();
        assert!(!loaded.project_trusted);
        assert_eq!(loaded.trust_change, Some(TrustChange::Changed(Vec::new())));
    }

    /// The files the project's hooks name are pinned with the trust; a changed one leaves the
    /// project trusted and is told.
    #[test]
    fn the_files_of_hooks_are_pinned_with_the_trust() {
        let f = Fixture::new();
        let hook = f.project.join("hook.mjs");
        std::fs::write(&hook, "1").unwrap();
        f.write_project("[[hooks]]\nevent = \"before_tool\"\ncommand = [\"node\", \"hook.mjs\"]\n");
        let loaded = f.load();
        assert_eq!(loaded.untrusted_hooks, ["before_tool: node hook.mjs"]);
        assert_eq!(
            loaded.settings.hooks[0].origin,
            crate::config::CheckOrigin::Project
        );
        assert!(loaded.trusted_files.is_empty());
        let user = f.dirs.user_config_file();
        crate::config::save_trust(&user, &f.project, &loaded.project_pin, true).unwrap();

        let loaded = f.load();
        assert!(loaded.project_trusted && loaded.untrusted_hooks.is_empty());
        let hash = sha256_hex(b"1");
        assert_eq!(
            loaded.trusted_files,
            FilePins::from([("hook.mjs".into(), hash)])
        );
        assert!(loaded.changed_files().is_empty() && loaded.warnings.is_empty());

        std::fs::write(&hook, "2").unwrap();
        let loaded = f.load();
        assert!(loaded.project_trusted);
        assert_eq!(loaded.changed_files(), ["hook.mjs"]);
        assert!(
            loaded.warnings[0].contains("hook.mjs"),
            "{:?}",
            loaded.warnings
        );
        crate::config::save_trust(&user, &f.project, &loaded.project_pin, true).unwrap();
        assert!(f.load().changed_files().is_empty());
    }

    /// The same for the files its MCP servers name, taken from the server's own directory. A trust
    /// given before servers were pinned holds, but such a file does not count as unchanged.
    #[test]
    fn the_files_of_servers_are_pinned_with_the_trust() {
        let f = Fixture::new();
        let file = f.project.join("tools").join("server.mjs");
        std::fs::create_dir(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "1").unwrap();
        let settings = "[mcp_servers.own]\ncommand = \"node\"\nargs = [\"server.mjs\"]\n\
                        cwd = \"tools\"\nsandbox = true\nenv = { KEY = \"${TOKEN}\" }\n\
                        [mcp_servers.other]\ncommand = \"other-mcp\"\n\
                        [mcp_servers.off]\ncommand = \"./gone\"\nenabled = false\n";
        f.write_project(settings);
        let changed = ["own (tools/server.mjs)"];
        let user = f.dirs.user_config_file();
        // As older versions wrote it.
        f.write_user(&trusted_line(&f.project, settings));
        let loaded = f.load();
        assert!(loaded.project_trusted);
        assert_eq!(loaded.changed_servers(), changed);
        assert!(loaded.warnings[0].contains("tools/server.mjs"));

        crate::config::save_trust(&user, &f.project, &loaded.project_pin, true).unwrap();
        let loaded = f.load();
        let names: Vec<_> = loaded.trusted_files.keys().collect();
        assert_eq!(names, ["tools/server.mjs"]);
        assert!(loaded.changed_servers().is_empty() && loaded.warnings.is_empty());

        std::fs::write(&file, "2").unwrap();
        let loaded = f.load();
        assert!(loaded.project_trusted);
        assert_eq!(loaded.changed_servers(), changed);
        // Without trust the server does not start for that reason, not for its file.
        crate::config::save_trust(&user, &f.project, &loaded.project_pin, false).unwrap();
        let loaded = f.load();
        assert!(loaded.changed_servers().is_empty());
        for shown in [
            "own (в песочнице): node server.mjs",
            "own: получает переменные среды: TOKEN",
        ] {
            assert!(loaded.untrusted_servers.contains(&shown.to_owned()));
        }
    }

    fn inline_sections(sections: &BTreeMap<String, String>) -> String {
        let pairs: Vec<String> = sections
            .iter()
            .map(|(k, v)| format!("{k} = {v:?}"))
            .collect();
        format!("{{ {} }}", pairs.join(", "))
    }

    #[test]
    fn a_project_trusted_without_a_file_is_asked_again_when_the_file_appears() {
        let f = Fixture::new();
        f.write_user(&trusted_line(&f.project, "").replace("workmate", "absent"));
        let loaded = f.load();
        assert!(loaded.project_trusted);
        assert!(!loaded.project_file.found);
        assert_eq!(loaded.project_pin.sha256, ProjectPin::of("").sha256);

        f.write_project(WIDENING);
        let loaded = f.load();
        assert!(!loaded.project_trusted);
        assert_eq!(
            loaded.settings.mode,
            crate::config::PermissionMode::default()
        );
        assert_eq!(
            loaded.trust_change,
            Some(TrustChange::Changed(vec![
                "mode".to_owned(),
                "permissions".to_owned()
            ]))
        );
        assert_eq!(loaded.untrusted_ignored, ["mode", "permissions.allow"]);
    }

    /// An entry of the format before pinning (a bare path) parses, but counts as changed.
    #[test]
    fn an_old_entry_without_a_hash_is_asked_again() {
        let f = Fixture::new();
        f.write_project(WIDENING);
        f.write_user(&format!(
            "trusted_projects = [{:?}]\n",
            f.project.to_str().unwrap()
        ));
        let loaded = f.load();
        assert!(!loaded.project_trusted);
        assert_eq!(loaded.trust_change, Some(TrustChange::Unpinned));
        assert!(loaded.settings.permissions.allow.is_empty());

        // A project that is not listed at all has no change to tell.
        let g = Fixture::new();
        g.write_project(WIDENING);
        assert_eq!(g.load().trust_change, None);
    }

    #[test]
    fn the_pin_hashes_the_whole_file_and_each_top_level_key() {
        let pin = ProjectPin::of("mode = \"ask\"\n[permissions]\nallow = [\"x\"]\n");
        assert_eq!(pin.sha256.len(), 64);
        assert!(
            pin.sha256
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_eq!(
            pin.sections.keys().collect::<Vec<_>>(),
            ["mode", "permissions"]
        );
        assert!(pin.sections.values().all(|h| h.len() == SECTION_HASH_LEN));
        // The SHA-256 of the empty text.
        assert_eq!(
            ProjectPin::of("").sha256,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert!(ProjectPin::of("").sections.is_empty());
    }
}
