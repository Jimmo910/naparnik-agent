//! The text of one page. A page is a list of drawing operations: a string is shown at a place with
//! a font. Lines and spaces are not in the file, they are told from the places.

use std::collections::HashMap;
use std::rc::Rc;

use lopdf::content::{Content, Operation};
use lopdf::{DecompressError, Dictionary, Document, Error, Object, ObjectId, Stream};
use tokio_util::sync::CancellationToken;

use super::font::{Font, number};

/// What the drawing of one page, with the forms it uses, may unpack to.
const MAX_PAGE_BYTES: usize = 32 * 1024 * 1024;
/// Most operations carried out for one page.
const MAX_OPERATIONS: usize = 2_000_000;
/// Most text kept of one page, in bytes: far more than is shown.
const MAX_PAGE_TEXT: usize = 1024 * 1024;
/// Most fonts kept at a time.
const MAX_FONTS: usize = 64;
/// How deep forms may use other forms.
const MAX_FORMS: usize = 8;
/// Most graphics states saved at a time.
const MAX_SAVED: usize = 256;

/// Moves shorter than this part of the font size are only the fitting of letters.
const SPACE_GAP: f32 = 0.15;
/// From this gap on it is another column.
const COLUMN_GAP: f32 = 2.0;
/// A shift across the line of more than this is another line, of less an index or a power.
const LINE_SHIFT: f32 = 0.5;

/// Why a page was not read to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    /// The turn was interrupted or the time is over.
    Cancelled,
    /// The page unpacks to more than is read.
    TooBig,
}

