//! Resolve a call once for both restrictive and permissive rules.
use super::{
    DenyReason, PATHS_CASE_INSENSITIVE, PathAccess, PathGuard, PathVerdict, PermissionPolicy, Risk,
    Rule, Token, has_shell_control, is_mcp_tool, metadata, resolve_path,
};
use std::path::{Path, PathBuf};

use crate::config::attachment_consent;

pub(super) struct Call<'a> {
    tool: &'a str,
    pub(super) summary: &'a str,
    targets: Vec<(String, bool)>,
    file_call: bool,
    chained: bool,
    pub(super) risk: Risk,
    pub(super) mcp: bool,
    pub(super) outside: Option<&'a Path>,
    pub(super) meta: Option<&'a Path>,
}

impl<'a> Call<'a> {
    pub(super) fn inspect(
        policy: &PermissionPolicy,
        tool: &'a str,
        risk: Risk,
        summary: &'a str,
        paths: &'a [PathAccess],
        cwd: &Path,
    ) -> Result<Self, DenyReason> {
        if risk == Risk::Execute
            && tool == "run_command"
            && crate::names::file_key(summary).contains(attachment_consent::FILE)
        {
            return Err(DenyReason::SecretFile(attachment_consent::FILE.into()));
        }
        let skip = policy.skips_confirmations();
        let mut writes = false;
        let mut outside: Option<&Path> = None;
        let mut meta: Option<&Path> = None;
        // The rule text of every path and whether it is outside the project.
        let mut targets: Vec<(String, bool)> = Vec::with_capacity(paths.len());
        for access in paths {
            let (path, write) = match access {
                PathAccess::Read(path) => (path.as_path(), false),
                PathAccess::Write(path) => (path.as_path(), true),
            };
            writes |= write;
            let (verdict, rule_path) = policy.guard.locate(path, cwd, write);
            targets.push((rule_path, verdict == PathVerdict::Outside));
            match verdict {
                PathVerdict::Secret => {
                    return Err(DenyReason::SecretFile(path.to_path_buf()));
                }
                PathVerdict::Outside => outside = outside.or(Some(path)),
                PathVerdict::ProjectMeta => meta = metadata::prompt(meta, path, cwd, skip),
                PathVerdict::Inside => {}
            }
        }
        let mcp = is_mcp_tool(tool);
        let risk = if mcp {
            Risk::Network
        } else if writes && risk == Risk::ReadOnly {
            Risk::Edit
        } else {
            risk
        };

        // File tools are judged by the resolved paths; commands and the rest by the summary.
        let file_call = !targets.is_empty() && matches!(risk, Risk::ReadOnly | Risk::Edit);
        let chained = risk == Risk::Execute && has_shell_control(summary);
        Ok(Self {
            tool,
            summary,
            targets,
            file_call,
            chained,
            risk,
            mcp,
            outside,
            meta,
        })
    }

    /// The paths of a call that only reads which are outside the project, resolved.
    pub(super) fn reads_outside(
        &self,
        guard: &PathGuard,
        paths: &[PathAccess],
        cwd: &Path,
    ) -> Vec<PathBuf> {
        if self.risk != Risk::ReadOnly {
            return Vec::new();
        }
        let read = paths.iter().filter_map(|access| match access {
            PathAccess::Read(path) => Some(path),
            PathAccess::Write(_) => None,
        });
        read.filter(|path| guard.check(path, cwd, false) == PathVerdict::Outside)
            .map(|path| resolve_path(path, cwd))
            .collect()
    }

    /// The rule text of the first path outside the project of a file call.
    pub(super) fn path_outside(&self) -> Option<&str> {
        let mut outside = self.targets.iter().filter(|(_, out)| *out);
        outside
            .next()
            .filter(|_| self.file_call)
            .map(|(path, _)| path.as_str())
    }

    pub(super) fn restricted_by(&self, rule: &Rule) -> bool {
        rule.matches(self.tool, self.summary)
            || (self.file_call
                && self
                    .targets
                    .iter()
                    .any(|(path, _)| rule.matches_path(self.tool, path, PATHS_CASE_INSENSITIVE)))
    }

    pub(super) fn allowed_by(&self, rule: &Rule) -> bool {
        if !self.file_call {
            return self.outside.is_none() && self.summary_allowed_by(rule);
        }
        rule.names_tool(self.tool)
            && self.targets.iter().all(|(path, out)| match rule.pattern() {
                None => !out,
                Some(_) => {
                    rule.matches_path(self.tool, path, PATHS_CASE_INSENSITIVE)
                        && (!out || rule.is_absolute_pattern())
                }
            })
    }

    fn summary_allowed_by(&self, rule: &Rule) -> bool {
        if rule.has_wildcards() {
            return !self.chained && rule.matches(self.tool, self.summary);
        }
        let literal = self.summary.chars().map(Token::Lit);
        rule.names_tool(self.tool)
            && (rule.pattern().is_none() || rule.tokens.iter().cloned().eq(literal))
    }
}
