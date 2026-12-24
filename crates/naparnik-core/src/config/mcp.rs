//! `[mcp_servers.<name>]`: external MCP servers whose tools become client tools.
//!
//! A server is either a child process (`command` + `args` + `env` + `cwd`) or a streamable HTTP
//! endpoint (`url` + `headers`). Values of `env` and `headers` may reference environment
//! variables as `${VAR}`; they stay unexpanded here ([`EnvTemplate`]) and are expanded only when the
//! server is started, into [`SecretValue`]s whose `Debug` never shows the value.
//!
//! Every server records the layer that defined it ([`McpSource`]): servers of a project file run
//! commands, so they start only in a trusted project. A later layer replaces a server of the same
//! name as a whole (fields are not merged); a project file replaces a user's server only when the
//! project is trusted ([`merge_project`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use super::EnvSource;
use super::pins::{FilePins, changed_file};
use crate::sandbox::loader_env::is_loader_env;
use crate::text;
use crate::tool::SCRUBBED_ENV;

/// Names of Naparnik's own server tools: a client tool list entry with such a server name would
/// shadow the server-side tool, so these names are refused at load.
pub const RESERVED_MCP_SERVER_NAMES: &[&str] = &["syntax-checker", "knowledge-hub", "web"];
/// Default of `startup_timeout_sec`.
pub const DEFAULT_MCP_STARTUP_TIMEOUT_SEC: u64 = 10;
/// Default of `tool_timeout_sec`.
pub const DEFAULT_MCP_TOOL_TIMEOUT_SEC: u64 = 60;

/// A server name: `[a-z0-9-]+`, not one of [`RESERVED_MCP_SERVER_NAMES`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct McpServerName(String);

impl McpServerName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for McpServerName {
    type Error = String;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        let valid = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !valid {
            return Err(format!(
                "{} {name:?}: {}",
                text::MCP_SERVER,
                text::MCP_BAD_NAME
            ));
        }
        if RESERVED_MCP_SERVER_NAMES.contains(&name.as_str()) {
            return Err(format!(
                "{} {name:?}: {}",
                text::MCP_SERVER,
                text::MCP_RESERVED_NAME
            ));
        }
        Ok(Self(name))
    }
}

impl fmt::Display for McpServerName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A configured value that may reference environment variables as `${VAR}`, kept as written.
/// `Debug` shows only the names of the referenced variables, never the text (a header may hold a
/// literal token).
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct EnvTemplate(String);

impl EnvTemplate {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// Names of the `${VAR}` references, in order.
    pub fn references(&self) -> Vec<&str> {
        let mut names = Vec::new();
        let mut rest = self.0.as_str();
        while let Some(start) = rest.find("${") {
            let after = &rest[start + 2..];
            match after.find('}') {
                Some(end) if is_var_name(&after[..end]) => {
                    names.push(&after[..end]);
                    rest = &after[end + 1..];
                }
                _ => rest = after,
            }
        }
        names
    }

    /// The value with every `${VAR}` replaced from `env`; any other `$` stays as is.
    pub fn expand(&self, env: &dyn EnvSource) -> Result<SecretValue, ExpandError> {
        let mut out = String::with_capacity(self.0.len());
        let mut rest = self.0.as_str();
        while let Some(start) = rest.find("${") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            match after.find('}') {
                Some(end) if is_var_name(&after[..end]) => {
                    let name = &after[..end];
                    let value = env.var(name).ok_or_else(|| ExpandError {
                        variable: name.to_owned(),
                    })?;
                    out.push_str(&value);
                    rest = &after[end + 1..];
                }
                _ => {
                    out.push_str("${");
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        Ok(SecretValue(out))
    }
}

impl fmt::Debug for EnvTemplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnvTemplate")
            .field("references", &self.references())
            .finish_non_exhaustive()
    }
}

