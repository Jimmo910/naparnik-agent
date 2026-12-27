//! Completion popups: slash commands while the first word of the field is typed, `@` file
//! paths and resources of MCP servers for a word starting with `@` anywhere. Matching is by
//! subsequence (`smr` finds `src/main.rs`), case-insensitive, best matches first.

use std::cmp::Ordering;
use std::ops::Range;

use naparnik_core::server_offers::ResourceHint;

use super::files::FileIndex;

/// The files offered for `@`, each with its lower-cased form made once by the scan, so that a key
/// press filters a big project without allocating per file.
#[derive(Debug, Default)]
pub(crate) struct Files {
    /// Every path with the same path lower-cased.
    paths: Vec<(String, String)>,
    /// The list was cut: not every file of the project is in it.
    cut: bool,
    /// The resources of MCP servers.
    resources: Vec<ResourceHint>,
}

impl Files {
    #[cfg(test)]
    fn new(index: FileIndex) -> Self {
        let mut files = Self::default();
        files.set_index(index);
        files
    }

    pub(crate) fn set_index(&mut self, index: FileIndex) {
        self.paths = index.paths.into_iter().zip(index.lowered).collect();
        self.cut = index.truncated;
    }

    /// `false`: they are the same as before.
    pub(crate) fn set_resources(&mut self, resources: Vec<ResourceHint>) -> bool {
        let changed = self.resources != resources;
        self.resources = resources;
        changed
    }

    /// The resources matching `query`, at most `most`; `true`: the query names their server, so they
    /// come before the files.
    fn best_resources(&self, query: &str, most: usize) -> (Vec<Item>, bool) {
        let named = |r: &ResourceHint| {
            let server = r.word.split_inclusive(':').next();
            server.is_some_and(|server| query.starts_with(server))
        };
        let first = self.resources.iter().any(named);
        let query: Vec<char> = lower(query).chars().collect();
        let mut found: Vec<(i64, &ResourceHint)> = self
            .resources
            .iter()
            .filter_map(|r| score(&query, &lower(&r.label)).map(|s| (s, r)))
            .collect();
        // Stable: equal ones stay in the order of the server.
        found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        let items = found.into_iter().take(most).map(|(_, r)| Item {
            label: r.label.clone(),
            detail: r.about.clone(),
            replacement: at_word(&r.word),
            unfinished: r.unfinished,
        });
        (items.collect(), first)
    }

    /// The `most` paths best matching `query`: the highest score first, then the shortest, then
    /// by name. An empty query takes the first ones of the walk.
    fn best(&self, query: &str, most: usize) -> Vec<&str> {
        self.matching(query, most, |_| true)
    }

    fn matching(&self, query: &str, most: usize, accept: impl Fn(&str) -> bool) -> Vec<&str> {
        let paths = self.paths.iter().filter(|(path, _)| accept(path));
        if query.is_empty() {
            let first = paths.take(most);
            return first.map(|(path, _)| path.as_str()).collect();
        }
        let query: Vec<char> = lower(query).chars().collect();
        let mut found: Vec<(i64, &str)> = paths
            .filter_map(|(path, folded)| score(&query, folded).map(|s| (s, path.as_str())))
            .collect();
        // Only the best ones are sorted: the order is total, so they come out as from a full sort.
        if found.len() > most {
            found.select_nth_unstable_by(most, rank);
            found.truncate(most);
        }
        found.sort_by(rank);
        found.into_iter().map(|(_, path)| path).collect()
    }
}

/// The order of the matched paths with their scores.
fn rank(a: &(i64, &str), b: &(i64, &str)) -> Ordering {
    b.0.cmp(&a.0)
        .then(a.1.len().cmp(&b.1.len()))
        .then(a.1.cmp(b.1))
}

/// A slash command offered by the popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandInfo {
    /// Name without the slash, e.g. `help`.
    pub name: String,
    /// One line shown next to the name.
    pub description: String,
}

impl CommandInfo {
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Command,
    Path,
}

/// One line of the popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub(crate) label: String,
    pub(crate) detail: String,
    /// Text that replaces the completed word.
    pub(crate) replacement: String,
    /// The user goes on typing the word: no space follows.
    pub(crate) unfinished: bool,
}

/// An open popup: what it completes and the byte range of the word it replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Popup {
    pub(crate) kind: Kind,
    pub(crate) range: Range<usize>,
    pub(crate) items: Vec<Item>,
    pub(crate) selected: usize,
    /// The files to choose from were cut: the popup says so, also with nothing to choose.
    pub(crate) cut: bool,
}

/// Most items a popup keeps.
const MAX_ITEMS: usize = 50;
/// Of them resources behind the files.
const MAX_RESOURCES_LAST: usize = 10;

