//! Reading the files of the user's loaded skills ([`crate::workmate::Catalog::user_skill_dirs`])
//! needs no question, in any mode: a skill's text sends the model to the files beside it. Only
//! the question about a path outside the project goes; secrets, `deny` and `ask` rules come
//! first as always.

use std::path::{Path, PathBuf};

use super::{PathAccess, PermissionPolicy, call::Call, components_under, resolve_path};

impl PermissionPolicy {
    /// `dirs` (absolute), with links followed: a call that only reads inside them is not asked
    /// about.
    #[must_use]
    pub fn with_skill_dirs(mut self, dirs: &[PathBuf]) -> Self {
        self.skill_dirs = dirs.iter().map(|dir| resolve_path(dir, dir)).collect();
        self
    }

    /// `call` only reads, and every path of it outside the project really lies in one of the
    /// skill directories.
    pub(super) fn reads_skills(&self, call: &Call<'_>, paths: &[PathAccess], cwd: &Path) -> bool {
        if self.skill_dirs.is_empty() {
            return false;
        }
        let outside = call.reads_outside(&self.guard, paths, cwd);
        let of_a_skill = |path: &PathBuf| {
            let mut dirs = self.skill_dirs.iter();
            dirs.any(|dir| components_under(path, dir).is_some())
        };
        !outside.is_empty() && outside.iter().all(of_a_skill)
    }
}
