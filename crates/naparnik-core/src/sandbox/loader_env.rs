//! The variables of the dynamic loader and the sandbox: no program that sets a sandbox up may start
//! with them, the command inside still gets them.
//!
//! The settings of an MCP server refuse them next to `sandbox = true`
//! ([`crate::config::McpServerConfig`]). Those of this process's own environment are carried past
//! the launchers of the Linux sandbox (`/bin/sh` and `bwrap`, then our own program with the second
//! layer: [`super::bwrap::landlock`]): each value travels in a variable of another name
//! ([`launcher_env`]), which no loader reads, and a shell started as the last step, when the
//! sandbox is complete, gives it its own name back and becomes the command ([`restore`]). Not as
//! arguments (`bwrap --setenv`): other users of the computer can read the arguments of a process,
//! and names like `LD_SDK_KEY` belong to services too.

use std::ffi::OsString;

use super::SandboxPolicy;

/// Variables that make the C library load code or change how it works.
const NAMES: [&str; 2] = ["GCONV_PATH", "GLIBC_TUNABLES"];
/// The same for the dynamic loaders of Linux and macOS; `Malloc`: the logs of macOS's allocator.
const PREFIXES: [&str; 3] = ["LD_", "DYLD_", "Malloc"];

/// Before the name of a variable on its way past the launchers.
const CARRIED: &str = "NAPARNIK_PASS_";

/// The variable `name` acts on a program while it starts. Compared with the case, as Linux and
/// macOS do.
pub fn is_loader_env(name: &str) -> bool {
    NAMES.contains(&name) || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// The variables among `vars` that [`restore`] can name: a shell knows no other names, and no
/// loader reads such a one.
pub(super) fn carried(vars: Vec<(String, OsString)>) -> Vec<(String, OsString)> {
    let is_word = |name: &str| name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    vars.into_iter()
        .filter(|(name, _)| is_loader_env(name) && is_word(name))
        .collect()
}

/// `vars` under the names they have on the way, without those `policy` hides from commands.
pub(super) fn launcher_env(
    vars: &[(String, OsString)],
    policy: &SandboxPolicy,
) -> Vec<(String, OsString)> {
    vars.iter()
        .filter(|(name, _)| !policy.hides_env(name))
        .map(|(name, value)| (format!("{CARRIED}{name}"), value.clone()))
        .collect()
}

/// `argv` started with the variables of [`launcher_env`] under their own names; `argv` itself when
/// there are none.
pub(super) fn restore(
    vars: &[(String, OsString)],
    policy: &SandboxPolicy,
    argv: &[String],
) -> Vec<String> {
    let script: String = vars
        .iter()
        .filter(|(name, _)| !policy.hides_env(name))
        .map(|(name, _)| format!("export {name}=\"${CARRIED}{name}\"; unset {CARRIED}{name}; "))
        .collect();
    if script.is_empty() {
        return argv.to_vec();
    }
    let script = format!("{script}exec \"$@\"");
    let mut out = vec!["sh".to_owned(), "-c".to_owned(), script, "sh".to_owned()];
    out.extend(argv.iter().cloned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(names: &[(&str, &str)]) -> Vec<(String, OsString)> {
        names
            .iter()
            .map(|(name, value)| ((*name).to_owned(), OsString::from(value)))
            .collect()
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_variables_of_the_loaders_are_known() {
        for name in [
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "LD_AUDIT",
            "DYLD_INSERT_LIBRARIES",
            "GCONV_PATH",
            "GLIBC_TUNABLES",
            "MallocLogFile",
        ] {
            assert!(is_loader_env(name), "{name}");
        }
        for name in ["ld_preload", "OLD_PATH", "PATH", "LDFLAGS", "GCONV_PATHS"] {
            assert!(!is_loader_env(name), "{name}");
        }
    }

    /// The launcher gets the values under names no loader reads, the command its own names; a
    /// variable the policy hides goes nowhere, nor does a name a shell does not know.
    #[test]
    fn the_values_travel_under_other_names() {
        let policy = SandboxPolicy::default();
        let all = carried(vars(&[
            ("LD_LIBRARY_PATH", "/p/lib"),
            ("GLIBC_TUNABLES", "a=b"),
            ("LD_API_KEY", "hidden"),
            ("LD_X;Y", "odd"),
            ("PATH", "/bin"),
        ]));
        let on_the_way = launcher_env(&all, &policy);
        assert_eq!(
            on_the_way,
            vars(&[
                ("NAPARNIK_PASS_LD_LIBRARY_PATH", "/p/lib"),
                ("NAPARNIK_PASS_GLIBC_TUNABLES", "a=b"),
            ])
        );
        assert!(on_the_way.iter().all(|(name, _)| !is_loader_env(name)));
        let script = "export LD_LIBRARY_PATH=\"$NAPARNIK_PASS_LD_LIBRARY_PATH\"; \
                      unset NAPARNIK_PASS_LD_LIBRARY_PATH; \
                      export GLIBC_TUNABLES=\"$NAPARNIK_PASS_GLIBC_TUNABLES\"; \
                      unset NAPARNIK_PASS_GLIBC_TUNABLES; exec \"$@\"";
        assert_eq!(
            restore(&all, &policy, &strings(&["lint", "a b"])),
            strings(&["sh", "-c", script, "sh", "lint", "a b"])
        );
    }

    #[test]
    fn without_such_variables_the_command_is_as_before() {
        let argv = strings(&["sh", "-c", "echo hi"]);
        let hidden = vars(&[("LD_API_KEY", "hidden")]);
        for vars in [Vec::new(), hidden] {
            assert_eq!(restore(&vars, &SandboxPolicy::default(), &argv), argv);
        }
    }
}
