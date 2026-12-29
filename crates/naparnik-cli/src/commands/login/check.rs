//! Whether the server takes a new key, asked before it is saved: the budget request of `doctor`
//! (authorised, changes nothing), sent once and waited for briefly.

use std::sync::Arc;
use std::time::Duration;

use naparnik_api::{ApiKey, ClientBuilder, ErrorKind, RetryPolicy};
use naparnik_core::display::sanitize;
use naparnik_core::proxy::ProxyChoice;

use crate::errors::describe_api_error_at;
use crate::proxy::through;
use crate::text as common;

mod text;

const CONNECT_WAIT: Duration = Duration::from_secs(5);
const ANSWER_WAIT: Duration = Duration::from_secs(10);

/// What the server said about the key.
pub(super) enum Check {
    Accepted,
    /// 401: the key is not to be saved.
    Refused(String),
    /// No answer, or one that says nothing about the key (5xx, 402, ...).
    Unchecked(String),
}

pub(super) async fn ask(base_url: &str, key: ApiKey, proxy: &Arc<ProxyChoice>) -> Check {
    let once = RetryPolicy {
        network_retries: 0,
        server_error_retries: 0,
        rate_limit_attempts: 1,
        ..RetryPolicy::default()
    };
    let builder = ClientBuilder::new(key)
        .base_url(base_url)
        .connect_timeout(CONNECT_WAIT)
        .request_timeout(ANSWER_WAIT)
        .retry_policy(once);
    let client = match through(builder, proxy).build() {
        Ok(client) => client,
        Err(e) => return Check::Unchecked(e.to_string()),
    };
    match client.budget().await {
        Ok(_) => Check::Accepted,
        Err(e) if e.kind() == ErrorKind::Unauthorized => {
            Check::Refused(describe_api_error_at(&e, base_url))
        }
        Err(e) => Check::Unchecked(describe_api_error_at(&e, base_url)),
    }
}

impl Check {
    /// Says what the check found.
    pub(super) fn report(&self) {
        match self {
            Self::Accepted => println!("{}", text::ACCEPTED),
            Self::Refused(why) => {
                eprintln!("{}: {}", common::ERROR, sanitize(why));
                eprintln!("{}", text::NOT_SAVED);
            }
            Self::Unchecked(why) => {
                let why = sanitize(why);
                eprintln!("{}: {} {why}", common::WARNING, text::UNCHECKED);
                println!("{}", common::LOGIN_CHECK_HINT);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::testing::RefusingProxy;

    #[tokio::test]
    async fn the_key_is_checked_through_the_proxy_of_the_system() {
        let proxy = RefusingProxy::start();
        let key = ApiKey::parse("fake-key-check").unwrap();
        let check = ask("https://api.example.com", key, &proxy.choice()).await;
        assert!(matches!(check, Check::Unchecked(_)));
        let first = proxy.first_line();
        assert_eq!(first, "CONNECT api.example.com:443 HTTP/1.1");
    }
}
