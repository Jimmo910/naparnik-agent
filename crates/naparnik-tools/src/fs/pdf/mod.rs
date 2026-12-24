//! The text of a PDF for `read_file`, page by page. The file may be hostile: its size, the pages
//! per call, what a drawing unpacks to, the lists of a font, the operations of a page and the time
//! are limited, and nothing is allocated by a number that only stands in the file. The library
//! (`lopdf`) loads the document in one piece that cannot be stopped; the call itself ends at once
//! on an interrupt and when the time is over, and the reading of pages stops soon after.

mod cmap;
mod font;
mod page;
mod signs;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use lopdf::{DecompressError, Document, Error, LoadOptions, ObjectId};
use naparnik_core::tool::{ToolContext, ToolOutput};
use tokio::time::Sleep;
use tokio_util::sync::CancellationToken;

use super::read::read_bytes;
use super::{MAX_PDF_BYTES, MAX_PDF_PAGES};
use crate::{model_text, text};
use font::UNKNOWN;
use page::{Cancelled, Missing, Page, Pages};

/// What one stream may unpack to while the document is loaded.
const MAX_STREAM_BYTES: usize = 32 * 1024 * 1024;
/// How long a call reads, from the first look at the file on.
pub(super) const TIMEOUT: Duration = Duration::from_secs(30);

/// The pages asked for: `offset` and `limit` of `read_file` count pages here.
#[derive(Debug, Clone, Copy)]
pub(super) struct Asked {
    pub(super) offset: Option<usize>,
    pub(super) limit: Option<usize>,
}

/// Why a call ends before its work is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ended {
    Interrupted,
    TimeOver,
}

/// The result of `work`, unless the turn is interrupted or `time` is over before.
pub(super) async fn in_time<T>(
    cancel: &CancellationToken,
    time: Pin<&mut Sleep>,
    work: impl Future<Output = T>,
) -> Result<T, Ended> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Ended::Interrupted),
        done = work => Ok(done),
        () = time => Err(Ended::TimeOver),
    }
}

/// Reads the PDF `path` off the async threads until `time` is over.
pub(super) async fn read(
    ctx: &ToolContext,
    path: String,
    asked: Asked,
    time: Pin<&mut Sleep>,
) -> ToolOutput {
    let stop = ctx.cancel.child_token();
    // However this call ends, the thread is told to stop.
    let _told = stop.clone().drop_guard();
    let (job, named) = (ctx.clone(), path.clone());
    let work = tokio::task::spawn_blocking(move || match file(&job, &named, asked, &stop) {
        Ok(text) => ToolOutput::ok(text),
        Err(failed) => failed,
    });
    match in_time(&ctx.cancel, time, work).await {
        Ok(done) => done.unwrap_or_else(|_| damaged(&path)),
        Err(Ended::Interrupted) => interrupted(),
        Err(Ended::TimeOver) => {
            ToolOutput::timeout(model_text::pdf_timed_out(&path, TIMEOUT.as_secs()))
        }
    }
}

pub(super) fn interrupted() -> ToolOutput {
    ToolOutput::error(model_text::CANCELLED)
}

fn damaged(path: &str) -> ToolOutput {
    ToolOutput::error(model_text::pdf_damaged(path)).with_display(text::pdf_damaged(path))
}

fn encrypted(path: &str) -> ToolOutput {
    ToolOutput::error(model_text::pdf_encrypted(path)).with_display(text::pdf_encrypted(path))
}

fn file(
    ctx: &ToolContext,
    path: &str,
    asked: Asked,
    stop: &CancellationToken,
) -> Result<String, ToolOutput> {
    let abs = ctx.resolve(Path::new(path));
    let (bytes, _) = read_bytes(&abs, path, MAX_PDF_BYTES, model_text::pdf_too_large)
        .map_err(ToolOutput::error)?;
    let doc = load(&bytes, path)?;
    drop(bytes);
    let ids = page_ids(&doc, stop).map_err(|Cancelled| interrupted())?;
    // A page that is only named stands in for one that was lost.
    if !ids.iter().any(|id| doc.get_dictionary(*id).is_ok()) {
        return Err(damaged(path));
    }
    show(&doc, &ids, path, asked, ctx.limits.max_output_chars, stop)
}

fn load(bytes: &[u8], path: &str) -> Result<Document, ToolOutput> {
    let options = LoadOptions::with_max_decompressed_size(MAX_STREAM_BYTES);
    let doc = Document::load_mem_with_options(bytes, options).map_err(|e| match e {
        Error::Decompress(DecompressError::MemoryLimitExceeded { .. }) => {
            ToolOutput::error(model_text::pdf_unpacks_too_big(path))
        }
        Error::InvalidPassword | Error::Decryption(_) | Error::UnsupportedSecurityHandler(_) => {
            encrypted(path)
        }
        _ => damaged(path),
    })?;
    // A file that opens without a password is decrypted by now and says no more about it.
    if doc.trailer.has(b"Encrypt") {
        return Err(encrypted(path));
    }
    Ok(doc)
}

/// Not `collect()`: it reserves room for as many pages as `/Count` in the file says, and when there
/// is no such room, the whole program ends. The pages themselves are no more than the objects.
fn page_ids(doc: &Document, stop: &CancellationToken) -> Result<Vec<ObjectId>, Cancelled> {
    let mut ids = Vec::new();
    for id in doc.page_iter() {
        if stop.is_cancelled() {
            return Err(Cancelled);
        }
        ids.push(id);
    }
    Ok(ids)
}

