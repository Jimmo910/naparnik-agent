use super::*;

fn job(command: &str) -> Job {
    Job::new(command, Instant::now())
}

fn started(background: &Background, command: &str) -> (u32, Job) {
    let job = job(command);
    (background.add(&job).unwrap(), job)
}

/// The end of the output is kept, never half a character, and the reader is told what it missed.
#[test]
fn output_is_a_ring_that_says_what_was_dropped() {
    let job = job("x");
    job.push("первая\n");
    assert_eq!(job.take_output().text, "первая\n");
    // 2 bytes a character, one byte over the limit in all.
    job.push("a");
    job.push(&"ж".repeat(OUTPUT_BYTES / 2));
    let out = job.take_output();
    assert_eq!(out.dropped, 1);
    assert_eq!(out.text.len(), OUTPUT_BYTES);
    assert!(out.text.chars().all(|c| c == 'ж'));
    // What was read may go without a word.
    job.push(&"b".repeat(OUTPUT_BYTES));
    let out = job.take_output();
    assert_eq!((out.dropped, out.text.len()), (0, OUTPUT_BYTES));
    job.push(&"ж".repeat(OUTPUT_BYTES));
    let out = job.take_output();
    assert_eq!((out.dropped, out.text.len()), (OUTPUT_BYTES, OUTPUT_BYTES));
    assert!(job.state().output.bytes.len() <= OUTPUT_BYTES);
    assert_eq!(job.take_output().text, "");
}

/// The parts of a kept output without their first lines, up to the end.
fn parts(background: &Background, id: u32, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    loop {
        let text = background.kept_part(id, max).unwrap();
        let (head, part) = text.split_once('\n').unwrap();
        assert!(part.chars().count() <= max, "{head}");
        out.push(part.to_owned());
        if head.contains("this is the end") {
            return out;
        }
    }
}

#[test]
fn a_kept_output_is_read_whole_in_parts() {
    let background = Background::default();
    let (_, job) = started(&background, "cargo\ntest");
    let lines: String = (0..200).map(|n| format!("строка {n}\r\n")).collect();
    let long_line = "ж".repeat(250);
    let text = format!("{lines}{long_line}\n\nконец");
    let id = background.keep(&job, text.clone());
    assert_eq!(id, 2, "the ids are those of the background commands");
    let read = parts(&background, id, 100);
    assert_eq!(read.concat(), text);
    // Whole lines, but for the long one: two parts of it and its end with the rest.
    let whole = |part: &&String| part.starts_with("строка ") && part.ends_with('\n');
    assert_eq!(read.iter().filter(whole).count(), read.len() - 3);
    // It stays: the next read starts over.
    assert_eq!(parts(&background, id, 100), read);
    let total = text.chars().count();
    assert_eq!(
        background.kept_part(id, total),
        Some(format!(
            "[output 2 (cargo test), characters 1-{total} of {total}; this is the end, one more \
             call starts over]\n{text}"
        ))
    );
    let first = background.kept_part(id, 12).unwrap();
    let expected = format!(
        "[output 2 (cargo test), characters 1-10 of {total}; call again for the next part]\n\
         строка 0\r\n"
    );
    assert_eq!(first, expected);
}

/// The middle of a long output is reached at once, by its position or by a text in it.
#[test]
fn a_kept_output_is_read_from_a_position_or_a_match() {
    let background = Background::default();
    let lines: String = (0..100).map(|n| format!("строка {n}\n")).collect();
    let text = format!("{lines}FAIL один\nхвост\nещё FAIL\n");
    let id = background.keep(&job("x"), text.clone());
    let total = text.chars().count();
    let at = |offset, search| {
        let place = PartAt { offset, search };
        background.kept_part_at(id, place, 30).unwrap()
    };
    let body = |out: &str| out.split_once("]\n").unwrap().1.to_owned();

    let first = lines.chars().count() + 1;
    let by_offset = at(Some(first), None);
    let head = format!("[output 1 (x), characters {first}-");
    assert!(by_offset.starts_with(&head), "{by_offset}");
    assert_eq!(body(&by_offset), "FAIL один\nхвост\nещё FAIL\n");

    let found = at(None, Some("FAIL"));
    assert!(found.starts_with("[search matches in all: 2;"), "{found}");
    assert!(body(&body(&found)).starts_with("FAIL один\n"), "{found}");
    // From past the first match: the line of the second one.
    let second = at(Some(first + 1), Some("FAIL"));
    assert!(body(&body(&second)).starts_with("ещё FAIL"), "{second}");
    // Without a place the reading goes on from there: it was the end, so from the start.
    let next = background.kept_part(id, 30).unwrap();
    assert!(next.contains("characters 1-"), "{next}");

    let none = "[search: no match from there on in output 1; matches in all: 0]";
    assert_eq!(at(None, Some("нет такого")), none);
    let past = format!("[output 1 has {total} characters: offset is past its end]");
    assert_eq!(at(Some(total + 1), None), past);
    assert_eq!(background.kept_part_at(9, PartAt::default(), 30), None);
}

