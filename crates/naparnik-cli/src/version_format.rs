//! The text of the version line, shared by `build.rs` (which composes it once per build, as
//! `NAPARNIK_BUILD_VERSION`) and the tests of the program.

/// The commit id `build.rs` passes on from `NAPARNIK_BUILD_COMMIT`: a short or full hex id, maybe
/// with suffixes such as `-dirty` (for a build of an uncommitted tree), up to 64
/// characters of ASCII letters, digits and `-`, not starting or ending with `-`; anything else
/// (it ends up in a single output line) gives an empty string.
pub fn clean_commit(raw: &str) -> &str {
    let commit = raw.trim();
    let plain = !commit.is_empty()
        && commit.len() <= 64
        && !commit.starts_with('-')
        && !commit.ends_with('-')
        && commit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    if plain { commit } else { "" }
}

/// `<version> (<commit>, <target>)` or `<version> (<target>)`: the text after the program name.
pub fn format_version(version: &str, commit: Option<&str>, target: &str) -> String {
    match commit.map(str::trim).filter(|c| !c.is_empty()) {
        Some(commit) => format!("{version} ({commit}, {target})"),
        None => format!("{version} ({target})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_a_commit() {
        assert_eq!(
            format_version("0.1.0", Some("0123abc"), "aarch64-apple-darwin"),
            "0.1.0 (0123abc, aarch64-apple-darwin)"
        );
    }

    #[test]
    fn a_dirty_commit_is_kept_with_its_suffix() {
        assert_eq!(clean_commit("0123abc-dirty"), "0123abc-dirty");
        assert_eq!(clean_commit(" 0123abc \n"), "0123abc");
        assert_eq!(
            format_version(
                "0.1.0",
                Some(clean_commit("0123abc-dirty")),
                "x86_64-unknown-linux-musl"
            ),
            "0.1.0 (0123abc-dirty, x86_64-unknown-linux-musl)"
        );
    }

    #[test]
    fn anything_but_a_plain_commit_id_is_dropped() {
        for raw in [
            "",
            "-dirty",
            "0123abc-",
            "0123abc dirty",
            "0123abc)\nfake",
            "0123abc_dirty",
            "0123abc/x",
            &"a".repeat(65),
        ] {
            assert_eq!(clean_commit(raw), "", "{raw:?}");
        }
        assert_eq!(clean_commit(&"a".repeat(64)), "a".repeat(64));
    }

    #[test]
    fn without_a_commit() {
        assert_eq!(
            format_version("0.1.0", None, "x86_64-unknown-linux-musl"),
            "0.1.0 (x86_64-unknown-linux-musl)"
        );
        assert_eq!(
            format_version("0.1.0", Some(" "), "x86_64-pc-windows-gnu"),
            "0.1.0 (x86_64-pc-windows-gnu)"
        );
    }
}
