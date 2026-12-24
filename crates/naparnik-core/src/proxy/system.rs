//! What Windows and macOS write about the proxy, as values; reading them is the program's part.

use std::collections::HashMap;
use std::fmt;

use url::Url;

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
    /// The system finds its proxy with a script (PAC): not carried out.
    pub script: bool,
    /// The system looks for its proxy in the network (WPAD): not carried out.
    pub detection: bool,
    /// The settings name a proxy that cannot be used: a SOCKS one, or an address that is not one.
    pub unusable: bool,
    /// Why the settings could not be read, in short and for the screen; the rest is empty then.
    pub unread: Option<String>,
}

impl fmt::Debug for SystemProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown = |address: &Option<String>| address.as_deref().map(without_user);
        f.debug_struct("SystemProxy")
            .field("http", &shown(&self.http))
            .field("https", &shown(&self.https))
            .field("bypass", &self.bypass)
            .field("script", &self.script)
            .field("detection", &self.detection)
            .field("unusable", &self.unusable)
            .field("unread", &self.unread)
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
    /// `AutoConfigURL` is set.
    pub script: bool,
    /// [`Self::detection_in`].
    pub detection: bool,
}

impl WindowsValues {
    /// Whether "Automatically detect settings" is on: a bit of the flags in
    /// `Connections\DefaultConnectionSettings` (`PROXY_TYPE_AUTO_DETECT` of `wininet.h`), which come
    /// after two numbers of four bytes. A value too short for them says nothing.
    pub fn detection_in(connection: &[u8]) -> bool {
        const FLAGS_AT: usize = 8;
        const AUTO_DETECT: u8 = 0x08;
        let flags = connection.get(FLAGS_AT);
        flags.is_some_and(|flags| flags & AUTO_DETECT != 0)
    }
}

impl SystemProxy {
    /// Settings that could not be read, and why.
    pub fn unread(why: String) -> Self {
        Self {
            unread: Some(why),
            ..Self::default()
        }
    }

    pub fn of_windows(values: &WindowsValues) -> Self {
        let mut found = Self {
            script: values.script,
            detection: values.detection,
            ..Self::default()
        };
        if !values.enabled {
            return found;
        }
        found.bypass = Bypass::of_system(entries(&values.bypass));
        let server = values.server.trim();
        if entries(server).any(|entry| protocol(entry).is_some()) {
            found.take_list(entries(server));
        } else if !server.is_empty() {
            found.http = found.taken(server);
            found.https.clone_from(&found.http);
        }
        found
    }

    /// `http=...`, `https=...`, `ftp=...`, `socks=...`; an address without a protocol is for those the
    /// list does not name.
    fn take_list<'a>(&mut self, entries: impl Iterator<Item = &'a str>) {
        let mut socks = false;
        let mut other = None;
        for entry in entries {
            match protocol(entry) {
                Some(("http", address)) => self.http = self.taken(address),
                Some(("https", address)) => self.https = self.taken(address),
                Some(("socks", _)) => socks = true,
                Some(_) => {}
                None => other = self.taken(entry),
            }
        }
        self.http = self.http.take().or_else(|| other.clone());
        self.https = self.https.take().or(other);
        self.note_socks(socks);
    }

    /// `text`: the output of `scutil --proxy` on macOS; `None` when it is not that, or not all of it.
    pub fn of_macos(text: &str) -> Option<Self> {
        let (values, exceptions) = scutil(text)?;
        let on = |name: &str| values.get(name) == Some(&"1");
        let mut found = Self {
            script: on("ProxyAutoConfigEnable"),
            detection: on("ProxyAutoDiscoveryEnable"),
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
        found.note_socks(on("SOCKSEnable"));
        let plain = on("ExcludeSimpleHostnames").then_some("<local>");
        found.bypass = Bypass::of_system(exceptions.into_iter().chain(plain));
        Some(found)
    }

    pub fn is_set(&self) -> bool {
        self.http.is_some() || self.https.is_some()
    }

    /// The system would send to its SOCKS proxy what has no proxy of its own.
    fn note_socks(&mut self, is_set: bool) {
        self.unusable |= is_set && (self.http.is_none() || self.https.is_none());
    }

    /// The address of the setting `text`; one that is not an address is noted.
    fn taken(&mut self, text: &str) -> Option<String> {
        let address = address(text);
        self.unusable |= address.is_none();
        address
    }
}

