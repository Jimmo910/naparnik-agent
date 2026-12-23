//! `exec`: the cut-out middle of a long command output is read in parts, without a second run.

use super::*;

#[test]
fn exec_reads_a_cut_output_whole() {
    let script = if cfg!(windows) {
        "1..9000"
    } else {
        "seq 1 9000"
    };
    let command = json!({"command": script}).to_string();
    let first = [("c1", "run_command", command.as_str())];
    let second = [("c2", "command_output", r#"{"id": 1}"#)];
    let third = [("c3", "command_output", r#"{"id": 1}"#)];
    let ran = [("t1", "c1", "run_command", "ok")];
    let read = [("t2", "c2", "command_output", "ok")];
    let read_rest = [("t3", "c3", "command_output", "ok")];

    let sb = Sandbox::new();
    let server = MockServer::start();
    expect_budget(&server);
    expect_create(&server);
    expect_user_message(&server, first_round("u1", "a1", &first));
    expect_tool_message(&server, "a1", client_round("a1", &ran, "a2", &second, ""));
    expect_tool_message(&server, "a2", client_round("a2", &read, "a3", &third, ""));
    let end = client_round("a3", &read_rest, "a4", &[], "Готово.");
    expect_tool_message(&server, "a3", end);
    expect_budget(&server);
    let r = run(
        sb.command(Some(&server.url()), true),
        &["exec", "--mode", "full-auto", "Посчитай"],
    );
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    server.verify();

    let tools = offered(&server);
    assert!(tools.contains(&"command_output".to_owned()), "{tools:?}");
    assert!(!tools.contains(&"command_stop".to_owned()), "{tools:?}");
    let cut = tool_message(&server, 2, "a1").remove(0);
    let marker = "command_output with id 1 gives the whole output";
    assert!(text_of(&cut.2).contains(marker), "{cut:?}");
    let mut numbers: Vec<u32> = Vec::new();
    for (index, parent) in [(3, "a2"), (4, "a3")] {
        let part = tool_message(&server, index, parent).remove(0);
        assert_eq!(part.1, "ok", "{part:?}");
        let (_, lines) = text_of(&part.2).split_once('\n').unwrap();
        numbers.extend(lines.lines().map(|l| l.trim().parse::<u32>().unwrap()));
    }
    assert_eq!(numbers, (1..=9000).collect::<Vec<u32>>());
}
