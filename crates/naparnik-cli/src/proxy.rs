//! The proxy the HTTP client takes from the environment, for the messages about the network. The
//! proxy settings of Windows and macOS are not read by the client, so they are not named.

use naparnik_core::config::EnvSource;
use naparnik_core::display::sanitize;

mod text;

/// What the client does with the server's address (`https`): it takes `HTTPS_PROXY`, else
/// `ALL_PROXY`, the upper-case name first, and goes past it to the hosts of `NO_PROXY`.
pub fn line(env: &dyn EnvSource) -> String {
    let proxy = named(env, ["HTTPS_PROXY", "https_proxy"])
        .or_else(|| named(env, ["ALL_PROXY", "all_proxy"]));
    let Some((name, address)) = proxy else {
        return text::PROXY_NONE.to_owned();
    };
    let shown = text::proxy_set(name, &without_user(&address));
    match named(env, ["NO_PROXY", "no_proxy"]) {
        Some((name, hosts)) => shown + &text::proxy_exceptions(name, &sanitize(&hosts)),
        None => shown,
    }
}

/// The first of the two names that is set; one set to nothing counts as no proxy, as for the
/// client.
fn named(env: &dyn EnvSource, names: [&'static str; 2]) -> Option<(&'static str, String)> {
    let found = names
        .into_iter()
        .find_map(|name| Some((name, env.var(name)?)));
    found.filter(|(_, value)| !value.is_empty())
}

/// `address` without the user name, the password and whatever follows the host.
fn without_user(address: &str) -> String {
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

    fn shown(vars: &[(&str, &str)]) -> String {
        let env: HashMap<String, String> = vars
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        line(&env)
    }

    #[test]
    fn the_variables_that_act_are_named() {
        assert_eq!(shown(&[]), text::PROXY_NONE);
        // Not for an `https` address.
        assert_eq!(
            shown(&[("HTTP_PROXY", "http://p.example.com")]),
            text::PROXY_NONE
        );
        assert_eq!(shown(&[("HTTPS_PROXY", "")]), text::PROXY_NONE);
        let both = [
            ("ALL_PROXY", "socks5://all.example.com:1080"),
            ("https_proxy", "http://tls.example.com:3128"),
        ];
        assert_eq!(
            shown(&both),
            "Прокси: https_proxy=http://tls.example.com:3128"
        );
        assert_eq!(
            shown(&both[..1]),
            "Прокси: ALL_PROXY=socks5://all.example.com:1080"
        );
        assert_eq!(
            shown(&[
                ("HTTPS_PROXY", "proxy.example.com:3128"),
                ("NO_PROXY", "localhost")
            ]),
            "Прокси: HTTPS_PROXY=proxy.example.com:3128 (напрямую, по NO_PROXY: localhost)"
        );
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