/// A match far into a line longer than a part is not left out of it.
#[test]
fn a_match_far_into_a_long_line_is_in_the_part() {
    let background = Background::default();
    let text = format!("{}needle{}", "а".repeat(500), "б".repeat(500));
    let id = background.keep(&job("x"), text);
    let place = PartAt {
        offset: None,
        search: Some("needle"),
    };
    let found = background.kept_part_at(id, place, 100).unwrap();
    assert!(found.contains("characters 501-600 of 1006"), "{found}");
    assert!(found.contains("\nneedle"), "{found}");
}

#[test]
fn kept_outputs_are_limited_and_end_with_the_conversation() {
    let background = Background::default();
    let job = job("x");
    let text = "x".repeat(OUTPUT_BYTES);
    let most = u32::try_from(kept::KEPT_BYTES / OUTPUT_BYTES).unwrap();
    for id in 1..=most {
        assert_eq!(background.keep(&job, text.clone()), id);
    }
    assert!(background.kept_part(1, 10).is_some());
    assert_eq!(background.keep(&job, "last".to_owned()), most + 1);
    assert_eq!(background.kept_part(1, 10), None, "the oldest goes first");
    for id in 2..=most + 1 {
        assert!(background.kept_part(id, 10).is_some(), "{id}");
    }
    assert_eq!(background.kept_part(most + 2, 10), None);
    background.stop_everything();
    assert_eq!(background.kept_part(most + 1, 10), None);
    assert_eq!(background.keep(&job, "new".to_owned()), most + 2);
}

/// An id from before the resume names nothing, whatever the old calls did.
#[test]
fn a_resumed_session_gives_no_id_again() {
    let call = |name: &str| JournalRecord::Event {
        ts: String::new(),
        event: Event::ToolCallStarted {
            call_id: "c1".to_owned(),
            name: name.to_owned(),
            summary: String::new(),
            kind: crate::protocol::ToolKind::Client,
        },
    };
    let calls = [call("run_command"), call("read_file"), call(SHELL_CALL)];
    let background = Background::resuming(&calls);
    assert_eq!(started(&background, "x").0, 5);
    assert_eq!(background.keep(&job("y"), "text".to_owned()), 6);
    assert_eq!(started(&Background::resuming(&[]), "x").0, 1);
}

#[test]
fn running_commands_are_limited_and_ended_ones_make_room() {
    let background = Background::default();
    let jobs: Vec<_> = (1..=MAX_RUNNING)
        .map(|n| started(&background, &format!("c{n}")))
        .collect();
    assert_eq!(background.add(&job("more")), None);
    assert_eq!(background.status().as_deref(), Some("в фоне: 5"));
    jobs[0].1.finish("exit code: 0");
    assert_eq!(background.add(&job("more")), Some(6));
    // Ended ones are kept, but not without end.
    for n in 0..20 {
        background.get(6 + n).unwrap().finish("exit code: 0");
        assert_eq!(background.add(&job("next")), Some(7 + n));
    }
    assert!(background.state().jobs.len() <= MAX_RUNNING + MAX_ENDED);
    assert!(
        background.get(2).is_some(),
        "a running one is never dropped"
    );
}

#[test]
fn the_model_is_told_about_an_end_once() {
    let background = Background::default();
    let (_, job) = started(&background, "cargo\ntest");
    assert_eq!(background.notes_for_message(), None);
    let notice = job.finish("exit code: 1").unwrap();
    assert_eq!(
        notice,
        "фоновая команда 1 закончилась (exit code: 1): cargo test"
    );
    let note = Some("[Background command 1 (cargo test) ended: exit code: 1]".to_owned());
    // Until a message arrives it is said again.
    assert_eq!(background.notes_for_message(), note);
    assert_eq!(background.notes_for_message(), note);
    background.message_arrived();
    assert_eq!(background.notes_for_message(), None);

    let (_, job) = started(&background, "b");
    job.finish("exit code: 0");
    assert!(background.notes_for_result().is_some());
    assert_eq!(background.notes_for_result(), None);

    // The end was in the output the model read.
    let (_, job) = started(&background, "c");
    job.finish("exit code: 0");
    assert_eq!(job.take_output().end.as_deref(), Some("exit code: 0"));
    assert_eq!(background.notes_for_message(), None);
}

