//! The version line of `naparnik --version` and `naparnik doctor`:
//! `naparnik <version> (<short commit>, <target triple>)`, or `naparnik <version> (<target>)` when
//! the build had no `NAPARNIK_BUILD_COMMIT`. `build.rs` composes the text once
//! ([`crate::version_format::format_version`]) and passes it as `NAPARNIK_BUILD_VERSION`.

/// The program name at the start of the line.
pub const PROGRAM: &str = "naparnik";
/// The version of this binary without the program name (what clap prints after it).
pub fn version() -> &'static str {
    env!("NAPARNIK_BUILD_VERSION")
}

/// The whole line: `naparnik <version> (...)`.
pub fn line() -> String {
    format!("{PROGRAM} {}", version())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The target triple the binary was built for.
    const TARGET: &str = env!("NAPARNIK_BUILD_TARGET");

    #[test]
    fn the_version_is_the_build_time_format_of_this_build() {
        assert_eq!(
            version(),
            crate::version_format::format_version(
                naparnik_core::VERSION,
                Some(env!("NAPARNIK_BUILD_COMMIT_CLEAN")),
                TARGET
            )
        );
    }

    #[test]
    fn the_line_names_the_program_and_this_target() {
        let line = line();
        assert!(line.starts_with("naparnik 0."), "{line}");
        assert!(line.ends_with(&format!("{TARGET})")), "{line}");
        assert!(!TARGET.is_empty() && TARGET != "unknown");
    }
}