fn is_var_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// An expanded `env` or header value. `Debug` and `Display` print `***`; only
/// [`SecretValue::expose`] gives the text.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretValue(String);

impl SecretValue {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl fmt::Display for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// A `${VAR}` reference to a variable that is not set. Names the variable only.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{} {variable}", text::MCP_VAR_NOT_SET)]
pub struct ExpandError {
    pub variable: String,
}

/// The layer that defined a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpSource {
    /// The user's settings file (or the environment / command line): always started.
    User,
    /// The project's settings file: started only in a trusted project.
    Project,
}

/// How to reach a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpTransport {
    /// A child process speaking MCP over stdin/stdout.
    Stdio {
        command: String,
        args: Vec<String>,
        /// Added to the scrubbed environment of the child (values expanded at start).
        env: BTreeMap<String, EnvTemplate>,
        /// Working directory; relative to the project root. Default: the project root.
        cwd: Option<PathBuf>,
        /// The process starts in the sandbox of commands, or not at all.
        sandbox: bool,
    },
    /// A streamable HTTP endpoint.
    Http {
        url: String,
        /// Sent with every request (values expanded at start).
        headers: BTreeMap<String, EnvTemplate>,
        /// The client id for the sign-in (OAuth), for a server that registers no clients itself.
        oauth_client_id: Option<String>,
    },
}

impl McpTransport {
    /// `stdio` or `http`, for status lines.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Stdio { .. } => "stdio",
            Self::Http { .. } => "http",
        }
    }

    /// The server is a process that starts in the sandbox of commands.
    pub fn is_sandboxed(&self) -> bool {
        matches!(self, Self::Stdio { sandbox: true, .. })
    }

    /// "In the sandbox" or "without the sandbox", for the user; `None`: not a process of ours.
    pub fn sandbox_label(&self) -> Option<&'static str> {
        match self {
            Self::Stdio { sandbox: true, .. } => Some(text::MCP_IN_SANDBOX),
            Self::Stdio { sandbox: false, .. } => Some(text::MCP_WITHOUT_SANDBOX),
            Self::Http { .. } => None,
        }
    }

    /// The variables of naparnik's environment that `env` or `headers` hand to the server by
    /// `${VAR}`, in words for the user; `None`: no such variables.
    pub fn variables_label(&self) -> Option<String> {
        let (Self::Stdio { env: table, .. } | Self::Http { headers: table, .. }) = self;
        let names: BTreeSet<&str> = table.values().flat_map(EnvTemplate::references).collect();
        let names: Vec<&str> = names.into_iter().collect();
        (!names.is_empty()).then(|| text::mcp_variables(&names.join(", ")))
    }

    /// The argument list of a stdio server and the directory it starts in (empty: the project
    /// root), as [`super::pins`] takes them.
    pub(super) fn command_line(&self) -> Option<(Vec<String>, &Path)> {
        let Self::Stdio {
            command, args, cwd, ..
        } = self
        else {
            return None;
        };
        let line = std::iter::once(command).chain(args).cloned().collect();
        let dir = cwd.as_deref().unwrap_or(Path::new(""));
        Some((line, dir))
    }
}

/// One effective `[mcp_servers.<name>]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerConfig {
    pub name: McpServerName,
    pub source: McpSource,
    pub transport: McpTransport,
    pub enabled: bool,
    pub startup_timeout: Duration,
    pub tool_timeout: Duration,
    /// Only these tools (names as the server gives them; `*` matches any run of characters).
    /// `None`: all tools.
    pub tools_allow: Option<Vec<String>>,
    /// Never these tools (same syntax); wins over `tools_allow`.
    pub tools_deny: Vec<String>,
}

impl McpServerConfig {
    /// `tool` (the server's own name for it) passes `tools_allow` and `tools_deny`.
    pub fn tool_enabled(&self, tool: &str) -> bool {
        let allowed = self
            .tools_allow
            .as_ref()
            .is_none_or(|allow| allow.iter().any(|p| wildcard_match(p, tool)));
        allowed && !self.tools_deny.iter().any(|p| wildcard_match(p, tool))
    }

