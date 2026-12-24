//! `read_file` and `list_dir`.

use std::fs;
use std::io::{ErrorKind, Read};
use std::path::Path;

use async_trait::async_trait;
use naparnik_core::protocol::Risk;
use naparnik_core::tool::{PathAccess, ReadRecord, Tool, ToolContext, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use super::encoding::{Binary, Decoded, decode};
use super::kind::{self, Kind};
use super::{
    MAX_LINE_CHARS, MAX_PATHS, MAX_READ_LINES, args, blocking, chars, cut_line, first_chars,
    missing_dir, missing_file, pdf, read_access, split_lines, summary_of,
};
use crate::{model_text, text};

/// `read_file(path, offset?, limit?)`; of a PDF both count pages ([`pdf`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct ReadFile;

#[async_trait]
impl Tool for ReadFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_file".into(),
            description: model_text::READ_FILE_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "offset": {"type": "integer", "minimum": 1, "description": model_text::READ_FILE_OFFSET},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_READ_LINES},
                },
                "required": ["path"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn paths(&self, args: &Value, _ctx: &ToolContext) -> Vec<PathAccess> {
        read_access(args, None)
    }

    fn summary(&self, args: &Value, ctx: &ToolContext) -> String {
        summary_of(args, ctx, None)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let parsed = (|| {
            Ok::<_, String>((
                args::req_nonempty(&args, "path")?,
                args::opt_count(&args, "offset")?,
                args::opt_count(&args, "limit")?,
            ))
        })();
        let (path, offset, limit) = match parsed {
            Ok(p) => p,
            Err(e) => return ToolOutput::error(e),
        };
        let abs = ctx.resolve(Path::new(&path));
        let mut time = std::pin::pin!(tokio::time::sleep(pdf::TIMEOUT));
        let look = tokio::task::spawn_blocking(move || kind::of(&abs));
        let kind = match pdf::in_time(&ctx.cancel, time.as_mut(), look).await {
            Ok(kind) => kind,
            Err(pdf::Ended::Interrupted) => return pdf::interrupted(),
            Err(pdf::Ended::TimeOver) => {
                let secs = pdf::TIMEOUT.as_secs();
                return ToolOutput::timeout(model_text::read_timed_out(&path, secs));
            }
        };
        let cut = kind.as_ref().is_ok_and(|kind| *kind == Kind::CutPdf);
        match kind {
            Ok(Kind::Pdf | Kind::CutPdf) => {
                let asked = pdf::Asked { offset, limit };
                match pdf::read(ctx, &path, asked, time).await {
                    Some(done) => return done,
                    None if cut => {}
                    None => return pdf::damaged(&path),
                }
            }
            Ok(Kind::Picture) => {
                return ToolOutput::error(model_text::picture(&path))
                    .with_display(text::picture(&path));
            }
            Ok(Kind::Text) | Err(_) => {}
        }
        let ctx = ctx.clone();
        blocking(move || match read_file(&ctx, &path, offset, limit, cut) {
            Ok(text) => ToolOutput::ok(text),
            Err(failed) => failed,
        })
        .await
    }
}

/// `cut_pdf`: the file begins as a PDF, but could not be read as one; the answer begins with a line
/// that says so.
fn read_file(
    ctx: &ToolContext,
    path: &str,
    offset: Option<usize>,
    limit: Option<usize>,
    cut_pdf: bool,
) -> Result<String, ToolOutput> {
    let abs = ctx.resolve(Path::new(path));
    let (decoded, meta) = if cut_pdf {
        read_cut_pdf(ctx, &abs, path)?
    } else {
        read_decoded(ctx, &abs, path)?
    };
    let canonical =
        fs::canonicalize(&abs).map_err(|e| ToolOutput::error(model_text::io_failed(path, &e)))?;
    ctx.read_tracker.record(
        &canonical,
        ReadRecord {
            mtime: meta.modified().ok(),
            len: meta.len(),
            encoding: decoded.encoding,
            bom: decoded.bom,
            line_ending: decoded.line_ending,
        },
    );

    let lines = split_lines(&decoded.text);
    let total = lines.len();
    let budget = ctx.limits.max_output_chars;
    if total == 0 {
        return Ok(first_chars(model_text::EMPTY_FILE, budget).to_owned());
    }
    let start = offset.unwrap_or(1).max(1);
    if start > total {
        return Err(ToolOutput::error(model_text::offset_past_end(start, total)));
    }
    let limit = limit.unwrap_or(MAX_READ_LINES).clamp(1, MAX_READ_LINES);
    let note = if cut_pdf {
        cut_pdf_note(budget)
    } else {
        String::new()
    };
    let shown = numbered(&lines, start, limit, budget - chars(&note));
    Ok(note + &shown)
}

/// The source of a PDF that could not be read as one. With binary data in it, it is no text.
fn read_cut_pdf(
    ctx: &ToolContext,
    abs: &Path,
    path: &str,
) -> Result<(Decoded, fs::Metadata), ToolOutput> {
    read_decoded(ctx, abs, path)
        .ok()
        .filter(|(decoded, _)| !decoded.text.contains('\0'))
        .ok_or_else(|| pdf::damaged(path))
}

