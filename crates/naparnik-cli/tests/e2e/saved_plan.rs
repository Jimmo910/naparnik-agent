//! A saved plan and confirmations switched off in the user file.

use super::*;

fn saved_plan(sb: &Sandbox, server: &MockServer) -> String {
    exec_once(sb, server, &["--mode", "plan"], false);
    let id = session_id_of(&journals(sb)[0]);
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    std::fs::write(
        sb.config_dir().join("config.toml"),
        "[permissions]\nskip_all_confirmations = true\n",
    )
    .unwrap();
    id
}

fn next_turn(server: &MockServer) {
    expect_user_message_after(
        server,
        "a1",
        SseBuilder::answer("u2", "a2", "Дальше").into_bytes(),
    );
    expect_budget(server);
}

fn dialogue(command: &str) {
    let sb = Sandbox::new();
    let server = MockServer::start();
    let id = saved_plan(&sb, &server);
    expect_conversation_exists(&server);
    next_turn(&server);
    let (mut args, input) = match command {
        "resume" => (vec!["resume", id.as_str()], "Ещё\n"),
        "--continue" => (vec!["--continue"], "Ещё\n"),
        _ => (vec![], "/resume 1\nЕщё\n"),
    };
    args.extend(["--no-tui", "--trust-project"]);
    let r = run_with_stdin(sb.command(Some(&server.url()), true), &args, input);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();
    assert!(r.stderr.contains(", режим plan\n"), "{}", r.stderr);
    let hint = "Сессия продолжается в режиме plan. Для выхода введите /mode ask.";
    assert_eq!(r.stderr.matches(hint).count(), 1, "{}", r.stderr);
}

#[test]
fn resume_by_id_keeps_the_saved_plan() {
    dialogue("resume");
}

#[test]
fn continuing_the_last_session_keeps_the_saved_plan() {
    dialogue("--continue");
}

#[test]
fn switching_in_the_line_dialogue_keeps_the_saved_plan() {
    dialogue("/resume");
}

#[test]
fn exec_resume_keeps_the_saved_plan_unless_a_command_line_flag_overrides_it() {
    for (env, flags, expected) in [
        (None, &[][..], "plan"),
        (Some("ask"), &[][..], "plan"),
        (Some("full-auto"), &[][..], "plan"),
        (Some("plan"), &["--mode", "auto-edit"][..], "auto-edit"),
        (Some("ask"), &["--yolo"][..], "full-auto, без подтверждений"),
    ] {
        let sb = Sandbox::new();
        let server = MockServer::start();
        let id = saved_plan(&sb, &server);
        expect_conversation_exists(&server);
        expect_budget(&server);
        next_turn(&server);
        let mut cmd = sb.command(Some(&server.url()), true);
        if let Some(mode) = env {
            cmd.env("NAPARNIK_MODE", mode);
        }
        let mut args = vec!["exec", "--resume", id.as_str()];
        args.extend_from_slice(flags);
        args.push("Ещё");
        let r = run(cmd, &args);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        server.verify();
        let status = format!(", режим {expected}\n");
        assert!(r.stderr.contains(&status), "{}", r.stderr);
        assert_eq!(r.stderr.contains("--mode ask"), expected == "plan");
        assert_eq!(
            r.stderr.contains("Подтверждения отключены"),
            flags.contains(&"--yolo")
        );
    }
}
