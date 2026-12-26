//! Texts of this crate's tools that go to the model (English): tool and parameter descriptions,
//! results, errors and hints. What the user sees (activity lines, warnings, summaries) is in
//! `text.rs` (Russian). `scripts/selfcheck.sh` keeps Cyrillic letters out of this file, except
//! the 1C terms listed for it in `scripts/allowlist.txt` (metadata kinds and BSL keywords).

// ---- Hooks: why a `before_tool` hook with `on_error = "deny"` refuses a call ------------------

pub(crate) const HOOK_NO_REASON: &str = "no reason given";
pub(crate) const HOOK_FAILED: &str = "the hook could not decide (it failed or was not started), \
     and the user set such a hook to refuse; tell the user, do not work around it";

// ---- File tools: descriptions -------------------------------------------------------------

pub(crate) const READ_FILE_DESC: &str =
    "Reads a text file (lines are numbered, at most 2000 per call) or the text of a PDF by pages.";
pub(crate) const READ_FILE_OFFSET: &str = "First line (PDF: page), 1-based";

pub(crate) const LIST_DIR_DESC: &str = "Lists a directory.";

pub(crate) const GLOB_DESC: &str =
    "Finds files by glob pattern, ignoring case, honouring .gitignore.";

pub(crate) const GREP_DESC: &str =
    "Rust regex, .gitignore, 20 MiB/file, 500 lines. Start broad searches with output_mode=files.";

pub(crate) const EDIT_FILE_DESC: &str = "Replaces exact text in a file read with read_file; \
     old_string must be unique unless replace_all.";
pub(crate) const EDIT_FILE_OLD: &str = "Exact text, without line numbers";

pub(crate) const WRITE_FILE_DESC: &str =
    "Creates or overwrites a file; an existing file must be read with read_file first.";

// ---- File tools: results and errors ---------------------------------------------------------

pub(crate) const NOT_AN_OBJECT: &str = "the arguments must be a JSON object";
pub(crate) const STALE: &str =
    "the file has changed or was not read: read it again, then retry in your next answer";
pub(crate) const EMPTY_FILE: &str = "(the file is empty)";
pub(crate) const EMPTY_DIR: &str = "(the directory is empty)";
pub(crate) const NOTHING_FOUND: &str = "nothing found";
pub(crate) const NO_MATCHES: &str = "no matches found";
pub(crate) const CANCELLED: &str = "interrupted";
pub(crate) const INTERNAL: &str = "internal error of the tool";
pub(crate) const OLD_EMPTY: &str = "old_string must not be empty";
pub(crate) const OLD_EQUALS_NEW: &str = "old_string and new_string are equal: nothing to change";
pub(crate) const NOT_IN_1251: &str =
    "the text has characters that the file's encoding (Windows-1251) does not have";
pub(crate) const NO_CHANGES: &str = "(no changes)";
pub(crate) const NEW_EMPTY: &str = "[new empty file]";
pub(crate) const ADD_BOM: &str = "[+ UTF-8 BOM]";

pub(crate) fn diff_line_cut(count: usize, total: usize, first: bool, hidden: bool) -> String {
    let side = if first { "first" } else { "last" };
    let marker = format!("… [line cut, {side} {count} of {total} characters omitted]");
    if hidden {
        format!("{} {marker}", naparnik_core::display::diff::HIDDEN_IN_CUT)
    } else {
        marker
    }
}

pub(crate) fn edit_too_large(limit: usize) -> String {
    format!("the replacement would exceed the edit_file limit of {limit} MiB of UTF-8 text")
}

pub(crate) fn missing_arg(name: &str) -> String {
    format!("the required parameter {name} is missing")
}

pub(crate) fn not_a_string(name: &str) -> String {
    format!("the parameter {name} must be a string")
}

pub(crate) fn empty_arg(name: &str) -> String {
    format!("the parameter {name} must not be empty")
}

pub(crate) fn not_a_count(name: &str) -> String {
    format!("the parameter {name} must be a non-negative integer")
}

pub(crate) fn not_a_bool(name: &str) -> String {
    format!("the parameter {name} must be true or false")
}

pub(crate) fn not_found(path: &str) -> String {
    format!("file not found: {path}")
}

pub(crate) fn dir_not_found(path: &str) -> String {
    format!("directory not found: {path}")
}

