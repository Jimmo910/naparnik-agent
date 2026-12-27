//! The rule that the answer "always" saves.
use super::{PermissionPolicy, PolicyDecision, call::Call, escape_pattern};
use crate::danger;
use crate::protocol::Risk;
use crate::tool::{PathAccess, is_mcp_tool, server_call};
use std::path::Path;

impl PermissionPolicy {
    /// The rule to save for "allow always"; `None`: "always" is not offered. The one place that
    /// decides it, for the engine and the front ends: a rule is returned only if this policy with
    /// it allows the very same call. Never for a dangerous command.
    ///
    /// A file tool gets `tool(<path>)` for a path outside the project (that path only) and its
    /// bare name otherwise: all paths inside. A command or a network call gets exactly its
    /// summary. An MCP tool gets its bare name (every call of that one tool): its summary is the
    /// arguments' JSON, a rule for exactly those arguments would hardly ever match again. A call that
    /// reaches a server without being its tool ([`crate::tool::server_call_name`]) gets
    /// `tool(<server>:*)`: every such call to that server, and none of its tools.
    pub fn always_rule(
        &self,
        tool: &str,
        risk: Risk,
        summary: &str,
        paths: &[PathAccess],
        cwd: &Path,
    ) -> Option<String> {
        if risk == Risk::Execute && danger::classify(summary).is_some() {
            return None;
        }
        let call = Call::inspect(self, tool, risk, summary, paths, cwd).ok()?;
        let rule = match call.path_outside() {
            Some(path) => path_rule(tool, path)?,
            None => plain_rule(tool, risk, summary),
        };
        let mut policy = self.clone();
        policy.add_allow_rule(&rule).ok()?;
        let decision = policy.decide(tool, risk, summary, paths, cwd);
        (decision == PolicyDecision::Allow).then_some(rule)
    }
}

/// The rule for exactly this path outside the project, as [`super::PathGuard::locate`] gives it.
/// `None` when a pattern would cover other paths too: a `\` in it (part of a name, on Windows the
/// separators are `/` here) also matches `/`, and U+FFFD stands for any bytes that are not text.
fn path_rule(tool: &str, path: &str) -> Option<String> {
    let exact = !path.contains(['\\', char::REPLACEMENT_CHARACTER]);
    exact.then(|| format!("{tool}({})", escape_pattern(path)))
}

