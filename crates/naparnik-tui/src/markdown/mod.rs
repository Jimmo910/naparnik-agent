//! Streaming markdown renderer for assistant answers.
//!
//! [`MarkdownStream`] takes the text deltas of one assistant message and hands out terminal lines
//! in two parts: committed lines, which are final and go to the terminal's scrollback
//! ([`MarkdownStream::take_committed`]), and the live tail, redrawn in the viewport until it is
//! final ([`MarkdownStream::live_lines`]).
//!
//! What is committed: only text up to the last newline; of the last top-level block, all lines
//! but its last one (the next line may still turn a paragraph line into a table header or a
//! setext heading), and nothing at all while the block contains a table or an unclosed code
//! block - those are committed whole once a later block starts (or at [`MarkdownStream::finish`]).
//! Committed lines are rendered from a prefix of the document, and the renderer is built so that
//! a prefix renders to a prefix of the lines of the whole document: committed lines never have to
//! be taken back, and the same text gives the same lines however it was split into deltas. The
//! known exceptions are a multi-line setext heading (`text` lines followed by `===`), whose first
//! lines may already be committed as a paragraph, a link reference definition that comes after
//! the links it defines (links committed before it stay as they are) or that repeats a label
//! defined in an earlier block (the later one wins for links after it).
//!
//! The work per delta does not grow with the length of the answer: the stream keeps a base, the
//! start of a top-level block before which everything is committed, and parses only the text
//! from it (rendering from a block boundary gives the whole document's lines after it, see
//! `render::Context`). A fenced code block at the top level, the one block that is held live
//! however long it gets, is not parsed again at all while it is open: its new lines are
//! highlighted one by one as they arrive and the wrapped lines are cached.
//!
//! Model text is passed through [`naparnik_core::display::sanitize`] before parsing, so control
//! characters (ESC, CR, ...) are shown escaped exactly as in the line renderer and never reach
//! the terminal raw. Deltas are `&str`; a byte source (a pipe, a process) is decoded with
//! [`Utf8Decoder`], which holds back a character split between chunks.

mod highlight;
mod render;
mod table;
mod wrap;

use std::cell::RefCell;

use naparnik_core::display::{sanitize, sanitize_piece};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::text;
use highlight::LineHighlighter;
use render::{BlockKind, Context, RefMap, render, render_in, top_level_line};
pub(crate) use render::{Join, joins, source_row};
use wrap::Piece;

/// Rendering switches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderOptions {
    /// No colors at all, only bold/italic/underline/dim (`NO_COLOR`, wired by the app).
    pub no_color: bool,
}

/// Renders a whole markdown text at `width` columns (control characters escaped).
pub fn render_markdown(text: &str, width: u16, opts: RenderOptions) -> Vec<Line<'static>> {
    render(&sanitize(text), width, opts)
}