/// What a page says.
#[derive(Debug, Default)]
pub(super) struct Page {
    pub(super) text: String,
    /// Some of its text cannot be told: the font has no table of characters.
    pub(super) unreadable: bool,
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
    font: Option<Rc<Font<'a>>>,
    size: f32,
    letter_gap: f32,
    word_gap: f32,
    stretch: f32,
    leading: f32,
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
    /// By the address of the font's dictionary, which lives as long as the document.
    fonts: HashMap<*const Dictionary, Rc<Font<'a>>>,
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
            fonts: HashMap::new(),
            forms: Vec::new(),
            page: Page::default(),
            bytes_left: 0,
            operations_left: 0,
            pen: None,
            text: Matrix::SAME,
            line: Matrix::SAME,
        }
    }

    pub(super) fn read(&mut self, id: ObjectId) -> Result<Page, Stop> {
        self.page = Page::default();
        self.forms.clear();
        self.pen = None;
        self.bytes_left = MAX_PAGE_BYTES;
        self.operations_left = MAX_OPERATIONS;
        let content = self
            .doc
            .get_page_content_with_limit(id, self.bytes_left)
            .map_err(|_| Stop::TooBig)?;
        let state = State {
            place: Matrix::SAME,
            font: None,
            size: 0.0,
            letter_gap: 0.0,
            word_gap: 0.0,
            stretch: 1.0,
            leading: 0.0,
        };
        self.draw(&content, self.resources(id), state)?;
        Ok(std::mem::take(&mut self.page))
    }

    /// The resources of a page: its own or those of the nearest parent that has them.
    fn resources(&self, id: ObjectId) -> Option<&'a Dictionary> {
        let (own, named) = self.doc.get_page_resources(id).ok()?;
        own.or_else(|| self.doc.get_dictionary(*named.first()?).ok())
    }

    /// Carries out the operations of `content`, the drawing of a page or of a form.
    fn draw(
        &mut self,
        content: &[u8],
        resources: Option<&'a Dictionary>,
        mut state: State<'a>,
    ) -> Result<(), Stop> {
        self.bytes_left = self.bytes_left.saturating_sub(content.len());
        let mut saved = Vec::new();
        for operation in Content::decode_iter(content) {
            self.spend()?;
            // The rest of a damaged drawing cannot be told.
            let Ok(operation) = operation else {
                return Ok(());
            };
            match operation.operator.as_str() {
                "q" if saved.len() < MAX_SAVED => saved.push(state.clone()),
                "Q" => state = saved.pop().unwrap_or(state),
                "Tf" => self.set_font(&operation, resources, &mut state),
                "Do" => self.draw_form(&operation, resources, &state)?,
                _ => {
                    if !self.set(&operation, &mut state) {
                        self.show_operation(&operation, &mut state);
                    }
                }
            }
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

    /// `Do`: a form is a drawing of its own; pictures have no text.
    fn draw_form(
        &mut self,
        operation: &Operation,
        resources: Option<&'a Dictionary>,
        state: &State<'a>,
    ) -> Result<(), Stop> {
        let doc = self.doc;
        let form = named(doc, resources, b"XObject", operation).and_then(|o| o.as_stream().ok());
        let Some(form) = form.filter(|form| self.may_draw(form)) else {
            return Ok(());
        };
        let content = match form.get_plain_content_with_limit(self.bytes_left) {
            Ok(content) => content,
            Err(Error::Decompress(DecompressError::MemoryLimitExceeded { .. })) => {
                return Err(Stop::TooBig);
            }
            Err(_) => return Ok(()),
        };
        let mut inner = state.clone();
        let matrix = form.dict.get_deref(b"Matrix", doc);
        if let Ok(matrix) = matrix.and_then(Object::as_array) {
            inner.place = matrix_of(doc, matrix).then(state.place);
        }
        let own = form.dict.get_deref(b"Resources", doc);
        let own = own.and_then(Object::as_dict).ok();
        self.forms.push(std::ptr::from_ref(form));
        self.draw(&content, own.or(resources), inner)?;
        self.forms.pop();
        Ok(())
    }

    /// `form` is a form, not a picture, and is not being drawn already.
    fn may_draw(&self, form: &Stream) -> bool {
        let kind = form.dict.get(b"Subtype").and_then(Object::as_name);
        kind.is_ok_and(|kind| kind == b"Form")
            && self.forms.len() < MAX_FORMS
            && !self.forms.contains(&std::ptr::from_ref(form))
    }

    fn set_font(
        &mut self,
        operation: &Operation,
        resources: Option<&'a Dictionary>,
        state: &mut State<'a>,
    ) {
        let doc = self.doc;
        state.size = argument(operation, 1);
        let dict = named(doc, resources, b"Font", operation).and_then(|o| o.as_dict().ok());
        if self.fonts.len() >= MAX_FONTS {
            self.fonts.clear();
        }
        state.font = dict.map(|dict| {
            let font = self
                .fonts
                .entry(std::ptr::from_ref(dict))
                .or_insert_with(|| Rc::new(Font::new(doc, dict)));
            Rc::clone(font)
        });
    }

    /// The operations that set how and where the next string goes; `false`: it is none of them.
    fn set(&mut self, operation: &Operation, state: &mut State<'a>) -> bool {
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
    fn show_operation(&mut self, operation: &Operation, state: &mut State<'a>) {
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
    fn show_parts(&mut self, parts: &[Object], state: &State<'a>) {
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

    fn show(&mut self, bytes: &[u8], state: &State<'a>) {
        let mut text = String::new();
        let known = |font: &Rc<Font<'a>>| font.decode(bytes, &mut text, MAX_PAGE_TEXT);
        if !state.font.as_ref().is_some_and(known) {
            self.page.unreadable = true;
            return;
        }
        if self.page.text.len() + text.len() > MAX_PAGE_TEXT {
            // The next operation finds that the page is too big.
            self.operations_left = 0;
            return;
        }
        let start = self.text.then(state.place).0;
        let size = (state.size * start[2].hypot(start[3])).abs();
        self.separate(start, size, &text);
        for c in text.chars().filter(|c| !c.is_control()) {
            match ligature(c) {
                Some(letters) => self.page.text.push_str(letters),
                None => self.page.text.push(c),
            }
        }
        if let Some(font) = &state.font {
            let room = font.room(bytes);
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
            out.truncate(out.trim_end_matches([' ', '\t']).len());
        }
        let spaced = gap != '\n' && next.starts_with(char::is_whitespace);
        if !out.is_empty() && !out.ends_with(char::is_whitespace) && !spaced {
            out.push(gap);
        }
    }
}

/// The letters of a sign that joins them in print: a name copied with the sign would not be found.
fn ligature(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{FB00}' => "ff",
        '\u{FB01}' => "fi",
        '\u{FB02}' => "fl",
        '\u{FB03}' => "ffi",
        '\u{FB04}' => "ffl",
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