    /// The file of the project at `root` that a server of the project's settings names and that
    /// is not the one in `pins` ([`changed_file`]): the server must not start then.
    pub fn changed_file(&self, root: &Path, pins: &FilePins) -> Option<String> {
        if self.source == McpSource::User {
            return None;
        }
        let (command, dir) = self.transport.command_line()?;
        changed_file(&command, dir, root, root, pins)
    }
}

/// `pattern` with `*` (any run of characters) matches the whole of `text`.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(first) = parts.next() else {
        return text.is_empty();
    };
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

/// `[mcp_servers.<name>]` of one layer, as written.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawServer")]
pub struct McpServerLayer {
    pub transport: McpTransport,
    pub enabled: bool,
    pub startup_timeout_sec: u64,
    pub tool_timeout_sec: u64,
    pub tools_allow: Option<Vec<String>>,
    pub tools_deny: Vec<String>,
}

impl McpServerLayer {
    /// What the server runs or reaches, as written: `command args…` or the url (no `env`, no
    /// headers: they may hold secrets), after its name and whether it runs in the sandbox.
    pub fn describe(&self, name: &McpServerName) -> String {
        let what = match &self.transport {
            McpTransport::Stdio { command, args, .. } => std::iter::once(command.as_str())
                .chain(args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" "),
            McpTransport::Http { url, .. } => url.clone(),
        };
        match self.transport.sandbox_label() {
            Some(label) => format!("{name} ({label}): {what}"),
            None => format!("{name}: {what}"),
        }
    }

    /// A line of its own about the variables the server gets: in the one of [`Self::describe`]
    /// they could push the command out of a question that cuts long lines.
    pub fn describe_variables(&self, name: &McpServerName) -> Option<String> {
        let label = self.transport.variables_label()?;
        Some(format!("{name}: {label}"))
    }

    /// The effective entry of server `name` defined in `source`.
    pub fn to_config(&self, name: McpServerName, source: McpSource) -> McpServerConfig {
        McpServerConfig {
            name,
            source,
            transport: self.transport.clone(),
            enabled: self.enabled,
            startup_timeout: Duration::from_secs(self.startup_timeout_sec),
            tool_timeout: Duration::from_secs(self.tool_timeout_sec),
            tools_allow: self.tools_allow.clone(),
            tools_deny: self.tools_deny.clone(),
        }
    }
}

/// The table as written; checked by `TryFrom` (exactly one transport, positive timeouts).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawServer {
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<BTreeMap<String, EnvTemplate>>,
    cwd: Option<PathBuf>,
    sandbox: Option<bool>,
    url: Option<String>,
    headers: Option<BTreeMap<String, EnvTemplate>>,
    oauth_client_id: Option<String>,
    enabled: Option<bool>,
    startup_timeout_sec: Option<u64>,
    tool_timeout_sec: Option<u64>,
    tools_allow: Option<Vec<String>>,
    tools_deny: Option<Vec<String>>,
}

impl RawServer {
    fn stdio(&mut self, command: String) -> Result<McpTransport, String> {
        if self.headers.is_some() {
            return Err(text::MCP_HEADERS_WITHOUT_URL.to_owned());
        }
        if self.oauth_client_id.is_some() {
            return Err(text::MCP_ID_WITHOUT_URL.to_owned());
        }
        if command.trim().is_empty() {
            return Err(text::MCP_EMPTY_COMMAND.to_owned());
        }
        if let Some(env) = &self.env {
            check_no_scrubbed("env", env)?;
            check_no_loader(env, self.sandbox)?;
        }
        Ok(McpTransport::Stdio {
            command,
            args: self.args.take().unwrap_or_default(),
            env: self.env.take().unwrap_or_default(),
            cwd: self.cwd.take(),
            sandbox: self.sandbox.unwrap_or(false),
        })
    }

