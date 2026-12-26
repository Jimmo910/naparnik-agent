//! The messages in which the program sends a text of its own for a command: the line the user
//! typed, a mark and that text ([`request`]). Recaps, lists and exports show the typed line only
//! ([`shown`]): `/init`, `/review`, `/commit` (a fixed instruction,
//! [`crate::slash::Command::Prompt`]), `/research`, `/agents run`, `/goal`, a self-paced `/loop`
//! and the commands and skills of `.workmate`. A `/review` turn changes no files
//! ([`only_reads`]). The same marks keep what `exec --output-schema` adds out of what the user is
//! shown ([`schema_task`], [`repair_request`]).

use crate::workmate::Invocation;
use crate::{model_text, text};

const NAMES: [&str; 3] = ["/init", "/review", "/commit"];

/// Between the name of an [`attached_file`] and its text.
const NAME_END: &str = "\">\n";

/// The message of the command `name` (without the slash) with the argument `arg`.
pub(crate) fn message(name: &str, arg: &str) -> String {
    let instruction = match name {
        "init" => model_text::INIT_COMMAND,
        "review" => model_text::REVIEW_COMMAND,
        _ => model_text::COMMIT_COMMAND,
    };
    let typed = format!("/{name} {arg}");
    let instruction = format!("{instruction}\n{}", model_text::COMMAND_LANGUAGE);
    request(typed.trim_end(), &instruction)
}

/// The message of a command for which the program sends `text` of its own: `typed` is the line of
/// the user, which starts with `/`.
pub(crate) fn request(typed: &str, text: &str) -> String {
    format!("{typed}{}{text}", model_text::COMMAND_MARK)
}

impl Invocation {
    /// The user's message of this `/name args`; `body` is what it expands to.
    pub fn message(&self, body: &str) -> String {
        request(format!("/{} {}", self.name, self.args).trim_end(), body)
    }
}

/// The task of `exec --output-schema` followed by the program's `request` for the form of the
/// answer. Recaps, lists and the detection of the reply language take the task alone.
pub fn schema_task(task: &str, request: &str) -> String {
    format!("{task}{}{request}", model_text::SCHEMA_MARK)
}

/// A `request` of the program itself to repair such an answer. It is journaled as a message, so
/// recaps and lists show a line of the program in its place.
pub fn repair_request(request: &str) -> String {
    format!("{}{}{request}", text::REPAIR_LINE, model_text::COMMAND_MARK)
}

/// The contents of a file that a front end puts into the user's message (an editor does it).
pub fn attached_file(name: &str, text: &str) -> String {
    let (open, close) = (model_text::FILE_OPEN, model_text::FILE_CLOSE);
    format!("{open}{name}{NAME_END}{text}{close}")
}

/// The words of `message` the user typed: without what the program or a server sends for a command,
/// and without the attached files. What stands between two files is left out with them: a file may
/// hold the marks itself.
pub(crate) fn typed_words(message: &str) -> String {
    let own = message.split(model_text::COMMAND_MARK).next();
    let own = without_schema(own.unwrap_or_default());
    let Some((before, rest)) = own.split_once(model_text::FILE_OPEN) else {
        return own.to_owned();
    };
    let after = rest.rsplit_once(model_text::FILE_CLOSE);
    format!("{before}\n{}", after.map_or("", |(_, after)| after))
}

/// A past message of the user as it is shown: an attached file by its name, not by its text.
pub fn named_files(message: &str) -> String {
    label_files(message, crate::session::text::attachment)
}

/// `message` with `label` of its name in place of every [`attached_file`]; the rest stays as it is.
///
/// The text of a file is not escaped and may hold the marks itself, so a file ends at the last
/// closing mark before the next one. A closing and then an opening mark inside a file cannot be told
/// from two files: what stands between them is shown.
fn label_files(message: &str, label: impl Fn(&str) -> String) -> String {
    let files = files_in(message);
    let words = files.first().map_or(message.len(), |file| file.start);
    let mut out = message.get(..words).unwrap_or_default().to_owned();
    let ends = files.iter().skip(1).map(|file| file.start);
    for (file, end) in files.iter().zip(ends.chain([message.len()])) {
        out.push_str(&label(file.name));
        let whole = message.get(file.start..end).unwrap_or_default();
        let after = whole.rsplit_once(model_text::FILE_CLOSE);
        out.push_str(after.map_or("", |(_, after)| after));
    }
    out
}

