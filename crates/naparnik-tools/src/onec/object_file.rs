//! Finding the file that describes a metadata object in a 1C root.

use std::fs;
use std::path::{Path, PathBuf};

use naparnik_core::onec::{DumpFormat, OnecRoot};
use naparnik_core::tool::ToolContext;

use super::kinds::{self, Kind};
use super::{
    FoundObject, display_path, external_kind, is_external, list_root, root_abs, valid_name,
};

/// In EDT a language belongs to the configuration file and has no modules of its own.
pub(super) fn read_language(
    root: &OnecRoot,
    name: &str,
    ctx: &ToolContext,
) -> Result<Option<FoundObject>, String> {
    if !valid_name(name) {
        return Ok(None);
    }
    let folded = kinds::fold(name);
    let found = list_root(root, ctx)?
        .into_iter()
        .filter_map(|item| item.inline)
        .filter(|node| kinds::fold(&node.name) == folded)
        .min_by_key(|node| node.name != name);
    Ok(found.map(|node| FoundObject {
        node: *node,
        modules: Vec::new(),
        file: display_path(&root_abs(ctx, &root.descriptor), ctx),
    }))
}

/// The file describing object `name` of `kind` in `root`, if it exists. Names are matched
/// exactly first, then without regard to letter case. With `real_names` the path carries the
/// names as they are on disk even on a case-insensitive file system (macOS, Windows), where
/// `dir/<name in other case>` exists too: needed where the path is shown; a plain read takes the
/// quicker path without listing the directory.
pub(super) fn object_file(
    root: &OnecRoot,
    kind: Kind,
    name: &str,
    ctx: &ToolContext,
    real_names: bool,
) -> Option<PathBuf> {
    if is_external(root) {
        let own = external_kind(root);
        return (own == kind && kinds::fold(&root.name) == kinds::fold(name))
            .then(|| root_abs(ctx, &root.descriptor));
    }
    if kind.dir.is_empty() || !valid_name(name) {
        return None;
    }
    let dir = root_abs(ctx, &root.source_dir()).join(kind.dir);
    match root.format {
        DumpFormat::Configurator => find_entry(&dir, &format!("{name}.xml"), true, real_names),
        DumpFormat::Edt => {
            let object_dir = find_entry(&dir, name, false, real_names)?;
            let file_name = object_dir.file_name()?.to_string_lossy().into_owned();
            find_entry(&object_dir, &format!("{file_name}.mdo"), true, real_names)
        }
    }
}

/// `dir/entry`, or the entry whose name differs only in letter case. With `real_names` the
/// directory is always listed, so the name comes from disk (see `object_file`).
fn find_entry(dir: &Path, entry: &str, file: bool, real_names: bool) -> Option<PathBuf> {
    let wanted_kind = |p: &Path| if file { p.is_file() } else { p.is_dir() };
    if !real_names {
        let exact = dir.join(entry);
        if wanted_kind(&exact) {
            return Some(exact);
        }
    }
    let folded = kinds::fold(entry);
    let mut other_case = None;
    for path in fs::read_dir(dir).ok()?.flatten().map(|e| e.path()) {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if name == entry && wanted_kind(&path) {
            return Some(path);
        }
        if other_case.is_none() && kinds::fold(&name) == folded && wanted_kind(&path) {
            other_case = Some(path);
        }
    }
    // The listing compares names code point by code point, but a file system may match names
    // in another Unicode normalization too (macOS: a dump whose names are stored decomposed,
    // NFD, is found by the composed name the model types): then the joined path is the answer.
    other_case.or_else(|| {
        let exact = dir.join(entry);
        (real_names && wanted_kind(&exact)).then_some(exact)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dump with a decomposed (NFD) Cyrillic name is found by the composed (NFC) name
    /// with `real_names` too, wherever the file system matches the two forms (macOS); where it
    /// does not (Linux), the name is not found either way.
    #[test]
    fn a_decomposed_name_on_disk_is_found_by_the_composed_one() {
        let tmp = tempfile::tempdir().unwrap();
        let composed = "Мойка.xml";
        let decomposed = "Мои\u{306}ка.xml";
        assert_ne!(composed, decomposed);
        std::fs::write(tmp.path().join(decomposed), "x").unwrap();
        let matches_forms = tmp.path().join(composed).is_file();
        #[cfg(target_os = "macos")]
        assert!(matches_forms, "APFS/HFS+ match both forms");

        for real_names in [false, true] {
            let found = find_entry(tmp.path(), composed, true, real_names);
            assert_eq!(found.is_some(), matches_forms, "real_names: {real_names}");
            if let Some(path) = found {
                assert!(path.is_file());
            }
        }
        // The exact name stays exact, and a directory is not a file.
        assert_eq!(
            find_entry(tmp.path(), decomposed, true, true),
            Some(tmp.path().join(decomposed))
        );
        assert_eq!(find_entry(tmp.path(), composed, false, true), None);
    }
}
