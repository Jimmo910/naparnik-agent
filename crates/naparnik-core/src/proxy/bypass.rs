//! The hosts that go past the proxy: `NO_PROXY`, `ProxyOverride` of Windows, the exceptions of macOS.

use std::net::IpAddr;

use url::{Host, Url};

use super::target::{Place, Target, plain_name};

/// A list of hosts, as it was written and as it is compared.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bypass {
    shown: Vec<String>,
    rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    /// `https://host` is about `https` only.
    scheme: Option<String>,
    host: Hosts,
    port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Hosts {
    /// Names without a dot (`<local>`).
    Plain,
    /// The name, or the address as text, with `*` for any characters.
    Pattern(String),
    /// The name and what is below it.
    Domain(String),
    /// Addresses with the same first bits; one address has all of them.
    Network(IpAddr, u8),
}

impl Bypass {
    /// `NO_PROXY`: commas, a name covers what is below it, `*` is every host.
    pub(super) fn of_variable(text: &str) -> Self {
        Self::of(text.split(','), true)
    }

    /// The entries of a system: a name is only itself, `*` stands for any characters.
    pub(super) fn of_system<'a>(entries: impl Iterator<Item = &'a str>) -> Self {
        Self::of(entries, false)
    }

    fn of<'a>(entries: impl Iterator<Item = &'a str>, domains: bool) -> Self {
        let mut list = Self::default();
        for entry in entries.map(str::trim) {
            if let Some(rule) = Rule::parse(entry, domains) {
                list.shown.push(entry.to_owned());
                list.rules.push(rule);
            }
        }
        list
    }

    /// The entries as they were written.
    pub fn entries(&self) -> &[String] {
        &self.shown
    }

    pub(super) fn has(&self, target: &Target<'_>) -> bool {
        self.rules.iter().any(|rule| rule.has(target))
    }
}

/// Whether the HTTP client goes to `address` past the proxy of the variables. It reads `NO_PROXY`
/// itself and more plainly than [`Bypass`]: names and addresses as they are written, no ports, and `*`
/// alone for every name.
pub fn variables_except(no_proxy: &str, address: &str) -> bool {
    let Ok(url) = Url::parse(address.trim()) else {
        return false;
    };
    let mut entries = no_proxy
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty());
    let (ip, name) = match url.host() {
        Some(Host::Domain(name)) => (None, name),
        Some(Host::Ipv4(ip)) => (Some(IpAddr::from(ip)), ""),
        Some(Host::Ipv6(ip)) => (Some(IpAddr::from(ip)), ""),
        None => return false,
    };
    match ip {
        Some(ip) => entries.any(|entry| {
            entry.parse() == Ok(ip) || network(entry).is_some_and(|network| network.has_address(ip))
        }),
        None => entries.any(|entry| {
            let domain = entry.to_ascii_lowercase();
            let domain = domain.strip_prefix('.').unwrap_or(&domain);
            entry == "*" || is_below(domain, name)
        }),
    }
}

impl Rule {
    fn parse(entry: &str, domains: bool) -> Option<Self> {
        if entry.eq_ignore_ascii_case("<local>") {
            return Some(Self {
                scheme: None,
                host: Hosts::Plain,
                port: None,
            });
        }
        // `<-loopback>` and the like: nothing to go past the proxy.
        if entry.is_empty() || entry.starts_with('<') {
            return None;
        }
        let (scheme, entry) = match entry.split_once("://") {
            Some((scheme, rest)) => (Some(scheme.to_ascii_lowercase()), rest),
            None => (None, entry),
        };
        let scheme = scheme.filter(|scheme| scheme != "*");
        let (host, port) = match network(entry) {
            Some(network) => (network, None),
            None => {
                let place = entry.trim_end_matches('/');
                let (host, port) = split_port(place);
                (Hosts::parse(host, domains), port)
            }
        };
        Some(Self { scheme, host, port })
    }

    fn has(&self, target: &Target<'_>) -> bool {
        let is_scheme = |scheme: &String| scheme == target.scheme;
        self.scheme.as_ref().is_none_or(is_scheme)
            && (self.port.is_none() || self.port == target.port)
            && self.host.has(&target.place)
    }
}

impl Hosts {
    /// `host`: a name or an address, that of IPv6 with brackets or without.
    fn parse(host: &str, domains: bool) -> Self {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = bare.parse::<IpAddr>() {
            let ip = ip.to_canonical();
            Self::Network(ip, longest(ip))
        } else if domains && host != "*" {
            let name = host.trim_start_matches("*.").trim_start_matches('.');
            Self::Domain(plain_name(name))
        } else if host.starts_with('.') {
            Self::Pattern(plain_name(&format!("*{host}")))
        } else {
            Self::Pattern(plain_name(bare))
        }
    }

