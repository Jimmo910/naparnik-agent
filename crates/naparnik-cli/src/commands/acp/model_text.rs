//! Texts for the model (English).

/// A file the editor sent with the prompt whose contents are not passed on.
pub(super) fn closed(name: &str) -> String {
    naparnik_core::attached_file(
        name,
        "This file is closed (secret): its contents were not sent.",
    )
}
