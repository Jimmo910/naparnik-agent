//! What Windows and macOS write about the proxy, as values; reading them is the program's part.

use std::collections::HashMap;
use std::fmt;

use super::bypass::{Bypass, split_port};
use super::without_user;

/// The proxy settings of the system.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SystemProxy {
    /// The proxy for `http` addresses.
    pub http: Option<String>,
    /// The proxy for `https` addresses.
    pub https: Option<String>,
    pub bypass: Bypass,
    /// The system finds its proxy with a script (PAC) or by itself (WPAD): not carried out.
    pub automatic: bool,
    /// The settings name a proxy that cannot be used: a SOCKS one, or an address that is not one.
    pub unusable: bool,
}

impl fmt::Debug for SystemProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown = |address: &Option<String>| address.as_deref().map(without_user);
        f.debug_struct("SystemProxy")
            .field("http", &shown(&self.http))
            .field("https", &shown(&self.https))
            .field("bypass", &self.bypass)
            .field("automatic", &self.automatic)
            .field("unusable", &self.unusable)
            .finish()
    }
}

/// The values of `Internet Settings` in the registry of Windows.
#[derive(Clone, Default)]
pub struct WindowsValues {
    /// `ProxyEnable`.
    pub enabled: bool,
    /// `ProxyServer`: one address for all, or `http=...;https=...`.
    pub server: String,
    /// `ProxyOverride`.
    pub bypass: String,
    /// `AutoConfigURL` or `AutoDetect` is set.
    pub automatic: bool,
}

impl SystemProxy {
    pub fn of_windows(values: &WindowsValues) -> Self {
        let mut found = Self {
            automatic: values.automatic,
            ..Self::default()
        };
        if !values.enabled {
            return found;
        }
        found.bypass = Bypass::of_system(values.bypass.split(';'));
        let mut socks = false;
        let entries = values.server.split([';', ' ']).map(str::trim);
        for entry in entries.filter(|entry| !entry.is_empty()) {
            let (kind, text) = match entry.split_once('=') {
                Some((kind, text)) => (kind.trim().to_ascii_lowercase(), text),
                None => (String::new(), entry),
            };
            match kind.as_str() {
                "" => {
                    found.http = found.taken(text);
                    found.https.clone_from(&found.http);
                }
                "http" => found.http = found.taken(text),
                "https" => found.https = found.taken(text),
                "socks" => socks = true,
                _ => {}
            }
        }
        found.unusable |= socks && !found.is_set();
        found
    }