/// Added to "not found" for an absolute path outside the project: where the project is, and what
/// relative paths start from.
pub(crate) fn project_hint(root: &std::path::Path, cwd: &std::path::Path) -> String {
    let start = if root == cwd {
        "it".to_owned()
    } else {
        format!("the current directory {}", cwd.display())
    };
    format!(
        "The project directory is {}: give paths inside it relative to {start}.",
        root.display()
    )
}

pub(crate) fn is_a_dir(path: &str) -> String {
    format!("{path} is a directory; use list_dir to list files")
}

pub(crate) fn not_a_dir(path: &str) -> String {
    format!("{path} is not a directory")
}

pub(crate) fn io_failed(path: &str, err: &std::io::Error) -> String {
    format!("cannot access {path}: {err}")
}

pub(crate) fn secret_file(path: &str) -> String {
    format!("{path}: a file with secrets, its content is not available")
}

pub(crate) fn not_regular(path: &str) -> String {
    format!("{path}: not a regular file (a pipe, a device or a socket); read_file reads only files")
}

pub(crate) fn too_large(path: &str, size: u64, max: u64) -> String {
    format!(
        "{path}: the file is too large ({size} bytes, the read_file limit is {max} bytes). \
         The limit also applies with offset. Use grep for files up to 20 MiB or read a \
         fragment with a command (head, tail, sed -n)"
    )
}

pub(crate) fn decoding_errors(path: &str) -> String {
    format!(
        "{path}: the file was read with decoding errors (some bytes do not fit its encoding and \
         were replaced with \u{fffd}); writing would replace them, so the file was not changed: \
         fix it another way"
    )
}

pub(crate) fn binary(path: &str) -> String {
    format!("binary file: {path}; it cannot be read as text")
}

pub(crate) fn line_cut(total_chars: usize) -> String {
    format!("… [line cut, {total_chars} characters in all]")
}

pub(crate) fn offset_past_end(offset: usize, total: usize) -> String {
    format!("offset {offset} is past the end of the file ({total} lines in the file)")
}

pub(crate) fn read_more(from: usize, to: usize, total: usize) -> String {
    format!(
        "… lines {from}-{to} of {total} shown; to read on, pass offset={}",
        to + 1
    )
}

/// [`read_more`] for an answer that has no room for it.
pub(crate) fn read_on(next: usize) -> String {
    format!("… offset={next}")
}

pub(crate) fn read_timed_out(path: &str, secs: u64) -> String {
    format!("{path}: the file did not open in {secs} s")
}

/// Each line below that stands among the pages of a PDF begins with this, and no line of the
/// document does, nor with something that looks the same.
pub(crate) const PDF_OURS: &str = "---";

pub(crate) const PDF_PAGE_EMPTY: &str = "--- no text on this page";
pub(crate) const PDF_PAGE_TOO_BIG: &str =
    "--- this page is incomplete: a part of it is too big to be read";
pub(crate) const PDF_PAGE_DAMAGED: &str =
    "--- this page is incomplete: a part of it is damaged and could not be read";
pub(crate) const PDF_PAGE_UNREADABLE: &str = "--- this page has text, but it cannot be read: its \
     font does not say which characters it shows";
pub(crate) const PDF_PAGE_PARTLY_UNREADABLE: &str = "--- some text of this page cannot be read and \
     is shown as \u{fffd}: its font does not say which characters it shows";

/// The marker before the text of a page.
pub(crate) fn pdf_page(number: usize, total: usize) -> String {
    format!("--- page {number} of {total} ---")
}

pub(crate) fn pdf_page_cut(total_chars: usize) -> String {
    format!(
        "--- page cut: it has {total_chars} characters, more than an answer may have; the rest of \
         it cannot be asked for"
    )
}

pub(crate) fn pdf_read_more(from: usize, to: usize, total: usize) -> String {
    format!(
        "--- pages {from}-{to} of {total} shown; to read on, pass offset={} (offset and limit \
         count pages in a PDF)",
        to + 1
    )
}

/// [`pdf_page_cut`] and [`pdf_read_more`] for an answer that has no room for them.
pub(crate) const PDF_PAGE_CUT: &str = "--- page cut";

pub(crate) fn pdf_read_on(next: usize) -> String {
    format!("--- next page: offset={next}")
}

pub(crate) fn pdf_offset_past_end(offset: usize, total: usize) -> String {
    format!("offset {offset} is past the end: the PDF has {total} pages, and offset counts pages")
}