    fn http(&mut self, url: String) -> Result<McpTransport, String> {
        if self.args.is_some() || self.env.is_some() || self.cwd.is_some() {
            return Err(text::MCP_PROCESS_FIELDS_WITH_URL.to_owned());
        }
        if self.sandbox.is_some() {
            return Err(text::MCP_SANDBOX_WITH_URL.to_owned());
        }
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(text::MCP_BAD_URL.to_owned());
        }
        if let Some(headers) = &self.headers {
            check_no_scrubbed("headers", headers)?;
        }
        Ok(McpTransport::Http {
            url,
            headers: self.headers.take().unwrap_or_default(),
            oauth_client_id: self
                .oauth_client_id
                .take()
                .filter(|id| !id.trim().is_empty()),
        })
    }
}

impl TryFrom<RawServer> for McpServerLayer {
    type Error = String;

    fn try_from(mut raw: RawServer) -> Result<Self, Self::Error> {
        let transport = match (raw.command.take(), raw.url.take()) {
            (Some(_), Some(_)) | (None, None) => return Err(text::MCP_ONE_TRANSPORT.to_owned()),
            (Some(command), None) => raw.stdio(command)?,
            (None, Some(url)) => raw.http(url)?,
        };
        let startup_timeout_sec = raw
            .startup_timeout_sec
            .unwrap_or(DEFAULT_MCP_STARTUP_TIMEOUT_SEC);
        let tool_timeout_sec = raw.tool_timeout_sec.unwrap_or(DEFAULT_MCP_TOOL_TIMEOUT_SEC);
        if startup_timeout_sec == 0 || tool_timeout_sec == 0 {
            return Err(text::MCP_ZERO_TIMEOUT.to_owned());
        }
        Ok(Self {
            transport,
            enabled: raw.enabled.unwrap_or(true),
            startup_timeout_sec,
            tool_timeout_sec,
            tools_allow: raw.tools_allow,
            tools_deny: raw.tools_deny.unwrap_or_default(),
        })
    }
}

/// `name` is one of [`SCRUBBED_ENV`] (case ignored: Windows variable names ignore it).
fn is_scrubbed(name: &str) -> bool {
    SCRUBBED_ENV.iter().any(|s| s.eq_ignore_ascii_case(name))
}

/// Neither a key of `table` (an `env` variable the child would get) nor a `${VAR}` reference in
/// its values names one of [`SCRUBBED_ENV`]: Naparnik's key never reaches a server.
fn check_no_scrubbed(field: &str, table: &BTreeMap<String, EnvTemplate>) -> Result<(), String> {
    for (key, value) in table {
        let named = (field == "env" && is_scrubbed(key))
            .then_some(key.as_str())
            .or_else(|| value.references().into_iter().find(|r| is_scrubbed(r)));
        if let Some(name) = named {
            return Err(format!("{field}: {name}: {}", text::MCP_SCRUBBED_VAR));
        }
    }
    Ok(())
}

/// With `sandbox = true` the program of the sandbox starts first, outside of it and with the
/// environment of the server: no variable of `env` may load code into it or make it write files
/// ([`is_loader_env`]). Windows has no sandbox. A name with `=` would set the variable before the `=`.
fn check_no_loader(
    env: &BTreeMap<String, EnvTemplate>,
    sandbox: Option<bool>,
) -> Result<(), String> {
    let acts = |key: &&String| is_loader_env(key.split('=').next().unwrap_or_default());
    match env.keys().find(acts) {
        Some(name) if sandbox == Some(true) => {
            Err(format!("env: {name}: {}", text::MCP_LOADER_VAR))
        }
        _ => Ok(()),
    }
}

/// The servers of all layers, by name.
pub type McpServers = BTreeMap<McpServerName, McpServerConfig>;

