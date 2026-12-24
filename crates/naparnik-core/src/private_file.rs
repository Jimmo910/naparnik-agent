//! Files with secrets in the user's settings directory: the API key and the sign-ins to MCP servers.

use std::io::Write as _;
use std::path::Path;

/// Writes `content` as the whole file, with its directory if that is missing. On Unix the file gets
/// mode 0600, also when it already existed; on Windows it has the rights of the user's profile.
pub fn write(path: &Path, content: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(content)?;
    file.sync_all()
}
