//! Texts for the model (English).

/// A file the editor sent with the prompt whose contents are not passed on.
pub(super) fn closed(name: &str) -> String {
    attached(
        name,
        "This file is closed (secret): its contents were not sent.",
    )
}

/// The contents of a file the editor sent with the prompt.
pub(super) fn attached(name: &str, text: &str) -> String {
    format!("\n<attached_file path=\"{name}\">\n{text}\n</attached_file>\n")
}
