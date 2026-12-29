//! Interactive local setup before starting any engine, journal or MCP server.

use std::io::{self, IsTerminal as _};
use std::process::{Command, Stdio};

use naparnik_api::ApiKey;
use naparnik_core::config::{EnvSource as _, KeyLookupError, SystemEnv, find_key};
use naparnik_core::display::sanitize;

use super::login;
use crate::errors::{self, EXIT_INTERRUPTED};
use crate::signals::Interrupts;
use crate::{context::Context, text};

mod pasted;

const ACCESS_TOKENS: &str = "https://portal.1c.ru/access-tokens?applicationNick=1C-Second-Pilot";

fn needs_setup(stdin_tty: bool, output_tty: bool, missing: bool) -> bool {
    stdin_tty && output_tty && missing
}

pub(super) fn needs_login(ctx: &Context) -> bool {
    let stdin_tty = io::stdin().is_terminal();
    let output_tty = io::stderr().is_terminal();
    if !stdin_tty || !output_tty {
        return false;
    }
    let missing = matches!(
        find_key(&ctx.config.settings, &ctx.dirs, &ctx.env()),
        Err(KeyLookupError::Missing)
    );
    needs_setup(stdin_tty, output_tty, missing)
}

pub(super) async fn permit_session(ctx: &Context) -> anyhow::Result<bool> {
    // The lines are read on this thread; Ctrl+C no longer ends the program by itself once a copy
    // was made for `--worktree` (`signals`).
    let quit = tokio::spawn(async {
        if let Ok(mut interrupts) = Interrupts::new() {
            interrupts.next().await;
            std::process::exit(EXIT_INTERRUPTED.into());
        }
    });
    let ready = run_setup(
        read_line,
        |message| eprintln!("{message}"),
        async |key| try_login(ctx, key).await,
    )
    .await;
    quit.abort();
    ready.map_err(Into::into)
}

/// What the answers at the prompts of the setup come to.
enum Choice {
    Leave,
    /// Ask again.
    Again,
    /// Log in: with the key that was pasted, else ask for one.
    Login(Option<ApiKey>),
}

/// `login`: whether a key was saved.
async fn run_setup(
    mut read: impl FnMut() -> io::Result<Option<String>>,
    mut emit: impl FnMut(&str),
    mut login: impl AsyncFnMut(Option<ApiKey>) -> anyhow::Result<bool>,
) -> io::Result<bool> {
    emit(text::ONBOARDING_GREETING);
    loop {
        match choose(&mut read, &mut emit)? {
            Choice::Leave => return Ok(false),
            Choice::Again => {}
            Choice::Login(key) => match login(key).await {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(err) => {
                    let message = errors::render(&err);
                    emit(&format!("{}: {}", text::ERROR, sanitize(&message)));
                }
            },
        }
    }
}

fn choose(
    read: &mut impl FnMut() -> io::Result<Option<String>>,
    emit: &mut impl FnMut(&str),
) -> io::Result<Choice> {
    emit(text::ONBOARDING_COMMAND);
    let Some(input) = read()? else {
        return Ok(Choice::Leave);
    };
    match input.as_str() {
        "/exit" | "/quit" => Ok(Choice::Leave),
        "/login" => choose_provider(read, emit),
        typed => pasted::offer(typed, read, emit),
    }
}

fn choose_provider(
    read: &mut impl FnMut() -> io::Result<Option<String>>,
    emit: &mut impl FnMut(&str),
) -> io::Result<Choice> {
    emit(text::ONBOARDING_PROVIDER);
    match read()? {
        None => Ok(Choice::Leave),
        Some(typed) if typed == "1" => Ok(Choice::Login(None)),
        Some(typed) => pasted::offer(&typed, read, emit),
    }
}

fn read_line() -> io::Result<Option<String>> {
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim().to_owned()))
}

/// Saves the pasted key, else one asked for under the page of keys.
async fn try_login(ctx: &Context, pasted: Option<ApiKey>) -> anyhow::Result<bool> {
    match pasted {
        Some(key) => login::save(ctx, &key).await,
        None => {
            show_key_page();
            login::enter(ctx).await
        }
    }
}

fn show_key_page() {
    eprintln!("{} {ACCESS_TOKENS}", text::ONBOARDING_URL);
    if !open_access_tokens() {
        eprintln!("{}", text::ONBOARDING_OPEN_FAILED);
    }
    eprintln!("{}", text::ONBOARDING_PROMPT_HINT);
}