/// The pages `from` to `to` of `total` were looked at.
pub(crate) fn pdf_no_text(path: &str, from: usize, to: usize, total: usize) -> String {
    let rest = if to < total {
        format!("; to look at the next pages, pass offset={}", to + 1)
    } else {
        String::new()
    };
    format!(
        "{path}: pages {from}-{to} of {total} hold no text, they are probably scans; text in \
         pictures cannot be recognised{rest}"
    )
}

/// [`pdf_no_text`] for an answer that has no room for it.
pub(crate) fn pdf_no_text_short(from: usize, to: usize, total: usize) -> String {
    format!("pages {from}-{to} of {total} hold no text")
}

pub(crate) fn pdf_damaged(path: &str) -> String {
    format!("{path}: the PDF is damaged and cannot be read")
}

/// The first line of an answer with the source of a file. The lines of the file have their numbers,
/// this one has none.
pub(crate) const PDF_AS_TEXT: &str = "… this looks like a cut or damaged PDF: its pages cannot be \
     read, so the file is shown as text; offset and limit count lines";
/// [`PDF_AS_TEXT`] for an answer that has no room for it.
pub(crate) const PDF_AS_TEXT_SHORT: &str = "… cut or damaged PDF, shown as text";

pub(crate) fn pdf_encrypted(path: &str) -> String {
    format!(
        "{path}: the PDF is encrypted and does not open without a password; ask the user for a \
         copy without one"
    )
}

pub(crate) fn pdf_too_large(path: &str, size: u64, max: u64) -> String {
    format!(
        "{path}: the PDF is too large ({size} bytes, the limit is {max} bytes); reading in parts \
         is not available for it: ask the user for the pages needed as a separate file"
    )
}

pub(crate) fn pdf_unpacks_too_big(path: &str) -> String {
    format!("{path}: the PDF unpacks to more than is read, it was not opened")
}

pub(crate) fn pdf_timed_out(path: &str, secs: u64) -> String {
    format!(
        "{path}: the PDF was not read in {secs} s, the reading was stopped; a smaller limit \
         (pages) may help"
    )
}

pub(crate) fn more_items(n: usize) -> String {
    format!("… {n} more")
}

// What `offset` of `grep` counts.
pub(crate) const GREP_MATCHES: &str = "matches";
pub(crate) const GREP_FILES: &str = "files";
pub(crate) const GREP_RESTART: &str = "Cannot resume here. Please repeat the search without cursor \
    or offset. If a file keeps changing, narrow path or glob.";
pub(crate) const GREP_CONTINUED: &str =
    "Continuation only. If files changed, repeat the search from the start.";
pub(crate) const BAD_OUTPUT_MODE: &str = "output_mode must be content, files or count";

pub(crate) fn grep_too_large(path: &str) -> String {
    format!("{path} is too large to search. The grep limit is 20 MiB per file.")
}

pub(crate) fn grep_skipped(large: usize, unreadable: usize, names: &[String]) -> String {
    let reason = match (large, unreadable) {
        (0, 0) => return String::new(),
        (_, 0) => format!("{large} over 20 MiB"),
        (0, _) => format!("{unreadable} unreadable"),
        _ => format!("{large} over 20 MiB, {unreadable} unreadable"),
    };
    let more = if large + unreadable > names.len() {
        ", …"
    } else {
        ""
    };
    format!("skipped {reason} ({}{more})", names.join(", "))
}

pub(crate) fn grep_more(n: Option<usize>, unit: &str, next: usize, cursor: Option<&str>) -> String {
    let count = n.map_or_else(String::new, |n| format!("{n} "));
    let how = cursor.map_or_else(
        || "to read on,".to_owned(),
        |c| format!("use cursor={c} and"),
    );
    format!("… {count}more {unit}; {how} pass offset={next}")
}

pub(crate) fn grep_past_end(offset: usize, total: usize, unit: &str) -> String {
    format!("offset {offset} is past the end ({total} {unit} in all)")
}

pub(crate) fn grep_total(matches: usize, files: usize) -> String {
    format!("total: {matches} matching lines in {files} files")
}

pub(crate) fn bad_glob(err: &dyn std::fmt::Display) -> String {
    format!("invalid glob pattern: {err}")
}

pub(crate) fn bad_regex(err: &dyn std::fmt::Display) -> String {
    format!("invalid regular expression: {err}")
}

pub(crate) fn bad_path(path: &str) -> String {
    format!("invalid file path: {path}")
}

pub(crate) fn not_found_for_edit(path: &str) -> String {
    format!("file not found: {path}; a new file is created with write_file")
}

