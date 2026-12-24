//! The text of one page. A page is a list of drawing operations: a string is shown at a place with
//! a font. Lines and spaces are not in the file, they are told from the places.

use lopdf::content::{Content, Operation};
use lopdf::{DecompressError, Dictionary, Document, Error, Object, ObjectId, Stream};
use tokio_util::sync::CancellationToken;

use super::font::{Fonts, UNKNOWN, number};

/// What one drawing, of a page or of a form, may unpack to. One operation may hold all of it, and
/// a byte of a drawing may become 200 bytes of objects (`[0]` is an array with room for four), so
/// this is 0.8 GB at worst. A page full of text has some hundred kilobytes.
const MAX_DRAWING_BYTES: usize = 4 * 1024 * 1024;
/// The same for all drawings of a page together: a form counts each time it is drawn.
const MAX_PAGE_BYTES: usize = 32 * 1024 * 1024;
/// Most operations carried out for one page.
const MAX_OPERATIONS: usize = 2_000_000;
/// Most text kept of one page, in bytes: far more than is shown.
const MAX_PAGE_TEXT: usize = 1024 * 1024;
/// How deep forms may use other forms.
const MAX_FORMS: usize = 8;
/// Most graphics states saved at a time.
const MAX_SAVED: usize = 256;

/// An operation of ours put after each drawing. The library does not say that it stopped before
/// the end of a damaged drawing; it did when this one does not come last and alone.
const END: &str = "NaparnikEnd";

/// Moves shorter than this part of the font size are only the fitting of letters.
const SPACE_GAP: f32 = 0.15;
/// From this gap on it is another column.
const COLUMN_GAP: f32 = 2.0;
/// A shift across the line of more than this is another line, of less an index or a power.
const LINE_SHIFT: f32 = 0.5;

/// The turn was interrupted or the time is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Cancelled;

/// Why the drawing of a page is not carried on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Cancelled,
    /// The page takes more than is read.
    TooBig,
}

/// Why a part of a page is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Missing {
    Damaged,
    TooBig,
}

/// What a page says.
#[derive(Debug, Default)]
pub(super) struct Page {
    /// Characters the file does not tell are [`UNKNOWN`] here, one for a run of them.
    pub(super) text: String,
    pub(super) missing: Option<Missing>,
}

/// A place and a direction: `[a b c d e f]` of the format.
#[derive(Debug, Clone, Copy)]
struct Matrix([f32; 6]);

impl Matrix {
    const SAME: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn shift(x: f32, y: f32) -> Self {
        Self([1.0, 0.0, 0.0, 1.0, x, y])
    }

    /// `self` first, then `then`.
    fn then(self, then: Self) -> Self {
        let ([a, b, c, d, e, f], m) = (self.0, then.0);
        Self([
            a * m[0] + b * m[2],
            a * m[1] + b * m[3],
            c * m[0] + d * m[2],
            c * m[1] + d * m[3],
            e * m[0] + f * m[2] + m[4],
            e * m[1] + f * m[3] + m[5],
        ])
    }
}

/// What `q` saves and `Q` brings back.
#[derive(Clone)]
struct State<'a> {
    place: Matrix,
    /// Not the font itself: hundreds of saved states would keep as many fonts in memory.
    font: Option<&'a Dictionary>,
    size: f32,
    letter_gap: f32,
    word_gap: f32,
    stretch: f32,
    leading: f32,
}

impl State<'_> {
    fn new() -> Self {
        Self {
            place: Matrix::SAME,
            font: None,
            size: 0.0,
            letter_gap: 0.0,
            word_gap: 0.0,
            stretch: 1.0,
            leading: 0.0,
        }
    }
}

/// Where the last string ended, and its size, on the page.
struct Pen {
    x: f32,
    y: f32,
    size: f32,
}

/// Reads the pages of one document; the fonts are kept from page to page.
pub(super) struct Pages<'a> {
    doc: &'a Document,
    stop: &'a CancellationToken,
    fonts: Fonts,
    /// The forms being drawn, one inside another: a form that names itself is not drawn again.
    forms: Vec<*const Stream>,
    page: Page,
    bytes_left: usize,
    operations_left: usize,
    pen: Option<Pen>,
    /// The text matrix and that of the start of the line.
    text: Matrix,
    line: Matrix,
}