/// Open only the fixed provider URL, directly, without a shell or a user-supplied argument.
fn open_access_tokens() -> bool {
    let mut command = match std::env::consts::OS {
        "windows" => {
            let Some(root) = SystemEnv.var("SystemRoot") else {
                return false;
            };
            let exe = std::path::Path::new(&root)
                .join("System32")
                .join("rundll32.exe");
            let mut command = Command::new(exe);
            command.arg("url.dll,FileProtocolHandler");
            command
        }
        "macos" => Command::new("/usr/bin/open"),
        "linux" => Command::new("/usr/bin/xdg-open"),
        _ => return false,
    };
    command
        .arg(ACCESS_TOKENS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Always show the manual URL before launch. Wait only on the worker so slow
    // desktop handlers cannot block key entry, and always reap the launcher.
    std::thread::Builder::new()
        .spawn(move || {
            let _ = command.status();
        })
        .is_ok()
}

#[cfg(test)]
mod tests {
    use std::io;

    use naparnik_api::ApiKey;

    use super::{needs_setup, run_setup};

    #[test]
    fn setup_requires_an_interactive_terminal_and_missing_key() {
        assert!(needs_setup(true, true, true));
        assert!(!needs_setup(false, true, true));
        assert!(!needs_setup(true, false, true));
        assert!(!needs_setup(true, true, false));
    }

    #[tokio::test]
    async fn retry_after_cancel_or_rejected_key() -> io::Result<()> {
        let mut input = ["/login", "", "/login", "1", "/login", "1"].into_iter();
        let mut attempts = 0;
        let completed = run_setup(
            || Ok(input.next().map(str::to_owned)),
            |_| {},
            async |_| {
                attempts += 1;
                Ok(attempts == 2)
            },
        )
        .await?;
        assert!(completed);
        assert_eq!(attempts, 2);
        Ok(())
    }

    #[tokio::test]
    async fn failed_save_shows_the_system_error_and_prompts_again() -> anyhow::Result<()> {
        use naparnik_testkit::{Expectation, MockResponse, MockServer};

        const KEY: &str = "fake-key-onboarding-012345";
        let server = MockServer::start();
        server.expect_request(
            Expectation::get("/public/v1/budget").respond(MockResponse::text(503, "unavailable")),
        );
        let tmp = tempfile::tempdir()?;
        let ctx = super::Context::fixture(tmp.path(), &server.url(), "")?;
        let path = ctx.dirs.default_key_file();
        let (_, staged) = naparnik_core::config::key_file_paths(&path)?;
        std::fs::create_dir_all(&staged)?;
        let cause = std::fs::remove_file(&staged).unwrap_err().to_string();

        let mut input = [KEY, "1", "/exit"].into_iter();
        let mut shown = String::new();
        let completed = run_setup(
            || Ok(input.next().map(str::to_owned)),
            |message| shown.push_str(message),
            async |key| super::try_login(&ctx, key).await,
        )
        .await?;
        server.verify();
        assert!(!completed);
        assert!(!shown.contains(KEY));
        assert!(shown.contains(crate::text::LOGIN_SAVE_FAILED));
        assert!(shown.contains(&cause));
        assert!(shown.ends_with(crate::text::ONBOARDING_COMMAND));
        Ok(())
    }

    #[tokio::test]
    async fn leave_on_exit_or_eof_without_requesting_a_key() -> io::Result<()> {
        for commands in [&["/exit"][..], &["/login"][..], &[][..]] {
            let mut input = commands.iter().copied();
            let mut attempted = false;
            let completed = run_setup(
                || Ok(input.next().map(str::to_owned)),
                |_| {},
                async |_| {
                    attempted = true;
                    Ok(false)
                },
            )
            .await?;
            assert!(!completed);
            assert!(!attempted);
        }
        Ok(())
    }

    /// Runs the setup over `lines`: the keys given to the login and all that was shown.
    async fn setup(lines: &[&str]) -> io::Result<(Vec<Option<String>>, String)> {
        let mut input = lines.iter().copied();
        let (mut keys, mut shown) = (Vec::new(), String::new());
        run_setup(
            || Ok(input.next().map(str::to_owned)),
            |message| shown.push_str(message),
            async |key: Option<ApiKey>| {
                keys.push(key.map(|key| key.expose_secret().to_owned()));
                Ok(true)
            },
        )
        .await?;
        Ok((keys, shown))
    }

    #[tokio::test]
    async fn a_pasted_key_is_offered_and_never_printed() -> io::Result<()> {
        const KEY: &str = "fake-key-pasted-0123456789";
        for lines in [&[KEY, "1"][..], &["/login", KEY, "1"]] {
            let (keys, shown) = setup(lines).await?;
            assert_eq!(keys, [Some(KEY.to_owned())], "{lines:?}");
            assert!(shown.contains("похоже на ключ"), "{shown}");
            assert!(!shown.contains(KEY), "{shown}");
        }
        // Declined, and lines that are no keys.
        for lines in [
            &[KEY, "", "/exit"][..],
            &["help", "1"],
            &["https://portal.1c.ru/access-tokens", "1"],
        ] {
            let (keys, _) = setup(lines).await?;
            assert!(keys.is_empty(), "{lines:?}");
        }
        Ok(())
    }
}
