#![cfg(test)]

use super::*;

#[test]
fn a_possible_move_over_the_byte_limit_is_named_without_indexing_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.skip");
    let file = std::fs::File::create(path).unwrap();
    file.set_len(MAX_BYTES + 1).unwrap();
    let sizes = BTreeSet::from([MAX_BYTES]);
    let found = candidates(dir.path(), b"large.skip\0", &sizes, true);
    assert!(found.paths.is_empty());
    assert_eq!(found.report.unchecked, ["large.skip"]);
}

#[test]
fn unchecked_places_are_bounded_even_for_files_in_the_root() {
    let mut report = Ignored::default();
    for i in 0..1000 {
        report.missed(&format!("ignored-{i}"));
    }
    assert_eq!(report.unchecked.len(), MAX_PLACES);
    assert_eq!(report.unchecked.last().unwrap(), ".");
}
