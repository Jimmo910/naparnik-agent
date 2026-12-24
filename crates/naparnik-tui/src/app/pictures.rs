//! Pictures in the input field: the service does not take them, and the user is told so at once.
//! What reaches the program is an empty paste (the clipboard has no text: some terminals send it
//! for a picture), the path of a file dropped on the window, or `@path` in a message. The text
//! itself is left as it is: a path may be meant as a path.

use super::{App, AppEffect};
use crate::text;

const EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];

impl App {
    /// A paste, and the note about a picture in it when it went to the input field.
    pub(super) fn paste_noted(&mut self, pasted: &str, fx: &mut Vec<AppEffect>) {
        let to_field = !self.dialog_open();
        self.paste(pasted);
        if !to_field {
            return;
        }
        if pasted.is_empty() {
            self.note(text::PASTE_WITHOUT_TEXT, self.theme.warning(), fx);
        } else if is_dropped_picture(pasted) {
            self.note(text::PICTURE_NOT_ACCEPTED, self.theme.warning(), fx);
        }
    }

    /// Sends the message of the field, and says after it that a picture named in it with `@` is
    /// only a path for the model.
    pub(super) fn submit_noted(&mut self, message: String, fx: &mut Vec<AppEffect>) {
        let picture = names_picture(&message);
        self.submit_or_find(message, fx);
        if picture {
            self.note(text::PICTURE_NOT_ACCEPTED, self.theme.warning(), fx);
        }
    }
}

fn is_picture(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(name, extension)| {
        !name.is_empty() && EXTENSIONS.iter().any(|e| extension.eq_ignore_ascii_case(e))
    })
}

/// The whole paste is the full path of a picture, as terminals type a dropped file: bare, in
/// quotes or as a `file://` address.
fn is_dropped_picture(pasted: &str) -> bool {
    let path = pasted.trim().trim_matches(['"', '\'']);
    let drive = path.as_bytes().get(1..3);
    let full = path.starts_with(['/', '~'])
        || path.starts_with("file://")
        || path.starts_with(r"\\")
        || drive.is_some_and(|d| d == br":\" || d == b":/");
    full && !path.contains('\n') && is_picture(path)
}

/// `@path` or `@"path with spaces"` of a picture is in the message (not in a command of the user's
/// own, `!`).
fn names_picture(message: &str) -> bool {
    !message.starts_with('!')
        && message.match_indices('@').any(|(at, _)| {
            let word_start = message[..at].chars().next_back();
            word_start.is_none_or(char::is_whitespace) && is_picture(mentioned(&message[at + 1..]))
        })
}

/// The path at the start of `rest`, the text after an `@`.
fn mentioned(rest: &str) -> &str {
    match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        None => {
            let word = rest.split(char::is_whitespace).next().unwrap_or_default();
            word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')'])
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::Op;

    use super::*;
    use crate::app::{AppInput, AppOptions};

    fn app() -> App {
        App::new(AppOptions {
            width: 100,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        })
    }

    fn paste(app: &mut App, pasted: &str) -> String {
        format!("{:?}", app.handle(AppInput::Paste(pasted.into())))
    }

    #[test]
    fn a_dropped_picture_is_answered_and_its_path_stays() {
        for path in [
            "/home/user/shot.PNG",
            "'/home/user/my shot.jpg' ",
            r"C:\shots\a.bmp",
            "file:///home/user/a.webp",
        ] {
            let mut app = app();
            assert!(paste(&mut app, path).contains("не принимает"), "{path}");
            assert_eq!(app.input.text(), path);
        }
        for text in ["/home/user/a.rs", "see a.png", "a.png", "line\n/x/a.png"] {
            assert_eq!(paste(&mut app(), text), "[]", "{text}");
        }
    }

    #[test]
    fn a_paste_without_text_is_answered() {
        let mut app = app();
        assert!(paste(&mut app, "").contains("нет текста"));
        assert!(app.input.is_empty());
    }

    #[test]
    fn a_message_with_a_picture_goes_with_a_note() {
        for (message, noted) in [
            ("что здесь? @docs/shot.png", true),
            ("@\"my shots/a.jpeg\" что это", true),
            ("сравни с @a.gif, пожалуйста", true),
            ("поправь @src/main.rs", false),
            ("вставь a.png в README", false),
            ("mail@a.png", false),
        ] {
            let mut app = app();
            app.input.set_text(message);
            let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            let fx = app.handle(AppInput::Key(key, Instant::now()));
            let sent = AppEffect::SendOp(Op::UserInput {
                text: message.into(),
            });
            assert!(fx.contains(&sent), "{fx:?}");
            let said = format!("{fx:?}").contains("не принимает");
            assert_eq!(said, noted, "{message}");
        }
    }
}
