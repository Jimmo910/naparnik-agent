use std::path::Path;
use std::time::Duration;

use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::rewind::{FileChange, FilePlan, FileState, Place, Point, Request};

use super::*;
use crate::app::{ANSWER_GAP, AppInput, AppOptions};
use crate::host::HostReply;

struct Screen {
    app: App,
    now: Instant,
}

impl Screen {
    fn new() -> Self {
        let app = App::new(AppOptions {
            width: 70,
            height: 24,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        let now = Instant::now();
        Self { app, now }
    }

    /// The key alone: another one may follow it at once.
    fn key_only(&mut self, code: KeyCode, pause: Duration) -> Vec<AppEffect> {
        self.now += pause;
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        self.app.handle(AppInput::Key(key, self.now))
    }

    /// The key and the tick that finds no other one after it.
    fn key_after(&mut self, code: KeyCode, pause: Duration) -> Vec<AppEffect> {
        let mut effects = self.key_only(code, pause);
        let tick = AppInput::Tick(self.now + ANSWER_GAP);
        effects.extend(self.app.handle(tick));
        effects
    }

    fn key(&mut self, code: KeyCode) -> Vec<AppEffect> {
        self.key_after(code, ANSWER_DELAY)
    }

    fn reply(&mut self, reply: HostReply) {
        self.app.handle(AppInput::Host(reply));
    }

    fn shown(&self) -> String {
        let room = usize::from(self.app.live_cap(24) - 1);
        let lines = self.app.rewind.lines(70, self.app.theme, room);
        lines.iter().map(|line| format!("{line}\n")).collect()
    }

    fn list(&mut self) {
        let entry = |message| RewindEntry {
            message,
            label: format!("сообщение {message}"),
        };
        self.reply(HostReply::RewindList(vec![entry(1), entry(0)]));
    }
}

fn change(path: &str) -> FileChange {
    FileChange {
        path: path.into(),
        now: FileState::Absent,
        then: FileState::Absent,
    }
}

fn offer(conflicts: Vec<FileChange>) -> HostReply {
    offer_of("поправь\nфайл", conflicts)
}

/// The offer to go back to the message `text`.
fn offer_of(text: &str, conflicts: Vec<FileChange>) -> HostReply {
    let point = Point {
        message: 1,
        ts: String::new(),
        text: text.into(),
        place: Place {
            conversation: "c".into(),
            parent: Some("a1".into()),
            preamble: false,
        },
        changed: 1,
    };
    let plan = FilePlan {
        changes: vec![change("a.txt")],
        conflicts,
        not_covered: Vec::new(),
    };
    HostReply::RewindOffer(Box::new(Offer::new(point, plan, Path::new("/p"))))
}

fn asks_for_list(effects: &[AppEffect]) -> bool {
    effects.contains(&AppEffect::Host(HostRequest::RewindList))
}

fn sent(effects: &[AppEffect]) -> Option<&Request> {
    effects.iter().find_map(|effect| match effect {
        AppEffect::SendOp(Op::Rewind(request)) => Some(request.as_ref()),
        _ => None,
    })
}

#[test]
fn a_letter_and_line_ending_leave_the_rewind_offer_open() {
    for letter in ['о', 'j', 'k', 'x'] {
        for gap in [40, 199] {
            for end in [
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
            ] {
                let mut s = Screen::new();
                s.reply(offer(Vec::new()));
                if letter == 'x' {
                    assert!(s.key(KeyCode::Down).is_empty());
                }
                assert!(s.key(KeyCode::Char(letter)).is_empty());
                s.now += Duration::from_millis(gap);
                assert!(s.app.handle(AppInput::Key(end, s.now)).is_empty());
                assert!(
                    s.app
                        .handle(AppInput::Tick(s.now + ANSWER_DELAY))
                        .is_empty()
                );
                assert!(s.app.dialog_open());
                assert!(s.shown().contains(text::TEXT_REFUSED));
                assert!(s.key(KeyCode::Enter).is_empty());
                assert!(s.key(KeyCode::Down).is_empty());
                assert!(!s.shown().contains(text::TEXT_REFUSED));
                assert!(sent(&s.key_after(KeyCode::Enter, ANSWER_GAP)).is_some());
            }
        }
    }
}

#[test]
fn consecutive_line_breaks_leave_the_rewind_offer_open() {
    let mut s = Screen::new();
    s.reply(offer(Vec::new()));
    assert!(s.key_only(KeyCode::Enter, ANSWER_DELAY).is_empty());
    assert!(
        s.key_after(KeyCode::Enter, Duration::from_millis(40))
            .is_empty()
    );
    assert!(s.app.dialog_open());
    assert!(!s.shown().contains(text::TEXT_REFUSED));
}

#[test]
fn esc_twice_opens_the_list_only_on_an_empty_idle_field() {
    let mut s = Screen::new();
    assert!(!asks_for_list(&s.key(KeyCode::Esc)));
    assert!(s.app.rewind_armed());
    assert!(asks_for_list(&s.key(KeyCode::Esc)));
    // Too late, and something typed between.
    s.key(KeyCode::Esc);
    let late = DOUBLE_PRESS + Duration::from_millis(1);
    assert!(!asks_for_list(&s.key_after(KeyCode::Esc, late)));
    s.key(KeyCode::Char('a'));
    s.key(KeyCode::Backspace);
    assert!(!asks_for_list(&s.key(KeyCode::Esc)));
    // With a draft.
    s.app.input.set_text("черновик");
    for _ in 0..2 {
        assert!(!asks_for_list(&s.key(KeyCode::Esc)));
    }
    assert_eq!(s.app.input.text(), "черновик");
    // During a turn it interrupts; that press does not count afterwards.
    s.app.input.clear();
    s.app.handle(AppInput::Engine(Event::TurnStarted));
    let interrupt = AppEffect::SendOp(Op::Interrupt);
    assert!(s.key(KeyCode::Esc).contains(&interrupt));
    s.app.handle(AppInput::Engine(Event::TurnInterrupted));
    assert!(!asks_for_list(&s.key(KeyCode::Esc)));
}

#[test]
fn a_message_and_what_goes_back_are_chosen() {
    let mut s = Screen::new();
    s.list();
    assert!(s.shown().contains("› 1. сообщение 1\n  2. сообщение 0\n"));
    let asked = AppEffect::Host(HostRequest::RewindOffer(1));
    assert!(s.key(KeyCode::Enter).contains(&asked));
    s.reply(offer(Vec::new()));
    let shown = s.shown();
    for part in [
        "поправь файл",
        "› Вернуть файлы и разговор",
        "  Вернуть только файлы",
        "a.txt",
        "командами",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    // Enter still held down from the list does not choose.
    for _ in 0..20 {
        let held = s.key_after(KeyCode::Enter, Duration::from_millis(30));
        assert_eq!(sent(&held), None);
    }
    // The last key of a burst can arrive separately.
    assert_eq!(sent(&s.key(KeyCode::Enter)), None);
    let effects = s.key(KeyCode::Enter);
    let request = sent(&effects).unwrap();
    assert_eq!((request.message, request.files.len()), (1, 1));
    assert!(request.to.is_some() && !s.app.dialog_open());
    // The message is back to be changed.
    assert_eq!(s.app.input.text(), "поправь\nфайл");
}

/// The title names an attached file; the message itself comes back whole.
#[test]
fn an_attached_file_is_named_in_the_title_and_comes_back_whole() {
    let file = naparnik_core::attached_file("/p/g.txt", "3 груши");
    let message = format!("{file}Сколько?");
    let mut s = Screen::new();
    s.reply(offer_of(&message, Vec::new()));
    let shown = s.shown();
    assert!(shown.contains("[вложение g.txt]Сколько?"), "{shown}");
    assert!(
        !shown.contains("груши") && !shown.contains("attached_file"),
        "{shown}"
    );
    assert!(sent(&s.key(KeyCode::Enter)).is_some());
    assert_eq!(s.app.input.text(), message);
}

/// The text that comes back is often not the one that was sent from the field: messages joined in
/// the queue, a command without the blanks behind it, the task of a loop.
#[test]
fn a_message_that_comes_back_does_not_turn_a_paste_into_typed_words() {
    for (typed, pasted, back, words) in [
        (
            "one ",
            "@srv:memo://a",
            "before\n\none @srv:memo://a",
            Some("\n"),
        ),
        (
            "/research ",
            "why @srv:memo://a\n",
            "/research why @srv:memo://a",
            Some("/research \n"),
        ),
        (
            "/loop 1m ",
            "look @srv:memo://a",
            "look @srv:memo://a",
            Some("\n"),
        ),
        // Typed, it stays the user's.
        ("see @srv:memo://a ", "", "see @srv:memo://a", None),
    ] {
        let mut s = Screen::new();
        for c in typed.chars() {
            s.key(KeyCode::Char(c));
        }
        s.app.handle(AppInput::Paste(pasted.into()));
        s.key(KeyCode::Enter);
        assert!(s.app.input.is_empty(), "{back}");
        s.reply(offer_of(back, Vec::new()));
        let effects = s.key(KeyCode::Enter);
        assert!(sent(&effects).is_some(), "{back}");
        assert_eq!(s.app.input.text().trim(), back);
        let effects = s.key(KeyCode::Enter);
        let told = effects.iter().find_map(|effect| match effect {
            AppEffect::SendOp(Op::Typed { words }) => Some(words.as_str()),
            _ => None,
        });
        assert_eq!(told, words, "{back}");
    }
}

#[test]
fn files_changed_by_something_else_are_asked_about_and_left_by_default() {
    for (keys, files) in [(vec![], 1), (vec![KeyCode::Down], 2)] {
        let mut s = Screen::new();
        s.reply(offer(vec![change("mine.txt")]));
        s.key(KeyCode::End);
        assert_eq!(sent(&s.key(KeyCode::Enter)), None);
        let shown = s.shown();
        assert!(
            shown.contains("mine.txt") && !shown.contains("a.txt"),
            "{shown}"
        );
        for key in keys {
            s.key(key);
        }
        let effects = s.key(KeyCode::Enter);
        let request = sent(&effects).unwrap();
        assert_eq!((request.files.len(), &request.to), (files, &None));
        assert!(s.app.input.is_empty());
    }
}

#[test]
fn both_file_questions_scroll_without_moving_the_selection() {
    let mut s = Screen::new();
    s.app.set_adaptive_screen(true);
    let conflicts = (0..12)
        .map(|i| change(&format!("/other/file-{i}.txt")))
        .collect();
    s.reply(offer(conflicts));
    s.key(KeyCode::End);
    s.key(KeyCode::Enter);
    for question in ["ваши правки", "за пределами"] {
        let first = s.shown();
        assert!(first.contains(question), "{first}");
        assert!(first.contains("/other/file-0.txt") && first.contains("PgDn"));
        assert!(!first.contains("/other/file-11.txt"));
        s.key(KeyCode::PageDown);
        let last = s.shown();
        assert!(last.contains("/other/file-11.txt"), "{last}");
        assert!(last.contains("› Оставить эти файлы"), "{last}");
        s.key(KeyCode::PageUp);
        assert_eq!(s.shown(), first);
        if question == "ваши правки" {
            s.key(KeyCode::Down);
            assert_eq!(sent(&s.key(KeyCode::Enter)), None);
        }
    }
    let effects = s.key(KeyCode::Enter);
    assert_eq!(sent(&effects).unwrap().files, [change("a.txt")]);
}

#[test]
fn the_outside_question_shows_even_a_long_path_in_full() {
    let mut s = Screen::new();
    let HostReply::RewindOffer(mut files) = offer(Vec::new()) else {
        panic!("expected an offer");
    };
    let path = format!("/other/{}notes.txt", "sub/".repeat(20));
    files.plan.changes.push(change(&path));
    s.reply(HostReply::RewindOffer(files));
    s.key(KeyCode::End);
    assert_eq!(sent(&s.key(KeyCode::Enter)), None);
    assert!(s.shown().replace('\n', "").contains(&path));
    s.key(KeyCode::Down);
    let effects = s.key(KeyCode::Enter);
    assert_eq!(sent(&effects).unwrap().files[1], change(&path));
}

#[test]
fn agreeing_to_overwrite_conflicts_does_not_include_another_project() {
    let mut s = Screen::new();
    s.reply(offer(vec![change("mine.txt"), change("/other/notes.txt")]));
    s.key(KeyCode::End);
    s.key(KeyCode::Enter);
    s.key(KeyCode::Down);
    assert_eq!(sent(&s.key(KeyCode::Enter)), None);
    let shown = s.shown();
    assert!(shown.contains("/other/notes.txt"), "{shown}");
    assert!(!shown.contains("mine.txt"), "{shown}");
    let effects = s.key(KeyCode::Enter);
    let request = sent(&effects).unwrap();
    assert_eq!(request.files, [change("a.txt"), change("mine.txt")]);
}

/// `о` is on the key of `j`, which moves the highlight to "overwrite".
#[test]
fn enter_after_a_paste_answers_nothing_about_the_files() {
    for typed in [false, true] {
        let mut s = Screen::new();
        s.reply(offer(vec![change("mine.txt")]));
        s.key(KeyCode::End);
        s.key(KeyCode::Enter);
        if typed {
            s.key(KeyCode::Char('о'));
            s.key_after(KeyCode::Char('о'), Duration::from_millis(1));
        } else {
            s.app.handle(AppInput::Paste("ответ".into()));
        }
        // The end of a paste that came late.
        s.key(KeyCode::Char('о'));
        let shown = s.shown();
        assert!(shown.contains(text::TEXT_REFUSED), "{shown}");
        assert!(shown.contains("› Оставить эти файлы"), "{shown}");
        assert_eq!(sent(&s.key(KeyCode::Enter)), None);
        assert!(s.app.dialog_open());
        s.key(KeyCode::Up);
        assert!(!s.shown().contains(text::TEXT_REFUSED));
        let effects = s.key(KeyCode::Enter);
        assert_eq!(sent(&effects).unwrap().files.len(), 1);
    }
}

/// The line break that begins a paste typed as keys is not the Enter of an answer.
#[test]
fn a_paste_that_begins_with_a_line_break_chooses_nothing() {
    let mut s = Screen::new();
    s.reply(offer(vec![change("mine.txt")]));
    s.key(KeyCode::End);
    s.key(KeyCode::Enter);
    s.key(KeyCode::Down);
    assert!(s.shown().contains("› Вернуть и их"), "{}", s.shown());
    assert_eq!(sent(&s.key_only(KeyCode::Enter, ANSWER_DELAY)), None);
    let next = s.key_after(KeyCode::Char('y'), Duration::from_millis(1));
    assert_eq!(sent(&next), None);
    let shown = s.shown();
    assert!(shown.contains("› Оставить эти файлы"), "{shown}");
    assert!(shown.contains(text::TEXT_REFUSED), "{shown}");
}

#[test]
fn esc_and_a_turn_close_the_dialog() {
    let mut s = Screen::new();
    s.list();
    assert_eq!(s.key(KeyCode::Esc), []);
    assert!(!s.app.dialog_open());
    s.reply(offer(vec![change("mine.txt")]));
    s.key(KeyCode::Enter);
    assert_eq!(sent(&s.key(KeyCode::Esc)), None);
    assert!(!s.app.dialog_open());
    s.list();
    s.app.handle(AppInput::Engine(Event::TurnStarted));
    assert!(!s.app.dialog_open());
    s.list();
    assert!(!s.app.dialog_open());
}