impl<'a> Pages<'a> {
    pub(super) fn new(doc: &'a Document, stop: &'a CancellationToken) -> Self {
        Self {
            doc,
            stop,
            fonts: Fonts::default(),
            forms: Vec::new(),
            page: Page::default(),
            bytes_left: 0,
            operations_left: 0,
            pen: None,
            text: Matrix::SAME,
            line: Matrix::SAME,
        }
    }

    /// The page as far as it can be read.
    pub(super) fn read(&mut self, id: ObjectId) -> Result<Page, Cancelled> {
        self.page = Page::default();
        self.forms.clear();
        self.pen = None;
        self.bytes_left = MAX_PAGE_BYTES;
        self.operations_left = MAX_OPERATIONS;
        if self.doc.get_dictionary(id).is_err() {
            // The library names a page of the list also when there is no such object.
            self.page.missing = Some(Missing::Damaged);
        }
        let drawn = self
            .content(id)
            .and_then(|content| self.draw(content, self.resources(id), State::new()));
        match drawn {
            Err(Stop::Cancelled) => return Err(Cancelled),
            Err(Stop::TooBig) => self.page.missing = Some(Missing::TooBig),
            Ok(()) => {}
        }
        Ok(std::mem::take(&mut self.page))
    }

    /// The drawing of a page. It may be in several streams; the library joins them too, but a
    /// list of a million streams could not be stopped there.
    fn content(&mut self, id: ObjectId) -> Result<Vec<u8>, Stop> {
        let mut content = Vec::new();
        for part in self.doc.get_page_contents(id) {
            self.spend()?;
            let stream = self.doc.get_object(part).and_then(Object::as_stream);
            let left = MAX_DRAWING_BYTES.saturating_sub(content.len());
            let Some(part) = self.unpack(stream, left) else {
                // What follows may still be read; when it is too big, it is not even unpacked.
                continue;
            };
            content.extend_from_slice(&part);
            content.push(b'\n');
        }
        Ok(content)
    }

    /// The bytes of a stream, at most `most`; `None`: there are none to read, and the page says so.
    fn unpack(&mut self, stream: Result<&Stream, Error>, most: usize) -> Option<Vec<u8>> {
        let missing = match stream.and_then(|stream| stream.get_plain_content_with_limit(most)) {
            Ok(content) => return Some(content),
            Err(Error::Decompress(DecompressError::MemoryLimitExceeded { .. })) => Missing::TooBig,
            Err(_) => Missing::Damaged,
        };
        self.page.missing = Some(missing);
        None
    }

