//! Resolve and authorize the name and its target before reading with the user's rights.

use std::fs::{File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};

use super::{PermissionPolicy, ReadAnswer, ReadPrompt, ReadReason, Refusal, check_size, text};
use crate::permissions::{PATHS_CASE_INSENSITIVE, PathVerdict, Rule, components_under, shown_root};

pub(super) struct Selected {
    named: PathBuf,
    access: Access,
    metadata: Metadata,
}

#[derive(PartialEq, Eq)]
struct Access {
    target: PathBuf,
    ask: bool,
    outside: bool,
}

impl Access {
    fn inspect(policy: &PermissionPolicy, named: &Path, name: &str) -> Result<Self, Refusal> {
        let guard = policy.guard();
        let root = guard.root();
        let (verdict, resolved) = guard.locate(named, root, false);
        if verdict == PathVerdict::Secret {
            return Err(Refusal::Secret);
        }
        let target = named
            .canonicalize()
            .map_err(|_| Refusal::Unreadable(name.to_owned()))?;
        let (actual, rule_path) = guard.locate(&target, root, false);
        if actual == PathVerdict::Secret {
            return Err(Refusal::Secret);
        }
        if resolved != rule_path || actual != verdict {
            return Err(Refusal::Changed(name.to_owned()));
        }
        // Restrictive rules see the resolved path and the spelling of an alias in the project.
        let alias = components_under(named, root).map(|parts| parts.join("/"));
        let original = shown_root(named);
        let matches = |rule: &Rule| {
            let matches_path =
                |path: &str| rule.matches_path("read_file", path, PATHS_CASE_INSENSITIVE);
            matches_path(&rule_path)
                || matches_path(&original)
                || alias.as_deref().is_some_and(matches_path)
        };
        if policy.deny.iter().any(matches) {
            return Err(Refusal::Denied);
        }
        // Additional tool roots and "always" answers cannot waive an upload question.
        let outside = components_under(&target, root).is_none();
        Ok(Self {
            target,
            ask: policy.ask.iter().any(matches),
            outside,
        })
    }

    fn confirm(
        &self,
        name: &str,
        mut ask: impl FnMut(&ReadPrompt) -> ReadAnswer,
    ) -> Result<(), Refusal> {
        let mut confirm = |reason, screen| match ask(&ReadPrompt { reason, screen }) {
            ReadAnswer::AllowOnce => Ok(()),
            ReadAnswer::Cancel => Err(Refusal::Cancelled),
        };
        if self.ask {
            confirm(ReadReason::Rule, text::ask(name))?;
        }
        if self.outside {
            let path = shown_root(&self.target);
            if self.target.to_str().is_none() || path.chars().any(char::is_control) {
                return Err(Refusal::Unreadable(name.to_owned()));
            }
            confirm(
                ReadReason::Outside,
                text::outside(&crate::display::sanitize(&path)),
            )?;
        }
        Ok(())
    }
}

impl Selected {
    pub(super) fn read(
        policy: &PermissionPolicy,
        cwd: &Path,
        path: &Path,
        name: &str,
        ask: impl FnMut(&ReadPrompt) -> ReadAnswer,
    ) -> Result<(Self, Vec<u8>), Refusal> {
        let named = cwd.join(path);
        let access = Access::inspect(policy, &named, name)?;
        let metadata = access
            .target
            .symlink_metadata()
            .ok()
            .filter(Metadata::is_file)
            .ok_or_else(|| Refusal::Unreadable(name.to_owned()))?;
        check_size(name, metadata.len())?;
        access.confirm(name, ask)?;
        let selected = Self {
            named,
            access,
            metadata,
        };
        let file = selected.open(policy, name)?;
        let size = selected.metadata.len();
        let mut bytes = Vec::with_capacity(size as usize + 1);
        // Stop even if the file grows continuously. Observe EOF at the checked length.
        (&file)
            .take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Refusal::Unreadable(name.to_owned()))?;
        if bytes.len() as u64 != size || !selected.unchanged(&file) {
            return Err(Refusal::Changed(name.to_owned()));
        }
        Ok((selected, bytes))
    }

    fn open(&self, policy: &PermissionPolicy, name: &str) -> Result<File, Refusal> {
        // Re-resolve after the question. Open the checked target, not a possibly retargeted link.
        let current = Access::inspect(policy, &self.named, name)?;
        if current != self.access || !self.same_target() {
            return Err(Refusal::Changed(name.to_owned()));
        }
        let file = File::open(&current.target).map_err(|_| Refusal::Unreadable(name.to_owned()))?;
        if !self.unchanged(&file) {
            return Err(Refusal::Changed(name.to_owned()));
        }
        Ok(file)
    }

    fn same_target(&self) -> bool {
        let target = &self.access.target;
        self.named.canonicalize().is_ok_and(|p| p == *target)
            && target
                .symlink_metadata()
                .is_ok_and(|m| same_file(&self.metadata, &m))
    }

    fn unchanged(&self, file: &File) -> bool {
        self.same_target() && file.metadata().is_ok_and(|m| same_file(&self.metadata, &m))
    }

    pub(super) fn matches(&self, policy: &PermissionPolicy, bytes: &[u8]) -> bool {
        let Ok(mut file) = self.open(policy, "") else {
            return false;
        };
        let mut buffer = [0u8; 32 * 1024];
        for part in bytes.chunks(buffer.len()) {
            let chunk = &mut buffer[..part.len()];
            if file.read_exact(chunk).is_err() || chunk != part {
                return false;
            }
        }
        matches!(file.read(&mut buffer[..1]), Ok(0)) && self.unchanged(&file)
    }
}

fn same_file(before: &Metadata, after: &Metadata) -> bool {
    if !after.is_file()
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        before.dev() == after.dev() && before.ino() == after.ino()
    }
    #[cfg(not(unix))]
    {
        before.created().ok() == after.created().ok()
    }
}
