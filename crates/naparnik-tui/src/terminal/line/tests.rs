use crossterm::event::KeyEvent;

use super::*;

#[test]
fn paste_markers_are_optional_on_a_legacy_console() {
    assert!(paste_support(Err(io::ErrorKind::Unsupported.into())).is_ok());
    assert!(paste_support(Err(io::ErrorKind::BrokenPipe.into())).is_err());
}

#[derive(Default)]
struct Dialogue {
    editor: Editor,
    echo: Vec<u8>,
    clock: Option<Instant>,
}

impl Dialogue {
    fn key(&mut self, code: KeyCode) -> Option<Input> {
        self.press(KeyEvent::new(code, KeyModifiers::NONE), "> ")
    }

    fn during_turn(&mut self, code: KeyCode) {
        self.press(KeyEvent::new(code, KeyModifiers::NONE), "");
    }

    fn ctrl(&mut self, c: char) {
        self.press(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL), "> ");
    }

    fn press(&mut self, key: KeyEvent, prompt: &str) -> Option<Input> {
        self.echo.clear();
        let at = self.clock.unwrap_or_else(Instant::now) + ANSWER_DELAY;
        self.clock = Some(at);
        let input = AppInput::Key(key, at);
        let action = self
            .editor
            .handle(input, PassContext::default(), prompt, &mut self.echo)
            .unwrap();
        self.editor.render(prompt, &mut self.echo).unwrap();
        action
    }

    fn paste(&mut self, text: &str) {
        self.editor
            .handle(
                AppInput::Paste(text.into()),
                PassContext::default(),
                "> ",
                &mut self.echo,
            )
            .unwrap();
    }

    fn submit(&mut self) -> Submission {
        let Some(Input::Submit(value)) = self.key(KeyCode::Enter) else {
            panic!("expected a submitted line");
        };
        value
    }

    fn burst(&mut self, text: &str) {
        let at = self.clock.unwrap_or_else(Instant::now) + ANSWER_DELAY;
        for c in text.chars() {
            self.clock = Some(at);
            assert!(self.key(KeyCode::Char(c)).is_none());
        }
    }
}

#[test]
fn continued_text_redraws_both_rows_from_the_prompt() {
    let mut d = Dialogue::default();
    d.burst("first");
    assert!(d.key(KeyCode::Enter).is_none());
    d.key(KeyCode::Char('x'));
    assert_eq!(d.echo, b"\r\x1b[J> first\r\nx");
    d.key(KeyCode::Backspace);
    assert!(d.echo.starts_with(b"\r\x1b[1A"));
    assert_eq!(d.editor.text.text(), "first\n");
}

#[test]
fn editing_after_the_hint_drops_the_pending_break() {
    for delete in [true, false] {
        let mut d = Dialogue::default();
        d.burst("one two");
        if delete {
            d.key(KeyCode::Left);
        }
        assert!(d.key(KeyCode::Enter).is_none());
        if delete {
            d.key(KeyCode::Delete);
        } else {
            d.ctrl('w');
        }
        d.key(KeyCode::Char('x'));
        assert_eq!(
            d.editor.text.text(),
            if delete { "one twx" } else { "one x" }
        );
        assert!(d.key(KeyCode::Enter).is_none());
    }
}

#[test]
fn history_and_draft_keep_their_own_pace_without_pending_breaks() {
    for restore in [false, true] {
        let mut d = Dialogue::default();
        d.paste("old");
        d.submit();
        d.burst("draft");
        assert!(d.key(KeyCode::Enter).is_none());
        d.key(KeyCode::Up);
        if restore {
            d.key(KeyCode::Down);
        }
        d.key(KeyCode::Char('x'));
        if restore {
            assert!(d.key(KeyCode::Enter).is_none());
        }
        let line = d.submit();
        assert_eq!(line.text, if restore { "draftx" } else { "oldx" });
        assert!(line.pasted);
    }
}

