use super::*;

/// Part of the child command test on hosted runners.
pub(super) fn hosted_cases() {
    only_an_active_command_counts();
    model_command_and_renamed_descendant_share_the_attachment_restriction();
    #[cfg(windows)]
    nested_launch_in_the_windows_sandbox();
    sandboxed_model_command_can_write_the_project_but_not_consent();
}

/// A second process between the shell and the renamed program. The mock address, key
/// and directories are the same as for an independent launch.
#[test]
#[ignore = "invoked by the nested command tests"]
fn bridge() {
    assert_eq!(std::env::var("NAPARNIK_CHILD_COMMAND").unwrap(), "1");
    #[cfg(windows)]
    assert_eq!(
        naparnik_winsandbox::restricted_by(naparnik_core::sandbox::windows::is_ours).unwrap(),
        std::env::var_os("TEST_RESTRICTED").is_some()
    );
    let nested = || {
        let mut cmd = Command::new(std::env::var_os("TEST_COPY").unwrap());
        cmd.env_remove("NAPARNIK_CHILD_COMMAND")
            .env("NAPARNIK_API_KEY", FAKE_KEY)
            .env(
                "NAPARNIK_BASE_URL",
                std::env::var_os("TEST_SERVER").unwrap(),
            )
            .stdin(Stdio::null());
        cmd
    };
    let refusal = |r: Run| {
        assert!(r.stderr.contains("дочерней команде"), "{}", r.stderr);
        assert!(r.stderr.contains("новый терминал"), "{}", r.stderr);
        assert!(!r.stderr.contains("В окружении есть метка"));
    };
    for args in [
        &["exec", "--yolo", "--attach", "scan.png", "q"][..],
        &["attachments", "consent"],
    ] {
        let r = run(nested(), args);
        assert_eq!(r.code, Some(1), "{}", r.stderr);
        refusal(r);
    }
    if std::env::var_os("TEST_RESTRICTED").is_some() {
        println!("nested-checks-complete");
        return;
    }
    let r = run_with_stdin(
        nested(),
        &["--no-tui", "--yolo", "--trust-project"],
        "/attach scan.png\n/attachments\n/quit\n",
    );
    assert!(r.stdout.contains("Вложений нет"), "{}", r.stdout);
    refusal(r);
    let status = run(nested(), &["attachments", "status"]);
    assert!(
        status.stdout.contains("Согласие сохранено"),
        "{}",
        status.stderr
    );
    println!("nested-checks-complete");
}

fn model_command(server: &MockServer, cmd: Command, shell: &str) -> String {
    exec_command(server, cmd, shell, &["--yolo"])
}

#[test]
fn exec_accepts_search_terms_and_project_paths() {
    for line in [
        "cd ~/naparnik && cargo build",
        "grep -rn naparnik .",
        "ls -la ~/naparnik",
        "echo naparnik | python3 count.py",
        "tmux has-session -t naparnik",
        "tmux list-windows -t naparnik",
        "cp target/release/naparnik np && ./np --help",
    ] {
        let sb = Sandbox::new();
        let server = MockServer::start();
        let mut cmd = sb.command(Some(&server.url()), true);
        cmd.env("USERPROFILE", sb.tmp.path().join("home"));
        // An empty home keeps the build directory absent. The shell's own exit
        // code can vary, but exec should deliver its result to the model.
        let output = exec_command(&server, cmd, line, &["--mode", "full-auto"]);
        assert!(output.contains("exit code:"), "{line}: {output}");
        assert_eq!(tool_message(&server, 2, "a1")[0].1, "ok", "{line}");
    }
}

fn exec_command(server: &MockServer, cmd: Command, shell: &str, mode: &[&str]) -> String {
    let args = json!({"command":shell}).to_string();
    expect_budget(server);
    expect_create(server);
    expect_user_message(
        server,
        first_round("u1", "a1", &[("c1", "run_command", &args)]),
    );
    expect_tool_message(
        server,
        "a1",
        client_round("a1", &[("t1", "c1", "run_command", "ok")], "a2", &[], "ok"),
    );
    expect_budget(server);
    let mut args = vec!["exec"];
    args.extend_from_slice(mode);
    args.push("q");
    let r = run(cmd, &args);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    let tools = tool_message(server, 2, "a1");
    text_of(&tools[0].2).to_owned()
}

fn renamed(cmd: &Command, copy: &std::path::Path) -> Command {
    if std::fs::hard_link(cmd.get_program(), copy).is_err() {
        std::fs::copy(cmd.get_program(), copy).unwrap();
    }
    let mut other = Command::new(copy);
    other
        .current_dir(cmd.get_current_dir().unwrap())
        .stdin(Stdio::null());
    for (name, value) in cmd.get_envs() {
        match value {
            Some(value) => other.env(name, value),
            None => other.env_remove(name),
        };
    }
    other
}

