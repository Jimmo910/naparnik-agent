//! What the model reads about the view of a command.

/// The line after a failed command that named `path`, which commands do not see; `open`: what the user would add to the setting.
pub(in crate::sandbox) fn hidden_path(path: &str, open: &str) -> String {
    format!(
        "[sandbox] {path} exists, but commands in the sandbox do not see it. If the task needs it, \
         tell the user: readable = [\"{open}\"] in [sandbox] of the user settings opens it for \
         reading after a restart of naparnik."
    )
}

/// The refusal where bwrap does not start with the narrow view.
pub(in crate::sandbox) const VIEW_FAILS: &str = "bwrap does not start on this computer when \
    commands see only a part of the file system. The user can show all of it (`readable = [\"/\"]` in \
    [sandbox] of the user settings) or switch the sandbox off (`mode = \"off\"`)";