/// The pages asked for, each under its marker, as many whole ones as fit into `budget` characters
/// with the line that names the next page.
fn show(
    doc: &Document,
    ids: &[ObjectId],
    path: &str,
    asked: Asked,
    budget: usize,
    stop: &CancellationToken,
) -> Result<String, ToolOutput> {
    let total = ids.len();
    let start = asked.offset.unwrap_or(1).max(1);
    if start > total {
        let message = model_text::pdf_offset_past_end(start, total);
        return Err(ToolOutput::error(message));
    }
    let limit = asked.limit.unwrap_or(MAX_PDF_PAGES);
    let mut pages = Pages::new(doc, stop);
    let (mut out, mut used, mut last, mut found) = (String::new(), 0, start - 1, false);
    for id in ids[start - 1..].iter().take(limit.clamp(1, MAX_PDF_PAGES)) {
        let page = pages.read(*id).map_err(|Cancelled| interrupted())?;
        let entry = Entry::new(&page, last + 1, total);
        let first = last < start;
        let after = chars(&read_more(start, last + 1, total));
        let left = budget.saturating_sub(used + usize::from(!first) + after);
        let mut shown = entry.whole();
        if chars(&shown) > left {
            if !first {
                break;
            }
            shown = entry.cut(left);
        }
        if !first {
            shown.insert(0, '\n');
        }
        used += chars(&shown);
        out.push_str(&shown);
        last += 1;
        found |= !entry.empty;
    }
    if !found {
        let message = model_text::pdf_no_text(path, start, last, total);
        let shown = text::pdf_no_text(path, start, last, total);
        return Err(ToolOutput::error(message).with_display(shown));
    }
    out.push_str(&read_more(start, last, total));
    Ok(out)
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The last line of an answer, when there are pages after it.
fn read_more(start: usize, last: usize, total: usize) -> String {
    if last < total {
        format!("\n{}", model_text::pdf_read_more(start, last, total))
    } else {
        String::new()
    }
}

/// A page in the answer: its marker, its text and what must be said about it, line by line.
struct Entry {
    marker: String,
    text: String,
    notes: Vec<&'static str>,
    /// The page has no text, and nothing is wrong with it.
    empty: bool,
}

impl Entry {
    fn new(page: &Page, number: usize, total: usize) -> Self {
        let mut text = escaped(page.text.trim());
        let mut notes = Vec::new();
        if text.contains(UNKNOWN) {
            if text.chars().all(|c| c == UNKNOWN || c.is_whitespace()) {
                text.clear();
                notes.push(model_text::PDF_PAGE_UNREADABLE);
            } else {
                notes.push(model_text::PDF_PAGE_PARTLY_UNREADABLE);
            }
        }
        match page.missing {
            Some(Missing::Damaged) => notes.push(model_text::PDF_PAGE_DAMAGED),
            Some(Missing::TooBig) => notes.push(model_text::PDF_PAGE_TOO_BIG),
            None => {}
        }
        let empty = text.is_empty() && notes.is_empty();
        if empty {
            notes.push(model_text::PDF_PAGE_EMPTY);
        }
        Self {
            marker: model_text::pdf_page(number, total),
            text,
            notes,
            empty,
        }
    }

    fn whole(&self) -> String {
        self.with(&self.text, None)
    }

    /// The page in at most `most` characters, for one that is longer than a whole answer.
    fn cut(&self, most: usize) -> String {
        let note = model_text::pdf_page_cut(chars(&self.text));
        let without_text = self.with("", Some(&note));
        // One more for the line break after the text.
        let room = most.saturating_sub(chars(&without_text) + 1);
        let end = self.text.char_indices().nth(room);
        let text = &self.text[..end.map_or(self.text.len(), |(at, _)| at)];
        self.with(text, Some(&note))
    }

    fn with(&self, text: &str, cut: Option<&str>) -> String {
        let mut lines = vec![self.marker.as_str()];
        lines.extend(Some(text).filter(|text| !text.is_empty()));
        lines.extend(cut);
        lines.extend(&self.notes);
        lines.join("\n")
    }
}

/// `text` with a backslash before each line that could be taken for one of ours: the marker of a
/// page and every note begin with `---`. The text itself stays as it is: some languages need signs
/// that are not seen.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        if looks_like_ours(line) {
            out.push('\\');
        }
        out.push_str(line);
    }
    out
}

/// The line begins with three dashes of any kind, whatever is not seen before and between them.
fn looks_like_ours(line: &str) -> bool {
    let blank = |c: &char| !is_dash(*c) && !c.is_ascii_graphic() && !c.is_alphanumeric();
    let mut seen = line.chars().filter(|&c| !is_unseen(c)).skip_while(blank);
    model_text::PDF_OURS
        .chars()
        .all(|_| seen.next().is_some_and(is_dash))
}

/// The hyphen and what looks like it: dashes, minus signs, lines of a frame.
const DASHES: &str = "-\u{2D7}\u{2010}\u{2011}\u{2012}\u{2013}\u{2014}\u{2015}\u{2043}\u{207B}\
     \u{2212}\u{2500}\u{2501}\u{2E3A}\u{2E3B}\u{FE58}\u{FE63}\u{FF0D}";

fn is_dash(c: char) -> bool {
    DASHES.contains(c)
}

/// The characters that Unicode tells programs not to show (`Default_Ignorable_Code_Point`), and
/// the empty sign of Braille.
fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{AD}' | '\u{34F}'
            | '\u{61C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFF8}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}