/// The line before the source of such a PDF, with its line break. It leaves at least half of
/// `budget` to the source: it is short when there is little room, and very little has none.
fn cut_pdf_note(budget: usize) -> String {
    [model_text::PDF_AS_TEXT, model_text::PDF_AS_TEXT_SHORT]
        .into_iter()
        .map(|note| format!("{note}\n"))
        .find(|note| chars(note) <= budget / 2)
        .unwrap_or_default()
}

/// The `lines` from the number `start` on with their numbers: at most `limit` of them, and as many
/// as fit into `budget` characters with the line that says where to read on. That line is short
/// when not even one of them fits with the usual one. The last line of the file needs none.
fn numbered(lines: &[&str], start: usize, limit: usize, budget: usize) -> String {
    let total = lines.len();
    let (mut out, mut size) = (String::new(), 0);
    // Where the last line that fits ends, and what stands after it: the usual form and the short.
    let (mut usual, mut short) = (None, None);
    for (index, line) in lines.iter().enumerate().skip(start - 1).take(limit) {
        let number = index + 1;
        if number > start {
            out.push('\n');
            size += 1;
        }
        let entry = format!("{number}\t{}", cut_line(line, MAX_LINE_CHARS));
        size += chars(&entry);
        out.push_str(&entry);
        if size > budget {
            break;
        }
        let end = out.len();
        let fitting = |more: String| (size + chars(&more) <= budget).then_some((end, more));
        usual = fitting(read_more(start, number, total)).or(usual);
        short = fitting(read_on(number, total)).or(short);
    }
    let Some((end, more)) = usual.or(short) else {
        return cut_first(lines[start - 1], start, total, budget);
    };
    out.truncate(end);
    out + &more
}

/// The end of an answer when there are lines after it.
fn read_more(start: usize, last: usize, total: usize) -> String {
    if last < total {
        format!("\n{}", model_text::read_more(start, last, total))
    } else {
        String::new()
    }
}

/// The short form of [`read_more`].
fn read_on(last: usize, total: usize) -> String {
    if last < total {
        format!("\n{}", model_text::read_on(last + 1))
    } else {
        String::new()
    }
}

/// The answer when not even its first line fits: a part of it. The place to read on matters more
/// than the line: the last characters are for it, and it names no line as shown when there is no
/// room for any part of one.
fn cut_first(line: &str, number: usize, total: usize, budget: usize) -> String {
    let start = format!("{number}\t");
    let note = model_text::line_cut(chars(line));
    for more in [read_more(number, number, total), read_on(number, total)] {
        let room = budget.saturating_sub(chars(&start) + chars(&note) + chars(&more));
        if room > 0 {
            return format!("{start}{}{note}{more}", first_chars(line, room));
        }
    }
    let alone = if number < total {
        model_text::read_on(number + 1)
    } else {
        note
    };
    Some(alone)
        .filter(|text| chars(text) <= budget)
        .unwrap_or_default()
}

/// Reads and decodes the text file `abs` (`path`: how it is named in messages) the way
/// `read_file` does: a regular file within the read limit, encodings UTF-8 (with or without BOM),
/// UTF-16 with BOM and Windows-1251; binary files are refused. Line ends become `\n`. The error is
/// the result of the call.
pub(crate) fn read_decoded(
    ctx: &ToolContext,
    abs: &Path,
    path: &str,
) -> Result<(Decoded, fs::Metadata), ToolOutput> {
    // Checked before opening: opening a FIFO would block until a writer appears.
    let before = fs::metadata(abs).map_err(|e| match e.kind() {
        ErrorKind::NotFound => missing_file(ctx, path),
        _ => ToolOutput::error(model_text::io_failed(path, &e)),
    })?;
    decode_file(&before, abs, path, ctx.limits.max_read_bytes).map_err(ToolOutput::error)
}

/// The text of [`read_decoded`]; an error is the model's text.
pub(crate) fn read_text(ctx: &ToolContext, abs: &Path, path: &str) -> Result<String, String> {
    read_decoded(ctx, abs, path)
        .map(|(decoded, _)| decoded.text)
        .map_err(|failed| failed.text)
}

/// [`read_decoded`] of a file that was there a moment ago (`before`).
fn decode_file(
    before: &fs::Metadata,
    abs: &Path,
    path: &str,
    max: u64,
) -> Result<(Decoded, fs::Metadata), String> {
    check_readable(before, path, max)?;
    let (bytes, meta) = read_bytes(abs, path, max, model_text::too_large)?;
    let decoded = decode(&bytes).map_err(|Binary| model_text::binary(path))?;
    Ok((decoded, meta))
}

