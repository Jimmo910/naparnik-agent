#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Streaming markdown renderer: constructs, wrapping, control characters, colors, and the
//! streaming contract (what is committed when, chunk boundaries, the final text).

use naparnik_tui::markdown::{MarkdownStream, RenderOptions, Utf8Decoder, render_markdown};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr as _;

const COLOR: RenderOptions = RenderOptions { no_color: false };
const NO_COLOR: RenderOptions = RenderOptions { no_color: true };

fn plain(lines: &[Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

fn md(text: &str, width: u16) -> Vec<Line<'static>> {
    render_markdown(text, width, COLOR)
}

/// The style of the first span whose text is exactly `text`.
#[allow(clippy::panic)] // test helper: panicking fails the test
fn style_of(lines: &[Line<'_>], text: &str) -> Style {
    lines
        .iter()
        .flat_map(|l| l.spans.iter())
        .find(|s| s.content == text)
        .unwrap_or_else(|| panic!("no span {text:?} in {:?}", plain(lines)))
        .style
}

/// Pushes `chunks` one by one, taking committed lines after each; then finishes with the
/// concatenated text. Returns all committed lines and checks nothing stays live.
fn stream(chunks: &[&str], width: u16) -> Vec<String> {
    let mut stream = MarkdownStream::new(width, COLOR);
    let mut out = Vec::new();
    for chunk in chunks {
        stream.push_delta(chunk);
        out.extend(stream.take_committed());
    }
    stream.finish(&chunks.concat());
    out.extend(stream.take_committed());
    assert!(stream.live_lines(width).is_empty());
    assert!(stream.is_done());
    plain(&out)
}

/// A document with every construct.
const DOC: &str = "# Заголовок\n\
\n\
Текст с **жирным**, *курсивом*, `кодом` и [ссылкой](https://its.1c.ru).\n\
Вторая строка абзаца.\n\
\n\
- пункт один\n\
- пункт два\n  - вложенный\n\
1. первый\n\
2. второй\n\
\n\
> цитата\n\
> продолжение\n\
\n\
```bsl\n\
Процедура Тест() Экспорт\n\
    Возврат;\n\
КонецПроцедуры\n\
```\n\
\n\
| Имя | Значение |\n\
|-----|---------:|\n\
| Ключ | 42 |\n\
| Длинное имя | 7 |\n\
\n\
Конец.\n";

// ---------------------------------------------------------------- constructs

#[test]
fn headings_lose_their_hashes_and_are_bold() {
    let lines = md("# Первый\n\n## Второй\n\n### Третий", 80);
    assert_eq!(plain(&lines), ["Первый", "", "Второй", "", "Третий"]);
    for (text, extra) in [
        ("Первый", Modifier::UNDERLINED),
        ("Второй", Modifier::BOLD),
        ("Третий", Modifier::ITALIC),
    ] {
        let style = style_of(&lines, text);
        assert!(
            style.add_modifier.contains(Modifier::BOLD | extra),
            "{text}"
        );
    }
}

#[test]
fn bold_italic_strikethrough_and_inline_code() {
    let lines = md("**жирный** *курсив* ~~зачёркнутый~~ `код` ***оба***", 80);
    assert_eq!(plain(&lines), ["жирный курсив зачёркнутый код оба"]);
    assert!(
        style_of(&lines, "жирный")
            .add_modifier
            .contains(Modifier::BOLD)
    );
    assert!(
        style_of(&lines, "курсив")
            .add_modifier
            .contains(Modifier::ITALIC)
    );
    assert!(
        style_of(&lines, "зачёркнутый")
            .add_modifier
            .contains(Modifier::CROSSED_OUT)
    );
    assert_eq!(style_of(&lines, "код").fg, Some(Color::Yellow));
    assert!(
        style_of(&lines, "оба")
            .add_modifier
            .contains(Modifier::BOLD | Modifier::ITALIC)
    );
    assert_eq!(style_of(&lines, " ").add_modifier, Modifier::empty());
}

#[test]
fn nested_lists_are_indented_numbered_and_wrapped_under_their_text() {
    let text = "- один\n- два\n  - вложенный пункт с длинным текстом\n    1. глубже\n    2. ещё\n- [x] готово\n";
    let lines = md(text, 24);
    assert_eq!(
        plain(&lines),
        [
            "• один",
            "• два",
            "  ◦ вложенный пункт с",
            "    длинным текстом",
            "    1. глубже",
            "    2. ещё",
            "• [x] готово",
        ]
    );
    let lines = md("3. три\n4. четыре\n\nпосле", 80);
    assert_eq!(plain(&lines), ["3. три", "4. четыре", "", "после"]);
}

#[test]
fn block_quotes_have_a_bar_on_every_line() {
    let lines = md("> первая строка цитаты\n>\n> второй абзац\n\nтекст", 16);
    assert_eq!(
        plain(&lines),
        [
            "│ первая строка",
            "│ цитаты",
            "│",
            "│ второй абзац",
            "",
            "текст"
        ]
    );
    assert_eq!(style_of(&lines, "│ ").fg, Some(Color::Green));
}

#[test]
fn bsl_code_is_highlighted_and_kept_verbatim() {
    let text = "```bsl\nПроцедура Тест() Экспорт\n\tЕсли Истина Тогда // комментарий\n\tКонецЕсли;\nКонецПроцедуры\n```\n";
    let lines = md(text, 80);
    assert_eq!(
        plain(&lines),
        [
            "```bsl",
            "Процедура Тест() Экспорт",
            "    Если Истина Тогда // комментарий",
            "    КонецЕсли;",
            "КонецПроцедуры",
            "```",
        ]
    );
    for word in ["Процедура", "Экспорт", "Если", "Тогда", "КонецПроцедуры"]
    {
        assert!(style_of(&lines, word).fg.is_some(), "{word} is not colored");
    }
    let english = md("```1c\nProcedure Test() Export\nEndProcedure\n```", 80);
    assert!(style_of(&english, "Procedure").fg.is_some());
    assert!(style_of(&english, "EndProcedure").fg.is_some());
}

#[test]
fn other_languages_use_the_two_face_grammars() {
    let lines = md("```rust\nfn main() {}\n```", 80);
    assert!(style_of(&lines, "fn").fg.is_some());
}

#[test]
fn unknown_language_code_is_plain() {
    let lines = md("```нечто\nfn Процедура() {}\n```", 80);
    assert_eq!(plain(&lines), ["```нечто", "fn Процедура() {}", "```"]);
    assert!(lines[1].spans.iter().all(|s| s.style == Style::default()));
}

#[test]
fn long_code_lines_are_cut_not_word_wrapped() {
    let lines = md("```\nабв где жзи\n```", 5);
    assert_eq!(plain(&lines), ["```", "абв г", "де жз", "и", "```"]);
}

#[test]
fn table_columns_are_aligned_by_display_width() {
    let text =
        "| Имя | 名前 | Число |\n|---|:-:|--:|\n| Ключ | 東京 | 42 |\n| Длинное имя | 🙂 | 7 |\n";
    let lines = plain(&md(text, 80));
    assert_eq!(
        lines,
        [
            "Имя         │ 名前 │ Число",
            "────────────┼──────┼──────",
            "Ключ        │ 東京 │    42",
            "Длинное имя │  🙂  │     7",
        ]
    );
    // The separators are in the same terminal column on every row.
    let columns = |line: &str| -> Vec<usize> {
        let mut col = 0;
        let mut found = Vec::new();
        for c in line.chars() {
            if c == '│' || c == '┼' {
                found.push(col);
            }
            col += c.to_string().width();
        }
        found
    };
    let first = columns(&lines[0]);
    assert!(lines.iter().all(|l| columns(l) == first), "{lines:#?}");
}

#[test]
fn long_table_cells_wrap_inside_their_column() {
    let text = "| Ключ | Описание |\n|---|---|\n| а | очень длинное описание значения |\n";
    let lines = plain(&md(text, 20));
    assert_eq!(
        lines,
        [
            "Ключ │ Описание",
            "─────┼──────────────",
            "а    │ очень длинное",
            "     │ описание",
            "     │ значения",
        ]
    );
    assert!(lines.iter().all(|l| l.width() <= 20));
    // Too narrow for the columns: one record per row.
    let text = "| A | B | C | D |\n|---|---|---|---|\n| 1 | 2 | 3 | 4 |\n| 5 | 6 | 7 | 8 |\n";
    let lines = plain(&md(text, 12));
    assert_eq!(
        lines,
        [
            "A: 1",
            "B: 2",
            "C: 3",
            "D: 4",
            "────────────",
            "A: 5",
            "B: 6",
            "C: 7",
            "D: 8"
        ]
    );
}

#[test]
fn links_are_shown_as_text_and_url() {
    let lines = md(
        "См. [стандарт](https://its.1c.ru/db/v8std) и <https://1c.ru>.",
        80,
    );
    assert_eq!(
        plain(&lines),
        ["См. стандарт (https://its.1c.ru/db/v8std) и https://1c.ru."]
    );
    assert_eq!(
        style_of(&lines, " (https://its.1c.ru/db/v8std)").fg,
        Some(Color::Blue)
    );
}

#[test]
fn rules_and_soft_breaks() {
    let lines = md("строка один\nстрока два\n\n---\n\nпосле", 10);
    assert_eq!(
        plain(&lines),
        [
            "строка",
            "один",
            "строка два",
            "",
            "──────────",
            "",
            "после"
        ]
    );
}

// ---------------------------------------------------------------- wrapping

#[test]
fn cyrillic_text_wraps_by_words_at_narrow_widths() {
    let text = "Съешь же ещё этих мягких французских булок, да выпей чаю.";
    for width in [12u16, 15, 20, 40] {
        let lines = plain(&md(text, width));
        assert!(
            lines.iter().all(|l| l.width() <= usize::from(width)),
            "{width}: {lines:?}"
        );
        assert_eq!(lines.join(" "), text, "{width}");
    }
    assert_eq!(
        plain(&md(text, 20)),
        [
            "Съешь же ещё этих",
            "мягких французских",
            "булок, да выпей чаю."
        ]
    );
}

#[test]
fn wide_characters_wrap_by_display_width() {
    let text = "東京都の天気は晴れです🙂🙂 ok";
    for width in [3u16, 4, 7, 10] {
        let lines = plain(&md(text, width));
        assert!(
            lines.iter().all(|l| l.width() <= usize::from(width)),
            "{width}: {lines:?}"
        );
        assert_eq!(lines.concat().replace(' ', ""), text.replace(' ', ""));
    }
    assert_eq!(
        plain(&md(text, 7)),
        ["東京都", "の天気", "は晴れ", "です🙂", "🙂 ok"]
    );
}

// ---------------------------------------------------------------- safety and colors

#[test]
fn control_characters_never_reach_the_output_raw() {
    let evil = "\x1b[2J\x1b]0;title\x07\r\u{9b}";
    let text = format!(
        "# Заг{evil}\n\nабзац{evil}\n\n- пункт{evil}\n\n> цитата{evil}\n\n`код{evil}`\n\n[ссылка](http://x/{evil})\n\n```bsl\nПроцедура{evil}\n```\n\n```\nплоский{evil}\n```\n\n| a{evil} | b |\n|---|---|\n| 1{evil} | 2 |\n"
    );
    let check = |lines: &[Line<'_>]| {
        let joined = plain(lines).join("\n");
        assert!(
            !joined.chars().any(|c| c.is_control() && c != '\n'),
            "{joined:?}"
        );
        assert!(joined.contains("\\x1b[2J"));
        assert!(joined.contains("\\x0d"));
        assert!(joined.contains("\\x9b"));
    };
    check(&md(&text, 80));
    let mut stream = MarkdownStream::new(80, COLOR);
    let mut out = Vec::new();
    for c in text.chars() {
        stream.push_delta(&c.to_string());
        out.extend(stream.take_committed());
        check_live(&stream.live_lines(80));
    }
    stream.finish(&text);
    out.extend(stream.take_committed());
    check(&out);
    // CR is escaped, not taken as a line break.
    assert_eq!(plain(&md("до\rпосле", 80)), ["до\\x0dпосле"]);
}

fn check_live(lines: &[Line<'_>]) {
    for line in plain(lines) {
        assert!(!line.chars().any(char::is_control), "{line:?}");
    }
}

#[test]
fn no_color_yields_no_colors_but_keeps_emphasis() {
    let colored = md(DOC, 60);
    let has_color = |lines: &[Line<'_>]| {
        lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .any(|s| s.style.fg.is_some() || s.style.bg.is_some())
    };
    assert!(has_color(&colored));
    let bare = render_markdown(DOC, 60, NO_COLOR);
    assert!(!has_color(&bare));
    assert_eq!(plain(&bare), plain(&colored));
    assert!(
        style_of(&bare, "жирным")
            .add_modifier
            .contains(Modifier::BOLD)
    );
    // The streaming renderer honours it too.
    let mut stream = MarkdownStream::new(60, NO_COLOR);
    stream.push_delta(DOC);
    stream.finish(DOC);
    assert!(!has_color(&stream.take_committed()));
}

// ---------------------------------------------------------------- streaming

#[test]
fn only_complete_lines_are_committed_and_the_rest_is_live() {
    let mut stream = MarkdownStream::new(80, COLOR);
    stream.push_delta("Первая строка\nвторая стро");
    assert!(plain(&stream.take_committed()).is_empty());
    assert_eq!(
        plain(&stream.live_lines(80)),
        ["Первая строка", "вторая стро"]
    );
    stream.push_delta("ка\nтретья");
    assert_eq!(plain(&stream.take_committed()), ["Первая строка"]);
    assert_eq!(plain(&stream.live_lines(80)), ["вторая строка", "третья"]);
    stream.push_delta("\n\n# Заголовок\n");
    assert_eq!(
        plain(&stream.take_committed()),
        ["вторая строка", "третья", "", "Заголовок"]
    );
    assert!(stream.live_lines(80).is_empty());
    stream.finish("");
    assert!(stream.take_committed().is_empty());
    assert!(stream.is_done());
}

#[test]
fn an_unfinished_fence_stays_live_until_it_closes() {
    let mut stream = MarkdownStream::new(80, COLOR);
    stream.push_delta("Код:\n\n```bsl\nПроцедура А()\nКонецПроцедуры\n");
    assert_eq!(plain(&stream.take_committed()), ["Код:"]);
    assert_eq!(
        plain(&stream.live_lines(80)),
        ["", "```bsl", "Процедура А()", "КонецПроцедуры", "```"]
    );
    stream.push_delta("``");
    assert!(stream.take_committed().is_empty());
    stream.push_delta("`\n");
    assert_eq!(
        plain(&stream.take_committed()),
        ["", "```bsl", "Процедура А()", "КонецПроцедуры", "```"]
    );
    assert!(stream.live_lines(80).is_empty());
}

#[test]
fn an_unfinished_table_stays_live_until_a_later_block() {
    let mut stream = MarkdownStream::new(80, COLOR);
    stream.push_delta("Итоги:\n\n| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n");
    assert_eq!(plain(&stream.take_committed()), ["Итоги:"]);
    assert_eq!(
        plain(&stream.live_lines(80)),
        ["", "a │ b", "──┼──", "1 │ 2", "3 │ 4"]
    );
    stream.push_delta("\nДалее");
    assert!(
        stream.take_committed().is_empty(),
        "the next block is not there yet"
    );
    stream.push_delta(" текст\n\n");
    assert_eq!(
        plain(&stream.take_committed()),
        ["", "a │ b", "──┼──", "1 │ 2", "3 │ 4", "", "Далее текст"]
    );
}

#[test]
fn chunk_boundaries_do_not_change_the_output() {
    let whole = stream(&[DOC], 40);
    assert_eq!(whole, plain(&md(DOC, 40)));
    // Every split point at once: one character per delta.
    let chars: Vec<String> = DOC.chars().map(String::from).collect();
    let refs: Vec<&str> = chars.iter().map(String::as_str).collect();
    assert_eq!(stream(&refs, 40), whole);
    // Named split points: inside `**`, inside the fence marker, inside a table row.
    for marker in ["**жир", "``", "| Кл"] {
        let at = DOC.find(marker).unwrap() + 1;
        assert_eq!(stream(&[&DOC[..at], &DOC[at..]], 40), whole, "{marker}");
    }
}

#[test]
fn a_utf8_character_split_between_byte_chunks_renders_the_same() {
    let whole = stream(&[DOC], 40);
    let bytes = DOC.as_bytes();
    // Split inside the two-byte "З" of the heading and inside other Cyrillic letters.
    let mut decoder = Utf8Decoder::new();
    let mut chunks = Vec::new();
    for piece in bytes.chunks(3) {
        chunks.push(decoder.push(piece));
    }
    chunks.push(decoder.finish());
    assert!(
        (1..bytes.len() / 3).any(|k| !DOC.is_char_boundary(3 * k)),
        "some chunk ends inside a character"
    );
    let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
    assert_eq!(refs.concat(), DOC);
    assert_eq!(stream(&refs, 40), whole);
}

#[test]
fn a_different_final_text_replaces_the_stream() {
    // Nothing committed yet: replaced silently.
    let mut stream = MarkdownStream::new(80, COLOR);
    stream.push_delta("черновик");
    stream.finish("**Итог**");
    let out = stream.take_committed();
    assert_eq!(plain(&out), ["Итог"]);
    assert!(style_of(&out, "Итог").add_modifier.contains(Modifier::BOLD));
    assert_eq!(stream.text(), "**Итог**");
    // Something committed: a note, then the whole final text.
    let mut stream = MarkdownStream::new(80, COLOR);
    stream.push_delta("черновик один\n\nчерновик два\n\n");
    assert_eq!(
        plain(&stream.take_committed()),
        ["черновик один", "", "черновик два"]
    );
    stream.finish("Итог один\n\nИтог два");
    assert_eq!(plain(&stream.live_lines(80)), ["Итог один", "", "Итог два"]);
    assert_eq!(
        plain(&stream.take_committed()),
        [
            "итоговый текст отличается от показанного:",
            "Итог один",
            "",
            "Итог два"
        ]
    );
    assert!(stream.live_lines(80).is_empty());
    assert!(stream.is_done());
    // The same final text: just the rest, no note.
    let mut stream = MarkdownStream::new(80, COLOR);
    stream.push_delta("раз\n\nдва");
    assert_eq!(plain(&stream.take_committed()), ["раз"]);
    stream.finish("раз\n\nдва");
    assert_eq!(plain(&stream.take_committed()), ["", "два"]);
}

#[test]
fn a_new_width_applies_to_lines_committed_later() {
    let mut stream = MarkdownStream::new(80, COLOR);
    stream.push_delta("один два три\n\nчетыре пять шесть\n");
    assert_eq!(plain(&stream.take_committed()), ["один два три"]);
    stream.set_width(10);
    assert_eq!(plain(&stream.live_lines(10)), ["", "четыре", "пять шесть"]);
    stream.finish("");
    assert_eq!(
        plain(&stream.take_committed()),
        ["", "четыре", "пять шесть"]
    );
}