#[cfg(test)]
thread_local! {
    /// Test hook: bytes of source parsed, rendered or highlighted on this thread.
    pub(crate) static WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts `bytes` of source parsed, rendered or highlighted (for the tests; nothing otherwise).
fn count_work(bytes: usize) {
    #[cfg(test)]
    WORK.with(|work| work.set(work.get() + bytes));
    #[cfg(not(test))]
    let _ = bytes;
}

/// Streaming renderer of one assistant message. See the module docs for what is committed when.
#[derive(Debug)]
pub struct MarkdownStream {
    opts: RenderOptions,
    /// Width committed lines are rendered at.
    width: u16,
    /// Text received so far (or the final text).
    source: String,
    /// `source` sanitized, delta by delta ([`sanitize_piece`]).
    clean: String,
    finished: bool,
    /// Byte offset in `clean` of a top-level block boundary with everything before it committed;
    /// the text before it is never parsed again.
    base: usize,
    /// The text before `base` rendered to at least one line.
    preceded: bool,
    /// Link reference definitions of the text before `base`.
    refs: RefMap,
    /// Byte length of the sanitized source already committed (at least `base`).
    committed_to: usize,
    /// Lines of `clean[base..committed_to]` and the width they were committed at.
    committed_lines: usize,
    committed_width: u16,
    /// The final text replaced a different streamed one after something was committed.
    notice_pending: bool,
    /// An open fenced code block starting at `base` (then `committed_to == base`).
    fence: Option<OpenFence>,
    /// Bumped on every change of the state `live_lines` depends on.
    generation: u64,
    live_cache: RefCell<Option<LiveCache>>,
}

#[derive(Debug)]
struct LiveCache {
    width: u16,
    generation: u64,
    lines: Vec<Line<'static>>,
}

impl MarkdownStream {
    /// A renderer committing lines at `width` columns.
    pub fn new(width: u16, opts: RenderOptions) -> Self {
        Self {
            opts,
            width,
            source: String::new(),
            clean: String::new(),
            finished: false,
            base: 0,
            preceded: false,
            refs: RefMap::new(),
            committed_to: 0,
            committed_lines: 0,
            committed_width: width,
            notice_pending: false,
            fence: None,
            generation: 0,
            live_cache: RefCell::new(None),
        }
    }

    /// Width for lines committed from now on (after a terminal resize). Lines already committed
    /// stay as they were.
    pub fn set_width(&mut self, width: u16) {
        self.width = width;
    }

    /// Appends a text delta. Ignored after [`finish`](Self::finish).
    pub fn push_delta(&mut self, delta: &str) {
        if self.finished || delta.is_empty() {
            return;
        }
        self.clean.push_str(&sanitize_piece(&self.source, delta));
        self.source.push_str(delta);
        if let Some(fence) = self.fence.as_mut()
            && !fence.update(&self.clean)
        {
            // Closed: committed whole by the next `take_committed`.
            self.fence = None;
        }
        self.generation += 1;
    }

    /// Ends the message with its final text. If it differs from the streamed text, it replaces
    /// it: silently while nothing is committed, otherwise the next
    /// [`take_committed`](Self::take_committed) starts with a note line and the whole final
    /// text follows (the committed draft cannot be taken back from the scrollback). An empty
    /// final text keeps the streamed one.
    pub fn finish(&mut self, final_text: &str) {
        if !final_text.is_empty() && final_text != self.source {
            if self.committed_to > 0 {
                self.notice_pending = true;
            }
            self.source = final_text.to_owned();
            self.clean = sanitize(final_text).into_owned();
            self.base = 0;
            self.preceded = false;
            self.refs.clear();
            self.committed_to = 0;
            self.committed_lines = 0;
        }
        self.fence = None;
        self.finished = true;
        self.generation += 1;
    }

    /// The text received so far (the final text after a replacing [`finish`](Self::finish)).
    pub fn text(&self) -> &str {
        &self.source
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Everything is committed: the message is finished and its lines were taken.
    pub fn is_done(&self) -> bool {
        self.finished && !self.notice_pending && self.committed_to == self.clean.len()
    }

    /// Lines that became final since the last call, at the current width. After
    /// [`finish`](Self::finish) this returns all remaining lines.
    pub fn take_committed(&mut self) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        if self.notice_pending {
            self.notice_pending = false;
            out.push(Line::from(Span::styled(
                text::FINAL_TEXT_DIFFERS,
                Style::new().add_modifier(Modifier::DIM | Modifier::ITALIC),
            )));
        }
        if self.fence.is_some() {
            // Nothing is final while the code block is open.
            return out;
        }
        let commit = if self.finished {
            Commit {
                cut: self.clean.len() - self.base,
                base: None,
                fence: false,
            }
        } else {
            commit_point(&self.clean[self.base..])
        };
        let cut = self.base + commit.cut;
        if cut > self.committed_to {
            let target = render_in(
                &self.clean[self.base..cut],
                self.width,
                self.opts,
                self.context(),
            );
            let already = self.committed_count(self.width);
            self.committed_lines = target.lines.len();
            out.extend(target.lines.into_iter().skip(already));
            self.committed_to = cut;
            self.committed_width = self.width;
            self.generation += 1;
        }
        if let Some(base) = commit.base {
            self.advance_base(self.base + base);
        }
        if commit.fence && self.base == self.committed_to {
            self.fence = OpenFence::new(&self.clean, self.base);
            self.generation += 1;
        }
        out
    }

    /// The not yet committed tail rendered at `width` columns (the viewport's width).
    pub fn live_lines(&self, width: u16) -> Vec<Line<'static>> {
        if let Some(cache) = self.live_cache.borrow().as_ref()
            && cache.width == width
            && cache.generation == self.generation
        {
            return cache.lines.clone();
        }
        let lines = if self.committed_to == self.clean.len() {
            Vec::new()
        } else if let Some(fence) = &self.fence {
            fence.live_lines(&self.clean, width, self.preceded, self.opts)
        } else {
            let full = render_in(&self.clean[self.base..], width, self.opts, self.context());
            let already = self.committed_count(width);
            full.lines.into_iter().skip(already).collect()
        };
        *self.live_cache.borrow_mut() = Some(LiveCache {
            width,
            generation: self.generation,
            lines: lines.clone(),
        });
        lines
    }

    /// Newly wrapped stable fence rows and the replaceable tail of an open fence.
    /// The caller keeps `known` rows only at the same width, from this same fence.
    pub(crate) fn open_fence_preview(&self, width: u16, known: usize) -> Option<FencePreview> {
        self.fence
            .as_ref()
            .map(|fence| fence.live_preview(&self.clean, width, self.preceded, self.opts, known))
    }

    /// What the document has before `base`.
    fn context(&self) -> Context<'_> {
        Context {
            preceded: self.preceded,
            refs: Some(&self.refs),
        }
    }

    /// How many lines the committed text after `base` takes at `width`.
    fn committed_count(&self, width: u16) -> usize {
        if self.committed_to == self.base {
            0
        } else if width == self.committed_width {
            self.committed_lines
        } else {
            let committed = &self.clean[self.base..self.committed_to];
            render_in(committed, width, self.opts, self.context())
                .lines
                .len()
        }
    }

    /// Moves the base to the block boundary `to` (committed text only): the text before it is
    /// rendered one last time for its line count and link definitions.
    fn advance_base(&mut self, to: usize) {
        if to <= self.base || to > self.committed_to {
            return;
        }
        let passed = render_in(
            &self.clean[self.base..to],
            self.committed_width,
            self.opts,
            self.context(),
        );
        for (label, dest) in passed.defs {
            self.refs.entry(label).or_insert(dest);
        }
        self.preceded |= !passed.lines.is_empty();
        self.committed_lines = self.committed_lines.saturating_sub(passed.lines.len());
        self.base = to;
    }
}

