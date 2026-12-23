//! MCP roots: the directories a server is told it may work in (the project and those of
//! `/add-dir`) as `file://` URIs. They are the user's paths: only a trusted project gives them,
//! and only to a server on this computer (stdio, or HTTP on localhost that no proxy takes).
//!
//! rmcp marks roots as deprecated (SEP-2577), but BSL Language Server 1.0.7, its newest stable
//! release, learns its directories this way only; hence the lint is off for this module.
#![allow(deprecated)]

use std::fmt::Write as _;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use naparnik_core::config::{EnvSource, McpTransport};
use naparnik_core::sandbox::CommandSandbox;
use rmcp::ErrorData;
use rmcp::model::{
    ClientCapabilities, ClientConfig, Implementation, ListRootsResult, Root, RootsCapabilities,
};
use rmcp::service::{RequestContext, RoleClient};

/// The roots of a session, shared by its servers.
#[derive(Debug)]
pub(crate) struct Roots {
    project: PathBuf,
    added: Mutex<Vec<PathBuf>>,
}

impl Roots {
    pub(crate) fn new(project: PathBuf) -> Self {
        Self {
            project,
            added: Mutex::new(Vec::new()),
        }
    }

    /// Replaces the added directories; whether they changed.
    pub(crate) fn set_added(&self, dirs: &[PathBuf]) -> bool {
        let mut added = self.added.lock().unwrap_or_else(PoisonError::into_inner);
        let changed = added.as_slice() != dirs;
        *added = dirs.to_vec();
        changed
    }

    /// The answer to `roots/list` of a server in `sandbox`, if it is in one: an added directory that
    /// is not there for it is left out. What a server sees is settled at its start, and the policy of
    /// its sandbox does not change.
    fn list(&self, sandbox: Option<&CommandSandbox>) -> ListRootsResult {
        let mut dirs = {
            let added = self.added.lock().unwrap_or_else(PoisonError::into_inner);
            added.clone()
        };
        dirs.retain(|dir| sandbox.is_none_or(|sandbox| sandbox.has_dir(dir)));
        let dirs = std::iter::once(&self.project).chain(&dirs);
        ListRootsResult::new(dirs.map(|dir| root(dir)).collect())
    }
}

/// Our side of an MCP connection: the client identity and, for a server that gets them, the roots.
#[derive(Debug, Clone)]
pub(crate) struct Client {
    pub(crate) roots: Option<Arc<Roots>>,
    /// Where the server runs, when that is the sandbox.
    pub(crate) sandbox: Option<Arc<CommandSandbox>>,
}

impl rmcp::ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        // `ClientCapabilities::builder()` exists only with rmcp's `server` or `macros` feature,
        // which the program itself does not enable (only the test servers do).
        let mut capabilities = ClientCapabilities::default();
        if self.roots.is_some() {
            let mut roots = RootsCapabilities::default();
            roots.list_changed = Some(true);
            capabilities.roots = Some(roots);
        }
        ClientConfig::new(
            capabilities,
            Implementation::new("naparnik", naparnik_core::VERSION),
        )
    }

    async fn list_roots(
        &self,
        _context: RequestContext<RoleClient>,
    ) -> Result<ListRootsResult, ErrorData> {
        let Some(roots) = self.roots.clone() else {
            return Ok(ListRootsResult::default());
        };
        let sandbox = self.sandbox.clone();
        // The sandbox looks at the file system for it.
        let list = tokio::task::spawn_blocking(move || roots.list(sandbox.as_deref()));
        Ok(list.await.unwrap_or_default())
    }
}

/// Whether a server of this transport is on this computer: a child process, or HTTP on localhost
/// that no proxy of `env` takes.
pub(crate) fn is_local(transport: &McpTransport, env: &dyn EnvSource) -> bool {
    match transport {
        McpTransport::Stdio { .. } => true,
        McpTransport::Http { url, .. } => is_local_url(url, env),
    }
}

fn is_local_url(url: &str, env: &dyn EnvSource) -> bool {
    let Ok(uri) = url.parse::<http::Uri>() else {
        return false;
    };
    uri.host().is_some_and(|host| {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        let loopback = host.eq_ignore_ascii_case("localhost")
            || bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        loopback && !proxied(uri.scheme_str(), bare, env)
    })
}

/// Whether the HTTP client of rmcp (reqwest) sends the requests for `host` to a proxy: it takes
/// the proxy variables for localhost too, so the paths would go there. An entry of `NO_PROXY`
/// that is not the host itself (a network, for one) counts as not naming it.
fn proxied(scheme: Option<&str>, host: &str, env: &dyn EnvSource) -> bool {
    // As reqwest reads them: the first of the two that is set, also to nothing.
    let var = |names: [&str; 2]| {
        let set = names.iter().find_map(|name| env.var(name));
        set.unwrap_or_default()
    };
    let own = if scheme == Some("https") {
        ["HTTPS_PROXY", "https_proxy"]
    } else {
        ["HTTP_PROXY", "http_proxy"]
    };
    if var(own).is_empty() && var(["ALL_PROXY", "all_proxy"]).is_empty() {
        return false;
    }
    let address = host.parse::<IpAddr>().ok();
    let direct = var(["NO_PROXY", "no_proxy"]);
    !direct.split(',').map(str::trim).any(|entry| match address {
        // reqwest takes `*` for names only, not for addresses.
        Some(address) => entry.parse::<IpAddr>() == Ok(address),
        None => {
            let name = entry.strip_prefix('.').unwrap_or(entry);
            entry == "*" || name.eq_ignore_ascii_case(host)
        }
    })
}

