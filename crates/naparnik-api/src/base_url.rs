//! The address of the server from the settings.

use reqwest::Url;

use crate::error::BuildError;
use crate::text;

/// Only `https`, or `http` on this computer: the key goes there.
pub(crate) fn parse(raw: &str) -> Result<Url, BuildError> {
    let bad = |reason: String| BuildError::InvalidBaseUrl {
        url: raw.to_owned(),
        reason,
    };
    let mut url = Url::parse(raw.trim()).map_err(|e| bad(e.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") || url.cannot_be_a_base() {
        return Err(bad(text::BUILD_BAD_URL_SCHEME.to_owned()));
    }
    if url.scheme() == "http" && !is_loopback(&url) {
        return Err(bad(text::BUILD_HTTP_NOT_LOCAL.to_owned()));
    }
    // The client adds `/public/v1` itself; accept an address copied with it.
    let path = url.path().trim_end_matches('/').to_owned();
    if let Some(prefix) = path.strip_suffix("/public/v1") {
        url.set_path(if prefix.is_empty() { "/" } else { prefix });
    }
    Ok(url)
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}
