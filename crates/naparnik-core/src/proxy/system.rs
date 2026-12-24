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
    pub automatic: Automatic,
    pub unusable: Unusable,
    /// Why the settings could not be read, in short and for the screen; the rest is empty then.
    pub unread: Option<String>,
}

/// The ways of a system to find its proxy by itself. They are not carried out, only told of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Automatic {
    /// With a script (PAC).
    pub script: bool,
    /// In the network (WPAD).
    pub detection: bool,
    /// Whether one of them is on could not be read.
    pub unknown: bool,
}

impl Automatic {
    /// The value `AutoConfigURL` of `Internet Settings` and the value `DefaultConnectionSettings` of its
    /// key `Connections`, or the errors of reading them: those must not cost the proxy itself.
    pub fn of_windows<E>(
        script: Result<Option<String>, E>,
        connection: Result<Option<Vec<u8>>, E>,
    ) -> Self {
        Self {
            unknown: script.is_err() || connection.is_err(),
            script: matches!(script, Ok(Some(address)) if !address.trim().is_empty()),
            detection: matches!(connection, Ok(Some(settings)) if detects(&settings)),
        }
    }
}

/// Whether "Automatically detect settings" is on: a bit of the flags in `DefaultConnectionSettings`
/// (`PROXY_TYPE_AUTO_DETECT` of `wininet.h`), which come after two numbers of four bytes. A value too
/// short for them says nothing.
fn detects(connection: &[u8]) -> bool {
    const FLAGS_AT: usize = 8;
    const AUTO_DETECT: u8 = 0x08;
    let flags = connection.get(FLAGS_AT);
    flags.is_some_and(|flags| flags & AUTO_DETECT != 0)
}

