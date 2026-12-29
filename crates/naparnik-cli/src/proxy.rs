//! The proxy of the program: which one it takes ([`choose`], once, at the start), how the client of
//! the API gets it ([`through`]) and what the user is told about it.

use std::sync::Arc;

use naparnik_api::ClientBuilder;
use naparnik_core::config::{EnvSource, SystemEnv};
use naparnik_core::display::sanitize;
use naparnik_core::proxy::{Bypass, ProxyChoice, SystemProxy, variables_except, without_user};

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
    builder.proxy(Arc::new(move |url| choice.for_url(url).map(str::to_owned)))
}

/// For the start: the host of the system's proxy that the requests to `server`, the address of the API,
/// go through, or why the settings of the system give none for it. Nothing when it has none, or when
/// `server` is past it anyway.
pub fn start_line(choice: &ProxyChoice, server: &str) -> Option<String> {
    if let Some(address) = choice.for_address(server) {
        let shown = without_user(address);
        let host = shown.split_once("://").map_or(&*shown, |(_, host)| host);
        return Some(text::system_at_start(host));
    }
    if choice.excepts_address(server) {
        return None;
    }
    let unusable = || {
        let is_lost = choice.is_unusable_for(server);
        is_lost.then(|| text::UNUSABLE.to_owned())
    };
    unread_line(choice.system()).or_else(unusable)
}

/// For `doctor`: the proxy, where it is from, which hosts go past it and whether `server`, the address
/// of the API, does.
pub fn doctor_lines(env: &dyn EnvSource, choice: &ProxyChoice, server: &str) -> Vec<String> {
    let scheme = scheme(server);
    if let Some(proxy) = variable(env, scheme) {
        return proxy_lines(&proxy, !bypassed(env, server));
    }
    if let Some(name) = choice.variable() {
        return vec![text::other_variable(scheme, name)];
    }
    let system = choice.system();
    let mut lines = if let Some(line) = unread_line(system) {
        vec![line]
    } else if system.is_set() {
        let proxy = system_proxy(system, choice.direct());
        proxy_lines(&proxy, choice.for_address(server).is_some())
    } else if system.has_unusable() {
        // There is a proxy: the note says which.
        vec![text::SERVER_DIRECTLY.to_owned()]
    } else if system::IS_READ {
        vec![text::PROXY_NONE_IN_SYSTEM.to_owned()]
    } else {
        vec![text::PROXY_NONE.to_owned()]
    };
    let notes = [
        (system.automatic.script, text::SCRIPT_NOT_USED),
        (system.automatic.detection, text::DETECTION_NOT_USED),
        (system.automatic.unknown, text::AUTOMATIC_UNKNOWN),
        (system.has_unusable(), text::UNUSABLE),
    ];
    let notes = notes.into_iter().filter(|(is_on, _)| *is_on);
    lines.extend(notes.map(|(_, note)| note.to_owned()));
    lines
}

/// `proxy` as the one of the server, or as that of the other addresses only.
fn proxy_lines(proxy: &str, is_for_server: bool) -> Vec<String> {
    if is_for_server {
        vec![text::proxy(proxy)]
    } else {
        vec![
            text::SERVER_DIRECTLY.to_owned(),
            text::proxy_of_others(proxy),
        ]
    }
}

fn unread_line(system: &SystemProxy) -> Option<String> {
    let why = system.unread.as_deref()?;
    Some(text::system_unread(&sanitize(why)))
}

fn bypassed(env: &dyn EnvSource, server: &str) -> bool {
    named(env, NO_PROXY).is_some_and(|(_, hosts)| variables_except(&hosts, server))
}

/// Some error events do not carry the server address.
pub fn advice(env: &dyn EnvSource, server: Option<&str>) -> String {
    let Some(server) = server else {
        return text::SEE_DOCTOR.to_owned();
    };
    let is_set = || {
        ProxyChoice::new(env, SystemProxy::default)
            .variable()
            .is_some()
    };
    match variable(env, scheme(server)) {
        Some(_) if bypassed(env, server) => text::SERVER_DIRECTLY.to_owned(),
        Some(proxy) => text::proxy(&proxy),
        None if system::IS_READ && !is_set() => text::SEE_DOCTOR.to_owned(),
        None => text::PROXY_NONE.to_owned(),
    }
}

const NO_PROXY: [&str; 2] = ["NO_PROXY", "no_proxy"];

const HTTPS: &str = "https";
/// Only for a server on this computer.
const HTTP: &str = "http";

fn scheme(server: &str) -> &'static str {
    let scheme = server.trim().split(':').next().unwrap_or_default();
    if scheme.eq_ignore_ascii_case(HTTP) {
        HTTP
    } else {
        HTTPS
    }
}