/// The popup for the text with the cursor at `cursor`, if a word there completes to anything (or
/// is an `@` word and the file list was cut).
pub(crate) fn popup(
    text: &str,
    cursor: usize,
    commands: &[CommandInfo],
    files: &Files,
) -> Option<Popup> {
    if let Some(query) = text.strip_prefix("/attach ") {
        return attachment_popup(query, cursor, files);
    }
    let popup = match command_popup(text, cursor, commands) {
        Some(popup) => popup,
        None => path_popup(text, cursor, files)?,
    };
    (!popup.items.is_empty() || popup.cut).then_some(popup)
}

/// Use the local file index only. Tab completes the entire argument, without an @.
fn attachment_popup(query: &str, cursor: usize, files: &Files) -> Option<Popup> {
    let start = "/attach ".len();
    if start + query.len() != cursor || query.ends_with(' ') || query.starts_with("--") {
        return None;
    }
    let query = query.trim_start_matches('"');
    let items: Vec<_> = files
        .matching(query, MAX_ITEMS, naparnik_core::slash::files::supported)
        .into_iter()
        .map(|path| Item {
            label: path.to_owned(),
            detail: String::new(),
            replacement: format!("\"{path}\""),
            unfinished: false,
        })
        .collect();
    (!items.is_empty()).then_some(Popup {
        kind: Kind::Path,
        range: start..cursor,
        items,
        selected: 0,
        cut: files.cut,
    })
}

/// `/name` while the cursor is in the first word of a field that starts with `/`.
fn command_popup(text: &str, cursor: usize, commands: &[CommandInfo]) -> Option<Popup> {
    let rest = text.strip_prefix('/')?;
    let end = 1 + rest.find(char::is_whitespace).unwrap_or(rest.len());
    if cursor == 0 || cursor > end {
        return None;
    }
    let query = &text[1..cursor];
    // A name typed in full comes first (`/s` is the command `s`, not the first fuzzy match).
    let exact = |name: &str| !query.is_empty() && name.to_lowercase() == query.to_lowercase();
    let mut found: Vec<(bool, i64, usize)> = commands
        .iter()
        .enumerate()
        .filter_map(|(i, c)| fuzzy_score(query, &c.name).map(|score| (exact(&c.name), score, i)))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    let items = found
        .into_iter()
        .take(MAX_ITEMS)
        .map(|(_, _, i)| {
            let label = format!("/{}", commands[i].name);
            Item {
                replacement: label.clone(),
                label,
                detail: commands[i].description.clone(),
                unfinished: false,
            }
        })
        .collect();
    Some(Popup {
        kind: Kind::Command,
        range: 0..end,
        items,
        selected: 0,
        cut: false,
    })
}

/// `word` after `@`, in quotes when it has spaces.
fn at_word(word: &str) -> String {
    if word.contains(char::is_whitespace) {
        format!("@\"{word}\"")
    } else {
        format!("@{word}")
    }
}

/// `@path` or `@server:address` for the whitespace-separated word under the cursor when it starts with `@`.
fn path_popup(text: &str, cursor: usize, files: &Files) -> Option<Popup> {
    let before = &text[..cursor];
    let start = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    let query = text[start..cursor].strip_prefix('@')?;
    let end = text[cursor..]
        .find(char::is_whitespace)
        .map_or(text.len(), |i| cursor + i);
    let (mut resources, first) = files.best_resources(query, MAX_ITEMS);
    if !first {
        // The files have most of the list.
        resources.truncate(MAX_RESOURCES_LAST);
    }
    let paths = files.best(query, MAX_ITEMS - resources.len());
    let mut items: Vec<Item> = paths
        .into_iter()
        .map(|path| Item {
            label: path.to_owned(),
            detail: String::new(),
            replacement: at_word(path),
            unfinished: false,
        })
        .collect();
    let at = if first { 0 } else { items.len() };
    items.splice(at..at, resources);
    Some(Popup {
        kind: Kind::Path,
        range: start..end,
        items,
        selected: 0,
        cut: files.cut,
    })
}

