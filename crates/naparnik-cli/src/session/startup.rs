//! Client configuration, key lookup and the journal across a session switch.
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Event, Op};

use crate::context::Context;
use crate::session::{self, Mcp, Session, Setup, Source};

const WAIT: Duration = Duration::from_secs(10);
const KEY: &str = "fake-key-session-start";

fn setup(non_interactive: bool) -> Setup {
    Setup {
        mode: Some(PermissionMode::Plan),
        max_rounds: None,
        non_interactive,
        persist_rules: false,
        ignore_budget: false,
        prefetch_budget: false,
        yolo: false,
    }
}

#[test]
fn only_a_saved_plan_takes_priority_over_the_skip_setting() -> anyhow::Result<()> {
    use naparnik_core::config::PermissionMode::{Ask, AutoEdit, FullAuto, Plan};
    use naparnik_core::permissions::Confirmations::SkipAll;

    let dir = tempfile::tempdir()?;
    let mut ctx = Context::fixture(dir.path(), "https://example.invalid", KEY)?;
    ctx.config.settings.skip_all_confirmations = true;
    let mut run = setup(false);
    run.mode = None;
    for (saved_mode, yolo, expected) in [
        (Some(Plan), false, Plan),
        (Some(Plan), true, FullAuto),
        (Some(Ask), false, FullAuto),
        (Some(AutoEdit), false, FullAuto),
        (Some(FullAuto), false, FullAuto),
        (None, false, FullAuto),
    ] {
        run.yolo = yolo;
        let mut opened = super::Opened {
            saved_mode,
            ..Default::default()
        };
        let result = super::session_mode(&ctx, run, &mut opened);
        assert_eq!(result.0, expected);
        assert_eq!(result.1, SkipAll);
        assert_eq!(opened.warnings.is_empty(), expected == Plan);
    }
    Ok(())
}

#[test]
fn naparnik_mode_limits_resume_and_yields_to_yolo() -> anyhow::Result<()> {
    use std::collections::HashMap;

    use naparnik_core::config::PermissionMode::{FullAuto, Plan};
    use naparnik_core::config::{self, LoadOptions, SettingsLayer};
    use naparnik_core::permissions::Confirmations::{Normal, SkipAll};

    let dir = tempfile::tempdir()?;
    let mut ctx = Context::fixture(dir.path(), "https://example.invalid", KEY)?;
    let mut run = setup(false);
    run.mode = None;
    for limit in PermissionMode::ALL {
        let env = HashMap::from([("NAPARNIK_MODE".to_owned(), limit.to_string())]);
        ctx.config = config::load(LoadOptions {
            dirs: &ctx.dirs,
            cwd: &ctx.cwd,
            env: &env,
            args: &SettingsLayer::default(),
            trust_project: false,
        })?;
        for saved in PermissionMode::ALL {
            let skipped = if saved == Plan { Plan } else { FullAuto };
            for (skip, yolo, expected, confirmations, warn) in [
                (false, false, saved.min(limit), Normal, saved > limit),
                (true, false, skipped, SkipAll, saved != Plan),
                (false, true, FullAuto, SkipAll, true),
            ] {
                ctx.config.settings.skip_all_confirmations = skip;
                run.yolo = yolo;
                let mut opened = super::Opened {
                    saved_mode: Some(saved),
                    ..Default::default()
                };
                let (mode, switch, _) = super::session_mode(&ctx, run, &mut opened);
                let case = format!("{saved}, NAPARNIK_MODE={limit}, skip={skip}, yolo={yolo}");
                assert_eq!((mode, switch), (expected, confirmations), "{case}");
                assert_eq!(opened.warnings.len(), usize::from(warn), "{case}");
            }
        }
    }
    Ok(())
}

async fn ready(session: &mut Session) -> anyhow::Result<()> {
    tokio::time::timeout(WAIT, async {
        while let Some(event) = session.handle.events.recv().await {
            if let Event::SessionStarted {
                session_id,
                conversation_uuid,
                ..
            } = event
            {
                assert_eq!(session_id, session.session_id);
                assert!(conversation_uuid.is_none());
                return Ok(());
            }
        }
        anyhow::bail!("parent did not start")
    })
    .await?
}