    fn has(&self, place: &Place) -> bool {
        match (self, place) {
            (Self::Plain, Place::Name { plain, .. }) => !plain.contains('.'),
            (Self::Pattern(pattern), Place::Name { plain, ascii }) => {
                fits(pattern, plain) || fits(pattern, ascii)
            }
            (Self::Pattern(pattern), Place::Address(ip)) => fits(pattern, &ip.to_string()),
            (Self::Domain(domain), Place::Name { plain, .. }) => is_below(domain, plain),
            (Self::Network(..), Place::Address(ip)) => self.has_address(*ip),
            (Self::Plain | Self::Domain(_), Place::Address(_))
            | (Self::Network(..), Place::Name { .. }) => false,
        }
    }

    fn has_address(&self, ip: IpAddr) -> bool {
        matches!(self, Self::Network(network, bits) if same_bits(*network, ip, *bits))
    }
}

/// Whether `name` is `domain` or below it.
fn is_below(domain: &str, name: &str) -> bool {
    name.strip_suffix(domain)
        .is_some_and(|before| before.is_empty() || before.ends_with('.'))
}

/// The host and the port of `text`; the host is the whole of it when there is no port.
pub(super) fn split_port(text: &str) -> (&str, Option<u16>) {
    if let Some((host, port)) = text.rsplit_once(':')
        && (host.ends_with(']') || !host.contains(':'))
        // `parse` would take a "+" too.
        && port.bytes().all(|b| b.is_ascii_digit())
        && let Ok(port) = port.parse()
    {
        return (host, Some(port));
    }
    (text, None)
}

/// `10.0.0.0/8`, `fd00::/8`, and `169.254/16` as macOS writes it.
fn network(entry: &str) -> Option<Hosts> {
    let (address, bits) = entry.split_once('/')?;
    let bits: u8 = bits.parse().ok()?;
    let address = if address.contains(':') {
        address.to_owned()
    } else {
        let missing = 3_usize.saturating_sub(address.matches('.').count());
        address.to_owned() + &".0".repeat(missing)
    };
    let address: IpAddr = address.parse().ok()?;
    if bits > longest(address) {
        return None;
    }
    // The IPv4 addresses inside IPv6 are after its first 96 bits.
    let inner = address.to_canonical();
    match bits.checked_sub(96) {
        Some(bits) if inner.is_ipv4() && address.is_ipv6() => Some(Hosts::Network(inner, bits)),
        _ => Some(Hosts::Network(address, bits)),
    }
}

/// How many bits an address of this kind has.
fn longest(address: IpAddr) -> u8 {
    if address.is_ipv4() { 32 } else { 128 }
}

fn same_bits(network: IpAddr, address: IpAddr, bits: u8) -> bool {
    match (network, address) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            let differ = u32::from(a) ^ u32::from(b);
            u32::from(bits) <= differ.leading_zeros()
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            let differ = u128::from(a) ^ u128::from(b);
            u32::from(bits) <= differ.leading_zeros()
        }
        _ => false,
    }
}