/// Run this test alone in a process named like the program so parallel tests
/// cannot affect the lifetime of its markers.
#[test]
#[ignore = "run by hosted_cases on GitHub Actions"]
fn only_an_active_command_counts() {
    if std::env::var_os("TEST_LIFETIME").is_none() {
        let sb = Sandbox::new();
        let mut this = Command::new(std::env::current_exe().unwrap());
        this.current_dir(sb.tmp.path());
        let mut same_name = renamed(&this, &sb.tmp.path().join("naparnik.exe"));
        same_name.env("TEST_LIFETIME", "yes");
        let r = run(
            same_name,
            &[
                "--ignored",
                "--exact",
                "attachments::launch::only_an_active_command_counts",
            ],
        );
        assert_eq!(r.code, Some(0), "{} {}", r.stdout, r.stderr);
        assert!(r.stdout.contains("1 passed"), "{}", r.stdout);
        return;
    }
    use naparnik_tools::command::Activity;
    let sb = Sandbox::new();
    let server = MockServer::start();
    let refused = || {
        let r = run(
            sb.command(Some(&server.url()), true),
            &["attachments", "consent"],
        );
        assert_eq!(r.code, Some(1), "{}", r.stderr);
        assert!(r.stderr.contains("терминал"), "{}", r.stderr);
        r.stderr.contains("дочерней команде")
    };
    assert!(!refused());
    let first = Activity::start();
    let second = Activity::start();
    assert!(first.error().is_none() && second.error().is_none());
    assert!(refused());
    drop(first);
    assert!(refused());
    drop(second);
    assert!(!refused());
    overlapping_commands_keep_the_launcher_marked();
    #[cfg(target_os = "linux")]
    probe_keeps_environment_marker();
    assert!(!refused());
    assert!(server.received().is_empty());
}

#[cfg(target_os = "linux")]
fn probe_keeps_environment_marker() {
    use naparnik_core::sandbox::ProbeRunner;
    use naparnik_tools::command::{Activity, SystemProbeRunner};

    let mut running = Vec::new();
    for _ in 0..=128 {
        let activity = Activity::start();
        if let Some(error) = activity.error() {
            assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
            break;
        }
        running.push(activity);
    }
    assert_eq!(running.len(), 128);
    let args = ["sh", "-c", r#"test "$NAPARNIK_CHILD_COMMAND" = 1"#].map(str::to_owned);
    assert!(SystemProbeRunner.run(&args).unwrap().success);
}

fn overlapping_commands_keep_the_launcher_marked() {
    use naparnik_tools::command::Activity;

    let ready = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                ready.wait();
                for _ in 0..16 {
                    let active = Activity::start();
                    assert!(active.error().is_none());
                    assert!(Activity::active(std::process::id()));
                }
            });
        }
    });
}

#[test]
#[ignore = "run by hosted_cases on GitHub Actions"]
fn model_command_and_renamed_descendant_share_the_attachment_restriction() {
    nested_launch(false);
}

#[cfg(windows)]
#[test]
#[ignore = "run by hosted_cases on GitHub Actions"]
fn nested_launch_in_the_windows_sandbox() {
    nested_launch(true);
}

fn nested_launch(restricted: bool) {
    let sb = Sandbox::new();
    let server = MockServer::start();
    grant(&sb, &server);
    let grant = sb.config_dir().join("attachment-consent.toml");
    let saved = std::fs::read(&grant).unwrap();
    std::fs::write(sb.tmp.path().join("project/scan.png"), PNG).unwrap();
    let settings = if restricted {
        "[sandbox]\nmode = \"required\"\nwindows = true\n"
    } else {
        "[sandbox]\nmode = \"off\"\n"
    };
    std::fs::write(sb.config_dir().join("config.toml"), settings).unwrap();
    let copy = sb.tmp.path().join("second.exe");
    let mut cmd = renamed(&sb.command(Some(&server.url()), true), &copy);
    let shell = if cfg!(windows) {
        "& $env:TEST_BRIDGE --ignored --exact attachments::launch::bridge --nocapture"
    } else {
        "\"$TEST_BRIDGE\" --ignored --exact attachments::launch::bridge --nocapture"
    };
    cmd.env("TEST_BRIDGE", std::env::current_exe().unwrap())
        .env("TEST_COPY", copy)
        .env("TEST_SERVER", server.url());
    if restricted {
        cmd.env("TEST_RESTRICTED", "yes");
    }
    let output = model_command(&server, cmd, shell);
    assert!(output.contains("nested-checks-complete"), "{output}");
    assert_eq!(std::fs::read(grant).unwrap(), saved);
}

#[test]
#[ignore = "run by hosted_cases on GitHub Actions"]
fn sandboxed_model_command_can_write_the_project_but_not_consent() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    grant(&sb, &server);
    let file = sb.config_dir().join("attachment-consent.toml");
    let before = std::fs::read(&file).unwrap();
    let settings = "[sandbox]\nmode = \"required\"\nwindows = true\n";
    std::fs::write(sb.config_dir().join("config.toml"), settings).unwrap();
    let mut cmd = sb.command(Some(&server.url()), true);
    cmd.env("TEST_TARGET", &file);
    let shell = if cfg!(windows) {
        "Set-Content control.txt ok; Set-Content -LiteralPath $env:TEST_TARGET test"
    } else {
        "echo ok > control.txt; echo test > \"$TEST_TARGET\""
    };
    let output = model_command(&server, cmd, shell);
    assert!(
        sb.tmp.path().join("project/control.txt").is_file(),
        "{output}"
    );
    assert_eq!(std::fs::read(file).unwrap(), before);
}