/// What a still streaming text allows to commit; offsets are relative to the text.
#[derive(Debug, PartialEq, Eq)]
struct Commit {
    /// Up to where the text is final; always at the start of a line.
    cut: usize,
    /// A top-level block boundary at or before `cut` the stream may move its base to.
    base: Option<usize>,
    /// The text ends with an open fenced code block at the start of a line, starting at `cut`.
    fence: bool,
}

/// What of the (sanitized, still streaming) text is final.
fn commit_point(clean: &str) -> Commit {
    let stable = clean.rfind('\n').map_or(0, |i| i + 1);
    let stable_text = &clean[..stable];
    let Some(last) = render::blocks(stable_text).last().copied() else {
        return Commit {
            cut: stable,
            base: None,
            fence: false,
        };
    };
    let line_start = |at: usize| stable_text[..at].rfind('\n').map_or(0, |i| i + 1);
    let block_line = line_start(last.start);
    if last.holds {
        return Commit {
            cut: last.start,
            base: Some(block_line),
            // A fence is the only final kind of block that holds.
            fence: last.kind == BlockKind::Final && block_line == last.start,
        };
    }
    match last.kind {
        // Nothing can join a heading, a rule or a closed fence: the next block starts anew.
        BlockKind::Final => Commit {
            cut: stable,
            base: Some(last.end),
            fence: false,
        },
        // Hold back the last complete line.
        BlockKind::Open => Commit {
            cut: line_start(stable.saturating_sub(1)),
            base: Some(block_line),
            fence: false,
        },
    }
}

/// An open fenced code block at the start of a line: it is held live until it closes, so its
/// lines are highlighted and wrapped once, as they complete, instead of on every delta.
#[derive(Debug)]
struct OpenFence {
    fence_char: char,
    fence_len: usize,
    lang: String,
    highlighter: LineHighlighter,
    /// Complete lines of code, highlighted.
    lines: Vec<Vec<Piece>>,
    /// Offset in the stream's sanitized text just past the last complete line of code.
    scanned_to: usize,
    wrapped: RefCell<Wrapped>,
}

/// The complete lines of code wrapped at a width.
#[derive(Debug, Default)]
struct Wrapped {
    width: u16,
    /// How many lines of code `lines` holds.
    done: usize,
    lines: Vec<Line<'static>>,
}

pub(crate) struct FencePreview {
    pub(crate) stable: Vec<Line<'static>>,
    pub(crate) tail: Vec<Line<'static>>,
}