/// Whether `text` is `pattern` with something, or nothing, in place of every `*`.
fn fits(pattern: &str, text: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(mut text) = text.strip_prefix(start) else {
        return false;
    };
    let (middle, end) = rest.rsplit_once('*').unwrap_or(("", rest));
    for part in middle.split('*') {
        let Some(at) = text.find(part) else {
            return false;
        };
        text = &text[at + part.len()..];
    }
    text.ends_with(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(list: &Bypass, address: &str) -> bool {
        let url = Url::parse(address).unwrap();
        list.has(&Target::of(&url).unwrap())
    }

    /// Whether `https://<host>/` is in the list of a system with this one entry, and in `NO_PROXY`.
    fn both(entry: &str, host: &str) -> [bool; 2] {
        let address = format!("https://{host}/");
        [
            has(&Bypass::of_system([entry].into_iter()), &address),
            has(&Bypass::of_variable(entry), &address),
        ]
    }

    #[test]
    fn a_pattern_has_any_characters_for_a_star() {
        for (pattern, text) in [
            ("*", "example.com"),
            ("*.example.com", "a.b.example.com"),
            ("10.*", "10.1.2.3"),
            ("a*b*c", "a-b-b-c"),
            ("*mid*", "amidst"),
            ("exact", "exact"),
        ] {
            assert!(fits(pattern, text), "{pattern} {text}");
        }
        for (pattern, text) in [
            ("*.example.com", "example.com"),
            ("10.*", "110.1.2.3"),
            ("a*b*c", "a-c-b"),
            ("ab*ba", "aba"),
            ("exact", "exactly"),
        ] {
            assert!(!fits(pattern, text), "{pattern} {text}");
        }
    }

    #[test]
    fn the_variable_covers_what_is_below_a_name() {
        let list = Bypass::of_variable("example.com, .example.org,10.0.0.0/8 ,192.0.2.7,,h:8080");
        for host in [
            "example.com",
            "a.EXAMPLE.com",
            "example.org",
            "a.example.org",
            "10.200.0.1",
            "192.0.2.7",
        ] {
            assert!(has(&list, &format!("https://{host}")), "{host}");
        }
        for host in ["notexample.com", "example.net", "11.0.0.1", "192.0.2.70"] {
            assert!(!has(&list, &format!("https://{host}")), "{host}");
        }
        assert!(has(&list, "https://h:8080") && !has(&list, "https://h"));
        assert_eq!(list.entries().len(), 5);
        let all = Bypass::of_variable("*");
        assert!(has(&all, "https://example.com") && has(&all, "http://192.0.2.1"));
    }

    #[test]
    fn the_entries_of_a_system_are_exact_but_for_the_stars() {
        let entries = [
            "example.com",
            "*.corp.example",
            "192.168.*",
            "169.254/16",
            "<local>",
            "<-loopback>",
            "fd00::/8",
            "::ffff:10.0.0.0/104",
        ];
        let list = Bypass::of_system(entries.into_iter());
        for host in [
            "example.com",
            "a.corp.example",
            "192.168.3.4",
            "169.254.9.9",
            "intranet",
            "[fd12::1]",
            "10.1.2.3",
        ] {
            assert!(has(&list, &format!("https://{host}")), "{host}");
        }
        for host in [
            "a.example.com",
            "corp.example",
            "169.255.0.1",
            "[fe80::1]",
            "11.1.2.3",
        ] {
            assert!(!has(&list, &format!("https://{host}")), "{host}");
        }
        assert!(!list.entries().contains(&"<-loopback>".to_owned()));
    }

    #[test]
    fn a_name_is_the_same_with_the_dot_of_the_root_and_in_any_case() {
        for (entry, host) in [
            ("api.example.org", "api.example.org."),
            ("API.Example.org.", "api.example.org"),
            ("*.example.org.", "api.EXAMPLE.org"),
            (".example.org", "api.example.org."),
        ] {
            assert_eq!(both(entry, host), [true; 2], "{entry} {host}");
        }
    }

    #[test]
    fn a_russian_name_is_the_same_as_its_punycode() {
        // `xn--e1afmkfd.xn--p1ai` is "пример.рф".
        for (entry, host) in [
            ("Пример.рф", "xn--e1afmkfd.xn--p1ai"),
            ("xn--e1afmkfd.xn--p1ai", "пример.рф"),
            ("*.пример.рф", "git.пример.рф"),
            ("*.XN--E1AFMKFD.xn--p1ai", "git.пример.рф"),
        ] {
            assert_eq!(both(entry, host), [true; 2], "{entry} {host}");
        }
        // A star inside a word, which only the entries of a system may have.
        for entry in ["*мер.рф", "xn--e1a*.xn--p1ai", "*xn--p1ai"] {
            assert_eq!(both(entry, "пример.рф"), [true, false], "{entry}");
        }
        assert_eq!(both("*.пример.рф", "другой.рф"), [false; 2]);
    }

    #[test]
    fn an_address_is_the_same_however_it_is_written() {
        for (entry, host) in [
            ("2001:0db8:0:0:0:0:0:1", "[2001:db8::1]"),
            ("[2001:DB8::0:1]", "[2001:db8::1]"),
            ("[2001:0db8:0:0:0:0:0:1]:443", "[2001:db8::1]"),
            ("::ffff:192.0.2.7", "192.0.2.7"),
            ("192.0.2.7", "[::ffff:192.0.2.7]"),
            ("192.0.2.7:443", "192.0.2.7"),
        ] {
            assert_eq!(both(entry, host), [true; 2], "{entry} {host}");
        }
        for (entry, host) in [
            ("[2001:db8::1]:8443", "[2001:db8::1]"),
            ("2001:db8::1", "[2001:db8::2]"),
            ("192.0.2.7", "192.0.2.70"),
        ] {
            assert_eq!(both(entry, host), [false; 2], "{entry} {host}");
        }
    }

    #[test]
    fn an_entry_with_a_scheme_is_about_that_scheme() {
        let entries = [
            "https://secure.example.org:8443",
            "HTTP://plain.example.org/",
            "https://10.0.0.0/8",
            "*://any.example.org",
        ];
        let list = Bypass::of_system(entries.into_iter());
        for (address, expected) in [
            ("https://secure.example.org:8443", true),
            ("http://secure.example.org:8443", false),
            ("https://secure.example.org", false),
            ("http://plain.example.org", true),
            ("https://plain.example.org", false),
            ("https://10.1.1.1", true),
            ("http://10.1.1.1", false),
            ("https://any.example.org", true),
            ("http://any.example.org", true),
        ] {
            assert_eq!(has(&list, address), expected, "{address}");
        }
    }

    /// The table is what the HTTP client does (hyper-util, `NoProxy::contains`).
    #[test]
    fn the_client_reads_no_proxy_more_plainly() {
        for (list, address, expected) in [
            ("example.org, .Example.com", "https://api.example.com", true),
            ("example.com", "https://example.com", true),
            ("*", "https://example.com", true),
            ("example.com:443", "https://example.com", false),
            ("*.example.com", "https://api.example.com", false),
            ("ample.com,,", "https://example.com", false),
            ("192.0.2.0/24", "https://192.0.2.7", true),
            ("2001:db8:0::1", "https://[2001:db8::1]", true),
            ("*", "https://192.0.2.7", false),
            ("example.com", "not an address", false),
        ] {
            let found = variables_except(list, address);
            assert_eq!(found, expected, "{list} {address}");
        }
    }
}
