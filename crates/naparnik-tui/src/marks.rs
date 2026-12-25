//! The marks of the interface for a terminal whose font lacks some of them. The ordinary console of
//! Windows shows a box for a character its font does not have, while other terminals take it from another
//! font. There every mark outside the Windows Glyph List 4, the set the fonts of Windows share
//! (<https://en.wikipedia.org/wiki/Windows_Glyph_List_4>), is drawn as one that is in it. Everything is laid out and copied with the usual marks; only the finished screen changes, so
//! both marks take one column. A mark in a text of the model or of a command changes too, for its box says
//! less; it never becomes a letter, a digit or another ASCII character, which could change what is read.

use ratatui::buffer::Buffer;

/// The mark drawn instead of `mark`; `None`: it stays.
fn in_old_font(mark: &str) -> Option<&'static str> {
    Some(match mark {
        "⎿" | "↳" => "└",
        "✓" => "√",
        "✗" => "×",
        "↵" => "¶",
        "▏" => "▌",
        // The spinner: a half of the cell that goes round.
        "⠋" | "⠙" => "▌",
        "⠹" | "⠸" | "⠼" => "▀",
        "⠴" | "⠦" => "▐",
        "⠧" | "⠇" | "⠏" => "▄",
        _ => return None,
    })
}

/// The finished screen with the marks of an old font.
pub(crate) fn redraw(buf: &mut Buffer) {
    for cell in &mut buf.content {
        if let Some(mark) = in_old_font(cell.symbol()) {
            cell.set_symbol(mark);
        }
    }
}

/// `text` with the marks of an old font.
pub(crate) fn rewrite(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match in_old_font(c.encode_utf8(&mut [0; 4])) {
            Some(mark) => out.push_str(mark),
            None => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::{ApprovalKind, CallStatus, Event, Risk, ToolKind};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::text::Span;

    use super::*;
    use crate::app::{App, AppInput, AppOptions, SPINNER, draw};

    /// The marks the interface draws, but for the spinner.
    const MARKS: &str = "⎿↳↵✓✗▏●›•◦▪│─┼█▀▄×·…↑↓";

    /// The part of the Windows Glyph List 4 the interface needs: ASCII, Russian letters and signs.
    fn in_glyph_list(c: char) -> bool {
        c.is_ascii()
            || matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё')
            || "№§¶×·•◦▪●›…—√↑↓│─┼└█▀▄▌▐".contains(c)
    }

    fn app(old_font: bool) -> App {
        let mut app = App::new(AppOptions {
            width: 60,
            height: 40,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        app.set_old_font(old_font);
        app
    }

    fn screen(app: &mut App) -> String {
        app.prepare_transcript();
        let mut terminal = Terminal::new(TestBackend::new(60, 40)).unwrap();
        terminal.draw(|frame| draw(app, frame)).unwrap();
        let cells = &terminal.backend().buffer().content;
        cells.iter().map(|cell| cell.symbol()).collect()
    }

    fn call(app: &mut App, id: &str, status: Option<CallStatus>) {
        app.handle(AppInput::Engine(Event::ToolCallStarted {
            call_id: id.into(),
            name: "run_command".into(),
            summary: "echo".into(),
            kind: ToolKind::Client,
        }));
        if let Some(status) = status {
            app.handle(AppInput::Engine(Event::ToolCallFinished {
                call_id: id.into(),
                status,
                output_preview: "готово".into(),
                missing: false,
            }));
        }
    }

    /// An answer with lists and a table, calls that ended and one that runs, a question about a long
    /// command of two lines.
    fn busy(old_font: bool) -> App {
        let mut app = app(old_font);
        app.handle(AppInput::Engine(Event::TurnStarted));
        app.handle(AppInput::Engine(Event::AssistantMessage {
            uuid: "a".into(),
            text: "- a\n  - b\n    - c\n\n> d\n\n| x | y |\n|---|---|\n| 1 | 2 |\n".into(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        }));
        call(&mut app, "1", Some(CallStatus::Ok));
        call(&mut app, "2", Some(CallStatus::Error));
        call(&mut app, "3", None);
        app.handle(AppInput::Engine(Event::ApprovalRequested {
            request_id: 1,
            call_id: None,
            kind: ApprovalKind::Tool,
            summary: format!("echo {}\necho 2", "x".repeat(90)),
            risk: Some(Risk::Execute),
            reason: None,
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        }));
        app
    }

    #[test]
    fn every_mark_has_one_in_the_old_fonts_of_the_same_width() {
        let marks = MARKS.chars().map(String::from);
        for mark in marks.chain(SPINNER.map(String::from)) {
            let shown = rewrite(&mark);
            assert!(shown.chars().all(in_glyph_list), "{mark} -> {shown}");
            assert!(!shown.is_ascii(), "{mark} -> {shown}");
            assert_eq!(Span::raw(&shown).width(), Span::raw(&mark).width());
        }
    }

    #[test]
    fn the_screen_of_the_old_console_has_only_marks_of_its_fonts() {
        let usual = screen(&mut busy(false));
        for mark in ["⎿", "✓", "✗", "⠋"] {
            assert!(usual.contains(mark), "{mark} is not in {usual}");
        }
        let old = screen(&mut busy(true));
        let strange: String = old.chars().filter(|&c| !in_glyph_list(c)).collect();
        assert_eq!(strange, "", "{old}");
        assert_eq!(old, rewrite(&usual));
    }
}
