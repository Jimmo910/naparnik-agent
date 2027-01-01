//! `edit_file` and `write_file`: read-before-write, encoding-preserving, atomic replacement.

mod create;
mod diff;
mod replace;

use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use naparnik_core::protocol::Risk;
use naparnik_core::tool::{
    LineEnding, PathAccess, ReadRecord, TextEncoding, Tool, ToolContext, ToolOutput, ToolSpec,
};
use serde_json::{Value, json};
use similar::TextDiff;

use super::encoding::{Decoded, Unmappable, decode, encode, restore_line_endings, to_lf};
use super::{args, blocking, missing_for_edit, split_lines, summary_of, write_access};
use crate::model_text;
use diff::{new_file_diff, unified_diff, write_diff};

/// Most lines of the closest fragment shown when `old_string` is not found.
const MAX_FRAGMENT_LINES: usize = 20;
/// Work budget (characters compared) for the closest-fragment search.
const FRAGMENT_BUDGET: usize = 20_000_000;
/// Limit on the replacement result in UTF-8, allowing for expansion from Windows-1251.
const MAX_EDIT_MIB: usize = 32;

/// The tracker entry for `canonical`, if the file is unchanged since it was read.
fn fresh_record(
    ctx: &ToolContext,
    canonical: &Path,
    meta: &fs::Metadata,
) -> Result<ReadRecord, String> {
    match ctx.read_tracker.get(canonical) {
        Some(rec) if rec.len == meta.len() && rec.mtime == meta.modified().ok() => Ok(rec),
        _ => Err(model_text::STALE.to_owned()),
    }
}

/// Replace by rename or publish a new file without clobbering another writer.
/// `planned` is the file from the read, or `None` for a new file.
/// `false` means the existing file no longer matches the plan.
fn atomic_write(
    ctx: &ToolContext,
    target: &Path,
    bytes: &[u8],
    planned: Option<&Existing>,
) -> std::io::Result<bool> {
    let dir = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let mut builder = tempfile::Builder::new();
    builder.prefix(".naparnik-").suffix(".tmp");
    // Until the old mode is set, the copy of an old file stays private (0600).
    let mut tmp = if planned.is_none() {
        temporary_for_a_new_file(&builder, dir)?
    } else {
        builder.tempfile_in(dir)?
    };
    // No fsync: a rename alone publishes the complete file on systems supporting it.
    tmp.write_all(bytes)?;
    let Some(old) = planned else {
        return create::persist(tmp, target, bytes);
    };
    let lock = replace::lock(&ctx.sandbox.policy().data_dir, target);
    replace::persist(tmp, old, lock)
}

/// The temporary file of a file that does not exist yet, opened the way any program creates a
/// file: the system takes the process umask away from the mode `OpenOptions` asks for, so the new
/// file gets the mode of any new file (a later `chmod` would ignore the umask).
#[cfg(unix)]
fn temporary_for_a_new_file(
    builder: &tempfile::Builder<'_, '_>,
    dir: &Path,
) -> std::io::Result<tempfile::NamedTempFile> {
    builder.make_in(dir, |path| {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
    })
}

#[cfg(not(unix))]
fn temporary_for_a_new_file(
    builder: &tempfile::Builder<'_, '_>,
    dir: &Path,
) -> std::io::Result<tempfile::NamedTempFile> {
    builder.tempfile_in(dir)
}

/// The current text of a file about to be changed; refuses a file whose decoding replaced bytes
/// (writing it back would destroy them).
fn decode_for_change(bytes: &[u8], path: &str) -> Result<Decoded, String> {
    let decoded = decode(bytes).map_err(|_| model_text::binary(path))?;
    if decoded.had_errors {
        return Err(model_text::decoding_errors(path));
    }
    Ok(decoded)
}

