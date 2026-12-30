//! Whether the server takes a new key, asked before it is saved: the budget request of `doctor`
//! (authorised, changes nothing), sent once and waited for briefly.

use naparnik_api::{ApiKey, ErrorKind};
use naparnik_core::display::sanitize;

use crate::context::Context;
use crate::errors::describe_api_error_at;
use crate::text as common;

mod text;

/// What the server said about the key.
pub(super) enum Check {
    Accepted,
    /// 401: the key is not to be saved.
    Refused(String),
    /// No answer, or one that says nothing about the key (5xx, 402, ...).
    Unchecked(String),
}

pub(super) async fn ask(ctx: &Context, key: ApiKey) -> Check {
    let base_url = &ctx.config.settings.base_url;
    let client = match ctx.budget_probe(key) {
        Ok(client) => ctx.observe(client),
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
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(dir.path(), "https://api.example.com", "fake").unwrap();
        ctx.proxy = proxy.choice();
        let check = ask(&ctx, key).await;
        assert!(matches!(check, Check::Unchecked(_)));
        let first = proxy.first_line();
        assert_eq!(first, "CONNECT api.example.com:443 HTTP/1.1");
    }
}