fn root(dir: &Path) -> Root {
    let uri = file_uri(dir.as_os_str().as_encoded_bytes(), cfg!(windows));
    let root = Root::new(uri);
    match dir.file_name() {
        Some(name) => root.with_name(name.to_string_lossy()),
        None => root,
    }
}

/// The `file://` URI of an absolute path. With `windows`: `\` separates, `C:` is a drive,
/// `\\server\share` a UNC path, and `\\?\` (the form of a resolved path) is left out.
fn file_uri(path: &[u8], windows: bool) -> String {
    if !windows {
        return format!("file://{}", encoded(path));
    }
    let slashed: Vec<u8> = path
        .iter()
        .map(|&byte| if byte == b'\\' { b'/' } else { byte })
        .collect();
    if let Some(unc) = slashed.strip_prefix(b"//?/UNC/") {
        return format!("file://{}", encoded(unc));
    }
    let plain = slashed.strip_prefix(b"//?/").unwrap_or(&slashed);
    match plain.strip_prefix(b"//") {
        Some(unc) => format!("file://{}", encoded(unc)),
        None => format!("file:///{}", encoded(plain)),
    }
}

/// Percent-encodes every byte but the unreserved ones, `/` and `:`.
fn encoded(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn unix_paths_become_encoded_uris() {
        let uri = |path: &str| file_uri(path.as_bytes(), false);
        assert_eq!(uri("/home/u/proj"), "file:///home/u/proj");
        assert_eq!(
            uri("/w/Мой код/a%b#c?d"),
            "file:///w/%D0%9C%D0%BE%D0%B9%20%D0%BA%D0%BE%D0%B4/a%25b%23c%3Fd"
        );
        // A backslash is a character of a name here.
        assert_eq!(uri("/w/a\\b"), "file:///w/a%5Cb");
    }

    #[test]
    fn windows_drive_and_unc_paths_become_uris() {
        let uri = |path: &str| file_uri(path.as_bytes(), true);
        for drive in [r"C:\Users\u\a b", r"\\?\C:\Users\u\a b"] {
            assert_eq!(uri(drive), "file:///C:/Users/u/a%20b", "{drive}");
        }
        for unc in [r"\\host\share\Код", r"\\?\UNC\host\share\Код"] {
            assert_eq!(uri(unc), "file://host/share/%D0%9A%D0%BE%D0%B4", "{unc}");
        }
    }

    #[test]
    fn only_this_computer_is_local() {
        let env = HashMap::<String, String>::new();
        for url in [
            "http://localhost:8025/mcp",
            "http://LocalHost/mcp",
            "http://127.0.0.1:1/mcp",
            "https://[::1]:8443/mcp",
        ] {
            assert!(is_local_url(url, &env), "{url}");
        }
        for url in [
            "http://example.com/mcp",
            "http://localhost.example.com/mcp",
            "http://localhost@example.com/mcp",
            "http://0.0.0.0:1/mcp",
            "http://[2001:db8::1]/mcp",
            "not a url",
        ] {
            assert!(!is_local_url(url, &env), "{url}");
        }
    }

    #[test]
    fn a_server_that_a_proxy_takes_is_not_local() {
        let local = |url: &str, vars: &[(&str, &str)]| {
            let env: HashMap<String, String> = vars
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            is_local_url(url, &env)
        };
        let url = "http://localhost:1/mcp";
        let address = "http://127.0.0.1:1/mcp";
        let proxy = ("HTTP_PROXY", "http://proxy.invalid:3128");
        assert!(!local(url, &[proxy]));
        assert!(!local(url, &[("all_proxy", "http://proxy.invalid:3128")]));
        // The proxy of the other scheme, or an empty one, does not apply.
        assert!(local("https://localhost/mcp", &[proxy]));
        assert!(local(url, &[("HTTP_PROXY", "")]));
        assert!(local(url, &[proxy, ("NO_PROXY", "example.com, localhost")]));
        assert!(local(url, &[proxy, ("no_proxy", "*")]));
        assert!(!local(url, &[proxy, ("NO_PROXY", "127.0.0.1")]));
        assert!(local(
            address,
            &[proxy, ("NO_PROXY", "localhost,127.0.0.1")]
        ));
        assert!(!local(address, &[proxy, ("NO_PROXY", "localhost,*")]));
        assert!(local("http://[::1]:1/mcp", &[proxy, ("NO_PROXY", "::1")]));
    }
}
