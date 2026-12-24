//! Where a request goes, in the one form that the rules about hosts are compared in.

use std::net::IpAddr;

use url::{Host, Url, quirks};

/// The scheme, the host and the port of an address.
pub(super) struct Target<'a> {
    pub(super) scheme: &'a str,
    pub(super) place: Place,
    pub(super) port: Option<u16>,
}

pub(super) enum Place {
    Name {
        /// As [`plain_name`] gives it.
        plain: String,
        /// The same in punycode, for a `*` that stands inside a word of it.
        ascii: String,
    },
    /// An IPv4 address inside an IPv6 one is the IPv4 one.
    Address(IpAddr),
}

impl<'a> Target<'a> {
    /// `None` for an address without a host.
    pub(super) fn of(url: &'a Url) -> Option<Self> {
        let place = match url.host()? {
            Host::Domain(name) => Place::Name {
                plain: plain_name(name),
                ascii: name.strip_suffix('.').unwrap_or(name).to_owned(),
            },
            Host::Ipv4(ip) => Place::Address(ip.into()),
            Host::Ipv6(ip) => Place::Address(IpAddr::from(ip).to_canonical()),
        };
        Some(Self {
            scheme: url.scheme(),
            place,
            port: url.port_or_known_default(),
        })
    }

    /// Whether it is this computer (a connection to `0.0.0.0` or `[::]` ends here too), or an address
    /// that holds only on the link: another computer would find something else there, or nothing.
    pub(super) fn is_near(&self) -> bool {
        match &self.place {
            Place::Name { plain, .. } => plain == "localhost" || plain.ends_with(".localhost"),
            Place::Address(ip) if ip.is_loopback() || ip.is_unspecified() => true,
            Place::Address(IpAddr::V4(ip)) => ip.is_link_local(),
            Place::Address(IpAddr::V6(ip)) => ip.is_unicast_link_local(),
        }
    }
}

/// A name, also one with `*` in it, without the dot of the root, in small letters and in Unicode: so
/// the punycode of a name and the name itself are the same. Not the other way round, because `*` may
/// stand inside a word that is not ASCII.
pub(super) fn plain_name(name: &str) -> String {
    let name = name.strip_suffix('.').unwrap_or(name);
    let unicode = quirks::domain_to_unicode(name);
    if unicode.is_empty() {
        // Not a name for a URL (`192.*.7`).
        name.to_lowercase()
    } else {
        unicode
    }
}