#[test]
fn move_edit_and_recall_with_the_unfinished_draft() {
    let mut d = Dialogue::default();
    d.paste("one two");
    d.ctrl('w');
    d.paste("three");
    d.key(KeyCode::Home);
    d.key(KeyCode::Right);
    d.key(KeyCode::Delete);
    d.paste("N");
    d.key(KeyCode::End);
    d.key(KeyCode::Left);
    d.paste("!");
    assert_eq!(d.submit().text, "oNe thre!e");
    d.paste("another");
    assert_eq!(d.submit().text, "another");
    d.paste("draft");
    d.key(KeyCode::Up);
    d.key(KeyCode::Up);
    d.key(KeyCode::Down);
    d.key(KeyCode::Down);
    let draft = d.submit();
    assert!(draft.pasted);
    assert_eq!(draft.text, "draft");
    d.key(KeyCode::Up);
    d.key(KeyCode::Up);
    assert_eq!(d.submit().text, "another");
}

#[test]
fn a_code_is_not_recalled_and_a_recalled_line_cannot_answer() {
    let mut d = Dialogue::default();
    d.paste("first");
    d.submit();
    for code in [KeyCode::Char('y'), KeyCode::Enter] {
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        d.press(key, "Question? ");
    }
    d.key(KeyCode::Up);
    let answer = d.press(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        "Answer? ",
    );
    assert!(matches!(answer, Some(Input::Submit(s)) if s.text == "first" && s.pasted));
}

#[test]
fn deleting_a_tab_or_a_grapheme_redraws_the_remaining_input() {
    let mut d = Dialogue::default();
    d.paste("a");
    d.key(KeyCode::Tab);
    d.key(KeyCode::Backspace);
    assert!(d.echo.ends_with(b"> a"));
    for suffix in ["界", "e\u{301}", "👩‍💻", "\n"] {
        d.paste(suffix);
        d.key(KeyCode::Backspace);
        assert!(d.echo.ends_with(b"> a"));
    }
    assert_eq!(d.submit().text, "a");
}

#[test]
fn clearing_restores_the_active_prompt_and_resets_paste_confirmation() {
    let mut d = Dialogue::default();
    d.paste("left\nright");
    let key = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
    d.press(key, "Next? ");
    assert!(d.echo.ends_with(b"Next? "));
    let line = d.submit();
    assert!(line.text.is_empty() && !line.pasted);
}

#[test]
fn questions_wrap_words_preserve_paragraphs_and_repeat_the_model_bar() {
    let body = "│ два слова\n\n界界界界\n> ";
    assert_eq!(
        screen::wrapped(body, 7),
        "│ два\r\n│ слова\r\n\r\n界界界\r\n界\r\n> "
    );
    assert_eq!(question(body, false), body);
}

#[test]
fn typing_during_a_turn_does_not_erase_the_response() {
    let mut d = Dialogue::default();
    for c in ['a', 'b'] {
        d.during_turn(KeyCode::Char(c));
        assert_eq!(d.echo, [c as u8]);
    }
    d.during_turn(KeyCode::Char('界'));
    d.during_turn(KeyCode::Backspace);
    assert_eq!(d.echo, b"\r\n\r\x1b[Jab");
    d.during_turn(KeyCode::Backspace);
    assert_eq!(d.echo, b"\x08 \x08");
    d.during_turn(KeyCode::Left);
    assert_eq!(d.echo, b"\r\x1b[Ja\r");
    for key in [KeyCode::Char('x'), KeyCode::Left, KeyCode::Right] {
        d.during_turn(key);
        assert!(!d.echo.contains(&b'\n'));
    }
    // A reply chunk has taken over this row. The next edit must leave it intact.
    d.editor.screen.reset();
    d.during_turn(KeyCode::Backspace);
    assert!(d.echo.starts_with(b"\r\n"));
    assert_eq!(d.editor.text.text(), "a");
}