/// The bytes of the regular file `abs`, at most `max`; `too_large` words the refusal (the path,
/// the size, the limit).
pub(super) fn read_bytes(
    abs: &Path,
    path: &str,
    max: u64,
    too_large: fn(&str, u64, u64) -> String,
) -> Result<(Vec<u8>, fs::Metadata), String> {
    let mut file = fs::File::open(abs).map_err(|e| model_text::io_failed(path, &e))?;
    let meta = file
        .metadata()
        .map_err(|e| model_text::io_failed(path, &e))?;
    // The path may have been swapped since it was looked at.
    check_readable(&meta, path, u64::MAX)?;
    if meta.len() > max {
        return Err(too_large(path, meta.len(), max));
    }
    let mut bytes = Vec::new();
    file.by_ref()
        .take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| model_text::io_failed(path, &e))?;
    if bytes.len() as u64 > max {
        return Err(too_large(path, bytes.len() as u64, max));
    }
    Ok((bytes, meta))
}

/// The text of `abs` like [`read_decoded`], but at most the first `head` bytes of it (cut at
/// the last whole line; a UTF-16 head at a whole code unit). `complete` tells whether the whole
/// file was read.
pub(crate) fn read_head(abs: &Path, path: &str, head: u64) -> Result<(String, bool), String> {
    let before = fs::metadata(abs).map_err(|e| match e.kind() {
        ErrorKind::NotFound => model_text::not_found(path),
        _ => model_text::io_failed(path, &e),
    })?;
    check_readable(&before, path, u64::MAX)?;
    let mut file = fs::File::open(abs).map_err(|e| model_text::io_failed(path, &e))?;
    let meta = file
        .metadata()
        .map_err(|e| model_text::io_failed(path, &e))?;
    check_readable(&meta, path, u64::MAX)?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(head.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| model_text::io_failed(path, &e))?;
    let complete = bytes.len() as u64 <= head;
    if !complete {
        bytes.truncate(usize::try_from(head).unwrap_or(usize::MAX));
        let utf16 = bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]);
        if utf16 {
            bytes.truncate(bytes.len() & !1);
        } else if let Some(last) = bytes.iter().rposition(|&b| b == b'\n') {
            bytes.truncate(last + 1);
        }
    }
    let decoded = decode(&bytes).map_err(|Binary| model_text::binary(path))?;
    Ok((decoded.text, complete))
}

/// A regular file within the size limit (directories, FIFOs, devices and sockets are refused).
fn check_readable(meta: &fs::Metadata, path: &str, max: u64) -> Result<(), String> {
    if meta.is_dir() {
        return Err(model_text::is_a_dir(path));
    }
    if !meta.is_file() {
        return Err(model_text::not_regular(path));
    }
    if meta.len() > max {
        return Err(model_text::too_large(path, meta.len(), max));
    }
    Ok(())
}

/// `list_dir(path)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ListDir;

#[async_trait]
impl Tool for ListDir {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "list_dir".into(),
            description: model_text::LIST_DIR_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                },
                "required": ["path"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn paths(&self, args: &Value, _ctx: &ToolContext) -> Vec<PathAccess> {
        read_access(args, None)
    }

    fn summary(&self, args: &Value, ctx: &ToolContext) -> String {
        summary_of(args, ctx, None)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let path = match args::req_nonempty(&args, "path") {
            Ok(p) => p,
            Err(e) => return ToolOutput::error(e),
        };
        let ctx = ctx.clone();
        blocking(move || match list_dir(&ctx, &path) {
            Ok(text) => ToolOutput::ok(text),
            Err(failed) => failed,
        })
        .await
    }
}

fn list_dir(ctx: &ToolContext, path: &str) -> Result<String, ToolOutput> {
    let abs = ctx.resolve(Path::new(path));
    let entries = fs::read_dir(&abs).map_err(|e| match e.kind() {
        ErrorKind::NotFound => missing_dir(ctx, path),
        _ if abs.is_file() => ToolOutput::error(model_text::not_a_dir(path)),
        _ => ToolOutput::error(model_text::io_failed(path, &e)),
    })?;
    listing(entries, path).map_err(ToolOutput::error)
}

/// The names of `entries`, sorted, directories with `/`.
fn listing(entries: fs::ReadDir, path: &str) -> Result<String, String> {
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| model_text::io_failed(path, &e))?;
        let mut name = entry.file_name().to_string_lossy().into_owned();
        // Follow symlinks: a link to a directory is listed as a directory.
        let is_dir = fs::metadata(entry.path()).map_or_else(
            |_| entry.file_type().is_ok_and(|t| t.is_dir()),
            |m| m.is_dir(),
        );
        if is_dir {
            name.push('/');
        }
        names.push(name);
    }
    if names.is_empty() {
        return Ok(model_text::EMPTY_DIR.to_owned());
    }
    names.sort();
    let extra = names.len().saturating_sub(MAX_PATHS);
    names.truncate(MAX_PATHS);
    let mut out = names.join("\n");
    if extra > 0 {
        out.push('\n');
        out.push_str(&model_text::more_items(extra));
    }
    Ok(out)
}
