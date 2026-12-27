//! Resolve and authorize the name and its target before reading with the user's rights.

use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::{
    PermissionPolicy, ReadAnswer, ReadPrompt, ReadReason, Reason, Refusal, check_size, text,
};
use crate::permissions::{PATHS_CASE_INSENSITIVE, PathVerdict, Rule, components_under, shown_root};

pub(super) struct Selected {
    named: PathBuf,
    access: Access,
    metadata: Metadata,
}

struct Access {
    target: PathBuf,
    ask: bool,
    outside: bool,
}

fn read_error(name: &str, error: &io::Error) -> Refusal {
    let reason = match error.kind() {
        io::ErrorKind::NotFound => Reason::Missing,
        io::ErrorKind::PermissionDenied => Reason::NoAccess,
        io::ErrorKind::UnexpectedEof => Reason::Changed,
        _ => Reason::Unreadable,
    };
    Refusal::new(name, reason)
}

fn resolve(path: &Path, name: &str) -> Result<PathBuf, Refusal> {
    path.canonicalize().map_err(|e| read_error(name, &e))
}

/// Keep the spelling below each link to the project, including any inner folder links.
fn project_aliases(named: &Path, root: &Path, name: &str) -> Result<Vec<String>, Refusal> {
    let mut aliases = Vec::new();
    let mut add = |path: &Path, base: &Path| {
        if let Some(parts) = components_under(path, base) {
            aliases.push(parts.join("/"));
        }
    };
    add(named, root);
    if let (Some(parent), Some(leaf)) = (named.parent(), named.file_name()) {
        add(&resolve(parent, name)?.join(leaf), root);
    }
    // The parent above already covers a link directly to the file.
    for prefix in named.ancestors().skip(2) {
        if prefix == root || prefix.parent().is_none() {
            break;
        }
        if components_under(&resolve(prefix, name)?, root).is_some_and(|rest| rest.is_empty()) {
            add(named, prefix);
        }
    }
    Ok(aliases)
}

impl Access {
    fn inspect(policy: &PermissionPolicy, named: &Path, name: &str) -> Result<Self, Refusal> {
        let guard = policy.guard();
        let root = guard.root();
        let (verdict, resolved) = guard.locate(named, root, false);
        let secret = |path: &Path| {
            let reason = if guard.is_protected(path, root) {
                Reason::Protected
            } else {
                Reason::Secret
            };
            Refusal::new(name, reason)
        };
        if verdict == PathVerdict::Secret {
            return Err(secret(named));
        }
        let target = resolve(named, name)?;
        let (actual, rule_path) = guard.locate(&target, root, false);
        if actual == PathVerdict::Secret {
            return Err(secret(&target));
        }
        if resolved != rule_path || actual != verdict {
            return Err(Refusal::new(name, Reason::Changed));
        }
        let aliases = project_aliases(named, root, name)?;
        let original = shown_root(named);
        let matches = |rule: &Rule| {
            let matches_path =
                |path: &str| rule.matches_path("read_file", path, PATHS_CASE_INSENSITIVE);
            matches_path(&rule_path)
                || matches_path(&original)
                || aliases.iter().any(|path| matches_path(path))
        };
        if policy.deny.iter().any(matches) {
            return Err(Refusal::new(name, Reason::Denied));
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
            ReadAnswer::Cancel => Err(Refusal::new(name, Reason::Cancelled)),
        };
        if self.ask {
            confirm(ReadReason::Rule, text::ask(name))?;
        }
        if self.outside {
            let path = shown_root(&self.target);
            if self.target.to_str().is_none() || path.chars().any(char::is_control) {
                return Err(Refusal::new(name, Reason::InvalidName));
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
            .map_err(|e| read_error(name, &e))?;
        if !metadata.is_file() {
            return Err(Refusal::new(name, Reason::NotFile));
        }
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
            .map_err(|e| read_error(name, &e))?;
        selected.unchanged(&file, name)?;
        if bytes.len() as u64 != size {
            return Err(Refusal::new(name, Reason::Changed));
        }
        Ok((selected, bytes))
    }

    fn open(&self, policy: &PermissionPolicy, name: &str) -> Result<File, Refusal> {
        // Re-resolve after the question. Open the checked target, not a possibly retargeted link.
        let current = Access::inspect(policy, &self.named, name)?;
        if current.target != self.access.target || current.outside != self.access.outside {
            return Err(Refusal::new(name, Reason::Changed));
        }
        if current.ask && !self.access.ask {
            return Err(Refusal::new(name, Reason::NeedsApproval));
        }
        self.check_target(name)?;
        let file = File::open(&current.target).map_err(|e| read_error(name, &e))?;
        self.unchanged(&file, name)?;
        Ok(file)
    }

    fn check_target(&self, name: &str) -> Result<(), Refusal> {
        let target = &self.access.target;
        if resolve(&self.named, name)? != *target {
            return Err(Refusal::new(name, Reason::Changed));
        }
        self.check_metadata(target.symlink_metadata(), name)
    }

    fn check_metadata(&self, result: io::Result<Metadata>, name: &str) -> Result<(), Refusal> {
        let metadata = result.map_err(|e| read_error(name, &e))?;
        if !same_file(&self.metadata, &metadata) {
            return Err(Refusal::new(name, Reason::Changed));
        }
        Ok(())
    }

    fn unchanged(&self, file: &File, name: &str) -> Result<(), Refusal> {
        self.check_target(name)?;
        self.check_metadata(file.metadata(), name)
    }

    pub(super) fn recheck(
        &self,
        policy: &PermissionPolicy,
        name: &str,
        bytes: &[u8],
    ) -> Result<(), Refusal> {
        let mut file = self.open(policy, name)?;
        let mut buffer = [0u8; 32 * 1024];
        for part in bytes.chunks(buffer.len()) {
            let chunk = &mut buffer[..part.len()];
            file.read_exact(chunk).map_err(|e| read_error(name, &e))?;
            if chunk != part {
                return Err(Refusal::new(name, Reason::Changed));
            }
        }
        if file
            .read(&mut buffer[..1])
            .map_err(|e| read_error(name, &e))?
            != 0
        {
            return Err(Refusal::new(name, Reason::Changed));
        }
        self.unchanged(&file, name)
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
