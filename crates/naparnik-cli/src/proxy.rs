//! The proxy of the program: which one it takes ([`choose`], once, at the start), how the client of
//! the API gets it ([`through`]) and what the user is told about it.

use std::sync::Arc;

use naparnik_api::ClientBuilder;
use naparnik_core::config::{EnvSource, SystemEnv};
use naparnik_core::display::sanitize;
use naparnik_core::proxy::{Bypass, ProxyChoice, SystemProxy, without_user};

use crate::cli::Cli;

mod system;
mod text;

/// How many of the hosts that go past the proxy are named.
const NAMED_HOSTS: usize = 5;

/// The proxy variables or, when none is set, the settings of the system; a command that sends
/// nothing does not read them.
pub fn choose(cli: &Cli) -> ProxyChoice {
    if cli.uses_network() {
        ProxyChoice::new(&SystemEnv, system::read)
    } else {
        ProxyChoice::default()
    }
}

/// `builder` with the proxy of the system, if that is the choice; otherwise the client reads the
/// variables itself.
pub fn through(builder: ClientBuilder, choice: &Arc<ProxyChoice>) -> ClientBuilder {
    if !choice.system().is_set() {
        return builder;
    }
    let choice = Arc::clone(choice);
    builder.proxy(Arc::new(move |url| {
        let (host, port) = (url.host_str()?, url.port_or_known_default());
        let address = choice.for_url(url.scheme(), host, port);
        address.map(str::to_owned)
    }))
}

/// For the start: the hosts of the system's proxy, which the user has not named to the program.
pub fn start_line(choice: &ProxyChoice) -> Option<String> {
    let system = choice.system();
    let mut hosts: Vec<String> = Vec::new();
    for address in [&system.https, &system.http].into_iter().flatten() {
        let shown = without_user(address);
        let host = shown.split_once("://").map_or(&*shown, |(_, host)| host);
        if !hosts.iter().any(|known| known == host) {
            hosts.push(host.to_owned());
        }
    }
    (!hosts.is_empty()).then(|| text::system_at_start(&hosts.join(", ")))
}

/// For `doctor`: the proxy, where it is from and which hosts go past it.
pub fn doctor_lines(env: &dyn EnvSource, choice: &ProxyChoice) -> Vec<String> {
    if let Some(line) = variable_line(env) {
        return vec![line];
    }
    if let Some(name) = choice.variable() {
        return vec![text::variable_without_https(name)];
    }
    let system = choice.system();
    let mut lines = vec![if system.is_set() {
        system_line(system, choice.direct())
    } else if system::IS_READ {
        text::PROXY_NONE_IN_SYSTEM.to_owned()
    } else {
        text::PROXY_NONE.to_owned()
    }];
    if system.automatic {
        lines.push(text::AUTOMATIC_NOT_USED.to_owned());
    }
    if system.unusable {
        lines.push(text::UNUSABLE.to_owned());
    }
    lines
}

/// For a network error, which does not know what was chosen at the start.
pub fn advice(env: &dyn EnvSource) -> String {
    let is_set = || {
        ProxyChoice::new(env, SystemProxy::default)
            .variable()
            .is_some()
    };
    match variable_line(env) {
        Some(line) => line,
        None if system::IS_READ && !is_set() => text::SEE_DOCTOR.to_owned(),
        None => text::PROXY_NONE.to_owned(),
    }
}

/// What the client does with the server's address (`https`) by the variables: it takes
/// `HTTPS_PROXY`, else `ALL_PROXY`, the upper-case name first, and goes past it to the hosts of
/// `NO_PROXY`.
fn variable_line(env: &dyn EnvSource) -> Option<String> {
    let (name, address) = named(env, ["HTTPS_PROXY", "https_proxy"])
        .or_else(|| named(env, ["ALL_PROXY", "all_proxy"]))?;
    let shown = text::proxy_set(name, &without_user(&address));
    Some(match named(env, ["NO_PROXY", "no_proxy"]) {
        Some((name, hosts)) => shown + &text::proxy_exceptions(name, &sanitize(&hosts)),
        None => shown,
    })
}