pub(super) fn lower(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// Score of `candidate` for `query` (higher is better), `None` unless the query's characters
/// appear in it in order, ignoring case. When the query fits in the last path component it is
/// matched there (with a bonus), otherwise from the start. Matches right after each other, at
/// the start of a part (after `/`, `_`, `-`, `.`, space) and in the last component score higher.
pub(crate) fn fuzzy_score(query: &str, candidate: &str) -> Option<i64> {
    let query: Vec<char> = lower(query).chars().collect();
    score(&query, &lower(candidate))
}

/// [`fuzzy_score`] of a query and a candidate that are lower-cased already; allocates nothing.
fn score(query: &[char], cand: &str) -> Option<i64> {
    let name_start = cand.rfind('/').map_or(0, |i| i + 1);
    let in_name = !query.is_empty() && is_subsequence(query, &cand[name_start..]);
    let (mut at, mut total) = if in_name { (name_start, 10) } else { (0, 0) };
    // The character before the byte `at`, and whether it was a match.
    let mut before = cand[..at].chars().next_back();
    let mut adjacent = false;
    let mut rest = cand[at..].chars();
    for &q in query {
        loop {
            let c = rest.next()?;
            let hit = c == q;
            if hit {
                total += char_score(before, adjacent, at >= name_start);
            }
            before = Some(c);
            at += c.len_utf8();
            adjacent = hit;
            if hit {
                break;
            }
        }
    }
    Some(total)
}

/// What one matched character adds: more right after the previous match, at the start of a part
/// and in the last component.
fn char_score(before: Option<char>, adjacent: bool, in_name: bool) -> i64 {
    let part_start = before.is_none_or(|b| matches!(b, '/' | '_' | '-' | '.' | ' '));
    1 + 8 * i64::from(adjacent) + 6 * i64::from(part_start) + 4 * i64::from(in_name)
}

fn is_subsequence(query: &[char], text: &str) -> bool {
    let mut rest = text.chars();
    query.iter().all(|&q| rest.any(|c| c == q))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands() -> Vec<CommandInfo> {
        vec![
            CommandInfo::new("help", "Справка"),
            CommandInfo::new("compact", "Сжать контекст"),
            CommandInfo::new("mode", "Режим"),
            CommandInfo::new("quit", "Выход"),
        ]
    }

    fn labels(popup: &Popup) -> Vec<&str> {
        popup.items.iter().map(|i| i.label.as_str()).collect()
    }

    #[test]
    fn fuzzy_matches_subsequences_ignoring_case() {
        assert!(fuzzy_score("smr", "src/main.rs").is_some());
        assert!(fuzzy_score("SMR", "src/main.rs").is_some());
        assert!(fuzzy_score("ПРИ", "docs/привет.md").is_some());
        assert_eq!(fuzzy_score("rsm", "src/main.rs"), None);
        assert_eq!(fuzzy_score("", "x"), Some(0));
    }

    fn listed(paths: &[String]) -> Files {
        Files::new(FileIndex::new(paths.to_vec(), false))
    }

    /// The score of each path as ranked by a full sort, best first.
    fn fully_sorted<'a>(query: &str, paths: &'a [String]) -> Vec<&'a str> {
        let mut found: Vec<(i64, &str)> = paths
            .iter()
            .filter_map(|p| fuzzy_score(query, p).map(|s| (s, p.as_str())))
            .collect();
        found.sort_by(rank);
        found.into_iter().map(|(_, p)| p).collect()
    }

    #[test]
    fn the_best_are_those_of_a_full_sort() {
        let paths: Vec<String> = (0..400)
            .map(|i| match i % 4 {
                0 => format!("src/module{i}/Модуль.bsl"),
                1 => format!("Documents/Заказ{i}/Ext/ObjectModule.bsl"),
                2 => format!("m{i}.rs"),
                _ => format!("docs/note_{i}.md"),
            })
            .collect();
        let files = listed(&paths);
        for query in ["m", "МОДУЛЬ", "заказ1", "d/o", "bsl", "rs", "нет"] {
            let all = fully_sorted(query, &paths);
            assert_eq!(files.best(query, 50), all[..all.len().min(50)], "{query}");
        }
        assert_eq!(files.best("", 3), paths[..3]);
    }

    /// A key press on a list at the limit of the scan: the time is printed, not asserted.
    #[test]
    fn a_hundred_thousand_paths_are_filtered() {
        let paths: Vec<String> = (0..100_000)
            .map(|i| format!("Documents/Документ{i:06}/Ext/ObjectModule.bsl"))
            .collect();
        let files = listed(&paths);
        for query in ["o", "документ099999", "zzz"] {
            let started = std::time::Instant::now();
            let found = files.best(query, 50);
            println!("{query}: {} found in {:?}", found.len(), started.elapsed());
        }
        assert_eq!(
            files.best("документ099999", 50),
            ["Documents/Документ099999/Ext/ObjectModule.bsl"]
        );
        assert!(files.best("zzz", 50).is_empty());
    }

    #[test]
    fn a_cut_list_is_said_also_with_nothing_to_choose() {
        let files = Files::new(FileIndex::new(vec!["a.rs".to_owned()], true));
        let p = popup("@zzz", 4, &[], &files).unwrap();
        assert!(p.items.is_empty() && p.cut);
        assert!(popup("@a", 2, &[], &files).unwrap().cut);
        assert_eq!(popup("a", 1, &[], &files), None);
        assert_eq!(popup("/zzz", 4, &commands(), &files), None);
    }

    /// The files come first, unless the word names the server; a template is typed on.
    #[test]
    fn resources_complete_beside_the_files() {
        let hint = |address: &str, unfinished| ResourceHint {
            word: format!("its:{address}"),
            label: format!("its:{address}{}", if unfinished { "{id}" } else { "" }),
            about: "Note".into(),
            unfinished,
        };
        let mut files = listed(&["notes/its.md"].map(String::from));
        files.set_resources(vec![hint("memo://a b", false), hint("memo://note/", true)]);
        let p = popup("@its", 4, &[], &files).unwrap();
        assert_eq!(labels(&p).len(), 3);
        assert_eq!(labels(&p)[0], "notes/its.md");
        let p = popup("@its:note", 9, &[], &files).unwrap();
        assert_eq!(labels(&p), ["its:memo://note/{id}"]);
        assert_eq!(p.items[0].replacement, "@its:memo://note/");
        assert!(p.items[0].unfinished);
        let p = popup("@its:a", 6, &[], &files).unwrap();
        assert_eq!(p.items[0].replacement, "@\"its:memo://a b\"");
        assert_eq!(p.items[0].detail, "Note");
    }

    #[test]
    fn commands_complete_only_in_the_first_word() {
        let cmds = commands();
        let none = Files::default();
        let p = popup("/m", 2, &cmds, &none).unwrap();
        assert_eq!(p.kind, Kind::Command);
        // A prefix match ranks first, a subsequence match after it.
        assert_eq!(labels(&p), ["/mode", "/compact"]);
        assert_eq!(p.range, 0..2);
        let all = popup("/", 1, &cmds, &none).unwrap();
        assert_eq!(labels(&all), ["/help", "/compact", "/mode", "/quit"]);
        // The word under the cursor is the whole first word.
        assert_eq!(popup("/mo plan", 2, &cmds, &none).unwrap().range, 0..3);
        assert_eq!(popup("/mode plan", 8, &cmds, &none), None);
        assert_eq!(popup("say /mo", 7, &cmds, &none), None);
        assert_eq!(popup("/zzz", 4, &cmds, &none), None);
    }

    #[test]
    fn a_name_typed_in_full_ranks_first() {
        let mut cmds = vec![CommandInfo::new("sessions", "Сессии")];
        cmds.push(CommandInfo::new("s", "навык"));
        // `/s` scores the same for both by prefix; the full name wins over the earlier entry.
        let none = Files::default();
        assert_eq!(
            labels(&popup("/s", 2, &cmds, &none).unwrap()),
            ["/s", "/sessions"]
        );
        assert_eq!(
            labels(&popup("/S", 2, &cmds, &none).unwrap()),
            ["/s", "/sessions"]
        );
        let mut cmds = vec![CommandInfo::new("mode", "Режим")];
        cmds.push(CommandInfo::new("mo", "команда"));
        assert_eq!(
            labels(&popup("/mo", 3, &cmds, &none).unwrap()),
            ["/mo", "/mode"]
        );
    }

    #[test]
    fn paths_complete_for_a_word_starting_with_at() {
        let files =
            listed(&["src/domain/remain.txt", "src/main.rs", "docs/my notes.md"].map(String::from));
        let p = popup("see @main", 9, &[], &files).unwrap();
        assert_eq!(p.kind, Kind::Path);
        assert_eq!(p.range, 4..9);
        // A match inside the file name ranks above one spread over the path.
        assert_eq!(labels(&p), ["src/main.rs", "src/domain/remain.txt"]);
        assert_eq!(p.items[0].replacement, "@src/main.rs");
        // The file name is tried first, not the first fit from the left ("domain/").
        let files2 = listed(&["src/domain.rs", "src/domain/main.rs"].map(String::from));
        let p = popup("@main", 5, &[], &files2).unwrap();
        assert_eq!(labels(&p), ["src/domain/main.rs", "src/domain.rs"]);
        let p = popup("@notes", 6, &[], &files).unwrap();
        assert_eq!(p.items[0].replacement, "@\"docs/my notes.md\"");
        // The word extends past the cursor; an empty query lists the files in order.
        let p = popup("x @ y", 3, &[], &files).unwrap();
        assert_eq!(p.range, 2..3);
        assert_eq!(p.items.len(), 3);
        assert_eq!(popup("mail@main", 9, &[], &files), None);
        assert_eq!(popup("@zzz", 4, &[], &files), None);
        // Past the first word of a command line, `@` still completes paths.
        let cmds = commands();
        let p = popup("/mode @main", 11, &cmds, &files).unwrap();
        assert_eq!((p.kind, p.range), (Kind::Path, 6..11));
        assert_eq!(
            popup("Привет @main", "Привет @main".len(), &[], &files)
                .unwrap()
                .range,
            13..18
        );
    }
}