/// The bytes of `new_text` (with `\n`) in the given form. With `old` (the file as it is now) a
/// file with mixed line endings keeps the ending of every untouched line.
fn encode_for(
    new_text: &str,
    form: (TextEncoding, bool, LineEnding),
    old: Option<&Decoded>,
) -> Result<Vec<u8>, String> {
    let (encoding, bom, recorded) = form;
    // A previous edit may have removed all lines with the old majority ending.
    let line_ending = old
        .filter(|file| !file.line_ends.is_empty())
        .map_or(recorded, |file| file.line_ending);
    match old {
        Some(old) if old.mixed_endings() => {
            let raw = restore_line_endings(&old.text, &old.line_ends, new_text, line_ending);
            encode(&raw, encoding, bom, LineEnding::Lf)
        }
        _ => encode(new_text, encoding, bom, line_ending),
    }
    .map_err(|Unmappable| model_text::NOT_IN_1251.to_owned())
}

/// Writes `new_text` (with `\n`) in the given form ([`encode_for`]) and refreshes the tracker.
fn write_and_track(
    ctx: &ToolContext,
    path: &str,
    canonical: &Path,
    new_text: &str,
    form: (TextEncoding, bool, LineEnding),
    planned: Option<&Existing>,
) -> Result<(), String> {
    let bytes = encode_for(new_text, form, planned.map(|file| &file.old))?;
    let saved = atomic_write(ctx, canonical, &bytes, planned)
        .map_err(|e| model_text::write_failed(path, &e))?;
    if !saved {
        return Err(model_text::STALE.to_owned());
    }
    // The sandbox's cached secrets scan no longer describes the project.
    ctx.sandbox.files_changed();
    let meta = fs::metadata(canonical).map_err(|e| model_text::io_failed(path, &e))?;
    ctx.read_tracker
        .record_write(canonical, ReadRecord::new(&meta, &bytes, form));
    Ok(())
}

/// Similarity of two lines, leading and trailing whitespace ignored, in `0.0..=1.0`.
fn line_similarity(a: &str, b: &str) -> f32 {
    let (a, b) = (a.trim(), b.trim());
    if a == b {
        return 1.0;
    }
    TextDiff::from_chars(a, b).ratio()
}

/// The window of file lines most similar to `needle` (at most [`MAX_FRAGMENT_LINES`] lines):
/// the 0-based start line and the lines.
fn closest_fragment<'a>(text: &'a str, needle: &str) -> Option<(usize, Vec<&'a str>)> {
    #[cfg(test)]
    tests::FRAGMENT_SEARCHES.with(|n| n.set(n.get() + 1));
    let lines = split_lines(text);
    let needle = split_lines(needle);
    if lines.is_empty() || needle.is_empty() {
        return None;
    }
    let width = needle.len().min(MAX_FRAGMENT_LINES).min(lines.len());
    let mut best: Option<(usize, f32)> = None;
    let mut budget = FRAGMENT_BUDGET;
    for start in 0..=lines.len() - width {
        let mut score = 0.0;
        for (line, want) in lines[start..start + width].iter().zip(&needle) {
            score += line_similarity(line, want);
            budget = budget.saturating_sub(line.len() + want.len() + 1);
        }
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((start, score));
        }
        if budget == 0 {
            break;
        }
    }
    let (start, score) = best?;
    (score > 0.0).then(|| (start, lines[start..start + width].to_vec()))
}

/// `edit_file(path, old_string, new_string, replace_all?)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct EditFile;

struct EditArgs {
    path: String,
    old: String,
    new: String,
    replace_all: bool,
}

fn edit_args(args: &Value) -> Result<EditArgs, String> {
    let parsed = EditArgs {
        path: args::req_nonempty(args, "path")?,
        old: to_lf(&args::req_str(args, "old_string")?),
        new: to_lf(&args::req_str(args, "new_string")?),
        replace_all: args::opt_bool(args, "replace_all")?.unwrap_or(false),
    };
    if parsed.old.is_empty() {
        return Err(model_text::OLD_EMPTY.to_owned());
    }
    if parsed.old == parsed.new {
        return Err(model_text::OLD_EQUALS_NEW.to_owned());
    }
    Ok(parsed)
}

