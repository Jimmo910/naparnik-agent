//! Which proxy the requests go through. The HTTP clients of the API and of the MCP servers take the
//! proxy variables themselves; when none is set, both ask [`ProxyChoice::for_url`], which knows the
//! settings of the system. The choice is made once, at the start of the program.
//!
//! Never through the system's proxy: this computer (`localhost`, loopback addresses), the hosts of
//! `NO_PROXY` and those the system excepts.

use std::net::IpAddr;

use crate::config::EnvSource;
use crate::display::sanitize;

mod bypass;
mod system;

pub use bypass::Bypass;
pub use system::{SystemProxy, WindowsValues};

/// The variables that name a proxy, as the HTTP clients read them.
const VARIABLES: [&str; 6] = [
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "HTTP_PROXY",
    "http_proxy",
];

/// The variables or the system; the default is no proxy but that of the variables.
#[derive(Debug, Clone, Default)]
pub struct ProxyChoice {
    variable: Option<&'static str>,
    system: SystemProxy,
    /// `NO_PROXY`, which holds for the system's proxy too.
    direct: Bypass,
}

impl ProxyChoice {
    /// `system` is asked only when no proxy variable is set; one set to nothing is set: it means
    /// no proxy.
    pub fn new(env: &dyn EnvSource, system: impl FnOnce() -> SystemProxy) -> Self {
        let set = |name: &&str| env.var(name).is_some();
        if let Some(variable) = VARIABLES.into_iter().find(set) {
            return Self {
                variable: Some(variable),
                ..Self::default()
            };
        }
        let direct = env.var("NO_PROXY").or_else(|| env.var("no_proxy"));
        Self {
            variable: None,
            system: system(),
            direct: Bypass::of_variable(&direct.unwrap_or_default()),
        }
    }

    /// The proxy variable that keeps the settings of the system out.
    pub fn variable(&self) -> Option<&'static str> {
        self.variable
    }

    /// The settings of the system; empty when a variable is set.
    pub fn system(&self) -> &SystemProxy {
        &self.system
    }

    /// The hosts of `NO_PROXY` that go past the system's proxy.
    pub fn direct(&self) -> &Bypass {
        &self.direct
    }

    /// The system's proxy for an address with this scheme, host and port; `None`: not through it.
    pub fn for_url(&self, scheme: &str, host: &str, port: Option<u16>) -> Option<&str> {
        let proxy = match scheme {
            "http" => self.system.http.as_deref(),
            "https" => self.system.https.as_deref(),
            _ => None,
        }?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let past = is_this_computer(host)
            || self.direct.has(host, port)
            || self.system.bypass.has(host, port);
        (!past).then_some(proxy)
    }
}

fn is_this_computer(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// The address of a proxy without the user name, the password and whatever follows the host.
pub fn without_user(address: &str) -> String {
    let scheme_end = address
        .find("://")
        .filter(|&at| is_scheme(&address[..at]))
        .map_or(0, |at| at + "://".len());
    let (scheme, rest) = address.split_at(scheme_end);
    // The last "@": a password may hold one, and "/" too.
    let host = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    let host = host.split(['/', '?', '#']).next().unwrap_or_default();
    sanitize(&format!("{scheme}{host}")).into_owned()
}

fn is_scheme(text: &str) -> bool {
    let allowed = |b: u8| b.is_ascii_alphanumeric() || b"+-.".contains(&b);
    !text.is_empty() && text.bytes().all(allowed)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    const PROXY: &str = "http://proxy.example.com:3128";

    fn choice(vars: &[(&str, &str)]) -> ProxyChoice {
        let env: HashMap<String, String> = vars
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        ProxyChoice::new(&env, || {
            SystemProxy::of_windows(&WindowsValues {
                enabled: true,
                server: "https=proxy.example.com:3128".to_owned(),
                bypass: "*.corp.example;<local>".to_owned(),
                automatic: false,
            })
        })
    }

    #[test]
    fn the_system_is_used_when_no_variable_is_set() {
        let choice = choice(&[("PATH", "/bin")]);
        assert_eq!(choice.variable(), None);
        let at = |scheme: &str, host: &str| choice.for_url(scheme, host, Some(443));
        assert_eq!(at("https", "example.com"), Some(PROXY));
        assert_eq!(at("https", "[2001:db8::1]"), Some(PROXY));
        for (scheme, host) in [
            // No proxy for this scheme.
            ("http", "example.com"),
            ("ftp", "example.com"),
            ("https", "git.corp.example"),
            ("https", "intranet"),
            ("https", "LocalHost"),
            ("https", "127.0.0.2"),
            ("https", "[::1]"),
        ] {
            assert_eq!(at(scheme, host), None, "{scheme} {host}");
        }
    }

    #[test]
    fn a_variable_keeps_the_system_out() {
        for name in VARIABLES {
            for value in [PROXY, ""] {
                let env = HashMap::from([(name.to_owned(), value.to_owned())]);
                let choice = ProxyChoice::new(&env, || panic!("the system was asked"));
                assert_eq!(choice.variable(), Some(name));
                assert!(!choice.system().is_set());
                assert_eq!(choice.for_url("https", "example.com", None), None);
            }
        }
    }

    #[test]
    fn no_proxy_holds_for_the_proxy_of_the_system() {
        let choice = choice(&[("no_proxy", "example.com")]);
        assert_eq!(choice.for_url("https", "api.example.com", None), None);
        assert_eq!(choice.for_url("https", "example.org", None), Some(PROXY));
        let all = self::choice(&[("NO_PROXY", "*")]);
        assert_eq!(all.for_url("https", "example.org", None), None);
    }

    #[test]
    fn the_user_name_and_the_password_are_left_out() {
        for address in [
            "http://ivan:hidden-word@proxy.example.com:3128",
            "http://ivan:hid@den/word#@proxy.example.com:3128/path?q=1",
            "ivan:hidden-word@proxy.example.com:3128",
            "ivan:hid://den-word@proxy.example.com:3128",
        ] {
            let shown = without_user(address);
            assert!(shown.ends_with("proxy.example.com:3128"), "{shown}");
            for secret in ["ivan", "hid", "den", "word", "@"] {
                assert!(!shown.contains(secret), "{address}: {shown}");
            }
        }
    }
}