impl OpenFence {
    /// The code block whose opening fence starts at `start` in `clean`; `None` if that is not a
    /// fence or it is already closed.
    fn new(clean: &str, start: usize) -> Option<Self> {
        let rest = &clean[start..];
        let opening = &rest[..=rest.find('\n')?];
        let fence_char = opening.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let fence_len = opening.chars().take_while(|c| *c == fence_char).count();
        let lang = render::opening_fence_lang(opening)?;
        let mut fence = Self {
            fence_char,
            fence_len,
            highlighter: LineHighlighter::new(&lang),
            lang,
            lines: Vec::new(),
            scanned_to: start + opening.len(),
            wrapped: RefCell::new(Wrapped::default()),
        };
        fence.update(clean).then_some(fence)
    }

    /// Takes the lines of code completed in `clean` since the last call; `false` once the
    /// closing fence is there.
    fn update(&mut self, clean: &str) -> bool {
        while let Some(newline) = clean[self.scanned_to..].find('\n') {
            let line = &clean[self.scanned_to..=self.scanned_to + newline];
            if self.closes(line) {
                return false;
            }
            self.lines.push(self.highlighter.line(line));
            self.scanned_to += line.len();
        }
        true
    }

    /// Whether `line` is a closing fence for this block (as pulldown-cmark reads it: up to three
    /// spaces, at least as many fence characters as the opening one, then only spaces).
    fn closes(&self, line: &str) -> bool {
        let line = line.strip_suffix('\n').unwrap_or(line);
        let rest = line.trim_start_matches(' ');
        if line.len() - rest.len() > 3 {
            return false;
        }
        let run = rest.chars().take_while(|c| *c == self.fence_char).count();
        run >= self.fence_len && rest.chars().skip(run).all(|c| c == ' ')
    }

    /// The block as rendered while open: what `render` gives for it at the end of a document.
    fn live_lines(
        &self,
        clean: &str,
        width: u16,
        preceded: bool,
        opts: RenderOptions,
    ) -> Vec<Line<'static>> {
        let FencePreview { mut stable, tail } = self.live_preview(clean, width, preceded, opts, 0);
        stable.extend(tail);
        stable
    }

    fn live_preview(
        &self,
        clean: &str,
        width: u16,
        preceded: bool,
        opts: RenderOptions,
        known: usize,
    ) -> FencePreview {
        let columns = usize::from(width).max(1);
        let mut wrapped = self.wrapped.borrow_mut();
        if wrapped.width != width {
            *wrapped = Wrapped {
                width,
                ..Wrapped::default()
            };
        }
        for line in &self.lines[wrapped.done..] {
            for part in wrap::char_wrap(line, columns) {
                wrapped.lines.push(top_level_line(part, opts));
            }
        }
        wrapped.done = self.lines.len();
        let mut stable = Vec::new();
        let header = usize::from(preceded) + 1;
        if preceded && known == 0 {
            stable.push(top_level_line(Vec::new(), opts));
        }
        if known < header {
            let opening = render::fence_marker(format!("```{}", self.lang));
            stable.push(top_level_line(opening, opts));
        }
        stable.extend(
            wrapped
                .lines
                .iter()
                .skip(known.saturating_sub(header))
                .cloned(),
        );
        let mut tail = Vec::new();
        // The line still being streamed, unless it is the closing fence arriving. For the
        // parser the end of the text closes the block too, after up to three spaces.
        let partial = &clean[self.scanned_to..];
        let at_end = partial.len() <= 3 && partial.bytes().all(|b| b == b' ');
        if !at_end && !self.closes(partial) {
            for part in wrap::char_wrap(&self.highlighter.peek(partial), columns) {
                tail.push(top_level_line(part, opts));
            }
        }
        tail.push(top_level_line(render::fence_marker("```".to_owned()), opts));
        FencePreview { stable, tail }
    }
}

