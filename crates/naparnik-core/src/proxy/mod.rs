//! Which proxy the requests go through. The HTTP clients of the API and of the MCP servers take the
//! proxy variables themselves; when none is set, both ask [`ProxyChoice::for_url`], which knows the
//! settings of the system. The choice is made once, at the start of the program.
//!
//! Never through the system's proxy: this computer (`localhost`, what is below it, loopback
//! addresses, `0.0.0.0` and `[::]`), link-local addresses, the hosts of `NO_PROXY` and those the system excepts.

use url::Url;

use crate::config::EnvSource;
use crate::display::sanitize;

mod bypass;
mod system;
mod target;

pub use bypass::{Bypass, variables_except};
pub use system::{Automatic, SystemProxy, Unusable, WindowsValues};
use target::Target;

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

    /// The system's proxy for this address; `None`: not through it.
    pub fn for_url(&self, url: &Url) -> Option<&str> {
        let proxy = match url.scheme() {
            "http" => self.system.http.as_deref(),
            "https" => self.system.https.as_deref(),
            _ => None,
        }?;
        (!self.excepts(url)).then_some(proxy)
    }

    /// [`Self::for_url`] for an address of the settings; `None` also for what is not an address.
    pub fn for_address(&self, address: &str) -> Option<&str> {
        self.for_url(&Url::parse(address.trim()).ok()?)
    }

    /// Whether this address goes past the system's proxy, whatever that is.
    pub fn excepts_address(&self, address: &str) -> bool {
        Url::parse(address.trim()).is_ok_and(|url| self.excepts(&url))
    }

    /// Whether this address goes directly only because its proxy of the system cannot be used.
    pub fn is_unusable_for(&self, address: &str) -> bool {
        Url::parse(address.trim()).is_ok_and(|url| {
            let unusable = match url.scheme() {
                "http" => self.system.unusable.http,
                "https" => self.system.unusable.https,
                _ => false,
            };
            unusable && !self.excepts(&url)
        })
    }

    fn excepts(&self, url: &Url) -> bool {
        Target::of(url).is_none_or(|target| {
            target.is_near() || self.direct.has(&target) || self.system.bypass.has(&target)
        })
    }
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
                ..WindowsValues::default()
            })
        })
    }

    #[test]
    fn the_system_is_used_when_no_variable_is_set() {
        let choice = choice(&[("PATH", "/bin")]);
        assert_eq!(choice.variable(), None);
        for address in [
            "https://example.com",
            "https://[2001:db8::1]/mcp",
            "https://notlocalhost.example/",
            "https://169.253.0.1/",
        ] {
            assert_eq!(choice.for_address(address), Some(PROXY), "{address}");
            assert!(!choice.excepts_address(address), "{address}");
        }
        for address in [
            // No proxy for this scheme.
            "http://example.com",
            "ftp://example.com",
            "https://git.corp.example",
            "https://intranet",
            "not an address",
        ] {
            assert_eq!(choice.for_address(address), None, "{address}");
        }
    }

    /// Every way to write this computer and the addresses of the link.
    #[test]
    fn what_is_near_never_goes_through_the_proxy_of_the_system() {
        let choice = choice(&[]);
        for host in [
            "LocalHost",
            "localhost.",
            "tracker.localhost",
            "a.b.LOCALHOST.",
            "127.0.0.2",
            "127.1",
            "0x7f000001",
            "[::1]",
            "[0:0:0:0:0:0:0:1]",
            "[::ffff:127.0.0.1]",
            "[::ffff:7f00:2]",
            "0.0.0.0",
            "[::]",
            "[::ffff:0.0.0.0]",
            "169.254.169.254",
            "[::ffff:169.254.1.1]",
            "[fe80::1]",
            "[febf::1]",
        ] {
            let address = format!("https://{host}:8443/mcp");
            assert_eq!(choice.for_address(&address), None, "{address}");
            assert!(choice.excepts_address(&address), "{address}");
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
                assert_eq!(choice.for_address("https://example.com"), None);
            }
        }
    }

    #[test]
    fn no_proxy_holds_for_the_proxy_of_the_system() {
        let choice = choice(&[("no_proxy", "example.com")]);
        assert_eq!(choice.for_address("https://api.example.com"), None);
        assert_eq!(choice.for_address("https://api.example.com./"), None);
        assert_eq!(choice.for_address("https://example.org"), Some(PROXY));
        let all = self::choice(&[("NO_PROXY", "*")]);
        assert_eq!(all.for_address("https://example.org"), None);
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