#[async_trait]
impl Tool for EditFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "edit_file".into(),
            description: model_text::EDIT_FILE_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string", "description": model_text::EDIT_FILE_OLD},
                    "new_string": {"type": "string"},
                    "replace_all": {"type": "boolean"},
                },
                "required": ["path", "old_string", "new_string"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::Edit
    }

    fn paths(&self, args: &Value, _ctx: &ToolContext) -> Vec<PathAccess> {
        write_access(args)
    }

    fn summary(&self, args: &Value, ctx: &ToolContext) -> String {
        summary_of(args, ctx, None)
    }

    fn preview(&self, args: &Value, ctx: &ToolContext) -> Option<String> {
        preview_edit(ctx, &edit_args(args).ok()?)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let args = match edit_args(&args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::error(e),
        };
        let ctx = ctx.clone();
        blocking(move || match edit_file(&ctx, &args) {
            Ok((summary, diff)) => ToolOutput::ok(format!("{summary}\n{diff}")).with_display(diff),
            Err(failed) => failed,
        })
        .await
    }
}

/// An edit checked and computed, not written yet.
struct EditPlan {
    file: Existing,
    new_text: String,
    count: usize,
}

impl Existing {
    /// Apply the requested form to the plan and tell the preview whether the BOM is new.
    fn add_bom(&mut self, requested: bool) -> bool {
        let add = requested && self.record.encoding == TextEncoding::Utf8 && !self.record.bom;
        self.record.bom |= add;
        add
    }

    fn write(&self, ctx: &ToolContext, path: &str, content: &str) -> Result<(), String> {
        write_and_track(ctx, path, &self.canonical, content, self.form(), Some(self))
    }

    fn form(&self) -> (TextEncoding, bool, LineEnding) {
        (
            self.record.encoding,
            self.record.bom,
            self.record.line_ending,
        )
    }
}

/// Everything `edit_file` checks before it writes, and the new text; nothing is changed.
/// `explain`: a missing `old_string` is explained with the closest fragment of the file (for
/// the model; a preview, which only needs to know the edit fails, skips that search).
fn plan_edit(ctx: &ToolContext, args: &EditArgs, explain: bool) -> Result<EditPlan, ToolOutput> {
    let WritePlan::Existing(file) = plan_write(ctx, &args.path).map_err(ToolOutput::error)? else {
        return Err(missing_for_edit(ctx, &args.path));
    };
    plan_replacement(args, explain, *file).map_err(ToolOutput::error)
}

/// Size in bytes before encoding, computed before allocating the replacement or its preview.
fn replacement_size(len: usize, args: &EditArgs, count: usize) -> Option<usize> {
    let kept = len.checked_sub(count.checked_mul(args.old.len())?)?;
    kept.checked_add(count.checked_mul(args.new.len())?)
}

/// [`plan_edit`] of a file that is there.
fn plan_replacement(args: &EditArgs, explain: bool, file: Existing) -> Result<EditPlan, String> {
    let path = args.path.as_str();
    let old_text = file.old.text.as_str();

    let count = old_text.matches(args.old.as_str()).count();
    if count == 0 {
        let mut message = model_text::old_not_found(path);
        if let Some((start, lines)) = explain
            .then(|| closest_fragment(old_text, &args.old))
            .flatten()
        {
            let numbered: Vec<String> = lines
                .iter()
                .enumerate()
                .map(|(i, l)| format!("{}\t{l}", start + i + 1))
                .collect();
            message.push('\n');
            message.push_str(&model_text::closest_fragment(
                start + 1,
                start + lines.len(),
                &numbered.join("\n"),
            ));
        }
        return Err(message);
    }
    if count > 1 && !args.replace_all {
        return Err(model_text::many_matches(count));
    }
    let size = replacement_size(old_text.len(), args, count);
    if size.is_none_or(|n| n > MAX_EDIT_MIB * 1024 * 1024) {
        return Err(model_text::edit_too_large(MAX_EDIT_MIB));
    }
    let new_text = old_text.replace(args.old.as_str(), &args.new);
    Ok(EditPlan {
        file,
        new_text,
        count,
    })
}