/// Adds the servers of the project file. A server of the same name as one already there (the
/// user's) replaces it only in a trusted project: an untrusted project never shadows a user's
/// server, which stays and runs. Returns the names of the replaced servers.
pub(crate) fn merge_project(
    into: &mut McpServers,
    layer: &BTreeMap<McpServerName, McpServerLayer>,
    trusted: bool,
) -> Vec<McpServerName> {
    let mut replaced = Vec::new();
    for (name, server) in layer {
        if into.contains_key(name) {
            if !trusted {
                continue;
            }
            replaced.push(name.clone());
        }
        into.insert(
            name.clone(),
            server.to_config(name.clone(), McpSource::Project),
        );
    }
    replaced
}

/// Adds (or replaces, whole) the servers of one layer.
pub(crate) fn merge(
    into: &mut McpServers,
    layer: &BTreeMap<McpServerName, McpServerLayer>,
    source: McpSource,
) {
    for (name, server) in layer {
        into.insert(name.clone(), server.to_config(name.clone(), source));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Env(HashMap<&'static str, &'static str>);

    impl EnvSource for Env {
        fn var(&self, name: &str) -> Option<String> {
            self.0.get(name).map(|v| (*v).to_owned())
        }
    }

    #[test]
    fn names_are_checked() {
        for good in ["its", "a-b-1", "0"] {
            assert!(McpServerName::try_from(good.to_owned()).is_ok(), "{good}");
        }
        for bad in ["", "Its", "a_b", "a.b", "имя", "a b"] {
            let e = McpServerName::try_from(bad.to_owned()).unwrap_err();
            assert!(e.contains(text::MCP_BAD_NAME), "{bad}: {e}");
        }
        for reserved in RESERVED_MCP_SERVER_NAMES {
            let e = McpServerName::try_from((*reserved).to_owned()).unwrap_err();
            assert!(e.contains(text::MCP_RESERVED_NAME), "{reserved}: {e}");
        }
    }

    #[test]
    fn templates_expand_and_hide_values() {
        let env = Env(HashMap::from([("TOKEN", "s3cr3t"), ("_X1", "x")]));
        let t = EnvTemplate::new("Bearer ${TOKEN}/${_X1}/$HOME/${bad-name}/${");
        assert_eq!(t.references(), ["TOKEN", "_X1"]);
        let v = t.expand(&env).unwrap();
        assert_eq!(v.expose(), "Bearer s3cr3t/x/$HOME/${bad-name}/${");
        assert_eq!(format!("{v:?} {v}"), "*** ***");
        let debug = format!("{t:?}");
        assert!(
            debug.contains("TOKEN") && !debug.contains("Bearer"),
            "{debug}"
        );

        let e = EnvTemplate::new("${MISSING}").expand(&env).unwrap_err();
        assert_eq!(e.variable, "MISSING");
    }

    /// Naparnik's key can be neither given to a child (`env` key, `${VAR}` in a value) nor
    /// sent in a header.
    #[test]
    fn the_key_variables_are_refused_in_env_and_headers() {
        for toml in [
            "command = \"x\"\nenv = { NAPARNIK_API_KEY = \"k\" }",
            "command = \"x\"\nenv = { naparnik_api_key_file = \"k\" }",
            "command = \"x\"\nenv = { T = \"a${NAPARNIK_API_KEY}b\" }",
            "command = \"x\"\nenv = { T = \"${NAPARNIK_API_KEY_FILE}\" }",
            "url = \"http://h\"\nheaders = { Authorization = \"Bearer ${NAPARNIK_API_KEY}\" }",
            "url = \"http://h\"\nheaders = { X = \"${Naparnik_Api_Key}\" }",
        ] {
            let e = toml::from_str::<McpServerLayer>(toml).unwrap_err();
            assert!(e.message().contains(text::MCP_SCRUBBED_VAR), "{toml}: {e}");
        }
        // Other variables, and the name only as text (not a reference) are fine.
        for toml in [
            "command = \"x\"\nenv = { T = \"${TOKEN}\", NAPARNIK_X = \"1\" }",
            "url = \"http://h\"\nheaders = { NAPARNIK_API_KEY = \"$NAPARNIK_API_KEY\" }",
        ] {
            assert!(toml::from_str::<McpServerLayer>(toml).is_ok(), "{toml}");
        }
    }

    #[test]
    fn the_client_id_of_the_sign_in_belongs_to_a_url() {
        let toml = "url = \"https://example.com/mcp\"\noauth_client_id = \"demo\"";
        let layer: McpServerLayer = toml::from_str(toml).unwrap();
        assert!(matches!(
            &layer.transport,
            McpTransport::Http { oauth_client_id: Some(id), .. } if id == "demo"
        ));
        let toml = "command = \"x\"\noauth_client_id = \"demo\"";
        let e = toml::from_str::<McpServerLayer>(toml).unwrap_err();
        assert!(e.message().contains(text::MCP_ID_WITHOUT_URL), "{e}");
    }

    /// They would act on the program of the sandbox, which starts outside of it.
    #[test]
    fn variables_of_the_loader_are_refused_only_with_the_sandbox() {
        let server = |name: &str, sandbox: bool| {
            let toml =
                format!("command = \"x\"\nsandbox = {sandbox}\nenv = {{ \"{name}\" = \"v\" }}");
            toml::from_str::<McpServerLayer>(&toml)
        };
        for name in [
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
            "GCONV_PATH",
            "GCONV_PATH=/x:",
            "GLIBC_TUNABLES",
            "MallocLogFile",
        ] {
            let e = server(name, true).unwrap_err();
            let message = e.message();
            assert!(message.contains(text::MCP_LOADER_VAR), "{name}: {e}");
            assert!(message.contains(name), "{e}");
            assert!(server(name, false).is_ok(), "{name}");
        }
        for name in ["ld_preload", "OLD_PATH", "PATH", "NODE_OPTIONS"] {
            assert!(server(name, true).is_ok(), "{name}");
        }
    }

    #[test]
    fn the_variables_a_server_gets_are_named_without_their_values() {
        for (toml, shown) in [
            (
                "command = \"x\"\nenv = { A = \"${TOKEN}\", B = \"${HOME}/${TOKEN}\", C = \"c\" }",
                Some("s: получает переменные среды: HOME, TOKEN"),
            ),
            (
                "url = \"http://h\"\nheaders = { A = \"Bearer ${TOKEN}\" }",
                Some("s: получает переменные среды: TOKEN"),
            ),
            ("command = \"x\"\nenv = { A = \"a\" }", None),
        ] {
            let layer: McpServerLayer = toml::from_str(toml).unwrap();
            let name = McpServerName::try_from("s".to_owned()).unwrap();
            assert_eq!(layer.describe_variables(&name).as_deref(), shown, "{toml}");
        }
    }

    #[test]
    fn tool_filters() {
        let layer: McpServerLayer = toml::from_str(
            "command = \"x\"\ntools_allow = [\"get_*\", \"echo\"]\ntools_deny = [\"get_secret*\"]",
        )
        .unwrap();
        let name = McpServerName::try_from("s".to_owned()).unwrap();
        let c = layer.to_config(name, McpSource::User);
        assert!(c.tool_enabled("echo"));
        assert!(c.tool_enabled("get_page"));
        assert!(!c.tool_enabled("get_secret_key"));
        assert!(!c.tool_enabled("put_page"));
        assert!(!c.tool_enabled("echo2"));

        assert!(wildcard_match("*", ""));
        assert!(wildcard_match("a*b*c", "aXbYc"));
        assert!(!wildcard_match("a*b*c", "aXbY"));
        assert!(!wildcard_match("ab*ba", "aba"));
    }
}
