//! The hosts that go past the proxy: `NO_PROXY`, `ProxyOverride` of Windows, the exceptions of macOS.

use std::net::IpAddr;

/// A list of hosts, as it was written and as it is compared.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bypass {
    shown: Vec<String>,
    rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    host: Hosts,
    port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Hosts {
    /// Names without a dot (`<local>`).
    Plain,
    /// The name with `*` for any characters.
    Pattern(String),
    /// The name and what is below it.
    Domain(String),
    /// Addresses with the same first bits.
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

    /// `host` without the brackets of an IPv6 address.
    pub(super) fn has(&self, host: &str, port: Option<u16>) -> bool {
        let host = host.to_ascii_lowercase();
        self.rules
            .iter()
            .any(|rule| (rule.port.is_none() || rule.port == port) && rule.host.has(&host))
    }
}

impl Rule {
    fn parse(entry: &str, domains: bool) -> Option<Self> {
        let entry = entry.to_ascii_lowercase();
        if entry == "<local>" {
            return Some(Hosts::Plain.into());
        }
        // `<-loopback>` and the like: nothing to go past the proxy.
        if entry.is_empty() || entry.starts_with('<') {
            return None;
        }
        let entry = entry.split_once("://").map_or(&*entry, |(_, rest)| rest);
        if let Some(network) = network(entry) {
            return Some(network.into());
        }
        let (host, port) = split_port(entry);
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let host = if domains && host != "*" {
            Hosts::Domain(host.trim_start_matches("*.").trim_matches('.').to_owned())
        } else if host.starts_with('.') {
            Hosts::Pattern(format!("*{host}"))
        } else {
            Hosts::Pattern(host.to_owned())
        };
        Some(Self { host, port })
    }
}

impl From<Hosts> for Rule {
    fn from(host: Hosts) -> Self {
        Self { host, port: None }
    }
}

impl Hosts {
    fn has(&self, host: &str) -> bool {
        let address = host.parse::<IpAddr>().ok();
        match self {
            Self::Plain => address.is_none() && !host.contains('.'),
            Self::Pattern(pattern) => fits(pattern, host),
            Self::Domain(domain) => host
                .strip_suffix(domain.as_str())
                .is_some_and(|before| before.is_empty() || before.ends_with('.')),
            Self::Network(network, bits) => {
                address.is_some_and(|address| same_bits(*network, address, *bits))
            }
        }
    }
}

/// The host and the port of `text`; the host is the whole of it when there is no port.
pub(super) fn split_port(text: &str) -> (&str, Option<u16>) {
    if let Some((host, port)) = text.rsplit_once(':')
        && (host.ends_with(']') || !host.contains(':'))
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
    let longest = if address.is_ipv4() { 32 } else { 128 };
    (bits <= longest).then_some(Hosts::Network(address, bits))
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
            assert!(list.has(host, Some(443)), "{host}");
        }
        for host in ["notexample.com", "example.net", "11.0.0.1", "192.0.2.70"] {
            assert!(!list.has(host, Some(443)), "{host}");
        }
        assert!(list.has("h", Some(8080)) && !list.has("h", Some(443)));
        assert_eq!(list.entries().len(), 5);
        let all = Bypass::of_variable("*");
        assert!(all.has("example.com", None) && all.has("192.0.2.1", None));
    }

    #[test]
    fn the_entries_of_a_system_are_exact_but_for_the_stars() {
        let entries = [
            "example.com",
            "*.corp.example",
            "192.168.*",
            "169.254/16",
            "https://secure.example.org:8443",
            "<local>",
            "<-loopback>",
            "fd00::/8",
        ];
        let list = Bypass::of_system(entries.into_iter());
        for host in [
            "example.com",
            "a.corp.example",
            "192.168.3.4",
            "169.254.9.9",
            "intranet",
            "fd12::1",
        ] {
            assert!(list.has(host, Some(443)), "{host}");
        }
        for host in [
            "a.example.com",
            "corp.example",
            "169.255.0.1",
            "secure.example.org",
            "fe80::1",
        ] {
            assert!(!list.has(host, Some(443)), "{host}");
        }
        assert!(list.has("secure.example.org", Some(8443)));
        assert!(!list.entries().contains(&"<-loopback>".to_owned()));
    }
}