fn edit_file(ctx: &ToolContext, args: &EditArgs) -> Result<(String, String), ToolOutput> {
    let path = args.path.as_str();
    let plan = plan_edit(ctx, args, true)?;
    plan.file
        .write(ctx, path, &plan.new_text)
        .map_err(ToolOutput::error)?;
    let name = super::display_path(Path::new(path), ctx);
    Ok((
        model_text::edited(path, plan.count),
        unified_diff(&name, &plan.file.old.text, &plan.new_text),
    ))
}

/// The diff `edit_file` would write, if it would succeed.
fn preview_edit(ctx: &ToolContext, args: &EditArgs) -> Option<String> {
    let plan = plan_edit(ctx, args, false).ok()?;
    encode_for(&plan.new_text, plan.file.form(), Some(&plan.file.old)).ok()?;
    let name = super::display_path(Path::new(&args.path), ctx);
    Some(unified_diff(&name, &plan.file.old.text, &plan.new_text))
}

/// `write_file(path, content)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct WriteFile;

/// The path and the content (with `\n`) of a `write_file` call.
fn write_args(args: &Value) -> Result<(String, String), String> {
    Ok((
        args::req_nonempty(args, "path")?,
        to_lf(&args::req_str(args, "content")?),
    ))
}

#[async_trait]
impl Tool for WriteFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write_file".into(),
            description: model_text::WRITE_FILE_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"},
                },
                "required": ["path", "content"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::Edit
    }

    fn paths(&self, args: &Value, _ctx: &ToolContext) -> Vec<PathAccess> {
        write_access(args)
    }

    fn summary(&self, args: &Value, ctx: &ToolContext) -> String {
        summary_of(args, ctx, None)
    }

    fn preview(&self, args: &Value, ctx: &ToolContext) -> Option<String> {
        let (path, content) = write_args(args).ok()?;
        preview_write(ctx, &path, &content)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let (path, content) = match write_args(&args) {
            Ok(p) => p,
            Err(e) => return ToolOutput::error(e),
        };
        let ctx = ctx.clone();
        blocking(move || match write_file(&ctx, &path, &content) {
            Ok((summary, diff)) => ToolOutput::ok(format!("{summary}\n{diff}")).with_display(diff),
            Err(e) => ToolOutput::error(e),
        })
        .await
    }
}

/// Canonical path of a file that may not exist yet: canonical parent + file name.
fn canonical_new(abs: &Path, path: &str) -> Result<PathBuf, String> {
    let name = abs.file_name().ok_or_else(|| model_text::bad_path(path))?;
    let parent = match abs.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent).map_err(|e| model_text::write_failed(path, &e))?;
    let parent = fs::canonicalize(parent).map_err(|e| model_text::io_failed(path, &e))?;
    Ok(parent.join(name))
}

/// A file read before and unchanged since, for both kinds of edits.
struct Existing {
    canonical: PathBuf,
    meta: fs::Metadata,
    record: ReadRecord,
    old: Decoded,
}

/// What `write_file` found at the path, checked; nothing is changed.
enum WritePlan {
    Existing(Box<Existing>),
    /// No file yet.
    New,
}

