//! Rule files during a session: changes, subdirectories, limits, `/memory`.

use std::fs;

use super::*;
use crate::workmate::Level;

struct Project {
    _tmp: tempfile::TempDir,
    base: PathBuf,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn project() -> Project {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    write(&base.join("proj/AGENTS.md"), "root rules");
    write(&base.join("proj/sub/AGENTS.md"), "sub rules");
    write(&base.join("proj/sub/.workmate/WORKMATE.md"), "sub workmate");
    write(&base.join("proj/sub/deep/a.rs"), "x");
    write(&base.join("proj/main.rs"), "x");
    Project { _tmp: tmp, base }
}

impl Project {
    fn path(&self, rel: &str) -> PathBuf {
        self.base.join("proj").join(rel)
    }

    fn memory(&self) -> PathBuf {
        self.base.join("data/memory/id/MEMORY.md")
    }

    fn place(&self) -> Place {
        Place {
            project_root: self.base.join("proj"),
            cwd: self.base.join("proj"),
            user_config_dir: self.base.join("config"),
            workmate: Some(Locations {
                project: self.base.join("proj"),
                ..Locations::default()
            }),
            memory: Some(self.memory()),
            trusted: true,
            protected: Vec::new(),
        }
    }

    /// After the first message.
    fn started(&self) -> Rules {
        let (rules, _) = Rules::open(self.place());
        rules.refresh(true);
        rules.taken();
        rules
    }
}

/// The rules a successful call that names `path` adds.
fn call(rules: &Rules, path: PathBuf) -> String {
    rules.touch("c1", vec![path]);
    rules.for_call("c1", None).text.unwrap_or_default()
}

fn names(files: &[InstructionFile]) -> Vec<&str> {
    files.iter().map(|file| file.text.as_str()).collect()
}

#[test]
fn only_changed_files_are_sent_again() {
    let project = project();
    let (rules, start) = Rules::open(project.place());
    assert_eq!(names(&start.files), ["root rules"]);
    let first = rules.refresh(true);
    assert_eq!(names(&first.files), ["root rules"]);
    assert_eq!(first.update, None);
    rules.taken();
    assert_eq!(rules.refresh(false).update, None);

    write(&project.path("AGENTS.md"), "new root rules");
    rules.remember("Пиши тесты").unwrap();
    // Not sent (the message failed): due again.
    for _ in 0..2 {
        let update = rules.refresh(false).update.unwrap();
        assert!(update.contains("new root rules"), "{update}");
        assert!(update.contains("- Пиши тесты"), "{update}");
    }
    rules.taken();
    assert_eq!(rules.refresh(false).update, None);

    fs::write(project.path("AGENTS.md"), "").unwrap();
    let fresh = rules.refresh(false);
    let update = fresh.update.unwrap();
    assert!(update.contains("no longer apply"), "{update}");
    assert!(!update.contains("Пиши тесты"), "{update}");
    assert_eq!(fresh.changed, [project.path("AGENTS.md")]);
}

#[test]
fn rules_of_subdirectories_are_added_once() {
    let project = project();
    let rules = project.started();
    assert_eq!(call(&rules, project.path("main.rs")), "");
    assert_eq!(call(&rules, project.path("sub")), "", "not a file");
    assert_eq!(call(&rules, project.path("sub/none.rs")), "", "no file");
    let added = call(&rules, project.path("sub/deep/a.rs"));
    let (first, second) = (added.find("sub rules"), added.find("sub workmate"));
    assert!(first.is_some() && first < second, "{added}");
    assert!(!added.contains("root rules"), "{added}");
    assert_eq!(call(&rules, project.path("sub/deep/a.rs")), "");
    let loaded = rules.loaded();
    assert_eq!(
        names(&loaded.files),
        ["root rules", "sub rules", "sub workmate"]
    );

    write(&project.path("sub/AGENTS.md"), "other sub rules");
    let update = rules.refresh(false).update.unwrap();
    assert!(update.contains("other sub rules"), "{update}");
    assert!(!update.contains("sub workmate"), "{update}");
    rules.taken();
    rules.forget();
    assert!(call(&rules, project.path("sub/deep/a.rs")).contains("other sub rules"));
}

/// macOS and Windows: the settings directory, which is protected, is also that of the data. The
/// user's own file is read; its neighbours, a link in its place and the protected rules of a
/// subdirectory are not.
#[test]
fn protected_places_are_closed_to_rules_but_for_the_own_file() {
    let project = project();
    write(&project.memory(), "own rules");
    write(&project.base.join("data/WORKMATE.md"), "private");
    let place = Place {
        protected: vec![project.base.join("data"), project.path("sub")],
        ..project.place()
    };
    let (rules, start) = Rules::open(place);
    assert_eq!(names(&start.files), ["root rules", "own rules"]);
    assert_eq!(start.warnings, Vec::<String>::new());
    rules.refresh(true);
    rules.taken();
    assert_eq!(call(&rules, project.path("sub/deep/a.rs")), "");
    #[cfg(unix)]
    {
        let private = project.base.join("data/WORKMATE.md");
        fs::rename(project.memory(), project.base.join("old.md")).unwrap();
        std::os::unix::fs::symlink(private, project.memory()).unwrap();
        let found = rules.loaded();
        assert_eq!(names(&found.files), ["root rules"]);
        assert!(found.warnings[0].contains("файл с секретами"), "{found:?}");
    }
}

#[test]
fn an_untrusted_project_adds_nothing() {
    let project = project();
    let place = Place {
        trusted: false,
        ..project.place()
    };
    let (rules, _) = Rules::open(place);
    assert_eq!(call(&rules, project.path("sub/deep/a.rs")), "");
    assert!(rules.files().report.contains("не доверенный"));
}

/// Files outside the project have no rules for it, also by `..`; those of the way to the current
/// directory are in the preamble.
#[test]
fn only_directories_below_the_project_count() {
    let project = project();
    write(&project.base.join("lib/AGENTS.md"), "lib rules");
    write(&project.base.join("lib/src/AGENTS.md"), "lib src rules");
    write(&project.base.join("lib/src/b.rs"), "x");
    let rules = project.started();
    for path in ["../lib/src/b.rs", "sub/../../lib/src/b.rs"] {
        assert_eq!(call(&rules, project.path(path)), "", "{path}");
    }
    assert!(call(&rules, project.path("sub/../sub/deep/a.rs")).contains("sub rules"));

    let (inside, _) = Rules::open(Place {
        cwd: project.path("sub"),
        ..project.place()
    });
    inside.refresh(true);
    inside.taken();
    assert_eq!(call(&inside, project.path("sub/deep/a.rs")), "");
}

/// The copy an agent works in: its own state, and what the preamble has from the original is not
/// added from the copy.
#[test]
fn an_agent_gets_the_rules_anew_and_from_its_copy() {
    let project = project();
    let rules = project.started();
    call(&rules, project.path("sub/deep/a.rs"));
    let copy = project.base.join("copy");
    write(&copy.join("AGENTS.md"), "copy root rules");
    write(&copy.join("sub/AGENTS.md"), "copy sub rules");
    write(&copy.join("sub/a.rs"), "x");
    let agent = rules.for_agent(&copy);
    assert_eq!(names(&agent.refresh(true).files), ["root rules"]);
    agent.taken();
    let added = call(&agent, copy.join("sub/a.rs"));
    assert!(added.contains("copy sub rules"), "{added}");
    assert!(!added.contains("copy root rules"), "{added}");
    assert_eq!(call(&agent, project.path("sub/deep/a.rs")), "");
}

/// The copies lie in the program's directory, on macOS and Windows that of the settings too: the
/// rules of the copy are read, those of the program and of another copy are not.
#[test]
fn an_agent_gets_the_rules_of_a_copy_in_the_protected_directory() {
    let project = project();
    let own = project.base.join("data");
    let (copy, other) = (own.join("agents/s/a"), own.join("agents/s/b"));
    for dir in [&copy, &other] {
        write(&dir.join("sub/AGENTS.md"), "copy sub rules");
        write(&dir.join("sub/a.rs"), "x");
        write(&dir.join("closed/AGENTS.md"), "closed rules");
        write(&dir.join("closed/a.rs"), "x");
    }
    let place = Place {
        protected: vec![own.clone(), copy.join("closed")],
        ..project.place()
    };
    let (rules, _) = Rules::open(place);
    let agent = rules.for_agent(&copy);
    agent.refresh(true);
    agent.taken();
    let added = call(&agent, copy.join("sub/a.rs"));
    assert!(added.contains("copy sub rules"), "{added}");
    assert!(names(&agent.loaded().files).contains(&"copy sub rules"));
    for path in [copy.join("closed/a.rs"), other.join("sub/a.rs")] {
        assert_eq!(call(&agent, path.clone()), "", "{}", path.display());
    }
    #[cfg(unix)]
    {
        write(&own.join("private.md"), "private");
        write(&copy.join("linked/a.rs"), "x");
        let link = copy.join("linked/AGENTS.md");
        std::os::unix::fs::symlink(own.join("private.md"), link).unwrap();
        assert_eq!(call(&agent, copy.join("linked/a.rs")), "");
    }
}

#[test]
fn a_shorter_first_file_makes_room_for_the_next_file() {
    let project = project();
    let first = project.path("AGENTS.md");
    write(&first, &"ж".repeat(INSTRUCTIONS_MAX_CHARS));
    write(&project.path(".workmate/WORKMATE.md"), "second rules");
    let rules = project.started();

    write(&first, "short");
    let update = rules.refresh(false).update.unwrap();
    assert!(update.contains("second rules"), "{update}");
    rules.taken();
    assert_eq!(rules.refresh(false).update, None);
}

#[test]
fn a_growing_root_does_not_withdraw_memory() {
    let project = project();
    let root = project.path("AGENTS.md");
    write(&project.memory(), "own rules");
    let rules = project.started();

    let full = "ж".repeat(INSTRUCTIONS_MAX_CHARS);
    write(&root, &full);
    let fresh = rules.refresh(false);
    let update = fresh.update.unwrap();
    assert!(update.contains(&full));
    assert!(!update.contains("MEMORY.md"));
    assert_eq!(fresh.changed, [root]);
    rules.taken();
    assert_eq!(rules.refresh(false).update, None);

    // The earlier copy still matters if the file itself changes with no room left.
    write(&project.memory(), "revised rules");
    let fresh = rules.refresh(false);
    assert_eq!(fresh.changed, [project.memory()]);
    assert!(fresh.update.unwrap().contains("MEMORY.md"));
    rules.taken();
    write(&project.path("AGENTS.md"), "short");
    let update = rules.refresh(false).update.unwrap();
    assert!(update.contains("revised rules"));
}

#[test]
fn a_smaller_share_does_not_resend_a_cut_file() {
    let project = project();
    let root = project.path("AGENTS.md");
    write(&project.memory(), &"m".repeat(INSTRUCTIONS_MAX_CHARS));
    let rules = project.started();

    for text in ["root rules0123456789", "root rules"] {
        write(&root, text);
        let fresh = rules.refresh(false);
        let update = fresh.update.unwrap();
        assert!(update.contains(text));
        assert!(!update.contains("MEMORY.md"));
        assert_eq!(fresh.changed, [project.path("AGENTS.md")]);
        rules.taken();
    }
}

#[test]
fn growing_memory_preserves_the_rules_of_a_subdirectory() {
    let project = project();
    let rules = project.started();
    let added = call(&rules, project.path("sub/deep/a.rs"));
    assert!(added.contains("sub rules") && added.contains("sub workmate"));

    write(&project.memory(), &"m".repeat(INSTRUCTIONS_MAX_CHARS));
    let fresh = rules.refresh(false);
    assert_eq!(fresh.changed, [project.memory()]);
    let update = fresh.update.unwrap();
    assert!(!update.contains("AGENTS.md") && !update.contains("WORKMATE.md"));
    rules.taken();
    write(&project.memory(), "short");
    assert_eq!(rules.refresh(false).changed, [project.memory()]);
}

#[test]
fn only_the_visible_prefix_and_the_cut_matter() {
    let project = project();
    let path = project.path("AGENTS.md");
    let prefix = "ж".repeat(INSTRUCTIONS_MAX_CHARS);
    write(&path, &format!("{prefix} old"));
    let rules = project.started();
    write(&path, &format!("{prefix} different tail"));
    assert_eq!(rules.refresh(false).update, None);
    rules.taken();
    assert!(!rules.replaced());

    write(&path, &prefix);
    let update = rules.refresh(false).update.unwrap();
    assert!(!update.contains(&prefix));
    assert!(update.contains("now complete"));
    assert!(!update.contains("instructions cut"));
    rules.taken();
    assert_eq!(rules.refresh(false).update, None);

    write(&path, &format!("{prefix} extra"));
    let update = rules.refresh(false).update.unwrap();
    assert!(!update.contains(&prefix));
    assert!(update.contains("instructions cut"));
    rules.taken();
    assert_eq!(rules.refresh(false).update, None);
}

#[test]
fn a_file_that_returns_without_room_gets_one_notice_then_its_text() {
    let project = project();
    let root = project.path("AGENTS.md");
    let below = project.path("sub/AGENTS.md");
    let memory = project.memory();
    write(&memory, "own rules");
    let rules = project.started();
    call(&rules, project.path("sub/deep/a.rs"));
    for file in [&memory, &below] {
        fs::remove_file(file).unwrap();
    }
    assert_eq!(
        rules.refresh(false).changed,
        [memory.clone(), below.clone()]
    );
    rules.taken();
    write(&root, &"x".repeat(INSTRUCTIONS_MAX_CHARS));
    rules.refresh(false);
    rules.taken();
    for file in [&memory, &below] {
        write(file, "restored text");
    }
    for _ in 0..2 {
        let fresh = rules.refresh(false);
        assert_eq!(fresh.changed, [memory.clone(), below.clone()]);
        let update = fresh.update.unwrap();
        assert_eq!(update.matches("no room").count(), 2);
        assert!(!update.contains("restored text"));
    }
    rules.taken();
    assert_eq!(rules.refresh(false).update, None);
    write(&root, "short");
    let update = rules.refresh(false).update.unwrap();
    assert_eq!(update.matches("restored text").count(), 2);
}

#[test]
fn a_restored_directory_file_is_delivered_once_during_the_turn() {
    let project = project();
    let path = project.path("sub/AGENTS.md");
    let rules = project.started();
    let touch = || call(&rules, project.path("sub/deep/a.rs"));
    assert!(touch().contains("sub rules"));
    fs::rename(&path, project.path("saved.md")).unwrap();
    let withdrawal = rules.refresh(false).update.unwrap();
    assert!(withdrawal.contains("no longer apply"));
    rules.taken();
    write(&path, "restored instructions");
    let result = touch();
    assert_eq!(result.matches("restored instructions").count(), 1);
    assert!(!result.contains("sub workmate"));
    assert_eq!(touch(), "");
    assert_eq!(rules.refresh(false).update, None);
    assert_eq!(rules.sent().below.len(), 2);
}

#[cfg(unix)]
fn linked_rules() -> Project {
    let project = project();
    let shared = project.path("common/AGENTS.md");
    write(&shared, "shared rules");
    for dir in ["x", "y"] {
        let dir = project.path(dir);
        write(&dir.join("file"), "data");
        std::os::unix::fs::symlink(&shared, dir.join("AGENTS.md")).unwrap();
    }
    project
}

#[cfg(unix)]
fn check_shared_update(project: &Project, rules: &Rules) {
    assert_eq!(rules.refresh(false).update, None);
    rules.taken();
    write(&project.path("common/AGENTS.md"), "updated rules");
    let fresh = rules.refresh(false);
    let update = fresh.update.unwrap();
    assert_eq!(update.matches("updated rules").count(), 1);
    for path in [project.path("x/AGENTS.md"), project.path("y/AGENTS.md")] {
        assert!(fresh.changed.contains(&path));
        assert!(update.contains(&path.display().to_string()), "{update}");
    }
    rules.taken();
    assert_eq!(rules.refresh(false).update, None);
}

#[cfg(unix)]
#[test]
fn a_returning_link_keeps_the_other_directory_in_force() {
    let project = linked_rules();
    let rules = project.started();
    let y = project.path("y/AGENTS.md");
    assert!(call(&rules, project.path("y/file")).contains("shared rules"));
    fs::remove_file(&y).unwrap();
    let removed = rules.refresh(false);
    assert_eq!(removed.changed.as_slice(), std::slice::from_ref(&y));
    rules.taken();
    assert!(call(&rules, project.path("x/file")).contains("shared rules"));
    std::os::unix::fs::symlink(project.path("common/AGENTS.md"), &y).unwrap();
    let fresh = rules.refresh(false);
    assert_eq!(fresh.changed, [y]);
    let update = fresh.update.unwrap();
    assert!(update.contains("shared rules") && !update.contains("gone"));
    rules.taken();
    check_shared_update(&project, &rules);
}

#[cfg(unix)]
#[test]
fn two_delivered_files_can_join_and_separate_again() {
    let project = project();
    let x = project.path("x/AGENTS.md");
    let y = project.path("y/AGENTS.md");
    write(&x, "first rules");
    write(&y, "other rules");
    let rules = project.started();
    assert!(call(&rules, x.clone()).contains("first rules"));
    assert!(call(&rules, y.clone()).contains("other rules"));
    fs::remove_file(&y).unwrap();
    std::os::unix::fs::symlink(&x, &y).unwrap();
    let update = rules.refresh(false).update.unwrap();
    assert!(!update.contains("gone"), "{update}");
    assert!(update.contains(&x.display().to_string()));
    assert!(update.contains(&y.display().to_string()));
    rules.taken();
    assert_eq!(rules.refresh(false).update, None);
    let left = INSTRUCTIONS_MAX_CHARS - "root rules".len() - "first rules".len();
    write(&project.path("z/AGENTS.md"), &"z".repeat(left));
    assert!(call(&rules, project.path("z/AGENTS.md")).contains(&"z".repeat(left)));
    fs::remove_file(&y).unwrap();
    write(&y, "separate again");
    let update = rules.refresh(false).update.unwrap();
    assert!(update.contains("separate again"));
}

#[cfg(unix)]
#[test]
fn a_retry_through_another_link_keeps_watching_the_first_path() {
    let project = linked_rules();
    let rules = project.started();
    let x = project.path("x/AGENTS.md");
    assert!(call(&rules, project.path("x/file")).contains("shared rules"));
    rules.taken();
    rules.unconfirmed();
    assert!(call(&rules, project.path("y/file")).contains("shared rules"));
    fs::remove_file(&x).unwrap();
    let fresh = rules.refresh(false);
    assert_eq!(fresh.changed, [x]);
    assert!(fresh.update.unwrap().contains("gone"));
    rules.taken();
    assert_eq!(rules.refresh(false).update, None);
}

#[cfg(unix)]
#[test]
fn two_rules_in_the_preamble_can_become_one() {
    let project = project();
    let mut place = project.place();
    place.cwd = project.path("sub");
    let (rules, _) = Rules::open(place);
    rules.refresh(true);
    rules.taken();
    let y = project.path("sub/AGENTS.md");
    fs::remove_file(&y).unwrap();
    std::os::unix::fs::symlink(project.path("AGENTS.md"), &y).unwrap();
    assert!(!rules.refresh(false).update.unwrap().contains("gone"));
    rules.taken();
    fs::remove_file(&y).unwrap();
    assert_eq!(rules.refresh(false).changed, [y]);
}

#[cfg(unix)]
#[test]
fn two_links_supply_the_same_rules_after_an_unconfirmed_batch() {
    let project = linked_rules();
    let rules = project.started();
    assert!(call(&rules, project.path("x/file")).contains("shared rules"));
    rules.taken();
    rules.unconfirmed();
    assert!(call(&rules, project.path("y/file")).contains("shared rules"));
    let fresh = rules.refresh(false);
    assert_eq!(fresh.update, None);
    assert!(fresh.changed.is_empty());
    rules.taken();
    assert_eq!(call(&rules, project.path("x/file")), "");
    check_shared_update(&project, &rules);
}

#[test]
fn a_withdrawn_file_can_return_after_an_unconfirmed_batch() {
    let project = project();
    let rules = project.started();
    let path = project.path("sub/AGENTS.md");
    call(&rules, path.clone());
    fs::remove_file(&path).unwrap();
    rules.refresh(false);
    rules.taken();
    rules.unconfirmed();
    write(
        &project.path("AGENTS.md"),
        &"x".repeat(INSTRUCTIONS_MAX_CHARS),
    );
    write(&path, "new rules");
    let update = rules.refresh(false).update.unwrap();
    assert!(update.contains("no room"), "{update}");
    assert!(!update.contains("just read"), "{update}");
    rules.taken();
    assert_eq!(rules.refresh(false).update, None);
}

#[test]
fn a_full_read_of_a_restored_file_keeps_the_current_output_distinct() {
    let project = project();
    let rules = project.started();
    let path = project.path("sub/AGENTS.md");
    call(&rules, path.clone());
    fs::remove_file(&path).unwrap();
    write(
        &project.path("AGENTS.md"),
        &"x".repeat(INSTRUCTIONS_MAX_CHARS),
    );
    rules.refresh(false);
    rules.taken();
    write(&path, "restored");
    rules.touch("read", vec![path]);
    let result = rules.for_call("read", Some("1\trestored"));
    assert!(result.repeated_read.is_none());
    let note = result.text.unwrap();
    assert!(note.contains("file contents only"), "{note}");
    assert!(
        note.contains("no room") && note.contains("previous versions"),
        "{note}"
    );
}

#[test]
fn a_directory_file_can_return_during_a_turn_with_a_full_budget() {
    let project = project();
    let rules = project.started();
    let touch = || call(&rules, project.path("sub/deep/a.rs"));
    assert!(touch().contains("sub rules"));
    let path = project.path("sub/AGENTS.md");
    fs::rename(&path, project.path("saved.md")).unwrap();
    let root = project.path("AGENTS.md");
    write(&root, &"x".repeat(INSTRUCTIONS_MAX_CHARS));
    rules.refresh(false);
    rules.taken();
    write(&path, "restored instructions");
    let result = touch();
    assert!(result.contains("AGENTS.md"));
    assert_eq!(result.matches("no room").count(), 1);
    assert!(!result.contains("just read"), "{result}");
    assert!(!result.contains("restored instructions"));
    assert_eq!(touch(), "");
    assert_eq!(rules.refresh(false).update, None);
    rules.taken();
    write(&root, "short");
    let update = rules.refresh(false).update.unwrap();
    assert_eq!(update.matches("restored instructions").count(), 1);
}

#[test]
fn a_cut_in_a_tool_result_is_remembered_until_more_rules_fit() {
    let project = project();
    let root = project.path("AGENTS.md");
    write(&root, &"x".repeat(INSTRUCTIONS_MAX_CHARS - 3));
    let rules = project.started();
    let added = call(&rules, project.path("sub/deep/a.rs"));
    assert!(!added.contains("sub rules"));
    write(&project.path("sub/AGENTS.md"), "sub revised");
    assert_eq!(rules.refresh(false).update, None);
    rules.taken();
    write(&root, "short");
    let update = rules.refresh(false).update.unwrap();
    assert!(update.contains("sub revised"), "{update}");
    assert!(update.contains("sub workmate"), "{update}");
}

#[test]
fn a_cut_prefix_can_become_the_complete_rules_for_a_later_read() {
    let project = project();
    let path = project.path("sub/AGENTS.md");
    let prefix = "Первая строка";
    let room = INSTRUCTIONS_MAX_CHARS - prefix.chars().count();
    write(&project.path("AGENTS.md"), &"x".repeat(room));
    write(&path, &format!("{prefix}\nmore"));
    let rules = project.started();
    let added = call(&rules, project.path("sub/deep/a.rs"));
    assert!(added.contains(prefix) && added.contains("instructions cut"));

    write(&path, prefix);
    let update = rules.refresh(false).update.unwrap();
    assert!(update.contains("now complete") && !update.contains(prefix));
    rules.taken();
    rules.touch("read", vec![path]);
    let read = rules.for_call("read", Some(&format!("1\t{prefix}")));
    assert!(read.repeated_read.is_some());
    assert!(read.text.is_none());
}

#[test]
fn all_rules_together_stay_within_the_limit() {
    let project = project();
    write(
        &project.path("AGENTS.md"),
        &"a".repeat(INSTRUCTIONS_MAX_CHARS - 10),
    );
    let rules = project.started();
    write(&project.path("sub/AGENTS.md"), &"b".repeat(100));
    let added = call(&rules, project.path("sub/deep/a.rs"));
    assert_eq!(added.matches("bb").count(), 5, "{added}");
    assert!(added.contains("instructions cut"), "{added}");
    assert!(!added.contains("sub workmate"), "{added}");
    // An update has the room that the files before it leave.
    write(&project.path("sub/AGENTS.md"), &"c".repeat(100));
    let update = rules.refresh(false).update.unwrap();
    assert_eq!(update.matches("cc").count(), 5, "{update}");
    let files = rules.files();
    assert!(
        files.report.contains("не помещается целиком"),
        "{}",
        files.report
    );
    let answer = rules.remember("Последнее правило").unwrap();
    assert!(answer.contains("Записано"), "{answer}");
}

#[test]
fn a_numbered_read_supplies_only_the_rules_it_shows_in_full() {
    let project = project();
    let path = project.path("sub/AGENTS.md");
    write(&path, "unique marker\r\nsecond line\r\n");
    let read = |path: &Path, output: &str| {
        let rules = project.started();
        rules.touch("c1", vec![path.to_path_buf()]);
        let added = rules.for_call("c1", Some(output)).text.unwrap();
        assert!(added.contains("sub workmate"), "{added}");
        assert_eq!(rules.refresh(false).update, None);
        format!("{output}\n\n{added}")
    };
    let full = "1\tunique marker\n2\tsecond line";
    let result = read(&path, full);
    assert_eq!(result.matches("unique marker").count(), 1, "{result}");
    assert!(result.contains("Apply lines 1-2 of the output above to this directory."));
    #[cfg(unix)]
    {
        let alias = project.path("alias.md");
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        for indirect in [alias, project.path("sub/deep/../AGENTS.md")] {
            assert_eq!(read(&indirect, full), result);
        }
    }
    write(&path, "unique marker\r\nsecond line  \r\n\r\n");
    let padded = read(&path, &format!("{full}  \n3\t"));
    assert_eq!(padded.matches("unique marker").count(), 1, "{padded}");
    for partial in [
        "1\tunique marker\n… lines 1-1 of 2 shown; to read on, pass offset=2",
        "2\tsecond line",
        "1\tunique marker\n2\tsec… [line cut, 11 characters in all]",
    ] {
        assert!(read(&path, partial).contains("unique marker\r\nsecond line"));
    }
    let other = read(&project.path("sub/deep/a.rs"), full);
    assert_eq!(other.matches("unique marker").count(), 2);
}

#[test]
fn a_reference_does_not_free_up_the_budget_of_the_read_file() {
    let project = project();
    let text = "a complete rule";
    write(&project.path("sub/AGENTS.md"), text);
    write(
        &project.path("AGENTS.md"),
        &"x".repeat(INSTRUCTIONS_MAX_CHARS - text.len()),
    );
    let rules = project.started();
    rules.touch("c1", vec![project.path("sub/AGENTS.md")]);
    let added = rules
        .for_call("c1", Some("1\ta complete rule"))
        .text
        .unwrap();
    assert!(!added.contains(text), "{added}");
    assert!(added.contains("Apply line 1 of the output above to this directory."));
    assert!(added.contains("instructions cut"), "{added}");
    assert!(!added.contains("sub workmate"), "{added}");
    assert_eq!(rules.refresh(false).update, None);
}

#[test]
fn memory_adds_a_line_once() {
    let project = project();
    let rules = project.started();
    let files = rules.files();
    assert_eq!(files.files.last().unwrap().1, project.memory());
    assert!(!project.memory().exists(), "looking creates nothing");
    let added = rules.remember("  Отвечай \n коротко ").unwrap();
    assert!(added.contains("\"Отвечай коротко\""), "{added}");
    assert!(added.contains("MEMORY.md"), "{added}");
    for again in ["Отвечай коротко", "- Отвечай  коротко"] {
        assert!(rules.remember(again).unwrap().contains("уже есть"));
    }
    // A file edited by hand without a line end.
    fs::write(project.memory(), "- Отвечай коротко\nсвоё").unwrap();
    rules.remember("Второе").unwrap();
    let text = fs::read_to_string(project.memory()).unwrap();
    assert_eq!(text, "- Отвечай коротко\nсвоё\n- Второе\n");
    let last = rules.loaded().files.pop().unwrap();
    assert_eq!(last.kind, InstructionKind::Memory);
    assert!(!project.path(".git").exists() && !project.path("MEMORY.md").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(project.memory()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn the_list_says_what_is_not_loaded() {
    let project = project();
    write(&project.path(".workmate/WORKMATE.md"), " \n");
    let rules = project.started();
    let files = rules.files();
    assert!(files.report.contains("пустой"), "{}", files.report);
    assert_eq!(files.files.len(), 2, "{files:?}");
    assert!(files.files[0].0.contains("AGENTS.md"));
    let kind = InstructionKind::Workmate(Level::Project);
    assert!(!rules.loaded().files.iter().any(|file| file.kind == kind));
}

/// Links out of the project and secrets are refused, each with one warning.
#[cfg(unix)]
#[test]
fn links_out_and_secrets_are_refused() {
    use std::os::unix::fs::symlink;
    let project = project();
    write(&project.base.join("lib/rules.md"), "foreign rules");
    write(&project.path("keys/.env"), "KEY=1");
    write(&project.path("keys/a.rs"), "x");
    symlink(project.path("keys/.env"), project.path("keys/AGENTS.md")).unwrap();
    write(&project.path("out/a.rs"), "x");
    symlink(
        project.base.join("lib/rules.md"),
        project.path("out/AGENTS.md"),
    )
    .unwrap();
    symlink(project.base.join("lib"), project.path("linked")).unwrap();
    write(&project.base.join("lib/AGENTS.md"), "foreign agents");
    let rules = project.started();
    for (path, why) in [("keys/a.rs", "секрет"), ("out/a.rs", "за пределы")] {
        rules.touch("c1", vec![project.path(path)]);
        let below = rules.for_call("c1", None);
        assert_eq!(below.text, None, "{path}");
        assert_eq!(below.warnings.len(), 1, "{path}");
        assert!(below.warnings[0].contains(why), "{:?}", below.warnings);
        rules.touch("c2", vec![project.path(path)]);
        assert!(rules.for_call("c2", None).warnings.is_empty(), "once");
    }
    assert_eq!(call(&rules, project.path("linked/rules.md")), "");
    // A loaded file replaced by a link out: its rules are withdrawn.
    fs::rename(project.path("AGENTS.md"), project.path("old.md")).unwrap();
    symlink(project.base.join("lib/rules.md"), project.path("AGENTS.md")).unwrap();
    let fresh = rules.refresh(false);
    assert!(fresh.update.unwrap().contains("no longer apply"));
    assert_eq!(fresh.warnings.len(), 1);
}