/// The addresses that have a proxy in the settings, but one that cannot be used: a SOCKS one, or an
/// address that is not one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Unusable {
    pub http: bool,
    pub https: bool,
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
    pub automatic: Automatic,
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
            automatic: values.automatic,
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
            found.take(Some(server), Some(server), false);
        }
        found
    }

    /// `http=...`, `https=...`, `ftp=...`, `socks=...`; an address without a protocol is for those the
    /// list does not name.
    fn take_list<'a>(&mut self, entries: impl Iterator<Item = &'a str>) {
        let (mut http, mut https, mut other) = (None, None, None);
        let mut socks = false;
        for entry in entries {
            match protocol(entry) {
                Some(("http", address)) => http = Some(address),
                Some(("https", address)) => https = Some(address),
                Some(("socks", _)) => socks = true,
                Some(_) => {}
                None => other = Some(entry),
            }
        }
        self.take(http.or(other), https.or(other), socks);
    }

    /// The settings for `http` and for `https`. One that is not an address is noted, and so is `socks`:
    /// the system would send there what has no proxy of its own.
    fn take(&mut self, http: Option<&str>, https: Option<&str>, socks: bool) {
        self.http = http.and_then(address);
        self.https = https.and_then(address);
        self.unusable = Unusable {
            http: self.http.is_none() && (http.is_some() || socks),
            https: self.https.is_none() && (https.is_some() || socks),
        };
    }

    /// `text`: the output of `scutil --proxy` on macOS; `None` when it is not that, or not all of it.
    pub fn of_macos(text: &str) -> Option<Self> {
        let (values, exceptions) = scutil(text)?;
        let on = |name: &str| values.get(name) == Some(&"1");
        let mut found = Self {
            automatic: Automatic {
                script: on("ProxyAutoConfigEnable"),
                detection: on("ProxyAutoDiscoveryEnable"),
                unknown: false,
            },
            ..Self::default()
        };
        let place = |kind: &str| {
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
        let http = on("HTTPEnable").then(|| place("HTTP").unwrap_or_default());
        let https = on("HTTPSEnable").then(|| place("HTTPS").unwrap_or_default());
        found.take(http.as_deref(), https.as_deref(), on("SOCKSEnable"));
        let plain = on("ExcludeSimpleHostnames").then_some("<local>");
        found.bypass = Bypass::of_system(exceptions.into_iter().chain(plain));
        Some(found)
    }

    pub fn is_set(&self) -> bool {
        self.http.is_some() || self.https.is_some()
    }

    /// Whether the settings name a proxy that cannot be used.
    pub fn has_unusable(&self) -> bool {
        self.unusable.http || self.unusable.https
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
/// `ExceptionsList`. The dictionaries inside (`__SCOPED__`, one for each interface) are left out, and so
/// are the lines of a script kept in the settings, braces and all: a value of the dictionary has its
/// indent and a name of one word. `None` when the text is not one whole dictionary.
fn scutil(text: &str) -> Option<(HashMap<&str, &str>, Vec<&str>)> {
    const INDENT: &str = "  ";
    let inside = text.trim().strip_prefix("<dictionary> {")?;
    let inside = inside.strip_suffix("\n}")?;
    let mut values = HashMap::new();
    let mut exceptions = Vec::new();
    // The name of the open dictionary or array; what is open inside it does not matter.
    let mut open: Option<&str> = None;
    for line in inside.lines() {
        let Some(line) = line.strip_prefix(INDENT) else {
            continue;
        };
        if let Some(name) = open {
            if line == "}" {
                open = None;
            } else if name == "ExceptionsList"
                && let Some((_, value)) = line.split_once(" : ")
            {
                exceptions.push(value.trim());
            }
        } else if let Some((name, value)) = line.split_once(" : ")
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            if matches!(value, "<dictionary> {" | "<array> {") {
                open = Some(name);
            } else {
                values.insert(name, value.trim());
            }
        }
    }
    open.is_none().then_some((values, exceptions))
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
            assert!(!found.has_unusable(), "{server}");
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
            assert!(!found.has_unusable(), "{server}");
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
        let automatic = Automatic {
            script: true,
            detection: true,
            unknown: false,
        };
        let off = SystemProxy::of_windows(&WindowsValues {
            enabled: false,
            server: "web.example.com:8080".to_owned(),
            bypass: "<local>".to_owned(),
            automatic,
        });
        assert!(!off.is_set() && !off.has_unusable());
        assert_eq!(off.automatic, automatic);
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
            assert!(
                !found.is_set() && found.has_unusable(),
                "{server}: {found:?}"
            );
        }
        assert_eq!(windows("", ""), SystemProxy::default());
    }

    /// It is noted for the addresses it is about. What has no proxy of its own would go to the SOCKS one.
    #[test]
    fn an_unusable_proxy_is_that_of_some_addresses() {
        for (server, http, https) in [
            ("http=a:1;socks=s.example.com:1080", false, true),
            ("https=a:1;socks=s.example.com:1080", true, false),
            ("http=a:1;https=b:2;socks=s.example.com:1080", false, false),
            ("socks=s.example.com:1080", true, true),
            ("http=a:+1", true, false),
            ("http=a:+1;https=b:2", true, false),
            ("http=a:1;b:+2", false, true),
            ("a:+1", true, true),
        ] {
            let found = windows(server, "");
            assert_eq!(found.unusable, Unusable { http, https }, "{server}");
        }
    }

    #[test]
    fn automatic_detection_is_a_bit_of_the_connection_settings() {
        let settings = |flags: u8| [0x46, 0, 0, 0, 7, 0, 0, 0, flags, 0, 0, 0, 0, 0, 0, 0];
        for (flags, on) in [(0x01, false), (0x07, false), (0x09, true), (0x0f, true)] {
            assert_eq!(detects(&settings(flags)), on, "{flags}");
        }
        assert!(!detects(&[0xff; 8]));
        assert!(!detects(&[]));
    }

    #[test]
    fn automatic_settings_that_cannot_be_read_do_not_cost_the_proxy() {
        let connection = vec![0xff; 16];
        let script = |address: &str| Ok(Some(address.to_owned()));
        for (script, connection, expected) in [
            (Ok(None), Ok(None), [false, false, false]),
            (script(" "), Ok(None), [false, false, false]),
            (script("http://a/x.pac"), Err("closed"), [true, false, true]),
            (Err("closed"), Ok(Some(connection)), [false, true, true]),
        ] {
            let automatic = Automatic::of_windows(script, connection);
            let Automatic {
                script,
                detection,
                unknown,
            } = automatic;
            assert_eq!([script, detection, unknown], expected);
            let found = SystemProxy::of_windows(&WindowsValues {
                enabled: true,
                server: "web.example.com:8080".to_owned(),
                automatic,
                ..WindowsValues::default()
            });
            assert_eq!(found.https.as_deref(), HTTP);
            assert_eq!(found.unread, None);
        }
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
        assert_eq!(found.automatic, Automatic::default());
        assert!(!found.has_unusable());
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
        assert!(found.automatic.script && !found.automatic.detection && !found.is_set());
        let found = macos("<dictionary> {\n  ProxyAutoDiscoveryEnable : 1\n}\n");
        assert!(found.automatic.detection && !found.automatic.script);
        let socks = "<dictionary> {\n  SOCKSEnable : 1\n  SOCKSProxy : s.example.com\n}\n";
        let found = macos(socks);
        assert!(found.has_unusable() && !found.is_set());
        let nameless = "<dictionary> {\n  HTTPSEnable : 1\n  HTTPSPort : 3128\n}\n";
        assert!(macos(nameless).unusable.https);
    }

    /// The script itself may be in the settings: it is printed as it is, over many lines.
    #[test]
    fn a_script_in_the_settings_of_macos_is_passed_over() {
        let text = "<dictionary> {
  HTTPSEnable : 1
  HTTPSPort : 3128
  ProxyAutoConfigEnable : 1
  ProxyAutoConfigJavaScript : function FindProxyForURL(url, host) {
  if (isPlainHostName(host)) {
    return \"DIRECT\";
  } else {
    return host == \"a\" ? \"DIRECT\" : \"PROXY inner.example.com:1\";
  }
}
  HTTPSProxy : tls.example.com
}
";
        let found = macos(text);
        assert_eq!(found.https.as_deref(), HTTPS);
        assert!(found.automatic.script);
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