/// The entries of a list of Windows: semicolons and blanks divide them.
fn entries(list: &str) -> impl Iterator<Item = &str> {
    list.split(|c: char| c == ';' || c.is_whitespace())
        .filter(|entry| !entry.is_empty())
}

/// The protocol and the address of `https=proxy.example.com:3128`; `None` for a plain address, which may
/// hold a "=" in its password.
fn protocol(entry: &str) -> Option<(&'static str, &str)> {
    let (kind, address) = entry.split_once('=')?;
    let known = ["http", "https", "ftp", "socks"];
    let kind = known.into_iter().find(|k| k.eq_ignore_ascii_case(kind))?;
    Some((kind, address))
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
    let (host, port) = split_port(place);
    let is_host = host.starts_with('[')
        || host
            .chars()
            .all(|c| c.is_alphanumeric() || "-._".contains(c));
    let is_user = user
        .bytes()
        .all(|b| b.is_ascii_graphic() && !b"/?#@[]\\\"<>^`{|}".contains(&b));
    let known = matches!(scheme.as_str(), "http" | "https");
    let address = format!("{scheme}://{rest}");
    // The client parses it the same way.
    let is_url = || Url::parse(&address).is_ok_and(|url| url.has_host());
    (known && is_host && is_user && port != Some(0) && is_url()).then_some(address)
}

