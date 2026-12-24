//! The text of a PDF for `read_file`, page by page. The file may be hostile: its size, the pages
//! per call, what a stream unpacks to, the operations of a page and the time are limited. The
//! library (`lopdf`) loads the document in one piece that cannot be stopped; the call itself ends
//! at once on an interrupt and when the time is over, and the reading stops between operations.

mod font;
mod page;

use std::path::Path;
use std::time::Duration;

use lopdf::{DecompressError, Document, Error, LoadOptions, ObjectId};
use naparnik_core::tool::{ToolContext, ToolOutput};
use tokio_util::sync::CancellationToken;

use super::read::read_bytes;
use super::{MAX_PDF_BYTES, MAX_PDF_PAGES};
use crate::{model_text, text};
use page::{Page, Pages, Stop};

/// What one stream may unpack to while the document is loaded.
const MAX_STREAM_BYTES: usize = 32 * 1024 * 1024;
/// How long a call reads.
const TIMEOUT: Duration = Duration::from_secs(30);

/// The pages asked for: `offset` and `limit` of `read_file` count pages here.
#[derive(Debug, Clone, Copy)]
pub(super) struct Asked {
    pub(super) offset: Option<usize>,
    pub(super) limit: Option<usize>,
}

/// Reads the PDF `path` off the async threads.
pub(super) async fn read(ctx: &ToolContext, path: String, asked: Asked) -> ToolOutput {
    let stop = ctx.cancel.child_token();
    // However this call ends, the thread is told to stop.
    let _told = stop.clone().drop_guard();
    let (job, named) = (ctx.clone(), path.clone());
    let work = tokio::task::spawn_blocking(move || match file(&job, &named, asked, &stop) {
        Ok(text) => ToolOutput::ok(text),
        Err(failed) => failed,
    });
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => ToolOutput::error(model_text::CANCELLED),
        done = work => done.unwrap_or_else(|_| damaged(&path)),
        () = tokio::time::sleep(TIMEOUT) => {
            ToolOutput::timeout(model_text::pdf_timed_out(&path, TIMEOUT.as_secs()))
        }
    }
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
    let ids: Vec<ObjectId> = doc.page_iter().collect();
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

/// The pages asked for, each under its marker, as many whole ones as fit into `budget` characters.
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
        let (body, has_text) = page_body(pages.read(*id), budget)?;
        let entry = format!("{}\n{body}\n", model_text::pdf_page(last + 1, total));
        let chars = entry.chars().count();
        if used > 0 && used + chars > budget {
            break;
        }
        used += chars;
        out.push_str(&entry);
        last += 1;
        found |= has_text;
    }
    if !found {
        let message = model_text::pdf_no_text(path, start, last, total);
        return Err(ToolOutput::error(message).with_display(text::pdf_no_text(path)));
    }
    if last < total {
        out.push_str(&model_text::pdf_read_more(start, last, total));
    } else {
        out.pop();
    }
    Ok(out)
}

/// What stands under the marker of a page, and whether it is text of the page.
fn page_body(page: Result<Page, Stop>, budget: usize) -> Result<(String, bool), ToolOutput> {
    let page = match page {
        Ok(page) => page,
        Err(Stop::Cancelled) => return Err(ToolOutput::error(model_text::CANCELLED)),
        // Said on its page: the others may be read.
        Err(Stop::TooBig) => return Ok((model_text::PDF_PAGE_TOO_BIG.to_owned(), true)),
    };
    let mut body = cut(page.text.trim(), budget);
    if page.unreadable {
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(model_text::PDF_PAGE_UNREADABLE);
    } else if body.is_empty() {
        return Ok((model_text::PDF_PAGE_EMPTY.to_owned(), false));
    }
    Ok((body, true))
}

/// The start of a page that alone is longer than a whole answer may be.
fn cut(text: &str, budget: usize) -> String {
    // Room for the marker, the note and the line that names the next page.
    let most = budget.saturating_sub(300).max(1);
    match text.char_indices().nth(most) {
        None => text.to_owned(),
        Some((end, _)) => {
            let total = text.chars().count();
            format!("{}\n{}", &text[..end], model_text::pdf_page_cut(total))
        }
    }
}
