//! The cut-out middle of a long command output: each agent reads its own.

#![cfg(test)]

use super::code::{calls, command};
use super::run::runner;
use super::*;

/// Prints 3000 numbers from `first` on, a line each.
fn numbers(first: u32) -> String {
    let last = first + 2999;
    if cfg!(windows) {
        format!("{first}..{last}")
    } else {
        format!("seq {first} {last}")
    }
}

fn part(call_id: &str, id: u32) -> Reply {
    calls(vec![call(call_id, "command_output", &json!({"id": id}))])
}

/// The ids of both agents begin with 1, and 2 names nothing: neither knows the output of the other.
#[tokio::test]
async fn agents_read_their_own_cut_outputs_without_a_question() {
    let agent = |first: u32| {
        vec![
            calls(vec![command("x1", &numbers(first))]),
            part("x2", 1),
            part("x3", 1),
            part("x4", 2),
            say("Готово."),
        ]
    };
    let starts = [1, 2].map(|n| runner(&format!("c{n}"), &format!("task-{n}")));
    let fake = Fake::new(vec![
        (PARENT, vec![calls(starts.into()), say("Итог.")]),
        ("task-1", agent(1)),
        ("task-2", agent(3001)),
    ]);
    // An output takes two parts.
    let options = Options {
        max_output: 10_000,
        ..asking()
    };
    let mut session = Session::start(fake, &options);
    // Two starts and two commands.
    for _ in 0..4 {
        let asked = session.asked(Decision::Allow).await;
        assert_eq!(asked.risk, Some(Risk::Execute));
    }
    assert_eq!(questions(&session.turn().await), 0);

    for (key, first) in [("task-1", 1), ("task-2", 3001)] {
        let results = |n: usize| session.fake.results(key, n).remove(0);
        let cut = results(0);
        let marker = "command_output with id 1 gives the whole output";
        assert!(text_of(&cut).contains(marker), "{cut:?}");
        let mut read: Vec<u32> = Vec::new();
        for n in [1, 2] {
            let part = results(n);
            assert_eq!(part.status, ToolStatus::Ok, "{part:?}");
            let (_, lines) = text_of(&part).split_once('\n').unwrap();
            read.extend(lines.lines().map(|l| l.trim().parse::<u32>().unwrap()));
        }
        assert_eq!(read, (first..first + 3000).collect::<Vec<u32>>());
        let other = results(3);
        assert_eq!(other.status, ToolStatus::Error);
        let unknown = "no kept output with this id";
        assert!(text_of(&other).contains(unknown), "{other:?}");
    }
    session.cleaned_up(&["conv-2", "conv-3"]).await;
}
