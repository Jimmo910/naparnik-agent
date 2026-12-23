//! A build cache of its own for Go in the sandbox: the user's one lies in the home directory,
//! closed for writing there, and `go build` does not start without a cache. It is not opened,
//! because what a command puts into it would run outside the sandbox with the user's next build.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The variable that names the cache. It wins over `go env -w`.
pub(super) const VAR: &str = "GOCACHE";
/// The cache in the session's directory.
const DIR: &str = "naparnik-go-build";

/// The variable to add for a command that may write to the session's directory `session`; none
/// without the sandbox, or when the user's environment has it (`set`; for Go an empty one is not set).
pub(super) fn build_cache(
    set: Option<&OsStr>,
    session: Option<&Path>,
) -> Option<(&'static str, PathBuf)> {
    if set.is_some_and(|value| !value.is_empty()) {
        return None;
    }
    Some((VAR, session?.join(DIR)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_gets_a_cache_only_in_the_sandbox_and_only_if_the_user_has_not_set_one() {
        let session = Path::new("session");
        let own = Some(("GOCACHE", session.join("naparnik-go-build")));
        let set = |value: &'static str| Some(OsStr::new(value));
        assert_eq!(build_cache(None, Some(session)), own);
        assert_eq!(build_cache(set(""), Some(session)), own);
        assert_eq!(build_cache(set("/my/cache"), Some(session)), None);
        assert_eq!(build_cache(set("off"), Some(session)), None);
        assert_eq!(build_cache(None, None), None);
    }
}
