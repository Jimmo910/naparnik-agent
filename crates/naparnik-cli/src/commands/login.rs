//! `naparnik login` / `naparnik logout`.

use std::io::{IsTerminal as _, Read as _};

use anyhow::Context as _;
use naparnik_api::ApiKey;
use naparnik_core::config::{Dirs, EnvSource, remove_key_files, write_key_file_with_warning};

use crate::context::Context;
use crate::errors::{EXIT_ERROR, EXIT_OK};
use crate::text as common;

mod check;
mod text;

use check::Check;

pub async fn login(ctx: &Context) -> anyhow::Result<u8> {
    Ok(if enter(ctx).await? {
        EXIT_OK
    } else {
        EXIT_ERROR
    })
}

/// Reads a key and saves it; `false`: the server refused it.
pub(super) async fn enter(ctx: &Context) -> anyhow::Result<bool> {
    let raw = read_key_input().context(common::LOGIN_READ_FAILED)?;
    save(ctx, &ApiKey::parse(&raw)?).await
}

/// Writes `key` unless the server refuses it (`false`).
pub(super) async fn save(ctx: &Context, key: &ApiKey) -> anyhow::Result<bool> {
    let check = check::ask(&ctx.config.settings.base_url, key.clone(), &ctx.proxy).await;
    if matches!(check, Check::Refused(_)) {
        check.report();
        return Ok(false);
    }
    let path = ctx.dirs.default_key_file();
    write_key_file_with_warning(&path, key, || {
        eprintln!("{}: {}", common::WARNING, text::LOGIN_UNLOCKED);
    })
    .with_context(|| format!("{} {}", common::LOGIN_SAVE_FAILED, path.display()))?;
    println!("{} {}", common::LOGIN_SAVED, path.display());
    check.report();
    if ctx
        .env()
        .var("NAPARNIK_API_KEY")
        .is_some_and(|v| !v.trim().is_empty())
    {
        eprintln!("{}: {}", common::WARNING, common::LOGIN_ENV_OVERRIDES);
    }
    if let Some(file) = &ctx.config.settings.api_key_file {
        eprintln!(
            "{}: {} {}",
            common::WARNING,
            common::LOGIN_SETTING_OVERRIDES,
            file.display()
        );
    }
    Ok(true)
}

/// Where the key is read from.
#[derive(Debug, PartialEq, Eq)]
enum KeyInput {
    /// A masked prompt on the terminal.
    HiddenPrompt,
    /// The first non-empty line of piped stdin.
    Piped(String),
}

/// A terminal on stdin -> hidden prompt. Piped stdin with a key -> that key. Piped stdin that is
/// empty (e.g. a terminal that is not detected as one, or `< /dev/null`) -> hidden prompt on the
/// controlling terminal, if there is one.
fn choose_input(
    stdin_is_terminal: bool,
    piped: impl FnOnce() -> std::io::Result<String>,
) -> std::io::Result<KeyInput> {
    if stdin_is_terminal {
        return Ok(KeyInput::HiddenPrompt);
    }
    let text = piped()?;
    Ok(match text.lines().map(str::trim).find(|l| !l.is_empty()) {
        Some(line) => KeyInput::Piped(line.to_owned()),
        None => KeyInput::HiddenPrompt,
    })
}

fn read_key_input() -> std::io::Result<String> {
    let input = choose_input(std::io::stdin().is_terminal(), || {
        let mut bytes = Vec::new();
        std::io::stdin().read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    })?;
    match input {
        KeyInput::Piped(key) => Ok(key),
        // rpassword reads from the controlling terminal (/dev/tty, CONIN$), not from stdin.
        // Without a terminal the key is simply empty and `ApiKey::parse` reports it.
        KeyInput::HiddenPrompt => Ok(prompt_key().unwrap_or_default()),
    }
}

fn prompt_key() -> std::io::Result<String> {
    let config = rpassword::ConfigBuilder::new().password_feedback_partial_mask('*', 3);
    #[cfg(windows)]
    let config = {
        // Use Rust's Unicode console output rather than the CONOUT$ code page.
        let stderr = std::io::stderr();
        let stdout = std::io::stdout();
        if stderr.is_terminal() {
            config.output_writer(stderr)
        } else if stdout.is_terminal() {
            config.output_writer(stdout)
        } else {
            config
        }
    };
    rpassword::prompt_password_with_config(common::LOGIN_PROMPT, config.build())
}

pub fn logout(dirs: &Dirs, env: &dyn EnvSource) -> anyhow::Result<u8> {
    let path = dirs.default_key_file();
    let result = remove_key_files(&path)
        .with_context(|| format!("{} {}", text::LOGOUT_FAILED, path.display()))?;
    match (result.removed, result.link_target) {
        (true, Some(target)) => {
            let remaining = target.is_file().then_some(target.as_path());
            println!("{}", text::logout_link(&path, remaining));
        }
        (true, None) => println!("{} {}", text::LOGOUT_DONE, path.display()),
        (false, _) => println!("{} {}", text::LOGOUT_NONE, path.display()),
    }
    if result.staged.context(text::LOGOUT_STAGING_FAILED)? {
        println!("{}", text::LOGOUT_STAGING_DONE);
    }
    if env
        .var("NAPARNIK_API_KEY")
        .is_some_and(|v| !v.trim().is_empty())
    {
        eprintln!("{}: {}", common::WARNING, text::LOGOUT_ENV_STILL_SET);
    }
    Ok(EXIT_OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_source() {
        let piped = |t: &str| {
            let t = t.to_owned();
            move || Ok(t)
        };
        assert_eq!(
            choose_input(true, piped("ignored")).unwrap(),
            KeyInput::HiddenPrompt
        );
        assert_eq!(
            choose_input(false, piped("\n  key-1 \nmore")).unwrap(),
            KeyInput::Piped("key-1".into())
        );
        // Nothing piped: ask on the terminal instead of failing or reading from piped input.
        assert_eq!(
            choose_input(false, piped("")).unwrap(),
            KeyInput::HiddenPrompt
        );
        assert_eq!(
            choose_input(false, piped(" \n\n")).unwrap(),
            KeyInput::HiddenPrompt
        );
    }
}