pub(super) fn plain_rule(tool: &str, risk: Risk, summary: &str) -> String {
    if let Some((server, own)) = server_call(tool) {
        return format!("{own}({}:*)", escape_pattern(server));
    }
    let by_summary = matches!(risk, Risk::Execute | Risk::Network) && !summary.is_empty();
    if by_summary && !is_mcp_tool(tool) {
        format!("{tool}({})", escape_pattern(summary))
    } else {
        tool.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{PermissionMode, PermissionRules};
    use std::path::PathBuf;

    struct Place {
        _tmp: tempfile::TempDir,
        /// Resolved, as rules name it.
        outside: PathBuf,
        root: PathBuf,
    }

    fn place() -> Place {
        let tmp = tempfile::tempdir().unwrap();
        let (outside, root) = (tmp.path().join("outside"), tmp.path().join("proj"));
        for dir in [&outside, &root.join(".git")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        Place {
            outside: outside.canonicalize().unwrap(),
            root,
            _tmp: tmp,
        }
    }

    fn policy(place: &Place, mode: PermissionMode, ask: &[&str]) -> PermissionPolicy {
        let rules = PermissionRules {
            ask: ask.iter().map(|&rule| rule.to_owned()).collect(),
            ..PermissionRules::default()
        };
        PermissionPolicy::new(mode, &rules, &place.root, Vec::new()).unwrap()
    }

    fn read(path: impl Into<PathBuf>) -> PathAccess {
        PathAccess::Read(path.into())
    }

    fn write(path: impl Into<PathBuf>) -> PathAccess {
        PathAccess::Write(path.into())
    }

    #[test]
    fn saved_rules_match_the_exact_summary() {
        let place = place();
        for (tool, risk, summary, other) in [
            (
                "run_command",
                Risk::Execute,
                "cat 'logs/day.txt'",
                r"cat 'logs\day.txt'",
            ),
            (
                "fetch",
                Risk::Network,
                "https://example.com/a/b?q=*",
                r"https://example.com/a\b?q=*",
            ),
        ] {
            let mut policy = policy(&place, PermissionMode::Ask, &[]);
            let rule = policy
                .always_rule(tool, risk, summary, &[], &place.root)
                .unwrap();
            policy.add_allow_rule(&rule).unwrap();
            let decide = |text| policy.decide(tool, risk, text, &[], &place.root);
            assert_eq!(decide(summary), PolicyDecision::Allow);
            assert!(matches!(decide(other), PolicyDecision::Ask { .. }));
        }
    }

    #[test]
    fn restrictive_rules_match_command_patterns() {
        let place = place();
        let rules = PermissionRules {
            deny: vec!["run_command(*a/b*)".into()],
            ask: vec!["run_command(echo c/d)".into()],
            ..PermissionRules::default()
        };
        let policy =
            PermissionPolicy::new(PermissionMode::FullAuto, &rules, &place.root, vec![]).unwrap();
        let decide = |text| policy.decide("run_command", Risk::Execute, text, &[], &place.root);
        assert!(matches!(decide(r"echo a\b"), PolicyDecision::Deny { .. }));
        assert!(matches!(decide(r"echo c\d"), PolicyDecision::Ask { .. }));
    }

    /// Whatever is asked about: with the offered rule the same call is not asked again, and
    /// without one the plain form would not have helped (but for a dangerous command).
    #[test]
    fn an_offered_rule_allows_the_same_call() {
        let place = place();
        let (out, other) = (place.outside.join("a.md"), place.outside.join("b.md"));
        let calls: Vec<(&str, Risk, &str, Vec<PathAccess>)> = vec![
            ("read_file", Risk::ReadOnly, "a", vec![read("a.rs")]),
            ("read_file", Risk::ReadOnly, "a", vec![read(&out)]),
            (
                "read_file",
                Risk::ReadOnly,
                "a",
                vec![read(&out), read("a.rs")],
            ),
            (
                "read_file",
                Risk::ReadOnly,
                "a",
                vec![read(&out), read(&other)],
            ),
            ("edit_file", Risk::Edit, "a", vec![write("a.rs")]),
            ("edit_file", Risk::Edit, "a", vec![write(&out)]),
            ("odd_tool", Risk::ReadOnly, "a", vec![write(&out)]),
            ("edit_file", Risk::Edit, "a", vec![write(".git/config")]),
            (
                "edit_file",
                Risk::Edit,
                "a",
                vec![write(".naparnik/config.toml")],
            ),
            (
                "edit_file",
                Risk::Edit,
                "a",
                vec![write(crate::config::PROJECT_SETTINGS)],
            ),
            ("run_command", Risk::Execute, "cargo test", vec![]),
            ("run_command", Risk::Execute, "cargo test && ls *", vec![]),
            ("run_command", Risk::Execute, "cargo test", vec![read(&out)]),
            ("run_command", Risk::Execute, "rm -rf x", vec![]),
            ("fetch", Risk::Network, "https://example.com/?a=1", vec![]),
            ("mcp__a__b", Risk::ReadOnly, "{}", vec![]),
        ];
        let (mut offered, mut refused) = (0, 0);
        for mode in PermissionMode::ALL {
            for ask in [&[][..], &["read_file", "edit_file", "run_command(cargo *)"]] {
                for (tool, risk, summary, paths) in &calls {
                    let mut policy = policy(&place, mode, ask);
                    let decide =
                        |p: &PermissionPolicy| p.decide(tool, *risk, summary, paths, &place.root);
                    if !matches!(decide(&policy), PolicyDecision::Ask { .. }) {
                        continue;
                    }
                    let what = format!("{mode} {ask:?} {tool} {summary} {paths:?}");
                    let rule = policy.always_rule(tool, *risk, summary, paths, &place.root);
                    let saved = rule.clone();
                    let rule = rule.unwrap_or_else(|| plain_rule(tool, *risk, summary));
                    policy.add_allow_rule(&rule).unwrap();
                    let allowed = decide(&policy) == PolicyDecision::Allow;
                    let dangerous = *summary == "rm -rf x";
                    assert_eq!(allowed && !dangerous, saved.is_some(), "{what}");
                    *(if allowed { &mut offered } else { &mut refused }) += 1;
                }
            }
        }
        assert!(offered > 10 && refused > 10, "{offered} {refused}");
    }

    /// The rule is for that one path: not for a neighbour, the folder, another tool or a name the
    /// wildcard and bracket characters could describe.
    #[test]
    fn a_rule_for_a_path_outside_covers_only_it() {
        let place = place();
        let mut names = vec!["a (1).md", "a [b].md", "a)b(.md", "a].md", "новый файл"];
        if cfg!(not(windows)) {
            names.extend(["a*.md", "a?.md", "[*].md", "[?]", "[[*]]"]);
        }
        let neighbours = [
            "a 1.md",
            "ab.md",
            "a b.md",
            "*.md",
            "x",
            "a*.mdx",
            "",
            "a (1).md/x",
        ];
        for name in names {
            for (tool, risk, write) in [
                ("read_file", Risk::ReadOnly, false),
                ("edit_file", Risk::Edit, true),
            ] {
                let access = |name: &str| {
                    let path = place.outside.join(name);
                    [if write {
                        PathAccess::Write(path)
                    } else {
                        read(path)
                    }]
                };
                let mut policy = policy(&place, PermissionMode::Ask, &[]);
                let rule = policy.always_rule(tool, risk, "x", &access(name), &place.root);
                let rule = rule.unwrap_or_else(|| panic!("no rule for {name}"));
                policy.add_allow_rule(&rule).unwrap();
                let decide =
                    |tool, name: &str| policy.decide(tool, risk, "x", &access(name), &place.root);
                assert_eq!(decide(tool, name), PolicyDecision::Allow, "{rule}");
                assert_ne!(decide("other_tool", name), PolicyDecision::Allow, "{rule}");
                for other in neighbours {
                    assert_ne!(decide(tool, other), PolicyDecision::Allow, "{rule} {other}");
                }
            }
        }
    }

    /// "Always" for reading the resources of a server covers those of that server only, and none of its
    /// tools, whatever they are called; a rule for one of its tools covers no reading.
    #[test]
    fn a_rule_for_the_resources_of_a_server_covers_no_tool() {
        use crate::tool::server_call_name;
        const READ: &str = "read_mcp_resource";
        let place = place();
        let ask = policy(&place, PermissionMode::Ask, &[]);
        let decide = |policy: &PermissionPolicy, tool: &str, summary: &str| {
            policy.decide(tool, Risk::Network, summary, &[], &place.root)
        };
        let (its, other) = (
            server_call_name("its", READ),
            server_call_name("other", READ),
        );
        let summary = "its:docs://1";
        let rule = ask.always_rule(&its, Risk::Network, summary, &[], &place.root);
        assert_eq!(rule.as_deref(), Some("read_mcp_resource(its:*)"));
        let mut allowed = ask.clone();
        allowed.add_allow_rule(&rule.unwrap()).unwrap();
        assert_eq!(decide(&allowed, &its, "its:a b"), PolicyDecision::Allow);
        for tool in ["read_resource", "read_mcp_resource", "_", ""] {
            let tool = format!("mcp__its__{tool}");
            assert_ne!(decide(&allowed, &tool, "its:"), PolicyDecision::Allow);
        }
        assert_ne!(
            decide(&allowed, &other, "other:its:a"),
            PolicyDecision::Allow
        );
        for (rule, covers) in [
            ("mcp__its__read_resource", false),
            ("mcp__its__read_mcp_resource", false),
            ("mcp__its__read_*", false),
            ("mcp__its__*resource", false),
            ("mcp__other__*", false),
            ("mcp__its__*", true),
            ("mcp__*", true),
            (READ, true),
        ] {
            let mut allowed = ask.clone();
            allowed.add_allow_rule(rule).unwrap();
            let decision = decide(&allowed, &its, summary);
            assert_eq!(decision == PolicyDecision::Allow, covers, "{rule}");
        }
    }

    /// No rule rather than a wider one.
    #[cfg(unix)]
    #[test]
    fn a_path_a_pattern_cannot_name_gets_no_rule() {
        use std::os::unix::ffi::OsStrExt as _;
        let place = place();
        let policy = policy(&place, PermissionMode::Ask, &[]);
        for name in [&b"a\\b"[..], b"a\xff"] {
            let paths = [read(place.outside.join(std::ffi::OsStr::from_bytes(name)))];
            let rule = policy.always_rule("read_file", Risk::ReadOnly, "x", &paths, &place.root);
            assert_eq!(rule, None);
        }
    }

    /// Drive letter, separators, case, UNC and device paths.
    #[cfg(windows)]
    #[test]
    fn windows_paths_outside() {
        let place = place();
        let ask = policy(&place, PermissionMode::Ask, &[]);
        let rule = |path: &str| {
            ask.always_rule("read_file", Risk::ReadOnly, "x", &[read(path)], &place.root)
        };
        let expected = Some("read_file(Q:/no such/a [1].md)");
        for path in [
            r"Q:\no such\a [1].md",
            "Q:/no such/a [1].md",
            r"\\?\Q:\no such\a [1].md",
        ] {
            assert_eq!(rule(path).as_deref(), expected, "{path}");
        }
        assert_eq!(rule(r"\\?\Volume{00000000}\a.md"), None);
        let mut with_rule = ask.clone();
        with_rule.add_allow_rule(expected.unwrap()).unwrap();
        let decide = |path: &str| {
            with_rule.decide("read_file", Risk::ReadOnly, "x", &[read(path)], &place.root)
        };
        assert_eq!(decide(r"q:\NO SUCH\A [1].MD"), PolicyDecision::Allow);
        assert_ne!(decide(r"R:\no such\a [1].md"), PolicyDecision::Allow);
        assert_ne!(decide(r"Q:\no such\a 1.md"), PolicyDecision::Allow);
    }
}