#[test]
fn a_reply_resumes_below_the_visible_draft_once() {
    for (size, expected) in [
        ((20, 5), "\r\n"),
        ((4, 5), "\x1b[2B\r\n"),
        ((4, 2), "\x1b[1B\r\n"),
    ] {
        let mut d = Dialogue::default();
        d.editor.screen.resize(size);
        for c in "hello world".chars() {
            d.during_turn(KeyCode::Char(c));
        }
        d.during_turn(KeyCode::Home);
        let mut prompt = Prompt::default();
        prompt.record(&d.editor.screen);
        let mut bytes = Vec::new();
        assert_eq!(prompt.write_output(&mut bytes, b"ok").unwrap(), 2);
        assert_eq!(prompt.write_output(&mut bytes, b".").unwrap(), 1);
        assert_eq!(bytes, format!("{expected}ok.").as_bytes());
        assert_eq!(d.editor.text.cursor(), 0);
        assert_eq!(d.editor.text.text(), "hello world");
        d.editor.screen.reset();
        d.during_turn(KeyCode::End);
        prompt.record(&d.editor.screen);
        assert_eq!(prompt.write_output(&mut bytes, b"!").unwrap(), 1);
        assert_eq!(bytes, format!("{expected}ok.!").as_bytes());
    }
}

#[test]
fn keys_at_the_editing_boundary_leave_the_echo_alone() {
    for (prompt, dumb) in [("", false), ("> ", true)] {
        let mut d = Dialogue::default();
        d.editor.screen.dumb = dumb;
        for code in [
            KeyCode::Backspace,
            KeyCode::Delete,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Home,
            KeyCode::End,
        ] {
            d.press(KeyEvent::new(code, KeyModifiers::NONE), prompt);
            assert!(d.echo.is_empty(), "{code:?}");
        }
        for c in ['w', 'u'] {
            d.press(
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL),
                prompt,
            );
            assert!(d.echo.is_empty());
        }
        d.press(
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            prompt,
        );
        for code in [KeyCode::Delete, KeyCode::End, KeyCode::Right] {
            d.press(KeyEvent::new(code, KeyModifiers::NONE), prompt);
            assert!(d.echo.is_empty(), "{code:?}");
        }
    }
}

#[test]
fn append_echoes_only_the_key_until_the_right_edge() {
    let mut d = Dialogue::default();
    d.editor.screen.resize((6, 10));
    d.key(KeyCode::Char('a'));
    assert_eq!(d.echo, b"a");
    d.key(KeyCode::Char('界'));
    assert_eq!(d.echo, "界".as_bytes());
    d.key(KeyCode::Char('b'));
    assert!(d.echo.ends_with("> a界b\r\n".as_bytes()));
    d.key(KeyCode::Char('c'));
    assert_eq!(d.echo, b"c");
    d.key(KeyCode::Backspace);
    assert!(d.echo.starts_with(b"\r\x1b[1A"));
}

#[test]
fn dumb_terminal_edits_reprint_the_draft_without_cursor_commands() {
    let mut d = Dialogue::default();
    d.editor.screen.dumb = true;
    d.key(KeyCode::Char('a'));
    assert_eq!(d.echo, b"a");
    d.key(KeyCode::Left);
    assert_eq!(d.echo, b"\r\n> a");
    d.key(KeyCode::Char('b'));
    assert_eq!(d.echo, b"\r\n> ba");
    d.ctrl('u');
    assert_eq!(d.echo, b"\r\n> ");
}

#[test]
fn history_includes_queued_lines_but_skips_private_input() {
    let mut d = Dialogue::default();
    for line in ["queued", "/status", "/find x", "/attach", "/docs/drop.png"] {
        for c in line.chars() {
            d.during_turn(KeyCode::Char(c));
        }
        d.during_turn(KeyCode::Enter);
    }
    d.key(KeyCode::Up);
    assert_eq!(d.editor.text.text(), "/status");
    d.key(KeyCode::Up);
    assert_eq!(d.editor.text.text(), "queued");
}