/// The values of the outer dictionary of `scutil --proxy`, and the entries of its
/// `ExceptionsList`. The dictionaries inside (`__SCOPED__`, one for each interface) are left out.
/// `None` when the text is not one whole dictionary.
fn scutil(text: &str) -> Option<(HashMap<&str, &str>, Vec<&str>)> {
    let mut values = HashMap::new();
    let mut exceptions = Vec::new();
    // The names of the open dictionaries and arrays.
    let mut open: Vec<&str> = Vec::new();
    let mut lines = text.trim().lines().map(str::trim);
    if lines.next()? != "<dictionary> {" {
        return None;
    }
    open.push("");
    for line in lines {
        let (name, value) = line.split_once(" : ").unwrap_or(("", line));
        if line == "}" {
            open.pop()?;
        } else if value.ends_with('{') {
            open.push(name);
        } else if open.len() == 1 {
            values.insert(name, value);
        } else if open.len() == 2 && open.last() == Some(&"ExceptionsList") {
            exceptions.push(value);
        }
    }
    open.is_empty().then_some((values, exceptions))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows(server: &str, bypass: &str) -> SystemProxy {
        SystemProxy::of_windows(&WindowsValues {
            enabled: true,
            server: server.to_owned(),
            bypass: bypass.to_owned(),
            ..WindowsValues::default()
        })
    }

    const HTTP: Option<&str> = Some("http://web.example.com:8080");
    const HTTPS: Option<&str> = Some("http://tls.example.com:3128");

    #[test]
    fn windows_has_one_address_or_one_for_each_kind() {
        for (server, http, https) in [
            ("web.example.com:8080", HTTP, HTTP),
            (" http://web.example.com:8080/ ", HTTP, HTTP),
            (
                "http=web.example.com:8080;https=tls.example.com:3128",
                HTTP,
                HTTPS,
            ),
            (
                "ftp=f.example.com:21; HTTPS=tls.example.com:3128 ; web.example.com:8080",
                HTTP,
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
    }

    #[test]
    fn a_password_with_an_equals_sign_is_no_list() {
        for server in [
            "http://ivan:pa=ss@web.example.com:8080",
            "http://ivan:pa=ss;w=rd@web.example.com:8080",
        ] {
            let found = windows(server, "");
            assert_eq!(found.http.as_deref(), Some(server));
            assert_eq!(found.https, found.http);
            assert!(!found.unusable, "{server}");
        }
        let found = windows("ivan:pa=ss@web.example.com:8080", "");
        let expected = "http://ivan:pa=ss@web.example.com:8080";
        assert_eq!(found.https.as_deref(), Some(expected));
        let found = windows(&format!("https={expected}"), "");
        assert_eq!(found.https.as_deref(), Some(expected));
        assert_eq!(found.http, None);
    }

    #[test]
    fn the_exceptions_of_windows_are_divided_by_semicolons_and_blanks() {
        let list = "*.corp.example 10.*;<local>\t\r\n git.example.org ; ;";
        let found = windows("a:1", list);
        let expected = ["*.corp.example", "10.*", "<local>", "git.example.org"];
        assert_eq!(found.bypass.entries(), expected);
    }

    #[test]
    fn a_proxy_that_is_off_or_cannot_be_used_is_none() {
        let off = SystemProxy::of_windows(&WindowsValues {
            enabled: false,
            server: "web.example.com:8080".to_owned(),
            bypass: "<local>".to_owned(),
            script: true,
            detection: true,
        });
        assert!(!off.is_set() && !off.unusable);
        assert!(off.script && off.detection);
        for server in [
            "socks=s.example.com:1080",
            "socks5://s.example.com:1080",
            "web.example.com:99999",
            "web.example.com:+3128",
            "web.example.com:-1",
            "web.example.com:0",
            "web.example.com:",
            "192.0.2.777:3128",
            "[::1:3128",
            "two words/x",
            "http=",
            "http://",
            "a/b:x@web.example.com:1",
        ] {
            let found = windows(server, "");
            assert!(!found.is_set() && found.unusable, "{server}: {found:?}");
        }
        assert_eq!(windows("", ""), SystemProxy::default());
    }

    /// What has no proxy of its own would go to the SOCKS one.
    #[test]
    fn a_socks_proxy_beside_another_is_noted() {
        for (server, noted) in [
            ("http=web.example.com:8080;socks=s.example.com:1080", true),
            ("https=tls.example.com:3128;socks=s.example.com:1080", true),
            ("http=a:1;https=b:2;socks=s.example.com:1080", false),
        ] {
            let found = windows(server, "");
            assert!(found.is_set());
            assert_eq!(found.unusable, noted, "{server}");
        }
    }

    #[test]
    fn automatic_detection_is_a_bit_of_the_connection_settings() {
        let settings = |flags: u8| [0x46, 0, 0, 0, 7, 0, 0, 0, flags, 0, 0, 0, 0, 0, 0, 0];
        for (flags, on) in [(0x01, false), (0x07, false), (0x09, true), (0x0f, true)] {
            assert_eq!(WindowsValues::detection_in(&settings(flags)), on, "{flags}");
        }
        assert!(!WindowsValues::detection_in(&[0xff; 8]));
        assert!(!WindowsValues::detection_in(&[]));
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

    fn macos(text: &str) -> SystemProxy {
        SystemProxy::of_macos(text).unwrap()
    }

    #[test]
    fn macos_gives_the_outer_dictionary() {
        let found = macos(MACOS);
        assert_eq!(found.http.as_deref(), HTTP);
        assert_eq!(found.https.as_deref(), HTTPS);
        assert!(!found.script && !found.detection && !found.unusable);
        assert_eq!(
            found.bypass.entries(),
            ["*.local", "169.254/16", "example.org", "<local>"]
        );
    }

    #[test]
    fn macos_without_a_proxy_or_with_another_kind() {
        let direct = "<dictionary> {\n  HTTPEnable : 0\n  HTTPProxy : web.example.com\n}\n";
        assert_eq!(macos(direct), SystemProxy::default());
        assert_eq!(macos("<dictionary> {\n}\n"), SystemProxy::default());
        let script = "<dictionary> {\n  ProxyAutoConfigEnable : 1\n  \
                      ProxyAutoConfigURLString : http://example.com/proxy.pac\n}\n";
        let found = macos(script);
        assert!(found.script && !found.detection && !found.is_set());
        let found = macos("<dictionary> {\n  ProxyAutoDiscoveryEnable : 1\n}\n");
        assert!(found.detection && !found.script);
        let socks = "<dictionary> {\n  SOCKSEnable : 1\n  SOCKSProxy : s.example.com\n}\n";
        let found = macos(socks);
        assert!(found.unusable && !found.is_set());
        let nameless = "<dictionary> {\n  HTTPSEnable : 1\n  HTTPSPort : 3128\n}\n";
        assert!(macos(nameless).unusable);
    }

    #[test]
    fn a_text_that_is_not_one_whole_dictionary_is_not_read() {
        let part = &MACOS[..MACOS.len() / 2];
        for text in ["", "No such command", "<dictionary> {", part] {
            assert_eq!(SystemProxy::of_macos(text), None, "{text}");
        }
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
