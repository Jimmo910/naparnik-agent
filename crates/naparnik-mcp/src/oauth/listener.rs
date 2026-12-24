//! The address on this computer the browser is sent to after the user has signed in: a listener on
//! `127.0.0.1` with a free port. It takes one answer, the one with the `state` of this sign-in, and is
//! gone. Everything else gets a short refusal that says nothing about the sign-in.

use std::net::SocketAddr;
use std::time::Duration;

use reqwest::Url;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

use crate::text;

const PATH: &str = "/callback";
/// Longest request head that is read, in bytes.
const MAX_HEAD: usize = 16 * 1024;
/// A connection that has not sent its request by then is closed.
const REQUEST_LIMIT: Duration = Duration::from_secs(5);
/// Connections served at once.
const MAX_OPEN: usize = 16;
/// The pause after a connection that could not be taken.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// What the authorization server sent the browser back with.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(super) enum Answer {
    Code {
        code: String,
        issuer: Option<String>,
    },
    /// The user or the server said no: the code of the error and the server's text after it.
    Refused { error: String, more: String },
}

/// Why a request is not the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Other {
    /// Another path (the browser asks for an icon) or method.
    NotFound,
    /// The path, but not the `state` of this sign-in, or nothing in it.
    Foreign,
}

pub(super) struct Listener {
    inner: TcpListener,
    redirect: String,
}

impl Listener {
    /// Listens at the address `before` of an earlier sign-in if it is one of ours and free, else at a
    /// free port.
    pub(super) async fn bind(before: Option<&str>) -> std::io::Result<Self> {
        let port = before.and_then(|address| Url::parse(address).ok()?.port());
        let inner = match TcpListener::bind(("127.0.0.1", port.unwrap_or(0))).await {
            Err(_) if port.is_some() => TcpListener::bind("127.0.0.1:0").await?,
            bound => bound?,
        };
        let redirect = format!("http://{}{PATH}", inner.local_addr()?);
        Ok(Self { inner, redirect })
    }

    /// The address for the authorization server.
    pub(super) fn redirect(&self) -> &str {
        &self.redirect
    }

    /// Waits for the answer with this `state`. A connection that is slow or silent holds up no other.
    pub(super) async fn wait(self, state: &str) -> Answer {
        let inner = &self.inner;
        answer_from(|| inner.accept(), state).await
    }
}

/// Serves what `accept` gives until the answer is there. A connection that cannot be taken (the browser
/// opens some ahead and drops them) is no reason to give up: the caller has a time limit.
async fn answer_from<F>(accept: impl Fn() -> F, state: &str) -> Answer
where
    F: Future<Output = std::io::Result<(TcpStream, SocketAddr)>>,
{
    let mut open = JoinSet::new();
    loop {
        tokio::select! {
            accepted = accept(), if open.len() < MAX_OPEN => match accepted {
                Ok((stream, _)) => drop(open.spawn(serve(stream, state.to_owned()))),
                Err(_) => tokio::time::sleep(ACCEPT_PAUSE).await,
            },
            Some(served) = open.join_next(), if !open.is_empty() => {
                if let Ok(Some(answer)) = served {
                    return answer;
                }
            }
        }
    }
}

async fn serve(mut stream: TcpStream, state: String) -> Option<Answer> {
    let exchange = async {
        let head = read_head(&mut stream).await?;
        let answer = parse(&head, &state);
        let (status, page) = match &answer {
            Ok(_) => ("200 OK", text::PAGE_DONE),
            Err(Other::NotFound) => ("404 Not Found", text::PAGE_OTHER),
            Err(Other::Foreign) => ("400 Bad Request", text::PAGE_OTHER),
        };
        let page = format!(
            "<!DOCTYPE html><html lang=\"ru\"><meta charset=\"utf-8\"><title>Naparnik Agent</title><p>{page}</p></html>"
        );
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
             Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        // The answer counts also when the browser does not wait for the page.
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
        answer.ok()
    };
    tokio::time::timeout(REQUEST_LIMIT, exchange)
        .await
        .ok()
        .flatten()
}

/// The head of a request, up to its empty line.
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut chunk = [0; 2048];
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 || head.len() + read > MAX_HEAD {
            return None;
        }
        head.extend_from_slice(&chunk[..read]);
    }
    String::from_utf8(head).ok()
}

