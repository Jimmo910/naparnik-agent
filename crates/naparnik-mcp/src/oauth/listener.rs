//! The address on this computer the browser is sent to after the user has signed in: a listener on
//! `127.0.0.1` with a free port. It takes one answer, the one with the `state` of this sign-in, and is
//! gone. Everything else gets a short refusal that says nothing about the sign-in.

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

/// What the authorization server sent the browser back with.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(super) enum Answer {
    Code {
        code: String,
        issuer: Option<String>,
    },
    /// The user or the server said no: the text of the server.
    Refused(String),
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
    pub(super) async fn bind() -> std::io::Result<Self> {
        let inner = TcpListener::bind("127.0.0.1:0").await?;
        let redirect = format!("http://{}{PATH}", inner.local_addr()?);
        Ok(Self { inner, redirect })
    }

    /// The address for the authorization server.
    pub(super) fn redirect(&self) -> &str {
        &self.redirect
    }

    /// Waits for the answer with this `state`. A connection that is slow or silent holds up no other.
    pub(super) async fn wait(self, state: &str) -> std::io::Result<Answer> {
        let mut open = JoinSet::new();
        loop {
            tokio::select! {
                accepted = self.inner.accept(), if open.len() < MAX_OPEN => {
                    let (stream, _) = accepted?;
                    open.spawn(serve(stream, state.to_owned()));
                }
                Some(served) = open.join_next(), if !open.is_empty() => {
                    if let Ok(Some(answer)) = served {
                        return Ok(answer);
                    }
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
        return Ok(Answer::Refused(error + &more.unwrap_or_default()));
    }
    let code = single("code").ok_or(Other::Foreign)?;
    Ok(Answer::Code {
        code,
        issuer: single("iss"),
    })
}

#[cfg(test)]
mod tests {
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
            Ok(Answer::Refused("access_denied: no way".to_owned()))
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
        let listener = Listener::bind().await.unwrap();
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
        let answer = waiting.await.unwrap().unwrap();
        assert!(matches!(answer, Answer::Code { code, .. } if code == "c"));
        assert!(TcpStream::connect(&address).await.is_err());
    }
}