    /// `text`: the output of `scutil --proxy` on macOS.
    pub fn of_macos(text: &str) -> Self {
        let (values, exceptions) = scutil(text);
        let on = |name: &str| values.get(name) == Some(&"1");
        let mut found = Self {
            automatic: on("ProxyAutoConfigEnable") || on("ProxyAutoDiscoveryEnable"),
            ..Self::default()
        };
        let address = |kind: &str| {
            let host = *values.get(format!("{kind}Proxy").as_str())?;
            let host = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host.to_owned()
            };
            Some(match values.get(format!("{kind}Port").as_str()) {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        };
        if on("HTTPEnable") {
            found.http = found.taken(&address("HTTP").unwrap_or_default());
        }
        if on("HTTPSEnable") {
            found.https = found.taken(&address("HTTPS").unwrap_or_default());
        }
        found.unusable |= on("SOCKSEnable") && !found.is_set();
        let plain = on("ExcludeSimpleHostnames").then_some("<local>");
        found.bypass = Bypass::of_system(exceptions.into_iter().chain(plain));
        found
    }

    pub fn is_set(&self) -> bool {
        self.http.is_some() || self.https.is_some()
    }

    /// The address of the setting `text`; one that is not an address is noted.
    fn taken(&mut self, text: &str) -> Option<String> {
        let address = address(text);
        self.unusable |= address.is_none();
        address
    }
}

/// A proxy address with its scheme; `None` for one the HTTP client could not use: it would go
/// past the proxy without a word.
fn address(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches('/');
    let (scheme, rest) = text.split_once("://").unwrap_or(("http", text));
    let scheme = scheme.to_ascii_lowercase();
    let (user, place) = match rest.rsplit_once('@') {
        Some((user, place)) => (user, place),
        None => ("", rest),
    };
    let (host, _) = split_port(place);
    let is_host = match host.strip_prefix('[') {
        Some(inner) => inner
            .strip_suffix(']')
            .is_some_and(|ip| ip.parse::<std::net::Ipv6Addr>().is_ok()),
        None => {
            let allowed = |b: u8| b.is_ascii_alphanumeric() || b"-._".contains(&b);
            !host.is_empty() && host.bytes().all(allowed)
        }
    };
    let is_user = user
        .bytes()
        .all(|b| b.is_ascii_graphic() && !b"/?#@[]\\\"<>^`{|}".contains(&b));
    let known = matches!(scheme.as_str(), "http" | "https");
    (known && is_host && is_user).then(|| format!("{scheme}://{rest}"))
}

/// The values of the outer dictionary of `scutil --proxy`, and the entries of its
/// `ExceptionsList`. The dictionaries inside (`__SCOPED__`, one for each interface) are left out.
fn scutil(text: &str) -> (HashMap<&str, &str>, Vec<&str>) {
    let mut values = HashMap::new();
    let mut exceptions = Vec::new();
    // The names of the open dictionaries and arrays.
    let mut open: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim) {
        let (name, value) = line.split_once(" : ").unwrap_or(("", line));
        if line == "}" {
            open.pop();
        } else if value.ends_with('{') {
            open.push(name);
        } else if open.len() == 1 {
            values.insert(name, value);
        } else if open.len() == 2 && open.last() == Some(&"ExceptionsList") {
            exceptions.push(value);
        }
    }
    (values, exceptions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows(server: &str, bypass: &str) -> SystemProxy {
        SystemProxy::of_windows(&WindowsValues {
            enabled: true,
            server: server.to_owned(),
            bypass: bypass.to_owned(),
            automatic: false,
        })
    }

    const HTTP: Option<&str> = Some("http://web.example.com:8080");
    const HTTPS: Option<&str> = Some("http://tls.example.com:3128");

    #[test]
    fn windows_has_one_address_or_one_for_each_kind() {
        for (server, http, https) in [
            ("web.example.com:8080", HTTP, HTTP),
            ("http://web.example.com:8080/", HTTP, HTTP),
            (
                "http=web.example.com:8080;https=tls.example.com:3128",
                HTTP,
                HTTPS,
            ),
            (
                "ftp=f.example.com:21; HTTPS=tls.example.com:3128 ;socks=s:1080",
                None,
                HTTPS,
            ),
            ("http=web.example.com:8080", HTTP, None),
            (
                "[::1]:3128",
                Some("http://[::1]:3128"),
                Some("http://[::1]:3128"),
            ),
            ("proxy", Some("http://proxy"), Some("http://proxy")),
        ] {
            let found = windows(server, "");
            assert_eq!(found.http.as_deref(), http, "{server}");
            assert_eq!(found.https.as_deref(), https, "{server}");
            assert!(!found.unusable, "{server}");
        }
        assert!(
            windows("a:1", "*.example.com;<local>")
                .bypass
                .entries()
                .len()
                == 2
        );
    }

    #[test]
    fn a_proxy_that_is_off_or_cannot_be_used_is_none() {
        let off = SystemProxy::of_windows(&WindowsValues {
            enabled: false,
            server: "web.example.com:8080".to_owned(),
            bypass: "<local>".to_owned(),
            automatic: true,
        });
        assert!(!off.is_set() && off.automatic && !off.unusable);
        for server in [
            "socks=s.example.com:1080",
            "socks5://s.example.com:1080",
            "web.example.com:99999",
            "two words/x",
            "http=",
            "a/b:x@web.example.com:1",
        ] {
            let found = windows(server, "");
            assert!(!found.is_set() && found.unusable, "{server}: {found:?}");
        }
        assert_eq!(windows("", ""), SystemProxy::default());
    }

    const MACOS: &str = "<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
    2 : example.org
  }
  ExcludeSimpleHostnames : 1
  FTPPassive : 1
  HTTPEnable : 1
  HTTPPort : 8080
  HTTPProxy : web.example.com
  HTTPSEnable : 1
  HTTPSPort : 3128
  HTTPSProxy : tls.example.com
  ProxyAutoConfigEnable : 0
  __SCOPED__ : <dictionary> {
    en0 : <dictionary> {
      ExceptionsList : <array> {
        0 : inner.example.org
      }
      HTTPSPort : 1
      HTTPSProxy : inner.example.com
      ProxyAutoConfigEnable : 1
    }
  }
}
";

    #[test]
    fn macos_gives_the_outer_dictionary() {
        let found = SystemProxy::of_macos(MACOS);
        assert_eq!(found.http.as_deref(), HTTP);
        assert_eq!(found.https.as_deref(), HTTPS);
        assert!(!found.automatic && !found.unusable);
        assert_eq!(
            found.bypass.entries(),
            ["*.local", "169.254/16", "example.org", "<local>"]
        );
    }

    #[test]
    fn macos_without_a_proxy_or_with_another_kind() {
        let direct = "<dictionary> {\n  HTTPEnable : 0\n  HTTPProxy : web.example.com\n}\n";
        assert_eq!(SystemProxy::of_macos(direct), SystemProxy::default());
        assert_eq!(SystemProxy::of_macos(""), SystemProxy::default());
        let script = "<dictionary> {\n  ProxyAutoConfigEnable : 1\n  \
                      ProxyAutoConfigURLString : http://example.com/proxy.pac\n}\n";
        let found = SystemProxy::of_macos(script);
        assert!(found.automatic && !found.is_set());
        let socks = "<dictionary> {\n  SOCKSEnable : 1\n  SOCKSProxy : s.example.com\n}\n";
        let found = SystemProxy::of_macos(socks);
        assert!(found.unusable && !found.is_set());
        let nameless = "<dictionary> {\n  HTTPSEnable : 1\n  HTTPSPort : 3128\n}\n";
        assert!(SystemProxy::of_macos(nameless).unusable);
    }

    #[test]
    fn debug_has_no_password() {
        let found = windows("http://ivan:hidden-word@web.example.com:8080", "");
        assert!(found.is_set());
        let shown = format!("{found:?}");
        assert!(!shown.contains("hidden-word"), "{shown}");
        assert!(shown.contains("web.example.com:8080"), "{shown}");
    }
}
