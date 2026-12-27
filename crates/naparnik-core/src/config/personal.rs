//! Personal "always" answers: one document per canonical project root with the `allow` rules and the
//! consent to agents without questions. A copy for `--worktree` has those of its original. No
//! settings file has a key for that consent.

use serde::Deserialize as _;
use std::fs::File;
use std::path::{Path, PathBuf};
use toml_edit::{Array, DocumentMut, value};

use super::persist::{PersistError, io_error, lock_companion, write_document};
use super::{Dirs, Settings, trust};
use crate::text;

#[derive(Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Rules {
    #[serde(default, deserialize_with = "rules")]
    allow: Option<Vec<String>>,
    #[serde(default)]
    agents: Option<AgentConsent>,
}

/// "Always" in a question about an agent: the agents of this project start and work without
/// questions. The wider answer is the greater one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentConsent {
    /// While their commands run in the command sandbox.
    InSandbox,
    /// Also without one: the question said so.
    WithoutSandbox,
}

impl AgentConsent {
    /// The answer to a question about an agent whose commands are `sandboxed` or not.
    pub fn of(sandboxed: bool) -> Self {
        if sandboxed {
            Self::InSandbox
        } else {
            Self::WithoutSandbox
        }
    }

    /// The value of `agents` in the personal file.
    fn name(self) -> &'static str {
        match self {
            Self::InSandbox => "in_sandbox",
            Self::WithoutSandbox => "without_sandbox",
        }
    }
}

/// A list of permission rules, each checked with [`crate::permissions::parse_rule`] at load (a
/// bad rule is a parse error of the file, with its line).
pub(super) fn rules<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let rules = Vec::<String>::deserialize(deserializer)?;
    for rule in &rules {
        crate::permissions::parse_rule(rule).map_err(serde::de::Error::custom)?;
    }
    Ok(Some(rules))
}

/// The name of a project in the program's own files: the hash of its canonical path.
pub(crate) fn project_hash(root: &Path) -> std::io::Result<String> {
    let canonical = root.canonicalize()?;
    Ok(trust::sha256_hex(canonical.as_os_str().as_encoded_bytes()))
}

fn file(dirs: &Dirs, root: &Path) -> Result<PathBuf, PersistError> {
    let id = project_hash(&dirs.original(root)).map_err(|e| io_error(root, &e))?;
    Ok(dirs.config.join(format!("allow-{id}.toml")))
}

impl Dirs {
    /// The user's own rules for the project at `root` (`/memory <text>`): in the program's data
    /// directory, so that nothing of it gets into the project's repository. It may not exist yet.
    pub fn memory_file(&self, root: &Path) -> Option<PathBuf> {
        let id = project_hash(&self.original(root)).ok()?;
        Some(self.data.join("memory").join(id).join("MEMORY.md"))
    }
}

fn read(path: &Path) -> Result<Rules, PersistError> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Rules::default()),
        Err(e) => return Err(io_error(path, &e)),
        Ok(m) if !m.is_file() => {
            return Err(PersistError::Unsafe {
                path: path.to_owned(),
                message: text::PERSIST_NOT_REGULAR.into(),
            });
        }
        Ok(_) => (),
    }
    let raw = std::fs::read_to_string(path).map_err(|e| io_error(path, &e))?;
    toml::from_str(&raw).map_err(|e| PersistError::Parse {
        path: path.to_owned(),
        message: e.message().into(),
    })
}

fn write(path: &Path, rules: Rules) -> Result<(), PersistError> {
    let mut doc = DocumentMut::new();
    // Always there: the versions before `agents` cannot read a file without it.
    let allow = rules.allow.unwrap_or_default();
    doc["allow"] = value(allow.into_iter().collect::<Array>());
    if let Some(consent) = rules.agents {
        doc["agents"] = value(consent.name());
    }
    write_document(path, &doc)
}

fn lock_path(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{stem}.lock"))
}

fn lock(path: &Path) -> Result<File, PersistError> {
    lock_companion(path, &lock_path(path))
}

/// The personal rules saved for this project at the start of a session.
pub fn project_allow_rules(dirs: &Dirs, root: &Path) -> Result<Vec<String>, PersistError> {
    Ok(read(&file(dirs, root)?)?.allow.unwrap_or_default())
}

/// The saved consent to agents without questions and the file that holds it. `None` also for a
/// file that cannot be read: the load of the settings has warned about it.
pub fn agent_consent(dirs: &Dirs, root: &Path) -> Option<(AgentConsent, PathBuf)> {
    let path = file(dirs, root).ok()?;
    let consent = read(&path).ok()?.agents?;
    Some((consent, path))
}

/// Saves the consent; a wider one saved before stays.
pub fn save_agent_consent(
    dirs: &Dirs,
    root: &Path,
    consent: AgentConsent,
) -> Result<PathBuf, PersistError> {
    let path = file(dirs, root)?;
    let _lock = lock(&path)?;
    let mut rules = read(&path)?;
    if rules.agents < Some(consent) {
        rules.agents = Some(consent);
        write(&path, rules)?;
    }
    Ok(path)
}