async fn stop(session: &mut Session) -> anyhow::Result<()> {
    session.handle.ops.send(Op::Shutdown)?;
    tokio::time::timeout(WAIT, async {
        while session.handle.events.recv().await.is_some() {}
    })
    .await?;
    Ok(())
}

// On Unix a sibling test can fork while our journal is open. Until exec, its
// inherited descriptor may keep flock held even after our Session is dropped.
// Acquire and reopen inside one isolated test, with no retries on a held lock.
async fn resume_case(
    name: &str,
    check: impl std::future::Future<Output = anyhow::Result<()>>,
) -> anyhow::Result<()> {
    if !cfg!(unix) {
        return check.await;
    }
    let test = format!("session::startup::{name}");
    let args = ["--exact", test.as_str(), "--test-threads=1", "--nocapture"];
    let receipt = format!("completed {test}");
    if std::env::args_os()
        .skip(1)
        .eq(args.map(std::ffi::OsString::from))
    {
        check.await?;
        println!("\n{receipt}");
        return Ok(());
    }
    let mut command = tokio::process::Command::new(std::env::current_exe()?);
    command
        .args(args)
        .env_clear()
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(30), command.output()).await??;
    anyhow::ensure!(
        output.status.success(),
        "isolated resume test failed: {}",
        output.status
    );
    anyhow::ensure!(
        output
            .stdout
            .split(|b| *b == b'\n')
            .any(|line| line == receipt.as_bytes()),
        "missing completion receipt for {test}"
    );
    Ok(())
}

fn check_held(path: &Path) {
    let error = crate::history::open(path).expect_err("active journal must be locked");
    assert!(matches!(
        error.downcast_ref::<naparnik_core::session::LockError>(),
        Some(naparnik_core::session::LockError::Held { .. })
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn configured_address_and_one_key_lookup_per_start_or_resume() -> anyhow::Result<()> {
    resume_case(
        "configured_address_and_one_key_lookup_per_start_or_resume",
        check_addresses(),
    )
    .await
}

async fn check_addresses() -> anyhow::Result<()> {
    for (base, effective) in [
        ("https://code.1c.ai", "https://code.1c.ai/"),
        ("https://code.1c.ai/public/v1/", "https://code.1c.ai/"),
        (
            "https://custom.example.invalid/prefix/public/v1",
            "https://custom.example.invalid/prefix",
        ),
        (
            "https://code.1c.ai/public/v1/public/v1",
            "https://code.1c.ai/public/v1",
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let ctx = Context::fixture(&dir.path().canonicalize()?, base, KEY)?;
        let mut first = session::start(
            &ctx,
            setup(false),
            Source::New { journal: true },
            Mcp::Start,
        )
        .await?;
        ready(&mut first).await?;
        let id = first.session_id.clone();
        let reuse = Mcp::Reuse(first.mcp.clone());
        let path = first
            .journal_path
            .clone()
            .ok_or_else(|| anyhow::anyhow!("missing journal"))?;
        check_held(&path);
        assert!(first.client.base_url() == effective);
        assert_eq!(ctx.key_reads.load(Relaxed), 1);
        stop(&mut first).await?;
        drop(first);

        // A real journal without a remote conversation needs no parent GET.
        let locked = crate::history::open(&path)?;
        let mut resumed =
            session::start(&ctx, setup(false), Source::Resume(Box::new(locked)), reuse).await?;
        ready(&mut resumed).await?;
        assert_eq!(resumed.session_id, id);
        assert!(resumed.client.base_url() == effective);
        assert_eq!(ctx.key_reads.load(Relaxed), 2);
        stop(&mut resumed).await?;
        resumed.close().await;
        let journal = std::fs::read_to_string(&path)?;
        assert!(!journal.contains(KEY));
        assert!(!journal.contains("user_input"));
    }
    Ok(())
}

#[tokio::test]
async fn exec_looks_up_the_key_once() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = Context::fixture(
        &dir.path().canonicalize()?,
        naparnik_api::DEFAULT_BASE_URL,
        KEY,
    )?;
    let mut session = session::start(
        &ctx,
        setup(true),
        Source::New { journal: false },
        Mcp::Start,
    )
    .await?;
    ready(&mut session).await?;
    assert_eq!(ctx.key_reads.load(Relaxed), 1);
    stop(&mut session).await?;
    session.close().await;
    Ok(())
}