pub(crate) fn old_not_found(path: &str) -> String {
    format!("old_string was not found in the file {path}")
}

pub(crate) fn closest_fragment(from: usize, to: usize, fragment: &str) -> String {
    format!(
        "The most similar fragment of the file (lines {from}-{to}):\n{fragment}\nCopy the text \
         exactly, with the same indentation and without line numbers."
    )
}

pub(crate) fn many_matches(count: usize) -> String {
    format!(
        "old_string occurs {count} times in the file; add surrounding lines to make the fragment \
         unique, or pass replace_all=true"
    )
}

pub(crate) fn edited(path: &str, count: usize) -> String {
    format!("file changed: {path} (replacements: {count})")
}

pub(crate) fn created(path: &str) -> String {
    format!("file created: {path}")
}

pub(crate) fn rewritten(path: &str) -> String {
    format!("file overwritten: {path}")
}

pub(crate) fn write_failed(path: &str, err: &std::io::Error) -> String {
    format!("cannot write {path}: {err}")
}

pub(crate) fn diff_cut(n: usize) -> String {
    format!("… {n} more diff lines")
}

// ---- Checks after edits -----------------------------------------------------------------------

/// The separator before the output of one check in the result of `edit_file` / `write_file`.
pub(crate) fn check_header(command: &str) -> String {
    format!("\n\n--- check after the edit: {command} ---\n")
}

pub(crate) const CHECK_SPAWN_FAILED: &str = "exit code: none - the check could not be started";

/// First line when a check's timeout fired.
pub(crate) fn check_timed_out_line(secs: u64) -> String {
    format!(
        "exit code: none - the check did not finish in {secs} s and was stopped by the timeout, \
         the processes were killed; output before the stop:"
    )
}

/// Interrupted before the sandbox was ready for the command.
pub(crate) const SANDBOX_CUT_SHORT: &str =
    "the command was not run: it was interrupted while the sandbox was being prepared";

pub(crate) const SANDBOX_BROKE: &str =
    "the command was not run: an internal error while the sandbox was being prepared";

pub(crate) const CHECK_CANCELLED_LINE: &str =
    "exit code: none - the check was interrupted by the user, the processes were killed";

// ---- 1C tools -----------------------------------------------------------------------------

pub(crate) const BSL_OUTLINE_DESC: &str = "Outline of a 1C .bsl module: each procedure and \
     function with its line range, Export, directives, annotations and #Region. Cheaper than \
     reading a large module.";

pub(crate) const METADATA_LIST_DESC: &str = "Lists the 1C metadata objects of every \
     configuration, extension and external data processor as Kind.Name \"synonym\"; at most 200 \
     lines, narrow with kind and pattern.";
pub(crate) const METADATA_LIST_KIND: &str =
    "Russian or English: Справочник/Catalog, Документ/Document, ОбщийМодуль/CommonModule, ...";
pub(crate) const METADATA_LIST_PATTERN: &str = "Name or synonym substring, case-insensitive";

pub(crate) const METADATA_OBJECT_DESC: &str = "Structure of a 1C metadata object in each \
     configuration or extension that has it: attributes with types, tabular sections, \
     dimensions, resources, forms, commands, templates, module paths; posting and register \
     records, common module contexts, handlers, register periodicity and write mode (defaults \
     omitted).";
pub(crate) const METADATA_OBJECT_NAME: &str = "Kind.Name, e.g. Справочник.Номенклатура";

pub(crate) const OUTLINE_EMPTY: &str = "(no procedures or functions)";
/// BSL keywords as the module spells them (the outline mirrors the declarations).
pub(crate) const OUTLINE_PROCEDURE: &str = "Процедура";
pub(crate) const OUTLINE_FUNCTION: &str = "Функция";
pub(crate) const OUTLINE_ASYNC: &str = "Асинх";
pub(crate) const OUTLINE_EXPORT: &str = "Экспорт";
pub(crate) const OUTLINE_REGION: &str = "region: ";
pub(crate) const ONEC_NO_OBJECT: &str = "the file has no metadata object description";
pub(crate) const ONEC_XML_CUT: &str =
    "the document is empty or cut off (not all elements are closed)";