/// Removes the saved consent, if any; the rules stay.
pub fn withdraw_agent_consent(dirs: &Dirs, root: &Path) -> Result<(), PersistError> {
    let path = file(dirs, root)?;
    let dir = &dirs.config;
    if !dir.try_exists().map_err(|e| io_error(dir, &e))? {
        return Ok(());
    }
    let _lock = lock(&path)?;
    let mut rules = read(&path)?;
    if rules.agents.take().is_some() {
        write(&path, rules)?;
    }
    Ok(())
}

pub(super) fn apply(dirs: &Dirs, root: &Path, settings: &mut Settings, warnings: &mut Vec<String>) {
    match project_allow_rules(dirs, root) {
        Ok(rules) => settings.permissions.allow.extend(rules),
        Err(_) => warnings.push(text::INVALID_ALLOW.into()),
    }
}

pub fn add_project_allow_rule(
    dirs: &Dirs,
    root: &Path,
    rule: &str,
) -> Result<PathBuf, PersistError> {
    let path = file(dirs, root)?;
    let _lock = lock(&path)?;
    let mut rules = read(&path)?;
    let allow = rules.allow.get_or_insert_default();
    if !allow.iter().any(|item| item == rule) {
        crate::permissions::parse_rule(rule).map_err(|e| PersistError::Parse {
            path: path.clone(),
            message: e.to_string(),
        })?;
        allow.push(rule.to_owned());
        write(&path, rules)?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        LoadOptions, SettingsLayer, load_with_trust, project_config_file, save_trust,
    };

    #[test]
    fn parallel_updates_keep_every_project_rule() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dirs = &Dirs::from_bases(root, root);
        let path = save_agent_consent(dirs, root, AgentConsent::InSandbox).unwrap();
        let start = &std::sync::Barrier::new(9);
        let rule = |writer, index| format!("run_command(echo {writer}-{index})");
        std::thread::scope(|scope| {
            for writer in 0..8 {
                scope.spawn(move || {
                    start.wait();
                    for index in 0..20 {
                        add_project_allow_rule(dirs, root, &rule(writer, index)).unwrap();
                    }
                });
            }
            start.wait();
            withdraw_agent_consent(dirs, root).unwrap();
        });
        let saved = read(&path).unwrap().allow.unwrap();
        assert_eq!(saved.len(), 160);
        for writer in 0..8 {
            for index in 0..20 {
                assert!(saved.contains(&rule(writer, index)));
            }
        }
        assert_eq!(agent_consent(dirs, root), None);
    }

    #[test]
    fn only_the_document_has_the_allow_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dirs = Dirs::from_bases(root, root);
        let path = add_project_allow_rule(&dirs, root, "edit_file").unwrap();
        let documents: Vec<_> = std::fs::read_dir(&dirs.config)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("allow-"))
            .map(|entry| entry.path())
            .collect();
        assert_eq!(documents, [path]);
    }

    #[test]
    #[cfg(unix)]
    fn the_personal_lock_is_private_and_requires_a_regular_file() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dirs = Dirs::from_bases(root, root);
        let saved = add_project_allow_rule(&dirs, root, "edit_file").unwrap();
        let companion = lock_path(&saved);
        let mode = companion.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let other = root.join("other");
        std::fs::create_dir(&other).unwrap();
        let path = file(&dirs, &other).unwrap();
        symlink(companion, lock_path(&path)).unwrap();
        let error = add_project_allow_rule(&dirs, &other, "edit_file").unwrap_err();
        assert!(error.to_string().contains(text::PERSIST_NOT_REGULAR));
        assert!(!path.exists());
    }

    #[test]
    fn personal_updates_require_the_project_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dirs = &Dirs::from_bases(root, root);
        let path = file(dirs, root).unwrap();
        std::fs::create_dir_all(lock_path(&path)).unwrap();
        let original = "allow = []\nagents = \"in_sandbox\"\n";
        std::fs::write(&path, original).unwrap();
        let error = add_project_allow_rule(dirs, root, "edit_file").unwrap_err();
        assert!(error.to_string().contains(text::PERSIST_NOT_REGULAR));
        assert!(withdraw_agent_consent(dirs, root).is_err());
        assert!(save_agent_consent(dirs, root, AgentConsent::WithoutSandbox).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn personal_rules_are_local_validated_and_independent_of_trust() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs::from_bases(tmp.path(), tmp.path());
        let root = tmp.path().join("Мой проект");
        let other = tmp.path().join("other");
        for p in [&root, &other] {
            std::fs::create_dir_all(p.join(".git")).unwrap();
        }
        let load = |cwd: &Path, saved| {
            load_with_trust(
                LoadOptions {
                    cwd,
                    dirs: &dirs,
                    args: &SettingsLayer::default(),
                    trust_project: false,
                    env: &std::collections::HashMap::new(),
                },
                saved,
            )
            .unwrap()
        };
        let path = add_project_allow_rule(&dirs, &root, "edit_file").unwrap();
        add_project_allow_rule(&dirs, &root.join(".git/.."), "edit_file").unwrap();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        assert!(load(&other, true).settings.permissions.allow.is_empty());
        let config = load(&root, true);
        assert!(!config.project_trusted);
        assert_eq!(config.settings.permissions.allow, ["edit_file"]);
        let project = project_config_file(&root);
        std::fs::create_dir(project.parent().unwrap()).unwrap();
        std::fs::write(
            &project,
            "[permissions]\nallow = [\"write_file\"]\nask = [\"edit_file\"]\n",
        )
        .unwrap();
        save_trust(
            &dirs.user_config_file(),
            &root,
            &load(&root, true).project_pin,
            true,
        )
        .unwrap();
        add_project_allow_rule(&dirs, &root, "read_file").unwrap();
        assert!(load(&root, true).project_trusted);
        let preview = load(&root, false);
        assert!(!preview.project_trusted);
        assert_eq!(
            preview.settings.permissions.allow,
            ["edit_file", "read_file"]
        );
        assert_eq!(preview.settings.permissions.ask, ["edit_file"]);
        for bad in [
            "allow = [",
            "allow = [\"!\"]",
            "allow = [\"edit_file\"]\ndeny = []",
            "allow = [\"edit_file\"]\nagents = true",
        ] {
            std::fs::write(&path, bad).unwrap();
            let config = load(&root, false);
            assert!(config.settings.permissions.allow.is_empty(), "{bad}");
            assert!(config.warnings.iter().any(|w| w == text::INVALID_ALLOW));
            assert!(add_project_allow_rule(&dirs, &root, "edit_file").is_err());
            assert_eq!(agent_consent(&dirs, &root), None);
            assert!(save_agent_consent(&dirs, &root, AgentConsent::InSandbox).is_err());
            assert!(withdraw_agent_consent(&dirs, &root).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
        }
    }

    #[test]
    fn the_consent_to_agents_is_kept_apart_from_the_rules() {
        use AgentConsent::{InSandbox, WithoutSandbox};
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs::from_bases(tmp.path(), tmp.path());
        let root = tmp.path().join("project");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        // The file of an older version, with an "always" for one agent.
        withdraw_agent_consent(&dirs, &root).unwrap();
        assert!(!dirs.config.exists(), "nothing to withdraw, no file");
        let path = add_project_allow_rule(&dirs, &root, "run_agent(run: T)").unwrap();
        let old = std::fs::read_to_string(&path).unwrap();
        assert_eq!(old, "allow = [\"run_agent(run: T)\"]\n");
        assert_eq!(agent_consent(&dirs, &root), None);
        for (saved, holds) in [
            (InSandbox, InSandbox),
            (WithoutSandbox, WithoutSandbox),
            (InSandbox, WithoutSandbox),
        ] {
            save_agent_consent(&dirs, &root, saved).unwrap();
            assert_eq!(agent_consent(&dirs, &root), Some((holds, path.clone())));
        }
        add_project_allow_rule(&dirs, &root, "edit_file").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "allow = [\"run_agent(run: T)\", \"edit_file\"]\nagents = \"without_sandbox\"\n"
        );
        // Withdrawn, also when there is none any more.
        for _ in 0..2 {
            withdraw_agent_consent(&dirs, &root).unwrap();
            assert_eq!(agent_consent(&dirs, &root), None);
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                "allow = [\"run_agent(run: T)\", \"edit_file\"]\n"
            );
        }
        // The only answer: the older versions need the empty list.
        std::fs::write(&path, "").unwrap();
        save_agent_consent(&dirs, &root, InSandbox).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "allow = []\nagents = \"in_sandbox\"\n"
        );
    }

    /// Neither a trusted project nor the user's settings file has a key for the consent.
    #[test]
    fn settings_files_cannot_give_the_consent() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs::from_bases(tmp.path(), tmp.path());
        let root = tmp.path().join("project");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let project = project_config_file(&root);
        std::fs::create_dir_all(project.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&dirs.config).unwrap();
        for file in [project, dirs.user_config_file()] {
            for text in [
                "agents = \"without_sandbox\"\n",
                "[permissions]\nagents = \"without_sandbox\"\n",
            ] {
                std::fs::write(&file, text).unwrap();
                let loaded = load_with_trust(
                    LoadOptions {
                        cwd: &root,
                        dirs: &dirs,
                        args: &SettingsLayer::default(),
                        trust_project: true,
                        env: &std::collections::HashMap::new(),
                    },
                    true,
                );
                assert!(loaded.is_err(), "{text}");
                assert_eq!(agent_consent(&dirs, &root), None);
            }
            std::fs::write(&file, "").unwrap();
        }
    }
}