    /// The resources of a page: its own or those of the nearest parent that has them.
    fn resources(&self, id: ObjectId) -> Option<&'a Dictionary> {
        let (own, named) = self.doc.get_page_resources(id).ok()?;
        own.or_else(|| self.doc.get_dictionary(*named.first()?).ok())
    }

    /// Carries out the operations of `content`, the drawing of a page or of a form.
    fn draw(
        &mut self,
        mut content: Vec<u8>,
        resources: Option<&'a Dictionary>,
        mut state: State<'a>,
    ) -> Result<(), Stop> {
        let left = self.bytes_left.checked_sub(content.len());
        self.bytes_left = left.ok_or(Stop::TooBig)?;
        content.push(b'\n');
        content.extend_from_slice(END.as_bytes());
        let (mut saved, mut ended) = (Vec::new(), false);
        for operation in Content::decode_iter(&content) {
            self.spend()?;
            let Ok(operation) = operation else {
                break;
            };
            ended = operation.operator == END && operation.operands.is_empty();
            match operation.operator.as_str() {
                "q" if saved.len() < MAX_SAVED => saved.push(state.clone()),
                "Q" => state = saved.pop().unwrap_or(state),
                "Tf" => {
                    let font = named(self.doc, resources, b"Font", &operation);
                    state.font = font.and_then(|font| font.as_dict().ok());
                    state.size = argument(&operation, 1);
                }
                "Do" => {
                    let form = self.form(&operation, resources);
                    // Its other operands may be big, and the form has operations of its own.
                    drop(operation);
                    if let Some(form) = form {
                        self.draw_form(form, resources, &state)?;
                    }
                }
                _ => {
                    if !self.set(&operation, &mut state) {
                        self.show_operation(&operation, &mut state);
                    }
                }
            }
        }
        if !ended {
            self.page.missing = Some(Missing::Damaged);
        }
        Ok(())
    }

    /// Counts an operation; the turn may be interrupted between any two.
    fn spend(&mut self) -> Result<(), Stop> {
        if self.stop.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        self.operations_left = self.operations_left.checked_sub(1).ok_or(Stop::TooBig)?;
        Ok(())
    }

    /// The form `Do` draws: it is not a picture and is not being drawn already. The page says so
    /// when the form is lost or stands too deep in others.
    fn form(
        &mut self,
        operation: &Operation,
        resources: Option<&'a Dictionary>,
    ) -> Option<&'a Stream> {
        let form = named(self.doc, resources, b"XObject", operation);
        let Some(form) = form.and_then(|form| form.as_stream().ok()) else {
            self.page.missing = Some(Missing::Damaged);
            return None;
        };
        let kind = form.dict.get(b"Subtype").and_then(Object::as_name);
        let may_draw = kind.is_ok_and(|kind| kind == b"Form")
            && !self.forms.contains(&std::ptr::from_ref(form));
        if may_draw && self.forms.len() >= MAX_FORMS {
            self.page.missing = Some(Missing::TooBig);
            return None;
        }
        may_draw.then_some(form)
    }

    /// A form is a drawing of its own.
    fn draw_form(
        &mut self,
        form: &'a Stream,
        resources: Option<&'a Dictionary>,
        state: &State<'a>,
    ) -> Result<(), Stop> {
        let doc = self.doc;
        let Some(content) = self.unpack(Ok(form), MAX_DRAWING_BYTES) else {
            return Ok(());
        };
        let mut inner = state.clone();
        let matrix = form.dict.get_deref(b"Matrix", doc);
        if let Ok(matrix) = matrix.and_then(Object::as_array) {
            inner.place = matrix_of(doc, matrix).then(state.place);
        }
        let own = form.dict.get_deref(b"Resources", doc);
        let own = own.and_then(Object::as_dict).ok();
        self.forms.push(std::ptr::from_ref(form));
        self.draw(content, own.or(resources), inner)?;
        self.forms.pop();
        Ok(())
    }

    /// The operations that set how and where the next string goes; `false`: it is none of them.
    fn set(&mut self, operation: &Operation, state: &mut State) -> bool {
        let first = argument(operation, 0);
        match operation.operator.as_str() {
            "cm" => state.place = matrix_of(self.doc, &operation.operands).then(state.place),
            "BT" => self.start_line(Matrix::SAME),
            "Tm" => self.start_line(matrix_of(self.doc, &operation.operands)),
            "Td" => self.next_line(first, argument(operation, 1)),
            "TD" => {
                state.leading = -argument(operation, 1);
                self.next_line(first, argument(operation, 1));
            }
            "T*" => self.next_line(0.0, -state.leading),
            "TL" => state.leading = first,
            "Tc" => state.letter_gap = first,
            "Tw" => state.word_gap = first,
            "Tz" => state.stretch = first / 100.0,
            _ => return false,
        }
        true
    }

    fn start_line(&mut self, matrix: Matrix) {
        self.line = matrix;
        self.text = matrix;
    }

    fn next_line(&mut self, x: f32, y: f32) {
        self.start_line(Matrix::shift(x, y).then(self.line));
    }

    /// The operations that show strings.
    fn show_operation(&mut self, operation: &Operation, state: &mut State) {
        match operation.operator.as_str() {
            "Tj" => {}
            "TJ" => {
                if let Some(Object::Array(parts)) = operation.operands.first() {
                    self.show_parts(parts, state);
                }
                return;
            }
            "'" => self.next_line(0.0, -state.leading),
            "\"" => {
                state.word_gap = argument(operation, 0);
                state.letter_gap = argument(operation, 1);
                self.next_line(0.0, -state.leading);
            }
            _ => return,
        }
        if let Some(Object::String(bytes, _)) = operation.operands.last() {
            self.show(bytes, state);
        }
    }

    /// `TJ`: strings and the moves between them, in thousandths of the font size.
    fn show_parts(&mut self, parts: &[Object], state: &State) {
        for part in parts {
            // The next operation says why.
            if self.spend().is_err() {
                return;
            }
            if let Object::String(bytes, _) = part {
                self.show(bytes, state);
            } else if let Ok(back) = part.as_float() {
                self.advance(-back / 1000.0 * state.size * state.stretch);
            }
        }
    }

    fn advance(&mut self, along: f32) {
        self.text = Matrix::shift(along, 0.0).then(self.text);
    }

    fn show(&mut self, bytes: &[u8], state: &State) {
        let (doc, stop) = (self.doc, self.stop);
        let font = state.font.map(|dict| self.fonts.get(doc, dict, stop));
        let mut text = String::new();
        match &font {
            Some(font) => font.decode(bytes, &mut text, MAX_PAGE_TEXT, stop),
            None if bytes.is_empty() => {}
            None => text.push(UNKNOWN),
        }
        if self.page.text.len() + text.len() > MAX_PAGE_TEXT {
            // The next operation finds that the page is too big.
            self.operations_left = 0;
            return;
        }
        let start = self.text.then(state.place).0;
        let size = (state.size * start[2].hypot(start[3])).abs();
        if !self.goes_on_unknown(&text) {
            self.separate(start, size, &text);
            self.write(&text);
        }
        if let Some(font) = &font {
            let room = font.room(bytes, stop);
            let gaps = room.glyphs as f32 * state.letter_gap + room.spaces as f32 * state.word_gap;
            self.advance((room.width * state.size + gaps) * state.stretch);
        }
        let end = self.text.then(state.place).0;
        self.pen = Some(Pen {
            x: end[4],
            y: end[5],
            size,
        });
    }

    /// `text` only goes on with characters that are not known, as a whole page in a font without
    /// a table does: one sign stands for all of them.
    fn goes_on_unknown(&self, text: &str) -> bool {
        text.contains(UNKNOWN)
            && text.chars().all(|c| c == UNKNOWN || c.is_whitespace())
            && self.page.text.trim_end().ends_with(UNKNOWN)
    }

    fn write(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            match plain(c) {
                Some(plain) => self.page.text.push_str(plain),
                None => self.page.text.push(c),
            }
        }
    }

    /// What stands between the last string and `next`, which begins at `start`: nothing, a space,
    /// a tab (another column) or a line break. The distances are taken along the line of the text,
    /// so a turned page reads the same.
    fn separate(&mut self, start: [f32; 6], size: f32, next: &str) {
        let Some(pen) = &self.pen else {
            return;
        };
        let size = size.max(pen.size);
        let length = start[0].hypot(start[1]);
        let (along_x, along_y) = (start[0] / length, start[1] / length);
        let (x, y) = (start[4] - pen.x, start[5] - pen.y);
        let along = x * along_x + y * along_y;
        let across = (y * along_x - x * along_y).abs();
        let gap = if across > LINE_SHIFT * size || along < -size {
            '\n'
        } else if along > COLUMN_GAP * size {
            '\t'
        } else if along > SPACE_GAP * size {
            ' '
        } else {
            return;
        };
        let out = &mut self.page.text;
        if gap == '\n' {
            // A no-break space at the end of a line too.
            let blank = |c: char| c != '\n' && c.is_whitespace();
            out.truncate(out.trim_end_matches(blank).len());
        }
        let spaced = gap != '\n' && next.starts_with(char::is_whitespace);
        if !out.is_empty() && !out.ends_with(char::is_whitespace) && !spaced {
            out.push(gap);
        }
    }
}