/// Decodes a UTF-8 byte stream chunk by chunk: a character split between chunks is held back
/// until its last byte arrives; invalid bytes become U+FFFD.
#[derive(Debug, Default)]
pub struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// The text that is complete after `bytes`.
    pub fn push(&mut self, bytes: &[u8]) -> String {
        let mut data = std::mem::take(&mut self.pending);
        data.extend_from_slice(bytes);
        let mut out = String::new();
        let mut rest: &[u8] = &data;
        loop {
            match std::str::from_utf8(rest) {
                Ok(text) => {
                    out.push_str(text);
                    rest = &[];
                    break;
                }
                Err(err) => {
                    let (valid, tail) = rest.split_at(err.valid_up_to());
                    out.push_str(std::str::from_utf8(valid).unwrap_or_default());
                    match err.error_len() {
                        Some(len) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            rest = tail.get(len..).unwrap_or_default();
                        }
                        None => {
                            rest = tail;
                            break;
                        }
                    }
                }
            }
        }
        self.pending = rest.to_vec();
        out
    }

    /// End of the stream: an unfinished character becomes U+FFFD.
    pub fn finish(&mut self) -> String {
        if std::mem::take(&mut self.pending).is_empty() {
            String::new()
        } else {
            char::REPLACEMENT_CHARACTER.to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_decoder_holds_back_a_split_character() {
        let bytes = "дом".as_bytes();
        let mut decoder = Utf8Decoder::new();
        assert_eq!(decoder.push(&bytes[..1]), "");
        assert_eq!(decoder.push(&bytes[1..3]), "д");
        assert_eq!(decoder.push(&bytes[3..]), "ом");
        assert_eq!(decoder.finish(), "");
        assert_eq!(decoder.push(&[b'a', 0xff, b'b', 0xd0]), "a\u{fffd}b");
        assert_eq!(decoder.finish(), "\u{fffd}");
    }

    const COLOR: RenderOptions = RenderOptions { no_color: false };

    fn plain(lines: &[Line<'_>]) -> Vec<String> {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    /// Feeds `text` one character at a time. After every character the committed lines followed
    /// by the live ones are the whole rendering of the text so far (styles included), and the
    /// live lines at another width are the rest after what the committed text takes there.
    fn check_every_prefix(text: &str, opts: RenderOptions) {
        let mut stream = MarkdownStream::new(60, opts);
        let mut committed = Vec::new();
        let mut fed = String::new();
        let mut fence_seen = false;
        for c in text.chars() {
            fed.push(c);
            stream.push_delta(&c.to_string());
            committed.extend(stream.take_committed());
            fence_seen |= stream.fence.is_some();
            let mut shown = committed.clone();
            shown.extend(stream.live_lines(60));
            assert_eq!(shown, render_markdown(&fed, 60, opts), "after {fed:?}");
            let narrow = render_markdown(&fed, 25, opts);
            let done = render(&stream.clean[..stream.committed_to], 25, opts).len();
            assert_eq!(stream.live_lines(25), narrow[done..], "after {fed:?}");
        }
        assert!(fence_seen, "the open-fence path was taken");
        stream.finish(text);
        committed.extend(stream.take_committed());
        assert!(stream.is_done());
        assert_eq!(committed, render_markdown(text, 60, opts));
    }

    /// Fences with lines that look like closing ones and are not, fences in containers,
    /// reference links defined blocks before their use, an empty heading, a table.
    const TRICKY: &str = concat!(
        "[its]: https://its.1c.ru/db/v8std\n",
        "# Заголовок\n",
        "\n",
        "Абзац со ссылкой [its] и **жирным**\n",
        "второй строкой.\n",
        "\n",
        "```bsl\n",
        "Процедура Тест() Экспорт\n",
        "\t// комментарий  \n",
        "\n",
        "    Текст = \"``` не конец\";\n",
        "``\n",
        "~~~\n",
        "    ```\n",
        "``` текст\n",
        "```\t\n",
        "КонецПроцедуры\n",
        "   ```\n",
        "Снова [its], и [ITS].\n",
        "\n",
        "````\n",
        "```\n",
        "внутри\n",
        "````\n",
        "- пункт\n",
        "\n",
        "  ```\n",
        "  в пункте\n",
        "  ```\n",
        "#\n",
        "\n",
        "~~~ python extra\n",
        "print(1)\n",
        "\n",
        "~~~\n",
        "***\n",
        "| a | b |\n",
        "|---|---|\n",
        "| [its] | 2 |\n",
        "\n",
        "> цитата\n",
        "\n",
        "  ```bsl\n",
        "  отступ\n",
        "  ```\n",
        "Конец.\n",
        "```bsl\n",
        "Незакрытый блок\n",
        "``",
    );

    #[test]
    fn committed_and_live_lines_are_the_whole_rendering_at_every_prefix() {
        check_every_prefix(TRICKY, COLOR);
        check_every_prefix(TRICKY, RenderOptions { no_color: true });
    }

    /// About 3000 lines: sections with headings, paragraphs and lists, a 2000-line 1C module in
    /// one fenced block, a closing summary and a table.
    fn long_answer() -> String {
        let mut text = String::from("# Обработка проведения\n\nНиже полный модуль.\n\n");
        for i in 0..110 {
            text.push_str(&format!(
                "## Шаг {i}\n\nПроверяем **остатки** по регистру `ТоварыНаСкладах` ({i}).\n\
                 См. [стандарт](https://its.1c.ru/db/v8std/{i}).\n\n\
                 - первый пункт {i}\n- второй пункт {i}\n\n"
            ));
        }
        text.push_str("```bsl\n");
        for i in 0..400 {
            text.push_str(&format!(
                "Процедура Обработка{i}(Отказ) Экспорт\n\t// Комментарий {i}\n\
                 \tЗапрос = Новый Запрос(\"ВЫБРАТЬ Ссылка ИЗ Справочник.Номенклатура\");\n\
                 КонецПроцедуры\n\n"
            ));
        }
        text.push_str("```\n\n");
        for i in 0..50 {
            text.push_str(&format!(
                "Итог {i}: модуль проверен.\nВторая строка {i}.\n\n"
            ));
        }
        text.push_str("| Поле | Тип |\n|---|---|\n| Ссылка | СправочникСсылка |\n");
        text
    }

    /// Bytes of source parsed, rendered or highlighted per byte of answer, at most.
    const WORK_PER_BYTE: usize = 32;
    /// Work allowed on top of that (the first deltas, the final render of the code block).
    const WORK_SLACK: usize = 64 * 1024;

    #[test]
    fn streaming_a_long_answer_takes_work_linear_in_its_length() {
        let text = long_answer();
        assert!(text.lines().count() >= 3000, "{}", text.lines().count());
        let chars: Vec<char> = text.chars().collect();
        let mut stream = MarkdownStream::new(80, COLOR);
        let mut out = Vec::new();
        let mut fed = 0;
        WORK.with(|work| work.set(0));
        for chunk in chars.chunks(8) {
            let delta: String = chunk.iter().collect();
            fed += delta.len();
            stream.push_delta(&delta);
            out.extend(stream.take_committed());
            // Two frames: the second has nothing new and must come from the cache.
            let live = stream.live_lines(80);
            assert_eq!(stream.live_lines(80), live);
            let work = WORK.with(std::cell::Cell::get);
            assert!(
                work <= WORK_PER_BYTE * fed + WORK_SLACK,
                "{work} bytes of work after {fed} bytes of text"
            );
        }
        stream.finish(&text);
        out.extend(stream.take_committed());
        let work = WORK.with(std::cell::Cell::get);
        assert!(
            work <= WORK_PER_BYTE * text.len() + WORK_SLACK,
            "{work} bytes of work for {} bytes of text",
            text.len()
        );
        assert_eq!(plain(&out), plain(&render_markdown(&text, 80, COLOR)));
    }

    #[test]
    fn commit_point_holds_the_last_line_tables_and_open_fences() {
        let cut = |text: &str| commit_point(text).cut;
        assert_eq!(cut("первая\nвторая\nтре"), "первая\n".len());
        assert_eq!(cut("# Заголовок\nтекст"), "# Заголовок\n".len());
        let fence = "абзац\n\n```bsl\nкод\n";
        assert_eq!(cut(fence), "абзац\n\n".len());
        let closed = "абзац\n\n```bsl\nкод\n```\n";
        assert_eq!(cut(closed), closed.len());
        let table = "абзац\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        assert_eq!(cut(table), "абзац\n\n".len());
    }

    #[test]
    fn commit_point_names_block_boundaries_and_open_fences() {
        let at = |text: &str, marker: &str| text.find(marker).unwrap_or(usize::MAX);
        // The paragraph being written: its start (the line start, indentation included).
        let text = "# Заголовок\n\n  первая\nвторая\nтре";
        let commit = commit_point(text);
        assert_eq!(commit.base, Some(at(text, "  первая")));
        assert!(!commit.fence);
        // After a final block: its end.
        let text = "абзац\n\n# Заголовок\n";
        assert_eq!(commit_point(text).base, Some(text.len()));
        // An open fence at the start of a line; an indented one is not taken for one.
        let text = "абзац\n\n```bsl\nкод\n";
        let commit = commit_point(text);
        assert_eq!(
            (commit.cut, commit.base),
            (at(text, "```"), Some(at(text, "```")))
        );
        assert!(commit.fence);
        assert!(!commit_point("абзац\n\n  ```bsl\nкод\n").fence);
        assert!(!commit_point("| a |\n|---|\n| 1 |\n").fence);
        // Nothing but blank lines: no block to move to.
        assert_eq!(commit_point("\n\n").base, None);
    }
}