/// What the client does with an address of this scheme by the variables: it takes `HTTPS_PROXY` or
/// `HTTP_PROXY`, else `ALL_PROXY`, the upper-case name first, and goes past it to the hosts of
/// `NO_PROXY`.
fn variable(env: &dyn EnvSource, scheme: &str) -> Option<String> {
    let own = if scheme == HTTP {
        ["HTTP_PROXY", "http_proxy"]
    } else {
        ["HTTPS_PROXY", "https_proxy"]
    };
    let (name, address) = named(env, own).or_else(|| named(env, ["ALL_PROXY", "all_proxy"]))?;
    let shown = text::variable(name, &without_user(&address));
    Some(match named(env, NO_PROXY) {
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

fn system_proxy(system: &SystemProxy, direct: &Bypass) -> String {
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
    text::system(&address, &past.map(short_list))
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

/// The proxy of a system for the tests of the program: it listens on this computer.
#[cfg(test)]
pub(crate) mod testing {
    use std::collections::HashMap;
    use std::io::{Read as _, Write as _};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::Arc;
    use std::thread::JoinHandle;

    use naparnik_core::proxy::{ProxyChoice, SystemProxy, WindowsValues};

    /// Run the current test with a loopback proxy exception in its own process.
    pub(crate) fn in_proxy_child() -> bool {
        const CHILD: &str = "NAPARNIK_TEST_PROXY_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let thread = std::thread::current();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", thread.name().unwrap()])
            .env(CHILD, "1")
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .env("NO_PROXY", "127.0.0.1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && stdout.contains("1 passed"),
            "{result:?}"
        );
        false
    }

    /// Refuses the one request it takes.
    pub(crate) struct RefusingProxy {
        address: SocketAddr,
        heard: JoinHandle<String>,
    }

    impl RefusingProxy {
        pub(crate) fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            Self {
                address: listener.local_addr().unwrap(),
                heard: std::thread::spawn(move || refuse(&listener)),
            }
        }

        /// What the program chooses on a computer whose settings name this proxy.
        pub(crate) fn choice(&self) -> Arc<ProxyChoice> {
            let values = WindowsValues {
                enabled: true,
                server: self.address.to_string(),
                ..WindowsValues::default()
            };
            let env = HashMap::<String, String>::new();
            let choice = ProxyChoice::new(&env, || SystemProxy::of_windows(&values));
            Arc::new(choice)
        }

        /// The first line of the request; the test fails when there was none.
        pub(crate) fn first_line(self) -> String {
            // Ends the wait for a request that did not come; otherwise nobody takes it.
            let _ = TcpStream::connect(self.address);
            self.heard.join().unwrap()
        }
    }

    fn refuse(listener: &TcpListener) -> String {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut part = [0_u8; 1024];
        while !request.ends_with(b"\r\n\r\n") {
            let read = stream.read(&mut part).unwrap();
            assert_ne!(read, 0, "no request came to the proxy");
            request.extend_from_slice(&part[..read]);
        }
        let answer = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
        stream.write_all(answer).unwrap();
        let request = String::from_utf8(request).unwrap();
        request.lines().next().unwrap().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use naparnik_api::{ApiKey, RetryPolicy};
    use naparnik_core::proxy::{Automatic, WindowsValues};
    use naparnik_testkit::{Expectation, MockResponse, MockServer};

    use super::*;

    /// The address of the API in these tests.
    const SERVER: &str = "https://api.example.com";

    fn env(vars: &[(&str, &str)]) -> HashMap<String, String> {
        vars.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn shown(vars: &[(&str, &str)]) -> String {
        variable(&env(vars), HTTPS).unwrap_or_default()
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
        assert_eq!(shown(&both), "https_proxy=http://tls.example.com:3128");
        assert_eq!(shown(&both[..1]), "ALL_PROXY=socks5://all.example.com:1080");
        assert_eq!(
            shown(&[
                ("HTTPS_PROXY", "proxy.example.com:3128"),
                ("NO_PROXY", "localhost")
            ]),
            "HTTPS_PROXY=proxy.example.com:3128 (напрямую, по NO_PROXY: localhost)"
        );
    }

    /// The choice with these variables on a computer with these settings, and what `doctor` says.
    fn doctor(vars: &[(&str, &str)], server: &str, bypass: &str) -> (ProxyChoice, Vec<String>) {
        let values = WindowsValues {
            enabled: !server.is_empty(),
            server: server.to_owned(),
            bypass: bypass.to_owned(),
            ..WindowsValues::default()
        };
        doctor_with(vars, &SystemProxy::of_windows(&values))
    }

    fn doctor_with(vars: &[(&str, &str)], system: &SystemProxy) -> (ProxyChoice, Vec<String>) {
        let env = env(vars);
        let choice = ProxyChoice::new(&env, || system.clone());
        let lines = doctor_lines(&env, &choice, SERVER);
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
            start_line(&choice, SERVER).unwrap(),
            "Прокси из системных настроек: proxy.example.com:3128 (подробнее: naparnik doctor)"
        );
    }

    /// The proxy is there, but the requests to the API do not go through it.
    #[test]
    fn a_proxy_the_server_is_not_behind_is_not_named_as_its_own() {
        let proxy = "proxy.example.com:3128";
        for (vars, server, bypass) in [
            (&[("NO_PROXY", "*")][..], proxy, ""),
            (&[("no_proxy", "example.com")], proxy, ""),
            (&[], proxy, "<local>;*.example.com"),
            (&[], "http=proxy.example.com:3128", ""),
        ] {
            let (choice, lines) = doctor(vars, server, bypass);
            assert_eq!(start_line(&choice, SERVER), None, "{vars:?} {bypass}");
            assert_eq!(lines.len(), 2, "{lines:?}");
            assert_eq!(lines[0], text::SERVER_DIRECTLY);
            assert!(lines[1].starts_with("Прокси для других адресов: "));
            assert!(lines[1].contains(proxy), "{lines:?}");
        }
        let variable = ("HTTPS_PROXY", "http://v.example.com:1");
        let (_, lines) = doctor(&[variable, ("NO_PROXY", "api.example.com")], "", "");
        assert_eq!(
            lines,
            [
                text::SERVER_DIRECTLY,
                "Прокси для других адресов: HTTPS_PROXY=http://v.example.com:1 (напрямую, по NO_PROXY: \
                 api.example.com)"
            ]
        );
        let (_, lines) = doctor(&[variable, ("NO_PROXY", "example.org")], "", "");
        assert_eq!(lines.len(), 1, "{lines:?}");
    }

    /// The first line when the settings of the system have no proxy at all.
    const NONE: &str = if system::IS_READ {
        text::PROXY_NONE_IN_SYSTEM
    } else {
        text::PROXY_NONE
    };

    /// Every line of `doctor` and the start line, so that none of them says the opposite of another.
    #[track_caller]
    fn says(vars: &[(&str, &str)], system: &SystemProxy, lines: &[&str], start: Option<&str>) {
        let (choice, said) = doctor_with(vars, system);
        assert_eq!(said, lines);
        assert_eq!(start_line(&choice, SERVER).as_deref(), start);
    }

    fn of_windows(server: &str, script: bool, detection: bool, unknown: bool) -> SystemProxy {
        SystemProxy::of_windows(&WindowsValues {
            enabled: !server.is_empty(),
            server: server.to_owned(),
            bypass: String::new(),
            automatic: Automatic {
                script,
                detection,
                unknown,
            },
        })
    }

    #[test]
    fn without_a_proxy_only_the_automatic_ways_are_told_of() {
        let system = |script, detection, unknown| of_windows("", script, detection, unknown);
        says(&[], &system(false, false, false), &[NONE], None);
        let script = [NONE, text::SCRIPT_NOT_USED];
        says(&[], &system(true, false, false), &script, None);
        let detection = [NONE, text::DETECTION_NOT_USED];
        says(&[], &system(false, true, false), &detection, None);
        let unknown = [NONE, text::AUTOMATIC_UNKNOWN];
        says(&[], &system(false, false, true), &unknown, None);
        let both = [NONE, text::SCRIPT_NOT_USED, text::DETECTION_NOT_USED];
        says(&[], &system(true, true, false), &both, None);
    }

    /// The automatic ways are only a note: the proxy is used.
    #[test]
    fn a_proxy_beside_an_automatic_way_is_named() {
        let line = "Прокси: http://proxy.example.com:3128 (из системных настроек)";
        let start = text::system_at_start("proxy.example.com:3128");
        let start = Some(start.as_str());
        let system = |script, unknown| of_windows("proxy.example.com:3128", script, false, unknown);
        says(&[], &system(false, false), &[line], start);
        let script = [line, text::SCRIPT_NOT_USED];
        says(&[], &system(true, false), &script, start);
        let unknown = [line, text::AUTOMATIC_UNKNOWN];
        says(&[], &system(false, true), &unknown, start);
    }

    #[test]
    fn a_proxy_that_cannot_be_used_is_not_said_to_be_missing() {
        let system = |server| of_windows(server, false, false, false);
        let direct = [text::SERVER_DIRECTLY, text::UNUSABLE];
        for server in ["socks=s.example.com:1080", "proxy.example.com:+3128"] {
            says(&[], &system(server), &direct, Some(text::UNUSABLE));
            // Asked for by the user: nothing to warn of at the start.
            says(&[("NO_PROXY", "*")], &system(server), &direct, None);
        }
        // The API has no proxy in these settings: the bad one is of `http`.
        says(&[], &system("http=proxy.example.com:+1"), &direct, None);
        let web = "Прокси для других адресов: https - напрямую, http - http://web.example.com:80 (из \
                   системных настроек)";
        let beside = system("http=web.example.com:80;socks=s.example.com:1");
        let lines = [text::SERVER_DIRECTLY, web, text::UNUSABLE];
        says(&[], &beside, &lines, Some(text::UNUSABLE));
    }

    #[test]
    fn settings_that_could_not_be_read_are_not_taken_for_none() {
        let system = SystemProxy::unread("реестр: нет доступа".to_owned());
        let line = "Системные настройки прокси прочитать не удалось (реестр: нет доступа), запросы идут \
                    напрямую. Если нужен прокси, задайте его адрес в переменной HTTPS_PROXY";
        says(&[], &system, &[line], Some(line));
        says(&[("NO_PROXY", "*")], &system, &[line], None);
    }

    #[test]
    fn doctor_names_a_variable_before_the_system() {
        let usable = of_windows("system.example.com:3128", true, true, false);
        let unusable = of_windows("socks=s.example.com:1", false, false, true);
        let variable = ("HTTPS_PROXY", "http://v.example.com:1");
        let line = "Прокси: HTTPS_PROXY=http://v.example.com:1";
        for system in [usable, unusable, SystemProxy::unread("x".to_owned())] {
            says(&[variable], &system, &[line], None);
            for (name, value) in [("HTTP_PROXY", variable.1), ("HTTPS_PROXY", "")] {
                let line = text::other_variable(HTTPS, name);
                says(&[(name, value)], &system, &[&line], None);
            }
        }
    }

    /// The client takes `HTTP_PROXY` for a server on this computer without TLS.
    #[test]
    fn doctor_names_the_variable_for_the_scheme_of_the_server() {
        let near = "HTTP://127.0.0.1:8080";
        let lines = |vars: &[(&str, &str)]| {
            let env = env(vars);
            let choice = ProxyChoice::new(&env, SystemProxy::default);
            doctor_lines(&env, &choice, near)
        };
        let http = ("HTTP_PROXY", "http://h.example.com:1");
        let https = ("HTTPS_PROXY", "http://s.example.com:1");
        let named = "Прокси: HTTP_PROXY=http://h.example.com:1";
        assert_eq!(lines(&[http, https]), [named]);
        assert_eq!(advice(&env(&[http, https]), Some(near)), named);
        let bypass = env(&[http, https, ("NO_PROXY", "127.0.0.1")]);
        assert_eq!(advice(&bypass, Some(near)), text::SERVER_DIRECTLY);
        assert_eq!(advice(&bypass, None), text::SEE_DOCTOR);
        let other = text::other_variable(HTTP, "HTTPS_PROXY");
        assert_eq!(lines(&[https]), [other]);
        let direct = lines(&[http, ("NO_PROXY", "127.0.0.1")]);
        assert_eq!(direct[0], text::SERVER_DIRECTLY);
        assert_eq!(direct.len(), 2, "{direct:?}");
    }

    #[test]
    fn a_network_error_names_the_variable_or_where_to_look() {
        let set = [("ALL_PROXY", "http://ivan:hidden-word@v.example.com:1")];
        assert_eq!(
            advice(&env(&set), Some(SERVER)),
            "Прокси: ALL_PROXY=http://v.example.com:1"
        );
        let empty = env(&[("HTTPS_PROXY", "")]);
        assert_eq!(advice(&empty, Some(SERVER)), text::PROXY_NONE);
        let none = advice(&env(&[]), Some(SERVER));
        assert_eq!(none.contains("naparnik doctor"), system::IS_READ, "{none}");
    }

    /// The client of the API takes the proxy of the choice, and goes past it to this computer.
    #[tokio::test]
    async fn the_client_goes_through_the_proxy_of_the_choice() {
        let proxy = testing::RefusingProxy::start();
        let choice = proxy.choice();
        let client = |server: &str| {
            let once = RetryPolicy {
                network_retries: 0,
                ..RetryPolicy::default()
            };
            let builder = ClientBuilder::new(ApiKey::parse("fake-key-proxy").unwrap());
            let builder = builder.base_url(server).retry_policy(once);
            through(builder, &choice).build().unwrap()
        };
        // The proxy hears one request only: were this one to go there, the next would not be it.
        let near = MockServer::start();
        let budget = Expectation::get("/public/v1/budget");
        near.expect_request(budget.respond(MockResponse::empty(404)));
        assert!(client(&near.url()).budget().await.is_err());
        near.verify();
        assert!(client(SERVER).budget().await.is_err());
        let first = proxy.first_line();
        assert_eq!(first, "CONNECT api.example.com:443 HTTP/1.1");
    }
}