/// What is written for a sign: the letters of one that joins them in print (a name copied with
/// the sign would not be found), a space for a line break of its own kind.
fn plain(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{FB00}' => "ff",
        '\u{FB01}' => "fi",
        '\u{FB02}' => "fl",
        '\u{FB03}' => "ffi",
        '\u{FB04}' => "ffl",
        '\u{2028}' | '\u{2029}' => " ",
        _ => return None,
    })
}

/// The object that the first operand names in the part `kind` of the resources.
fn named<'a>(
    doc: &'a Document,
    resources: Option<&'a Dictionary>,
    kind: &[u8],
    operation: &Operation,
) -> Option<&'a Object> {
    let name = operation.operands.first()?.as_name().ok()?;
    let part = resources?.get_deref(kind, doc).ok()?;
    part.as_dict().ok()?.get_deref(name, doc).ok()
}

/// The number at `index` of the operands; what is not there or is no number counts as zero.
fn argument(operation: &Operation, index: usize) -> f32 {
    let operand = operation.operands.get(index);
    operand.and_then(|o| o.as_float().ok()).unwrap_or(0.0)
}

/// Six numbers; anything else changes nothing.
fn matrix_of(doc: &Document, numbers: &[Object]) -> Matrix {
    let mut matrix = Matrix::SAME;
    if numbers.len() == matrix.0.len() {
        for (place, object) in matrix.0.iter_mut().zip(numbers) {
            *place = number(doc, object).unwrap_or(0.0);
        }
    }
    matrix
}