/// The first of the two names that is set; one set to nothing counts as no proxy, as for the
/// client.
fn named(env: &dyn EnvSource, names: [&'static str; 2]) -> Option<(&'static str, String)> {
    let found = names
        .into_iter()
        .find_map(|name| Some((name, env.var(name)?)));
    found.filter(|(_, value)| !value.is_empty())
}

fn system_line(system: &SystemProxy, direct: &Bypass) -> String {
    let [https, http] = [&system.https, &system.http].map(|address| match address {
        Some(address) => without_user(address),
        None => text::DIRECTLY.to_owned(),
    });
    let address = if https == http {
        https
    } else {
        text::two_proxies(&https, &http)
    };
    let past = [direct, &system.bypass];
    text::system_proxy(&address, &past.map(short_list))
}

/// The first hosts of the list and how many more there are.
fn short_list(list: &Bypass) -> String {
    let entries = list.entries();
    let named = &entries[..entries.len().min(NAMED_HOSTS)];
    let shown = sanitize(&named.join(", ")).into_owned();
    match entries.len() - named.len() {
        0 => shown,
        more => text::and_more(&shown, more),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use naparnik_core::proxy::WindowsValues;

    use super::*;

    fn env(vars: &[(&str, &str)]) -> HashMap<String, String> {
        vars.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn shown(vars: &[(&str, &str)]) -> String {
        variable_line(&env(vars)).unwrap_or_default()
    }

    #[test]
    fn the_variables_that_act_are_named() {
        assert_eq!(shown(&[]), "");
        // Not for an `https` address.
        assert_eq!(shown(&[("HTTP_PROXY", "http://p.example.com")]), "");
        assert_eq!(shown(&[("HTTPS_PROXY", "")]), "");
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

    /// The choice with these variables on a computer with these settings, and what `doctor` says.
    fn doctor(vars: &[(&str, &str)], server: &str, bypass: &str) -> (ProxyChoice, Vec<String>) {
        let env = env(vars);
        let values = WindowsValues {
            enabled: !server.is_empty(),
            server: server.to_owned(),
            bypass: bypass.to_owned(),
            automatic: server.is_empty(),
        };
        let choice = ProxyChoice::new(&env, || SystemProxy::of_windows(&values));
        let lines = doctor_lines(&env, &choice);
        (choice, lines)
    }

    #[test]
    fn doctor_names_the_settings_of_the_system() {
        let server = "ivan:hidden-word@proxy.example.com:3128";
        let bypass = "a.example;b.example;c.example;d.example;e.example;f.example;<local>";
        let (choice, lines) = doctor(&[("NO_PROXY", "example.org")], server, bypass);
        assert_eq!(
            lines,
            [
                "Прокси: http://proxy.example.com:3128 (из системных настроек; напрямую по NO_PROXY: \
                 example.org; напрямую по настройкам системы: a.example, b.example, c.example, \
                 d.example, e.example и ещё 2)"
            ]
        );
        assert_eq!(
            start_line(&choice).unwrap(),
            "Прокси из системных настроек: proxy.example.com:3128 (подробнее: naparnik doctor)"
        );
        let (choice, lines) = doctor(&[], "http=web.example.com:80;socks=s:1", "");
        assert_eq!(
            lines,
            ["Прокси: https - напрямую, http - http://web.example.com:80 (из системных настроек)"]
        );
        assert!(start_line(&choice).unwrap().contains("web.example.com:80"));
    }

    #[test]
    fn doctor_says_what_is_not_used() {
        let (choice, lines) = doctor(&[], "", "");
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("Прокси не задан"), "{lines:?}");
        assert_eq!(lines[1], text::AUTOMATIC_NOT_USED);
        assert_eq!(start_line(&choice), None);
        let (_, lines) = doctor(&[], "socks=s.example.com:1080", "");
        assert_eq!(lines[1..], [text::UNUSABLE]);
    }

    #[test]
    fn doctor_names_a_variable_before_the_system() {
        let system = "system.example.com:3128";
        let (choice, lines) = doctor(&[("HTTPS_PROXY", "http://v.example.com:1")], system, "");
        assert_eq!(lines, ["Прокси: HTTPS_PROXY=http://v.example.com:1"]);
        assert_eq!(start_line(&choice), None);
        for vars in [
            ("HTTP_PROXY", "http://v.example.com:1"),
            ("HTTPS_PROXY", ""),
        ] {
            let (_, lines) = doctor(&[vars], system, "");
            assert_eq!(lines, [text::variable_without_https(vars.0)]);
        }
    }

    #[test]
    fn a_network_error_names_the_variable_or_where_to_look() {
        let set = [("ALL_PROXY", "http://ivan:hidden-word@v.example.com:1")];
        assert_eq!(
            advice(&env(&set)),
            "Прокси: ALL_PROXY=http://v.example.com:1"
        );
        assert_eq!(advice(&env(&[("HTTPS_PROXY", "")])), text::PROXY_NONE);
        let none = advice(&env(&[]));
        assert_eq!(none.contains("naparnik doctor"), system::IS_READ, "{none}");
    }
}