/// An [`attached_file`] found in a message.
struct Attached<'a> {
    /// Where its opening mark begins.
    start: usize,
    name: &'a str,
    /// Where the first closing mark after its name ends.
    closed: usize,
}

/// The attached files of `message`: a mark before the closing mark of a file is a part of its text.
fn files_in(message: &str) -> Vec<Attached<'_>> {
    let mut files: Vec<Attached<'_>> = Vec::new();
    for (start, _) in message.match_indices(model_text::FILE_OPEN) {
        if files.last().is_none_or(|file| file.closed <= start) {
            files.extend(file_at(message, start));
        }
    }
    files
}

/// The file whose opening mark is at `start`; `None` for words the program did not write: a mark
/// without the end of a name in it, or with no closing mark after it.
fn file_at(message: &str, start: usize) -> Option<Attached<'_>> {
    let rest = message.get(start..)?.strip_prefix(model_text::FILE_OPEN)?;
    let own = rest.split(model_text::FILE_OPEN).next()?;
    let (name, _) = own.split_once(NAME_END)?;
    let text = start + model_text::FILE_OPEN.len() + name.len() + NAME_END.len();
    let close = message.get(text..)?.find(model_text::FILE_CLOSE)?;
    Some(Attached {
        start,
        name,
        closed: text + close + model_text::FILE_CLOSE.len(),
    })
}

/// The message without what [`schema_task`] put after the task. A mark with the closing mark of a
/// file after it is a part of that file's text.
fn without_schema(message: &str) -> &str {
    let outside_files = |at: &usize| {
        let rest = message.get(*at..).unwrap_or_default();
        !rest.contains(model_text::FILE_CLOSE)
    };
    let mark = message.rfind(model_text::SCHEMA_MARK).filter(outside_files);
    mark.and_then(|at| message.get(..at)).unwrap_or(message)
}

/// The line shown for a command's or a repair's message; `None` for any other text.
fn typed(message: &str) -> Option<&str> {
    let (typed, _) = message.split_once(model_text::COMMAND_MARK)?;
    (typed == text::REPAIR_LINE || typed.starts_with('/')).then_some(typed)
}

fn name_of(line: &str) -> Option<&'static str> {
    let word = line.split_whitespace().next()?;
    NAMES.into_iter().find(|name| *name == word)
}

/// `/server:prompt args`: the text sent for it is the server's.
fn is_server_prompt(line: &str) -> bool {
    let word = line.split_whitespace().next();
    word.is_some_and(|word| word.starts_with('/') && word.contains(':'))
}

/// The command of a command's message (`/review`).
pub(crate) fn name(message: &str) -> Option<&'static str> {
    typed(message).and_then(name_of)
}

/// What the user sees of a sent message.
pub fn shown(message: &str) -> &str {
    let task = without_schema(message);
    typed(task).unwrap_or(task)
}

/// The words the reply language is told by: the message of an instruction, of a repair and of a
/// server's prompt have none of the user's, and the schema of a task is not theirs either.
/// A plain goal or loop has the task in the typed line. A loop running a command has a second
/// marked request, whose expansion still supplies the language.
pub(crate) fn own_words(message: &str) -> &str {
    let task = without_schema(message);
    match task.split_once(model_text::COMMAND_MARK) {
        Some((typed, _)) if typed == text::REPAIR_LINE || name_of(typed).is_some() => "",
        Some((typed, _)) if is_server_prompt(typed) => "",
        Some((typed, sent)) if typed.starts_with('/') => {
            run_task(typed, sent).unwrap_or_else(|| own_words(sent))
        }
        _ => task,
    }
}

fn run_task<'a>(typed: &'a str, sent: &str) -> Option<&'a str> {
    typed.strip_prefix("/goal ").or_else(|| {
        typed
            .strip_prefix("/loop ")
            .filter(|_| !sent.starts_with('/'))
    })
}

/// A turn that must not change files.
pub(crate) fn only_reads(message: &str) -> bool {
    name(message) == Some("/review")
}

#[cfg(test)]
mod tests;
