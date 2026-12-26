use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{ApprovalKind, Event, Op, Risk};
use ratatui::{Terminal, backend::TestBackend};

use super::*;
use crate::app::{AppInput, AppOptions, WHEEL_ROWS, draw as draw_app};
use crate::host::HostReply;

const HEART: &str = "\u{2764}\u{fe0f}";

/// The app, its clock (every press is a click of its own) and what it asked to copy.
struct Ui {
    app: App,
    at: Instant,
}

impl Ui {
    fn new(width: u16, height: u16) -> Self {
        let mut app = App::new(AppOptions {
            width,
            height,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        Self {
            app,
            at: Instant::now(),
        }
    }

    fn with_text(width: u16, height: u16, text: &str) -> Self {
        let mut ui = Self::new(width, height);
        ui.app.append_transcript_text(text);
        ui
    }

    fn with_answer(width: u16, height: u16, text: &str) -> Self {
        let mut ui = Self::new(width, height);
        ui.engine(Event::AssistantMessage {
            uuid: "synthetic".into(),
            text: text.into(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        });
        ui
    }

    fn engine(&mut self, event: Event) {
        self.app.handle(AppInput::Engine(event));
    }

    fn screen(&mut self) -> Buffer {
        self.app.prepare_transcript();
        let backend = TestBackend::new(self.app.width(), self.app.height());
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw_app(&self.app, frame)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn rows(&mut self) -> Vec<String> {
        let buf = self.screen();
        (0..buf.area.height)
            .map(|y| draw::buffer_line(&buf, y).to_string())
            .collect()
    }

    /// The cell where `what` begins.
    fn cell(&mut self, what: &str) -> (u16, u16) {
        let rows = self.rows();
        let hit = rows.iter().enumerate().find_map(|(y, row)| {
            let byte = row.find(what)?;
            Some((row[..byte].width() as u16, y as u16))
        });
        hit.unwrap_or_else(|| panic!("{what:?} is not in {rows:#?}"))
    }

    fn marked(&mut self) -> String {
        let buf = self.screen();
        let mut out = String::new();
        for y in 0..buf.area.height {
            let mut x = 0;
            while x < buf.area.width {
                let cell = &buf[(x, y)];
                if cell.modifier.contains(Modifier::REVERSED) {
                    out.push_str(cell.symbol());
                }
                x += cell.symbol().width().max(1) as u16;
            }
        }
        out
    }

    fn mouse(&mut self, kind: MouseEventKind, (column, row): (u16, u16)) -> Vec<AppEffect> {
        let event = MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        self.app.handle(AppInput::Mouse(event, self.at))
    }

    fn down(&mut self, cell: (u16, u16)) {
        self.at += MULTI_CLICK * 2;
        self.again(cell);
    }

    fn again(&mut self, cell: (u16, u16)) {
        assert!(
            self.mouse(MouseEventKind::Down(MouseButton::Left), cell)
                .is_empty()
        );
    }

    fn drag(&mut self, cell: (u16, u16)) {
        assert!(
            self.mouse(MouseEventKind::Drag(MouseButton::Left), cell)
                .is_empty()
        );
    }

    fn up(&mut self, cell: (u16, u16)) -> Option<String> {
        copy_of(self.mouse(MouseEventKind::Up(MouseButton::Left), cell))
    }

    fn select(&mut self, from: (u16, u16), to: (u16, u16)) -> Option<String> {
        self.down(from);
        self.drag(to);
        self.up(to)
    }

    fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> Vec<AppEffect> {
        self.at += MULTI_CLICK * 2;
        let key = KeyEvent::new(code, modifiers);
        self.app.handle(AppInput::Key(key, self.at))
    }

    fn ctrl_c(&mut self) -> Vec<AppEffect> {
        self.key(KeyCode::Char('c'), KeyModifiers::CONTROL)
    }

    fn tick(&mut self) {
        self.at += Duration::from_millis(100);
        self.app.handle(AppInput::Tick(self.at));
    }
}

fn copy_of(effects: Vec<AppEffect>) -> Option<String> {
    let mut effects = effects.into_iter();
    let first = effects.next();
    assert!(effects.next().is_none());
    match first {
        Some(AppEffect::Host(HostRequest::Copy(text))) => Some(text),
        None => None,
        other => panic!("{other:?}"),
    }
}

fn numbered(count: usize) -> String {
    let rows: Vec<String> = (0..count).map(|n| format!("row-{n:02}")).collect();
    rows.join("\n")
}

#[test]
fn a_drag_selects_by_characters_in_both_directions_and_copies_on_release() {
    let mut ui = Ui::with_text(40, 12, "first line\nпривет мир\nlast line");
    let (from, to) = (ui.cell("line"), ui.cell("вет"));
    for (from, to) in [(from, to), (to, from)] {
        assert_eq!(ui.select(from, to).as_deref(), Some("line\nприв"));
        assert_eq!(ui.marked(), "lineприв");
    }
    // A click alone selects nothing and takes the highlight away.
    ui.down(to);
    assert_eq!(ui.up(to), None);
    assert_eq!(ui.marked(), "");
}

#[test]
fn a_double_click_takes_a_word_and_a_triple_click_a_row() {
    let mut ui = Ui::with_text(40, 12, "see снимок_1.png, please\nnext");
    let cell = ui.cell("имок");
    ui.down(cell);
    assert_eq!(ui.up(cell), None);
    ui.again(cell);
    assert_eq!(ui.up(cell).as_deref(), Some("снимок_1"));
    ui.again(cell);
    assert_eq!(ui.up(cell).as_deref(), Some("see снимок_1.png, please"));
    ui.again(cell);
    assert_eq!(ui.up(cell), None);
}

#[test]
fn rows_wrapped_by_the_width_are_joined_and_padding_is_not_copied() {
    let text = "one two three four five six seven\n\n> quoted words that wrap here\n\n- item with words that wrap";
    let mut ui = Ui::with_answer(16, 24, text);
    assert!(ui.rows().iter().any(|row| row == "one two three"));
    let (from, to) = (ui.cell("one"), ui.cell("seven"));
    let want = "one two three four five six seven";
    assert_eq!(ui.select(from, (15, to.1)).as_deref(), Some(want));
    let (from, to) = (ui.cell("quoted"), ui.cell("• item"));
    assert_eq!(
        ui.select(from, (15, to.1 + 3)).as_deref(),
        Some("quoted words that wrap here\n\n• item with words that wrap")
    );
    // Plain rows break anywhere; a space at the break stays.
    let mut ui = Ui::with_text(16, 24, "0123456789 abcd efgh");
    let from = ui.cell("0123");
    assert_eq!(
        ui.select(from, (15, from.1 + 1)).as_deref(),
        Some("0123456789 abcd efgh")
    );
}

#[test]
fn code_keeps_its_indentation_and_its_long_lines_whole() {
    let text = "```\nif a then\n    call(first, second);\n\n    end\n```";
    let mut ui = Ui::with_answer(14, 20, text);
    let (from, to) = (ui.cell("if a"), ui.cell("    end"));
    assert_eq!(
        ui.select(from, (13, to.1)).as_deref(),
        Some("if a then\n    call(first, second);\n\n    end")
    );
}

#[test]
fn wide_characters_and_emoji_are_never_cut() {
    let mut ui = Ui::with_text(40, 12, &format!("a界面{HEART}b"));
    let (x, y) = ui.cell("a界");
    // From the second half of the first wide character to the first half of the emoji.
    assert_eq!(
        ui.select((x + 2, y), (x + 5, y)).as_deref(),
        Some(format!("界面{HEART}").as_str())
    );
    assert_eq!(ui.marked(), format!("界面{HEART}"));
}

#[test]
fn holding_the_pointer_at_an_edge_scrolls_and_goes_on_selecting() {
    let mut ui = Ui::with_text(40, 12, &numbered(40));
    let from = ui.cell("row-35");
    ui.down((0, from.1));
    ui.drag((0, 0));
    for _ in 0..30 {
        ui.tick();
    }
    let copied = ui.up((0, 0)).unwrap();
    assert!(copied.starts_with("row-00\nrow-01\n"), "{copied}");
    assert!(copied.ends_with("row-34\nr"), "{copied}");

    let from = ui.cell("row-05");
    ui.down((0, from.1));
    ui.drag((0, 11));
    for _ in 0..30 {
        ui.tick();
    }
    let copied = ui.up((0, 11)).unwrap();
    assert!(copied.starts_with("row-05\n"), "{copied}");
    assert!(copied.ends_with("\nrow-39"), "{copied}");
}

#[test]
fn new_text_does_not_move_what_is_being_selected() {
    let mut ui = Ui::with_text(40, 14, &numbered(20));
    ui.engine(Event::TurnStarted);
    let delta = |ui: &mut Ui, text: &str| ui.engine(Event::TextDelta { text: text.into() });
    delta(&mut ui, "answer begins\n\n");
    let from = ui.cell("answer");
    let held = ui.rows()[0].clone();
    ui.down(from);
    ui.drag((5, from.1));
    for n in 0..20 {
        delta(&mut ui, &format!("part {n}\n\n"));
    }
    assert_eq!(ui.marked(), "answer");
    assert!(ui.rows()[0] == held, "{:#?}", ui.rows());
    // A note goes in front of the answer being written; the selection stays with its text.
    let message = "note".to_owned();
    ui.engine(Event::Notice { message });
    assert_eq!(copy_of(ui.ctrl_c()).as_deref(), Some("answer"));
    // The view follows the end again.
    assert!(ui.rows().iter().any(|row| row == "part 19"));
}

#[test]
fn ctrl_c_copies_a_selection_again_and_without_one_works_as_before() {
    let mut ui = Ui::with_text(40, 12, "some text");
    ui.engine(Event::TurnStarted);
    let cell = ui.cell("some");
    assert_eq!(ui.select(cell, (3, cell.1)).as_deref(), Some("some"));
    assert_eq!(copy_of(ui.ctrl_c()).as_deref(), Some("some"));
    assert_eq!(ui.marked(), "");
    assert!(!ui.app.quit_armed());
    assert_eq!(ui.ctrl_c(), [AppEffect::SendOp(Op::Interrupt)]);

    // Another key ends the selection and does its own work.
    ui.select(cell, (3, cell.1));
    ui.key(KeyCode::Char('x'), KeyModifiers::NONE);
    assert_eq!(ui.marked(), "");
    assert_eq!(ui.app.input.text(), "x");
}

#[test]
fn a_resize_drops_the_selection() {
    let mut ui = Ui::with_text(40, 12, "some text");
    let cell = ui.cell("some");
    ui.down(cell);
    ui.drag((3, cell.1));
    ui.app.handle(AppInput::Resize(30, 12));
    assert_eq!(ui.marked(), "");
    assert_eq!(ui.up((3, cell.1)), None);
}

#[test]
fn a_dialog_is_selected_and_copied_but_never_answered() {
    let mut ui = Ui::with_text(30, 30, &numbered(5));
    ui.engine(Event::ApprovalRequested {
        request_id: 7,
        call_id: None,
        kind: ApprovalKind::Tool,
        summary: "cargo test --workspace --locked --no-fail-fast".into(),
        risk: Some(Risk::Execute),
        reason: None,
        preview: None,
        agent: None,
        reads_outside: Vec::new(),
        always: None,
    });
    let (from, end) = (ui.cell("cargo"), ui.cell("1. "));
    assert_eq!(
        ui.select(from, (29, end.1 - 1)).as_deref(),
        Some("cargo test --workspace --locked --no-fail-fast")
    );
    let yes = ui.cell("1. ");
    for _ in 0..3 {
        ui.again(yes);
        ui.up(yes);
    }
    let approval = ui.app.approval.as_ref().unwrap();
    assert!(approval.selected.is_none() && approval.pending.is_none());
    // Copying looks at the screen, it does not count as showing the dialog.
    approval.on_screen.set(false);
    ui.select(from, (29, end.1 - 1));
    assert!(!ui.app.approval.as_ref().unwrap().on_screen.get());
}

#[test]
fn the_input_field_is_copied_without_its_prompt_and_breaks() {
    let mut ui = Ui::with_text(20, 14, &numbered(5));
    ui.app
        .input
        .set_text("a long message that wraps\nand goes on");
    let (from, to) = (ui.cell("› a long"), ui.cell("and goes"));
    assert_eq!(
        ui.select((0, from.1), (19, to.1)).as_deref(),
        Some("a long message that wraps\nand goes on")
    );
    // The field grows: the selection was of rows that are elsewhere now.
    ui.app.handle(AppInput::Paste("\none more".into(), ui.at));
    assert_eq!(ui.marked(), "");
}

#[test]
fn the_wheel_during_a_drag_extends_the_selection() {
    let mut ui = Ui::with_text(40, 12, &numbered(40));
    let from = ui.cell("row-35");
    ui.down((0, from.1));
    ui.drag((5, from.1));
    ui.mouse(MouseEventKind::ScrollUp, (5, from.1));
    let copied = ui.up((5, from.1)).unwrap();
    assert_eq!(copied.lines().count(), WHEEL_ROWS + 1, "{copied}");
}

#[test]
fn the_end_of_a_copy_is_told_in_the_status_line() {
    let mut ui = Ui::with_text(60, 12, "some text");
    let copied = |ui: &mut Ui, copied| ui.app.handle(AppInput::Host(HostReply::Copied(copied)));
    assert!(copied(&mut ui, Copied::Done).is_empty());
    assert!(ui.rows()[11].starts_with(text::COPIED));
    for _ in 0..NOTE_TICKS {
        ui.tick();
    }
    assert!(!ui.rows()[11].contains(text::COPIED));
    assert_eq!(
        copied(&mut ui, Copied::ByTerminal("x".into())),
        [AppEffect::TerminalCopy("x".into())]
    );
    assert!(ui.rows()[11].starts_with(text::COPIED_BY_TERMINAL));
    copied(&mut ui, Copied::Failed("why".into()));
    assert!(ui.rows()[11].starts_with(&format!("{}: why", text::NOT_COPIED)));
}

#[test]
fn with_the_mouse_left_to_the_terminal_nothing_is_selected() {
    let mut ui = Ui::with_text(40, 12, "some text");
    ui.app.set_mouse(false);
    let cell = ui.cell("some");
    assert_eq!(ui.select(cell, (3, cell.1)), None);
    assert_eq!(ui.marked(), "");
}
