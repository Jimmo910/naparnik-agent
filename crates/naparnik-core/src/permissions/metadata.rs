//! The metadata guard is shared by direct edits, code agents and patch application.
use crate::config::{PROJECT_DIR, PROJECT_SETTINGS};
use crate::names::protected_key;
use std::path::Path;

fn metadata<'a>(parts: impl Iterator<Item = &'a str>, include_git: bool) -> bool {
    let Some((dir, file)) = PROJECT_SETTINGS.split_once('/') else {
        return true;
    };
    let mut in_dir = false;
    for part in parts {
        let name = protected_key(part);
        if name == PROJECT_DIR || (in_dir && name == file) || (include_git && name == ".git") {
            return true;
        }
        in_dir = name == dir;
    }
    // Replacing the directory itself could redirect the settings path.
    in_dir
}

pub(super) fn settings_path(path: &Path) -> bool {
    metadata(path.iter().map(|s| s.to_str().unwrap_or("")), false)
}

pub(super) fn is_meta_path(rest: &[String]) -> bool {
    metadata(rest.iter().map(String::as_str), true)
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
