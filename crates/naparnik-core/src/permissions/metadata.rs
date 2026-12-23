//! The metadata guard is shared by direct edits, code agents and patch application.
use super::os_name;
use crate::config::{PROJECT_DIR, PROJECT_SETTINGS};
use std::path::Path;

fn settings<'a>(parts: impl Iterator<Item = &'a str>, windows: bool) -> bool {
    let Some((dir, file)) = PROJECT_SETTINGS.split_once('/') else {
        return true;
    };
    let mut in_dir = false;
    for part in parts {
        let name = os_name(part, windows);
        if name.eq_ignore_ascii_case(PROJECT_DIR) || (in_dir && name.eq_ignore_ascii_case(file)) {
            return true;
        }
        in_dir = name.eq_ignore_ascii_case(dir);
    }
    // Replacing the directory itself could redirect the settings path.
    in_dir
}

pub(super) fn settings_path(path: &Path) -> bool {
    settings(path.iter().map(|s| s.to_str().unwrap_or("")), cfg!(windows))
}

pub(super) fn is_meta_path(rest: &[String], windows: bool) -> bool {
    settings(rest.iter().map(String::as_str), windows)
        || rest
            .iter()
            .any(|s| os_name(s, windows).eq_ignore_ascii_case(".git"))
}

pub(super) fn prompt<'a>(
    previous: Option<&'a Path>,
    path: &'a Path,
    cwd: &Path,
    skip: bool,
) -> Option<&'a Path> {
    if !skip || settings_path(path) || settings_path(&super::resolve_path(path, cwd)) {
        Some(path)
    } else {
        previous
    }
}