#[test]
fn who_stopped_it_decides_who_is_told() {
    let background = Background::default();
    let (_, job) = started(&background, "a");
    job.stop(StoppedBy::Model);
    assert!(job.stop_token().is_cancelled());
    assert_eq!(job.finish("stopped"), None);
    assert_eq!(background.notes_for_result(), None);

    let (id, job) = started(&background, "b");
    let said = background.command(Some(PsCommand::Stop(id)));
    assert_eq!(said, "Останавливаю фоновые команды: 2.");
    assert!(job.stop_token().is_cancelled());
    let notice = job.finish("stopped");
    assert_eq!(notice.as_deref(), Some("фоновая команда 2 остановлена: b"));
    let note = background.notes_for_result().unwrap();
    assert!(note.ends_with("stopped by the user]"), "{note}");

    let (_, job) = started(&background, "c");
    assert_eq!(
        background.stop_notice().as_deref(),
        Some("Фоновые команды остановлены: 1.")
    );
    background.stop_everything();
    assert!(job.stop_token().is_cancelled());
    assert_eq!(job.finish("stopped"), None);
    assert_eq!(background.notes_for_message(), None);
    assert_eq!(background.stop_notice(), None);
    assert!(background.add(&self::job("d")).is_some());
}

#[test]
fn ps_lists_and_stops() {
    let background = Background::default();
    let ps = |arg: &str| background.command(PsCommand::parse(arg));
    assert_eq!(ps(""), "Фоновых команд нет.");
    assert_eq!(ps("stop all"), "Работающих фоновых команд нет.");
    let (_, first) = started(&background, "npm run\tdev");
    first.push("1\n2\n\n10%\r50%\r3\x1b[31m\n4");
    let (_, second) = started(&background, "make");
    second.finish("exit code: 2");
    assert_eq!(
        ps(""),
        "Фоновые команды:\n  1  работает, 0 с  npm run dev\n     2\n     3\\x1b[31m\n     4\n  \
         2  exit code: 2, 0 с  make"
    );
    assert_eq!(
        ps("stop 2"),
        "Фоновая команда 2 не работает (/ps - список)."
    );
    for bad in ["stop", "stop x", "all", "stop 1 2", "stop -1"] {
        assert_eq!(ps(bad), text::PS_USAGE, "{bad}");
    }
    assert_eq!(ps("stop  all"), "Останавливаю фоновые команды: 1.");
    assert!(first.stop_token().is_cancelled());
}

#[tokio::test]
async fn ctrl_b_moves_only_a_command_a_turn_waits_for() {
    let background = Background::default();
    assert_eq!(background.move_current(), Moved::Nothing);
    let current = background.foreground();
    assert!(background.can_move());
    assert_eq!(background.move_current(), Moved::Asked);
    current.asked().await;
    assert_eq!(background.move_current(), Moved::Nothing, "asked already");
    drop(current);
    for n in 0..MAX_RUNNING {
        started(&background, &n.to_string());
    }
    let _current = background.foreground();
    assert_eq!(background.move_current(), Moved::Full);
}

#[tokio::test]
async fn waiting_ends_with_output_or_the_end() {
    let background = Background::default();
    let (_, job) = started(&background, "a");
    let waiting = tokio::spawn({
        let job = job.clone();
        async move { job.news().await }
    });
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    job.push("x");
    waiting.await.unwrap();
    job.take_output();
    let closing = tokio::spawn({
        let background = background.clone();
        async move { background.close().await }
    });
    job.stop_token().cancelled().await;
    assert!(!closing.is_finished());
    job.finish("stopped");
    closing.await.unwrap();
    job.news().await;
    assert_eq!(background.add(&self::job("late")), None, "closed");
}

/// A command that `/new` stopped may still be ending when the program does.
#[tokio::test]
async fn the_close_waits_for_commands_stopped_before() {
    let background = Background::default();
    let (_, job) = started(&background, "a");
    background.stop_everything();
    assert_eq!(background.status(), None);
    for _ in 0..2 {
        let closing = tokio::spawn({
            let background = background.clone();
            async move { background.close().await }
        });
        tokio::task::yield_now().await;
        assert!(!closing.is_finished());
        closing.abort();
    }
    job.finish("stopped");
    background.close().await;
}
