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
    format!("{open}{name}\">\n{text}{close}")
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

/// `message` with `label` of its name in place of every [`attached_file`]. A file may hold the marks
/// itself: a mark that opens one inside it is taken for another file.
pub fn label_files(message: &str, label: impl Fn(&str) -> String) -> String {
    let mut parts = message.split(model_text::FILE_OPEN);
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let Some((name, rest)) = part.split_once("\">\n") else {
            // Not ours: the words of the user.
            out.push_str(model_text::FILE_OPEN);
            out.push_str(part);
            continue;
        };
        out.push_str(&label(name));
        let after = rest.rsplit_once(model_text::FILE_CLOSE);
        out.push_str(after.map_or("", |(_, after)| after));
    }
    out
}

/// The message without what [`schema_task`] put after the task.
fn without_schema(message: &str) -> &str {
    message
        .rsplit_once(model_text::SCHEMA_MARK)
        .map_or(message, |(task, _)| task)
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
/// server's prompt have none of the user's, and the schema of a task is not theirs either. The other commands send the
/// user's words inside their text.
pub(crate) fn own_words(message: &str) -> &str {
    let task = without_schema(message);
    match task.split_once(model_text::COMMAND_MARK) {
        Some((typed, _)) if typed == text::REPAIR_LINE || name_of(typed).is_some() => "",
        Some((typed, _)) if is_server_prompt(typed) => "",
        Some((typed, sent)) if typed.starts_with('/') => own_words(sent),
        _ => task,
    }
}

/// A turn that must not change files.
pub(crate) fn only_reads(message: &str) -> bool {
    name(message) == Some("/review")
}

#[cfg(test)]
mod tests;