fn plan_write(ctx: &ToolContext, path: &str) -> Result<WritePlan, String> {
    let abs = ctx.resolve(Path::new(path));
    match fs::metadata(&abs) {
        Ok(meta) => {
            if meta.is_dir() {
                return Err(model_text::is_a_dir(path));
            }
            let canonical = fs::canonicalize(&abs).map_err(|e| model_text::io_failed(path, &e))?;
            let record = fresh_record(ctx, &canonical, &meta)?;
            let bytes = fs::read(&canonical).map_err(|e| model_text::io_failed(path, &e))?;
            if ReadRecord::digest(&bytes) != record.sha256 {
                return Err(model_text::STALE.to_owned());
            }
            let old = decode_for_change(&bytes, path)?;
            Ok(WritePlan::Existing(Box::new(Existing {
                canonical,
                meta,
                record,
                old,
            })))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(WritePlan::New),
        Err(e) => Err(model_text::io_failed(path, &e)),
    }
}

fn write_file(ctx: &ToolContext, path: &str, content: &str) -> Result<(String, String), String> {
    apply_write(ctx, path, content, plan_write(ctx, path)?)
}

/// A leading U+FEFF specifies the UTF-8 BOM. Other encodings keep their original form.
fn write_content(content: &str) -> (&str, bool) {
    match content.strip_prefix('\u{feff}') {
        Some(text) => (text, true),
        None => (content, false),
    }
}

fn apply_write(
    ctx: &ToolContext,
    path: &str,
    content: &str,
    plan: WritePlan,
) -> Result<(String, String), String> {
    let name = super::display_path(Path::new(path), ctx);
    let (content, bom) = write_content(content);
    match plan {
        WritePlan::Existing(mut file) => {
            let added = file.add_bom(bom);
            file.write(ctx, path, content)?;
            Ok((
                model_text::rewritten(path),
                write_diff(&name, &file.old.text, content, added),
            ))
        }
        WritePlan::New => {
            let abs = ctx.resolve(Path::new(path));
            let canonical = canonical_new(&abs, path)?;
            write_and_track(
                ctx,
                path,
                &canonical,
                content,
                (TextEncoding::Utf8, bom, LineEnding::Lf),
                None,
            )?;
            Ok((
                model_text::created(path),
                new_file_diff(&name, content, bom),
            ))
        }
    }
}

/// The diff `write_file` would write, if it would succeed (a new file: no directory is made).
fn preview_write(ctx: &ToolContext, path: &str, content: &str) -> Option<String> {
    let name = super::display_path(Path::new(path), ctx);
    let (content, bom) = write_content(content);
    let (old, added) = match plan_write(ctx, path).ok()? {
        WritePlan::Existing(mut file) => {
            let added = file.add_bom(bom);
            encode_for(content, file.form(), Some(&file.old)).ok()?;
            (file.old.text, added)
        }
        WritePlan::New => {
            ctx.resolve(Path::new(path)).file_name()?;
            return Some(new_file_diff(&name, content, bom));
        }
    };
    Some(write_diff(&name, &old, content, added))
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Calls of [`closest_fragment`] on this thread.
        pub(super) static FRAGMENT_SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn a_file_created_after_the_write_plan_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let ctx = ToolContext::new(root.clone(), root.clone());
        let plan = plan_write(&ctx, "f.txt").unwrap();
        assert!(matches!(plan, WritePlan::New));
        let path = root.join("f.txt");
        fs::write(&path, "mine").unwrap();
        let error = apply_write(&ctx, "f.txt", "new", plan).unwrap_err();
        assert_eq!(error, model_text::STALE);
        assert_eq!(fs::read_to_string(path).unwrap(), "mine");
    }

    #[test]
    fn competing_replacements_cannot_both_publish_the_same_plan() {
        use naparnik_core::config::SandboxMode;
        use naparnik_core::sandbox::SandboxPolicy;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let data = tempfile::tempdir().unwrap();
        let policy = SandboxPolicy {
            data_dir: data.path().to_owned(),
            ..SandboxPolicy::default()
        };
        let mut ctx = ToolContext::new(root.clone(), root.clone());
        ctx.sandbox = crate::command::command_sandbox(SandboxMode::Off, policy).into();
        write_file(&ctx, "f.txt", "one").unwrap();
        let path = root.join("f.txt");
        let plan = plan_write(&ctx, "f.txt").unwrap();
        let canonical = fs::canonicalize(&path).unwrap();
        let held = replace::lock(data.path(), &canonical).unwrap();
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        // Both tools must respect the same lock even with a different spelling of the path.
        let args =
            edit_args(&json!({"path": "./f.txt", "old_string": "one", "new_string": "edit"}))
                .unwrap();
        plan_edit(&ctx, &args, true).unwrap();
        assert_eq!(edit_file(&ctx, &args).unwrap_err().text, model_text::STALE);
        assert_eq!(fs::read(&path).unwrap(), b"one");
        let result = apply_write(&ctx, "f.txt", "two", plan);
        drop(held);
        assert_eq!(result.unwrap_err(), model_text::STALE);
        assert_eq!(fs::read(&path).unwrap(), b"one");

        let other = plan_write(&ctx, "f.txt").unwrap();
        let modified = path.metadata().unwrap().modified().unwrap();
        // An idle lock file remains usable even after an unclean shutdown.
        let locks = data.path().join("edit-locks");
        let mut entries = fs::read_dir(&locks).unwrap();
        let idle = entries.next().unwrap().unwrap().path();
        assert!(entries.next().is_none());
        #[cfg(unix)]
        let foreign = fs::File::open(&path).unwrap();
        #[cfg(unix)]
        foreign.try_lock().unwrap();
        write_file(&ctx, "f.txt", "two").unwrap();
        assert!(idle.is_file());
        assert_eq!(fs::read_dir(locks).unwrap().count(), 1);
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(modified).unwrap();
        drop(file);
        let result = apply_write(&ctx, "f.txt", "new", other);
        assert_eq!(result.unwrap_err(), model_text::STALE);
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    }

    #[test]
    fn unsupported_locks_still_require_a_current_plan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let ctx = ToolContext::new(root.clone(), root.clone());
        write_file(&ctx, "f.txt", "one").unwrap();
        let WritePlan::Existing(old) = plan_write(&ctx, "f.txt").unwrap() else {
            panic!("missing file");
        };
        let publish = |bytes: &[u8]| {
            let mut tmp = tempfile::NamedTempFile::new_in(&root).unwrap();
            std::io::Write::write_all(&mut tmp, bytes).unwrap();
            let error = fs::TryLockError::Error(ErrorKind::Unsupported.into());
            replace::persist(tmp, &old, Err(error)).unwrap()
        };
        assert!(publish(b"two"));
        assert!(!publish(b"three"));
        assert_eq!(fs::read(root.join("f.txt")).unwrap(), b"two");
    }

    #[test]
    fn an_edit_rechecks_size_and_modification_time_before_replacing() {
        let args =
            edit_args(&json!({"path": "f.txt", "old_string": "one", "new_string": "two"})).unwrap();
        for replacement in ["longer", "own"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_owned();
            let ctx = ToolContext::new(root.clone(), root.clone());
            let path = root.join("f.txt");
            write_file(&ctx, "f.txt", "one").unwrap();
            let plan = plan_edit(&ctx, &args, true).unwrap();
            fs::write(&path, replacement).unwrap();
            let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            let time = if replacement.len() == 3 {
                std::time::UNIX_EPOCH
            } else {
                plan.file.meta.modified().unwrap()
            };
            file.set_modified(time).unwrap();
            drop(file);
            let result = plan.file.write(&ctx, "f.txt", &plan.new_text);
            assert_eq!(result.unwrap_err(), model_text::STALE);
            assert_eq!(fs::read_to_string(&path).unwrap(), replacement);
        }
    }

    #[tokio::test]
    async fn a_preview_of_a_missing_old_string_searches_no_fragment() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let ctx = ToolContext::new(root.clone(), root.clone());
        fs::write(root.join("f.txt"), "one\ntwo\n").unwrap();
        let read = crate::fs::ReadFile
            .run(json!({"path": "f.txt"}), &ctx)
            .await;
        assert_eq!(
            read.status,
            naparnik_core::tool::ToolOutcome::Ok,
            "{}",
            read.text
        );
        let missing = json!({"path": "f.txt", "old_string": "tw0", "new_string": "x"});
        let searches = || FRAGMENT_SEARCHES.with(std::cell::Cell::get);
        let before = searches();
        assert_eq!(EditFile.preview(&missing, &ctx), None);
        assert_eq!(searches(), before, "the preview searched for a fragment");
        // The edit itself still shows the model the closest fragment.
        let out = EditFile.run(missing, &ctx).await;
        assert!(out.text.contains("2\ttwo"), "{}", out.text);
    }

    #[test]
    fn closest_fragment_prefers_the_similar_window() {
        let file = "fn a() {\n    let x = 1;\n}\n\nfn b() {\n    let y = 2;\n    call(y);\n}\n";
        let (start, lines) = closest_fragment(file, "    let y = 3;\n    cal(y);").unwrap();
        assert_eq!(start, 5);
        assert_eq!(lines, ["    let y = 2;", "    call(y);"]);
        // Long needles are cut to MAX_FRAGMENT_LINES lines.
        let big: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let needle: String = (40..70).map(|i| format!("line {i}\n")).collect();
        let (start, lines) = closest_fragment(&big, &needle).unwrap();
        assert_eq!((start, lines.len()), (40, MAX_FRAGMENT_LINES));
        assert!(closest_fragment("", "x").is_none());
    }

    #[test]
    fn preserving_lone_cr_does_not_confuse_it_with_literal_bytes() {
        let diff = unified_diff("f", "x\0r\r\n", "y\0n\r");
        assert!(diff.contains("\n-x\0r\r\n"), "{diff:?}");
        assert!(diff.contains("\n+y\0n\r\n\\ No newline"), "{diff:?}");
    }

    #[test]
    fn a_no_break_space_in_clipped_context_is_not_a_hidden_edit() {
        let context = format!("{}\u{a0}\n", "a".repeat(2500));
        let old = format!("{context}old\n");
        let diff = unified_diff("f", &old, &format!("{context}new\n"));
        assert!(!diff.contains(crate::fs::HIDDEN_IN_CUT), "{diff}");
        let removed = unified_diff("f", &old, "new\n");
        assert!(removed.contains(crate::fs::HIDDEN_IN_CUT), "{removed}");
    }

    #[test]
    fn the_diff_limit_counts_replaced_lines_once_even_across_the_cut() {
        let old = "old\n".repeat(300);
        let new = "new\n".repeat(300);
        let diff = unified_diff("f", &old, &new);
        assert!(
            diff.contains("[changed lines not fully shown: 300]"),
            "{diff}"
        );
        let same = "unchanged\n".repeat(6);
        let old = format!("{}{same}old\n", "gone\n".repeat(200));
        let new = format!("{same}new\n");
        let diff = unified_diff("f", &old, &new);
        assert!(
            diff.contains("[changed lines not fully shown: 4]"),
            "{diff}"
        );
    }

    #[test]
    fn diff_is_capped() {
        use crate::fs::MAX_DIFF_LINES;

        let old: String = (0..500).map(|i| format!("{i}\n")).collect();
        let diff = unified_diff("f", &old, "");
        assert_eq!(diff.lines().count(), MAX_DIFF_LINES + 2);
        assert!(diff.contains("[changed lines not fully shown: 303]"));
        assert!(
            diff.ends_with(&model_text::diff_cut(503 - MAX_DIFF_LINES)),
            "{}",
            &diff[diff.len() - 60..]
        );
        assert_eq!(unified_diff("f", "a\n", "a\n"), model_text::NO_CHANGES);
    }
}