/// The answer in the request `head`, if it is for the sign-in with this `state`.
fn parse(head: &str, state: &str) -> Result<Answer, Other> {
    let mut words = head.lines().next().unwrap_or_default().split(' ');
    let (method, target) = (words.next(), words.next().unwrap_or_default());
    if method != Some("GET") || !target.starts_with('/') {
        return Err(Other::NotFound);
    }
    let url = Url::parse(&format!("http://127.0.0.1{target}")).map_err(|_| Other::NotFound)?;
    if url.path() != PATH {
        return Err(Other::NotFound);
    }
    // A parameter given twice is none: it is not clear which one was meant.
    let single = |wanted: &str| {
        let mut found = url.query_pairs().filter(|(name, _)| name == wanted);
        let value = found.next()?.1.into_owned();
        found.next().is_none().then_some(value)
    };
    if state.is_empty() || single("state").as_deref() != Some(state) {
        return Err(Other::Foreign);
    }
    if let Some(error) = single("error") {
        let more = single("error_description").map(|more| format!(": {more}"));
        let more = more.unwrap_or_default();
        return Ok(Answer::Refused { error, more });
    }
    let code = single("code").ok_or(Other::Foreign)?;
    Ok(Answer::Code {
        code,
        issuer: single("iss"),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn get(target: &str) -> Result<Answer, Other> {
        parse(&format!("GET {target} HTTP/1.1\r\n\r\n"), "s1")
    }

    #[test]
    fn only_the_state_of_the_sign_in_is_an_answer() {
        let code = |issuer: Option<&str>| {
            Ok(Answer::Code {
                code: "c".to_owned(),
                issuer: issuer.map(str::to_owned),
            })
        };
        assert_eq!(get("/callback?code=c&state=s1"), code(None));
        let with_issuer = "/callback?state=s1&code=c&iss=https%3A%2F%2Fexample.com";
        assert_eq!(get(with_issuer), code(Some("https://example.com")));
        assert_eq!(
            get("/callback?error=access_denied&error_description=no+way&state=s1"),
            Ok(Answer::Refused {
                error: "access_denied".to_owned(),
                more: ": no way".to_owned(),
            })
        );
        for foreign in [
            "/callback",
            "/callback?code=c",
            "/callback?code=c&state=s2",
            "/callback?code=c&state=",
            "/callback?code=c&state=s1&state=s2",
            "/callback?error=access_denied",
            "/callback?state=s1",
            "/callback?state=s1&code=c&code=d",
        ] {
            assert_eq!(get(foreign), Err(Other::Foreign), "{foreign}");
        }
        for other in ["/", "/favicon.ico", "/callback/x?code=c&state=s1", "x"] {
            assert_eq!(get(other), Err(Other::NotFound), "{other}");
        }
        let post = "POST /callback?code=c&state=s1 HTTP/1.1\r\n\r\n";
        assert_eq!(parse(post, "s1"), Err(Other::NotFound));
        let empty = "GET /callback?code=c&state= HTTP/1.1\r\n\r\n";
        assert_eq!(parse(empty, ""), Err(Other::Foreign));
    }

    async fn ask(address: &str, target: &str) -> String {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let request = format!("GET {target} HTTP/1.1\r\nHost: {address}\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    }

    /// A foreign `state` neither ends the wait nor learns anything, a silent connection holds up
    /// nothing, and after the answer nobody listens.
    #[tokio::test]
    async fn the_listener_takes_one_answer_and_closes() {
        let listener = Listener::bind(None).await.unwrap();
        let redirect = Url::parse(listener.redirect()).unwrap();
        assert_eq!(redirect.host_str(), Some("127.0.0.1"));
        let address = format!("127.0.0.1:{}", redirect.port().unwrap());
        let waiting = tokio::spawn(async move { listener.wait("s1").await });

        let _silent = TcpStream::connect(&address).await.unwrap();
        let foreign = ask(&address, "/callback?code=evil&state=other").await;
        assert!(foreign.starts_with("HTTP/1.1 400"), "{foreign}");
        assert!(!foreign.contains("s1") && !foreign.contains("other"));
        assert!(!waiting.is_finished());

        let good = ask(&address, "/callback?code=c&state=s1").await;
        assert!(good.starts_with("HTTP/1.1 200"), "{good}");
        let answer = waiting.await.unwrap();
        assert!(matches!(answer, Answer::Code { code, .. } if code == "c"));
        assert!(TcpStream::connect(&address).await.is_err());
    }

    /// A connection that is reset before it is taken does not end the sign-in, nor do more silent ones
    /// than are served at once.
    #[tokio::test]
    async fn the_listener_outlives_connections_that_fail() {
        let inner = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = inner.local_addr().unwrap().to_string();
        let failures = AtomicUsize::new(3);
        let accept = || async {
            let left = failures.load(Ordering::Relaxed);
            if left > 0 {
                failures.store(left - 1, Ordering::Relaxed);
                return Err(std::io::ErrorKind::ConnectionAborted.into());
            }
            inner.accept().await
        };
        let mut silent = Vec::new();
        for _ in 0..=MAX_OPEN {
            silent.push(TcpStream::connect(&address).await.unwrap());
        }
        let limit = REQUEST_LIMIT * 4;
        let waiting = tokio::time::timeout(limit, answer_from(accept, "s1"));
        let (answer, page) = tokio::join!(waiting, ask(&address, "/callback?code=c&state=s1"));
        assert!(matches!(answer, Ok(Answer::Code { code, .. }) if code == "c"));
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        assert_eq!(failures.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn the_port_of_the_sign_in_before_is_taken_again_if_it_is_free() {
        let first = Listener::bind(None).await.unwrap();
        let address = first.redirect().to_owned();
        let other = Listener::bind(Some(&address)).await.unwrap();
        assert_ne!(other.redirect(), address);
        drop(first);
        let again = Listener::bind(Some(&address)).await.unwrap();
        assert_eq!(again.redirect(), address);
        for foreign in ["https://example.com/", "x"] {
            let own = Listener::bind(Some(foreign)).await.unwrap();
            assert!(own.redirect().starts_with("http://127.0.0.1:"));
        }
    }
}