pub(crate) const ADOPTED: &str = "[adopted into the extension]";
pub(crate) const OBJECT_SUPPORT: &str = "Vendor support: ";
pub(crate) const OBJECT_COMMENT: &str = "Comment: ";
pub(crate) const MODULES_HEADER: &str = "Modules:";
pub(crate) const MODULE_OBJECT: &str = "object module";
pub(crate) const MODULE_MANAGER: &str = "manager module";
pub(crate) const MODULE_RECORD_SET: &str = "record set module";
pub(crate) const MODULE_VALUE_MANAGER: &str = "value manager module";
pub(crate) const MODULE_COMMAND: &str = "command module";
pub(crate) const MODULE_COMMON: &str = "module";
pub(crate) const MODULE_FORM: &str = "form module";

pub(crate) fn outline_header(path: &str, lines: usize, methods: usize) -> String {
    format!("{path}: {lines} lines, {methods} procedures and functions")
}

pub(crate) fn outline_unclosed(last_line: usize) -> String {
    format!("{last_line} (not closed: no EndProcedure/EndFunction)")
}

pub(crate) fn outline_cut(shown: usize, total: usize, next_line: usize) -> String {
    format!(
        "… {shown} of {total} shown; the outline was cut at the result size limit. The other \
         methods start at line {next_line}: read them with read_file (offset={next_line}) or find \
         the method by name with grep"
    )
}

pub(crate) fn unknown_kind(kind: &str) -> String {
    format!(
        "unknown metadata object kind: {kind}. Examples: Справочник (Catalog), Документ \
         (Document), ОбщийМодуль (CommonModule), РегистрСведений (InformationRegister), Enum, \
         DataProcessor, Report (Russian names work too)"
    )
}

pub(crate) fn bad_object_name(name: &str) -> String {
    format!(
        "the object name must be Kind.Name, e.g. Справочник.Номенклатура (got: {name}); the list \
         of objects: metadata_list"
    )
}

pub(crate) fn object_not_found(kind: &str, name: &str) -> String {
    format!(
        "object {kind}.{name} was not found in any configuration of the project; check the name with metadata_list"
    )
}

pub(crate) fn onec_outside(path: &str) -> String {
    format!("{path}: the link leads outside the project, the file is not read")
}

pub(crate) fn bad_xml(path: &str, err: &dyn std::fmt::Display) -> String {
    format!("{path}: XML parse error: {err}")
}

pub(crate) fn list_root_header(root: &str) -> String {
    format!("{root}:")
}

pub(crate) fn list_more(rest: usize) -> String {
    format!("… and {rest} more (200 shown; narrow kind or pattern)")
}

pub(crate) fn object_source(root: &str, file: &str) -> String {
    format!("Where: {root}; file {file}")
}

pub(crate) fn category_header(category: crate::onec::metadata::Category, count: usize) -> String {
    use crate::onec::metadata::Category;
    let what = match category {
        Category::Attribute => "Attributes",
        Category::Dimension => "Dimensions",
        Category::Resource => "Resources",
        Category::AddressingAttribute => "Addressing attributes",
        Category::TabularSection => "Tabular sections",
        Category::EnumValue => "Values",
        Category::Form => "Forms",
        Category::Command => "Commands",
        Category::Template => "Templates",
    };
    format!("{what} ({count}):")
}

// ---- /loop: loop_next and loop_stop ----------------------------------------------------------

pub(crate) const LOOP_NEXT_DESC: &str =
    "Self-paced /loop only: run the task again in delay_seconds (60-3600).";
pub(crate) const LOOP_STOP_DESC: &str = "Self-paced /loop only: end the loop.";
pub(crate) const LOOP_NOT_IN_RUN: &str =
    "no /loop run without an interval is going on: the call changes nothing";
pub(crate) const LOOP_BAD_DELAY: &str = "delay_seconds must be a whole number of seconds";
pub(crate) const LOOP_STOPPED: &str = "The loop will stop after this turn.";

pub(crate) const GOAL_CHECK_DESC: &str =
    "/goal only: report whether the condition of the goal is met now.";
pub(crate) const GOAL_NOT_IN_RUN: &str =
    "this turn is not a turn of the goal: the call changes nothing";
pub(crate) const GOAL_BAD_MET: &str = "met must be true or false: nothing was recorded";
pub(crate) const GOAL_MET: &str = "The goal is met: the work ends with this turn.";
pub(crate) const GOAL_NOT_MET: &str = "Noted: the next turn starts after this one.";

/// The result of `loop_next`: the wait that was used, and the asked one if it was clamped.
pub(crate) fn loop_next_ok(used: u64, asked: u64) -> String {
    if used == asked {
        format!("Next run in {used} s.")
    } else {
        format!("Next run in {used} s ({asked} s asked; 60 to 3600 allowed).")
    }
}
