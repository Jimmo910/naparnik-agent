//! Mounts whose paths are all still there when `bwrap` starts.

use super::{BwrapMounts, SandboxError};

impl BwrapMounts {
    /// Every path to mount is still there.
    pub(super) fn all_there(&self) -> bool {
        self.write_roots
            .iter()
            .chain(&self.guards)
            .chain(&self.read_only)
            .chain(&self.hidden_files)
            .chain(&self.hidden_dirs)
            .chain(&self.view.shown)
            .all(|path| path.symlink_metadata().is_ok())
    }
}

/// The mounts `resolve` finds; once more when one of their paths is gone by then (another
/// program's socket, or its whole directory): `bwrap` would fail the command.
pub(super) fn settled(
    resolve: impl Fn() -> Result<BwrapMounts, SandboxError>,
) -> Result<BwrapMounts, SandboxError> {
    let mounts = resolve()?;
    if mounts.all_there() {
        Ok(mounts)
    } else {
        resolve()
    }
}
