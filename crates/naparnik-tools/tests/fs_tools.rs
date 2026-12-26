#![allow(clippy::unwrap_used, clippy::expect_used)]
//! File tools against real temporary directories.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::permissions::{PathGuard, PermissionPolicy, PolicyDecision};
use naparnik_core::protocol::Risk;
use naparnik_core::tool::{
    LineEnding, PathAccess, TextEncoding, Tool, ToolContext, ToolOutcome, ToolOutput, ToolRegistry,
};
use naparnik_tools::fs::{EditFile, Glob, Grep, ListDir, ReadFile, WriteFile};
use serde_json::{Value, json};
use tempfile::TempDir;

const STALE: &str =
    "the file has changed or was not read: read it again, then retry in your next answer";

fn setup() -> (TempDir, ToolContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let ctx = ToolContext::new(root.clone(), root);
    (dir, ctx)
}

fn root(ctx: &ToolContext) -> &Path {
    &ctx.project_root
}

async fn call(tool: &dyn Tool, ctx: &ToolContext, args: Value) -> ToolOutput {
    tool.run(args, ctx).await
}

async fn ok(tool: &dyn Tool, ctx: &ToolContext, args: Value) -> String {
    let out = call(tool, ctx, args.clone()).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{args}: {}", out.text);
    out.text
}

async fn err(tool: &dyn Tool, ctx: &ToolContext, args: Value) -> String {
    let out = call(tool, ctx, args.clone()).await;
    assert_eq!(out.status, ToolOutcome::Error, "{args}: {}", out.text);
    out.text
}

fn write(ctx: &ToolContext, rel: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
    let path = root(ctx).join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, bytes).unwrap();
    path
}

fn dir_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn registers_six_tools_once() {
    let mut registry = ToolRegistry::new();
    naparnik_tools::register_file_tools(&mut registry).unwrap();
    assert_eq!(
        registry.names(),
        [
            "read_file",
            "list_dir",
            "glob",
            "grep",
            "edit_file",
            "write_file"
        ]
    );
    for tool in registry.client_tools() {
        assert_eq!(tool.parameters["type"], "object", "{}", tool.name);
        assert!(tool.parameters["required"].is_array(), "{}", tool.name);
        assert!(!tool.description.is_empty());
    }
    assert!(naparnik_tools::register_file_tools(&mut registry).is_err());
}

#[test]
fn risk_paths_and_summary() {
    let (_tmp, base) = setup();
    let root = base.project_root.join("proj");
    let ctx = ToolContext::new(root.join("sub"), root);
    let args = json!({"path": "a/b.bsl", "old_string": "x", "new_string": "y"});
    assert_eq!(ReadFile.risk(&args, &ctx), Risk::ReadOnly);
    assert_eq!(Grep.risk(&args, &ctx), Risk::ReadOnly);
    assert_eq!(EditFile.risk(&args, &ctx), Risk::Edit);
    assert_eq!(WriteFile.risk(&args, &ctx), Risk::Edit);
    assert_eq!(
        ReadFile.paths(&args, &ctx),
        [PathAccess::Read(PathBuf::from("a/b.bsl"))]
    );
    assert_eq!(
        EditFile.paths(&args, &ctx),
        [PathAccess::Write(PathBuf::from("a/b.bsl"))]
    );
    assert_eq!(
        WriteFile.paths(&args, &ctx),
        [PathAccess::Write(PathBuf::from("a/b.bsl"))]
    );
    assert_eq!(
        Glob.paths(&json!({"pattern": "*"}), &ctx),
        [PathAccess::Read(PathBuf::from("."))]
    );
    assert_eq!(EditFile.summary(&args, &ctx), "sub/a/b.bsl");
    assert_eq!(ListDir.summary(&json!({"path": ".."}), &ctx), ".");
    let outside = base.project_root.join("etc").join("passwd");
    assert_eq!(
        ReadFile.summary(&json!({"path": "../../etc/passwd"}), &ctx),
        outside.display().to_string()
    );
    assert_eq!(Grep.summary(&json!({"pattern": "x"}), &ctx), "sub");
    assert!(ReadFile.paths(&json!({}), &ctx).is_empty());
}

#[tokio::test]
async fn bad_arguments_are_russian_errors() {
    let (_dir, ctx) = setup();
    assert!(err(&ReadFile, &ctx, json!({})).await.contains("path"));
    assert!(
        err(&ReadFile, &ctx, json!({"path": "x", "offset": "abc"}))
            .await
            .contains("offset")
    );
    assert!(
        err(&ReadFile, &ctx, json!("x"))
            .await
            .contains("JSON object")
    );
    assert!(
        err(&EditFile, &ctx, json!({"path": "x", "old_string": "a"}))
            .await
            .contains("new_string")
    );
    assert!(
        err(&Grep, &ctx, json!({"pattern": "("}))
            .await
            .contains("regular expression")
    );
    assert!(
        err(&Glob, &ctx, json!({"pattern": "a[" }))
            .await
            .contains("glob")
    );
    assert!(
        err(&ReadFile, &ctx, json!({"path": "nope.txt"}))
            .await
            .contains("not found")
    );
}

#[tokio::test]
async fn read_with_offset_limit_and_line_numbers() {
    let (_dir, ctx) = setup();
    let body: String = (1..=10).map(|i| format!("line {i}\n")).collect();
    write(&ctx, "a.txt", body);
    let all = ok(&ReadFile, &ctx, json!({"path": "a.txt"})).await;
    assert!(all.starts_with("1\tline 1\n2\tline 2\n"), "{all}");
    assert!(all.ends_with("10\tline 10"), "{all}");
    let part = ok(
        &ReadFile,
        &ctx,
        json!({"path": "a.txt", "offset": 3, "limit": 2}),
    )
    .await;
    assert!(part.starts_with("3\tline 3\n4\tline 4\n"), "{part}");
    assert!(!part.contains("line 5"), "{part}");
    assert!(part.contains("offset=5"), "{part}");
    assert!(
        err(&ReadFile, &ctx, json!({"path": "a.txt", "offset": 11}))
            .await
            .contains("offset 11")
    );
    // At most 2000 lines per call.
    let big: String = (1..=2500).map(|i| format!("{i}\n")).collect();
    write(&ctx, "big.txt", big);
    let out = ok(&ReadFile, &ctx, json!({"path": "big.txt", "limit": 5000})).await;
    assert!(
        out.contains("\n2000\t2000\n"),
        "{}",
        &out[out.len() - 200..]
    );
    assert!(!out.contains("2001\t"));
    assert!(out.contains("offset=2001"));
    write(&ctx, "empty.txt", "");
    assert_eq!(
        ok(&ReadFile, &ctx, json!({"path": "empty.txt"})).await,
        "(the file is empty)"
    );
}

/// The line that says where to read on counts too, and it is there only when it is needed.
#[tokio::test]
async fn a_read_keeps_to_the_size_of_an_answer() {
    let (_dir, mut ctx) = setup();
    let wide = format!("{}\n", "x".repeat(1996)).repeat(16);
    write(&ctx, "wide.txt", wide);
    let part = ok(&ReadFile, &ctx, json!({"path": "wide.txt", "limit": 15})).await;
    assert!(part.chars().count() <= 30_000, "{}", part.chars().count());
    assert!(part.ends_with("lines 1-14 of 16 shown; to read on, pass offset=15"));

    // Read to the end in parts of any size: each line once.
    let body: String = (1..=40).map(|n| format!("line {n}\n")).collect();
    write(&ctx, "a.txt", &body);
    let whole = ok(&ReadFile, &ctx, json!({"path": "a.txt"})).await;
    let size = whole.chars().count();
    for most in (80..size).step_by(7) {
        ctx.limits.max_output_chars = most;
        let (mut lines, mut offset) = (Vec::new(), 1);
        while offset <= 40 {
            let out = ok(&ReadFile, &ctx, json!({"path": "a.txt", "offset": offset})).await;
            assert!(out.chars().count() <= most, "{most}: {out}");
            let (shown, next) = out.rsplit_once("\n… lines ").unwrap_or((&out, "=41"));
            lines.extend(shown.lines().map(str::to_owned));
            offset = next.rsplit_once('=').unwrap().1.parse().unwrap();
        }
        assert_eq!(lines.join("\n"), whole, "{most}");
    }
    ctx.limits.max_output_chars = size;
    assert_eq!(ok(&ReadFile, &ctx, json!({"path": "a.txt"})).await, whole);
}

/// Lines that fit with the short form of the last line are shown with it, and an answer that names
/// lines as shown has them.
#[tokio::test]
async fn a_line_that_fits_a_small_answer_is_shown() {
    let (_dir, mut ctx) = setup();
    write(&ctx, "a.txt", "alpha\nbeta\n");
    let long = "… lines 1-1 of 2 shown; to read on, pass offset=2";
    for most in 0..70 {
        ctx.limits.max_output_chars = most;
        let first = json!({"path": "a.txt", "limit": 1});
        let expected = match most {
            57.. => format!("1\talpha\n{long}"),
            18.. => "1\talpha\n… offset=2".to_owned(),
            10.. => "… offset=2".to_owned(),
            _ => String::new(),
        };
        assert_eq!(ok(&ReadFile, &ctx, first).await, expected, "{most}");
        // Both lines, and the last one alone: nothing comes after it.
        let both = ok(&ReadFile, &ctx, json!({"path": "a.txt"})).await;
        let whole = "1\talpha\n2\tbeta";
        assert_eq!(both, if most >= 14 { whole } else { &expected }, "{most}");
        let last = ok(&ReadFile, &ctx, json!({"path": "a.txt", "offset": 2})).await;
        assert_eq!(last, if most >= 6 { "2\tbeta" } else { "" }, "{most}");
    }

    write(&ctx, "wide.txt", format!("{}\nb\n", "x".repeat(500)));
    for most in 0..500 {
        ctx.limits.max_output_chars = most;
        let out = ok(&ReadFile, &ctx, json!({"path": "wide.txt"})).await;
        assert!(out.chars().count() <= most, "{most}: {out}");
        let shown = out.starts_with("1\tx") && out.contains("[line cut, 500 characters in all]");
        assert!(shown || !out.contains("lines 1-1"), "{most}: {out}");
        assert_eq!(shown, most >= 49, "{most}: {out}");
    }

    write(&ctx, "empty.txt", "");
    for most in 0..30 {
        ctx.limits.max_output_chars = most;
        let out = ok(&ReadFile, &ctx, json!({"path": "empty.txt"})).await;
        let whole = "(the file is empty)";
        assert_eq!(out, whole[..most.min(whole.len())]);
    }
}

#[tokio::test]
async fn a_line_longer_than_an_answer_is_cut() {
    let (_dir, mut ctx) = setup();
    write(&ctx, "a.txt", format!("{}\nb\n", "ж".repeat(500)));
    ctx.limits.max_output_chars = 200;
    let out = ok(&ReadFile, &ctx, json!({"path": "a.txt"})).await;
    assert_eq!(out.chars().count(), 200);
    assert!(out.starts_with("1\tжжж"), "{out}");
    assert!(
        out.ends_with(
            "ж… [line cut, 500 characters in all]\n\
             … lines 1-1 of 2 shown; to read on, pass offset=2"
        ),
        "{out}"
    );
    for most in 0..500 {
        ctx.limits.max_output_chars = most;
        for (offset, end, least) in [(1, "offset=2", 10), (2, "b", 3)] {
            let out = ok(&ReadFile, &ctx, json!({"path": "a.txt", "offset": offset})).await;
            assert!(out.chars().count() <= most, "{most}: {out}");
            // The place to read on is named as a whole or not at all.
            assert_eq!(out.ends_with(end), most >= least, "{most}: {out}");
        }
    }
}

#[tokio::test]
async fn long_lines_are_cut() {
    let (_dir, ctx) = setup();
    write(&ctx, "long.txt", format!("{}\nshort\n", "я".repeat(5000)));
    let out = ok(&ReadFile, &ctx, json!({"path": "long.txt"})).await;
    let first = out.lines().next().unwrap();
    assert_eq!(first.chars().filter(|c| *c == 'я').count(), 2000);
    assert!(first.contains("5000"), "{first}");
    assert!(out.ends_with("2\tshort"));
}

#[tokio::test]
async fn binary_file_is_refused() {
    let (_dir, ctx) = setup();
    write(&ctx, "img.bin", b"PNG\x00\x01\x02text");
    let text = err(&ReadFile, &ctx, json!({"path": "img.bin"})).await;
    assert!(text.contains("binary file"), "{text}");
    // Not recorded: editing it is refused.
    let path = root(&ctx).join("img.bin");
    assert!(ctx.read_tracker.get(&path).is_none());
}

#[tokio::test]
async fn windows_1251_read_and_edit_keep_encoding() {
    let (_dir, ctx) = setup();
    // "Процедура Тест()\r\n\tВозврат 1;\r\nКонецПроцедуры\r\n" in Windows-1251.
    let (raw, _, _) =
        encoding_rs::WINDOWS_1251.encode("Процедура Тест()\r\n\tВозврат 1;\r\nКонецПроцедуры\r\n");
    let path = write(&ctx, "Модуль.bsl", &raw);
    let out = ok(&ReadFile, &ctx, json!({"path": "Модуль.bsl"})).await;
    assert!(out.contains("2\t\tВозврат 1;"), "{out}");
    assert!(!out.contains('\r'));
    let rec = ctx.read_tracker.get(&path).unwrap();
    assert_eq!(
        (rec.encoding, rec.bom, rec.line_ending),
        (TextEncoding::Windows1251, false, LineEnding::CrLf)
    );
    ok(
        &EditFile,
        &ctx,
        json!({"path": "Модуль.bsl", "old_string": "\tВозврат 1;\n", "new_string": "\tВозврат 2;\n\tВозврат 3;\n"}),
    )
    .await;
    let (expected, _, _) = encoding_rs::WINDOWS_1251
        .encode("Процедура Тест()\r\n\tВозврат 2;\r\n\tВозврат 3;\r\nКонецПроцедуры\r\n");
    assert_eq!(fs::read(&path).unwrap(), expected.as_ref());
    // Characters missing from Windows-1251 are refused, the file stays.
    let text = err(
        &EditFile,
        &ctx,
        json!({"path": "Модуль.bsl", "old_string": "Тест", "new_string": "Тест🙂"}),
    )
    .await;
    assert!(text.contains("Windows-1251"), "{text}");
    assert_eq!(fs::read(&path).unwrap(), expected.as_ref());
}

fn utf16le_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

#[tokio::test]
async fn utf16le_with_bom_and_crlf_read_and_edit_keep_form() {
    let (_dir, ctx) = setup();
    let path = write(
        &ctx,
        "u16.txt",
        utf16le_bom("Первая\r\nВторая\r\nТретья\r\n"),
    );
    let out = ok(&ReadFile, &ctx, json!({"path": "u16.txt"})).await;
    assert_eq!(out, "1\tПервая\n2\tВторая\n3\tТретья");
    let edited = ok(
        &EditFile,
        &ctx,
        json!({"path": "u16.txt", "old_string": "Вторая\nТретья", "new_string": "2\n3"}),
    )
    .await;
    assert!(
        edited.contains("-Вторая") && edited.contains("+2"),
        "{edited}"
    );
    assert_eq!(
        fs::read(&path).unwrap(),
        utf16le_bom("Первая\r\n2\r\n3\r\n")
    );
    // The tracker is refreshed: a second edit works without reading again.
    ok(
        &EditFile,
        &ctx,
        json!({"path": "u16.txt", "old_string": "Первая", "new_string": "1"}),
    )
    .await;
    assert_eq!(fs::read(&path).unwrap(), utf16le_bom("1\r\n2\r\n3\r\n"));
}

#[tokio::test]
async fn utf8_bom_is_kept() {
    let (_dir, ctx) = setup();
    let path = write(&ctx, "bom.bsl", b"\xEF\xBB\xBFa = 1;\nb = 2;\n");
    ok(&ReadFile, &ctx, json!({"path": "bom.bsl"})).await;
    ok(
        &EditFile,
        &ctx,
        json!({"path": "bom.bsl", "old_string": "b = 2;", "new_string": "b = 3;"}),
    )
    .await;
    assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFa = 1;\nb = 3;\n");
}

#[tokio::test]
async fn edit_match_rules() {
    let (_dir, ctx) = setup();
    let path = write(
        &ctx,
        "m.bsl",
        "Процедура А()\n    Сообщить(\"привет\");\nКонецПроцедуры\n\nПроцедура Б()\n    Сообщить(\"привет\");\nКонецПроцедуры\n",
    );
    ok(&ReadFile, &ctx, json!({"path": "m.bsl"})).await;

    // 0 matches: the closest fragment with line numbers.
    let text = err(
        &EditFile,
        &ctx,
        json!({"path": "m.bsl", "old_string": "Процедура Б()\n  Сообщит(\"привет\");", "new_string": "x"}),
    )
    .await;
    assert!(text.contains("not found"), "{text}");
    assert!(
        text.contains("5\tПроцедура Б()\n6\t    Сообщить(\"привет\");"),
        "{text}"
    );

    // 2 matches without replace_all: the count, file untouched.
    let before = fs::read(&path).unwrap();
    let text = err(
        &EditFile,
        &ctx,
        json!({"path": "m.bsl", "old_string": "Сообщить(\"привет\");", "new_string": "Сообщить(\"пока\");"}),
    )
    .await;
    assert!(text.contains(" 2 "), "{text}");
    assert_eq!(fs::read(&path).unwrap(), before);

    // replace_all replaces both.
    let out = ok(
        &EditFile,
        &ctx,
        json!({"path": "m.bsl", "old_string": "Сообщить(\"привет\");", "new_string": "Сообщить(\"пока\");", "replace_all": true}),
    )
    .await;
    assert!(out.contains("replacements: 2"), "{out}");
    let now = fs::read_to_string(&path).unwrap();
    assert_eq!(now.matches("пока").count(), 2);
    assert!(!now.contains("привет"));

    // A unique match is replaced once.
    ok(
        &EditFile,
        &ctx,
        json!({"path": "m.bsl", "old_string": "Процедура Б()", "new_string": "Процедура В()"}),
    )
    .await;
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("Процедура В()\n")
    );
}

#[tokio::test]
async fn oversized_replace_all_is_refused_even_in_the_preview() {
    let (_dir, ctx) = setup();
    let original = "A".repeat(100_000);
    let path = write(&ctx, "many.txt", &original);
    ok(&ReadFile, &ctx, json!({"path": "many.txt"})).await;
    let args = json!({
        "path": "many.txt", "old_string": "A", "new_string": "B".repeat(1024), "replace_all": true
    });
    assert!(EditFile.preview(&args, &ctx).is_none());
    let reason = err(&EditFile, &ctx, args).await;
    assert!(reason.contains("32 MiB"), "{reason}");
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[tokio::test]
async fn a_long_diff_line_is_cut_in_the_preview_and_display_only() {
    let (_dir, ctx) = setup();
    let tail = "x".repeat(1_000_000);
    let path = write(&ctx, "long.txt", format!("A{tail}"));
    ok(&ReadFile, &ctx, json!({"path": "long.txt"})).await;
    let args = json!({"path": "long.txt", "old_string": "A", "new_string": "B"});
    let preview = EditFile.preview(&args, &ctx).unwrap();
    assert!(preview.len() < 5000 && preview.contains("line cut"));
    let out = call(&EditFile, &ctx, args).await;
    assert_eq!(out.status, ToolOutcome::Ok);
    assert_eq!(out.display.unwrap(), preview);
    assert_eq!(fs::read_to_string(path).unwrap(), format!("B{tail}"));
}

#[tokio::test]
async fn long_line_previews_keep_the_change_after_a_long_common_prefix() {
    let (_dir, ctx) = setup();
    let prefix = "я".repeat(3999);
    let suffix = "z".repeat(998);
    let path = write(&ctx, "long.txt", format!("{prefix}old{suffix}"));
    ok(&ReadFile, &ctx, json!({"path": "long.txt"})).await;
    let args = json!({"path": "long.txt", "old_string": "old", "new_string": "new"});
    let preview = EditFile.preview(&args, &ctx).unwrap();
    let removed = preview
        .lines()
        .find(|s| s.starts_with('-') && s.contains("old"))
        .unwrap();
    let added = preview
        .lines()
        .find(|s| s.starts_with('+') && s.contains("new"))
        .unwrap();
    assert_ne!(&removed[1..], &added[1..]);
    assert!(removed.contains("яoldz") && added.contains("яnewz"));
    assert!(preview.contains("line cut") && !preview.contains(&prefix));
    let out = call(&EditFile, &ctx, args).await;
    assert_eq!(out.display.as_deref(), Some(preview.as_str()));
    assert!(out.text.ends_with(&preview));
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        format!("{prefix}new{suffix}")
    );
}

#[tokio::test]
async fn a_new_empty_file_is_a_change_even_if_only_the_bom_is_written() {
    let (_dir, ctx) = setup();
    for (path, content) in [("empty", ""), ("marked", "\u{feff}")] {
        let args = json!({"path":path, "content":content});
        let preview = WriteFile.preview(&args, &ctx).unwrap();
        assert!(preview.contains("[new empty file]"), "{preview}");
        assert_eq!(preview.contains("UTF-8 BOM"), !content.is_empty());
        assert!(!root(&ctx).join(path).exists());
        let out = call(&WriteFile, &ctx, args.clone()).await;
        assert_eq!(out.display.unwrap(), preview);
        assert_eq!(fs::read(root(&ctx).join(path)).unwrap(), content.as_bytes());
        assert_eq!(WriteFile.preview(&args, &ctx).unwrap(), "(no changes)");
    }
}

#[tokio::test]
async fn a_length_change_in_repeating_text_counts_one_incomplete_line() {
    let (_dir, ctx) = setup();
    let old = "0,1,".repeat(1250);
    write(&ctx, "f", &old);
    ok(&ReadFile, &ctx, json!({"path":"f"})).await;
    let mut next = format!("7,{old}");
    next.replace_range(3000..3001, "9");
    let args = json!({"path":"f","content":next});
    let diff = WriteFile.preview(&args, &ctx).unwrap();
    assert!(
        diff.contains("[changed lines not fully shown: 1]"),
        "{diff}"
    );
}

#[tokio::test]
async fn the_preview_counts_more_changes_in_a_long_line_only_when_they_are_hidden() {
    let (_dir, ctx) = setup();
    let mut line = "x".repeat(5000);
    line.replace_range(10..11, "A");
    line.replace_range(3000..3001, "A");
    write(&ctx, "f", &line);
    ok(&ReadFile, &ctx, json!({"path": "f"})).await;
    let args = json!({"path":"f", "old_string":"A", "new_string":"B", "replace_all":true});
    let preview = EditFile.preview(&args, &ctx).unwrap();
    assert!(preview.contains("xBx") && preview.contains("[changed lines not fully shown: 1]"));
    let out = call(&EditFile, &ctx, args).await;
    assert_eq!(out.display.unwrap(), preview);
    line.replace_range(3000..3001, "B");
    let one = json!({"path":"f", "content":line});
    assert!(
        !WriteFile
            .preview(&one, &ctx)
            .unwrap()
            .contains("changed lines not fully shown")
    );
}

#[tokio::test]
async fn inserted_deleted_and_moved_neighbours_do_not_hide_a_late_change() {
    let (_dir, ctx) = setup();
    let pad = "x".repeat(4000);
    let tail = "y".repeat(997);
    let a = format!("{pad}old{tail}\n");
    let b = format!("{pad}new{tail}\n");
    for (before, after) in [
        (a.clone(), format!("extra\n{b}")),
        (format!("extra\n{a}"), b.clone()),
        (format!("short\n{a}"), format!("{b}other\n")),
    ] {
        write(&ctx, "f", before);
        ok(&ReadFile, &ctx, json!({"path": "f"})).await;
        let args = json!({"path":"f", "content":after});
        let preview = WriteFile.preview(&args, &ctx).unwrap();
        assert!(preview.contains("xoldy") && preview.contains("xnewy"));
        assert!(!preview.contains("changed lines not fully shown"));
    }
}

#[tokio::test]
async fn reordered_lines_cannot_turn_into_identical_excerpts_without_a_warning() {
    let (_dir, ctx) = setup();
    let a = "a".repeat(3000);
    let b = "b".repeat(3000);
    let common = "c".repeat(150);
    write(&ctx, "f", format!("{a}{common}X\n{b}{common}Y\n"));
    ok(&ReadFile, &ctx, json!({"path": "f"})).await;
    let args = json!({"path":"f", "content":format!("{b}{common}X\n{a}{common}Y\n")});
    let preview = WriteFile.preview(&args, &ctx).unwrap();
    assert!(
        preview.contains("[changed lines not fully shown: 2]"),
        "{preview}"
    );
}

#[tokio::test]
async fn a_cut_insertion_or_a_replacement_past_the_window_is_reported() {
    let (_dir, ctx) = setup();
    let long = "a".repeat(5000);
    let args = json!({"path":"f", "content":long});
    let added = WriteFile.preview(&args, &ctx).unwrap();
    assert!(added.contains("[changed lines not fully shown: 1]"));
    write(&ctx, "f", "b".repeat(5000));
    ok(&ReadFile, &ctx, json!({"path": "f"})).await;
    assert!(
        WriteFile
            .preview(&args, &ctx)
            .unwrap()
            .contains("[changed lines not fully shown: 1]")
    );
}

#[tokio::test]
async fn carriage_returns_inside_or_at_the_end_of_a_line_stay_in_the_diff() {
    let (_dir, ctx) = setup();
    let original = format!("{}\rold\nend", "a".repeat(3000));
    write(&ctx, "f", &original);
    ok(&ReadFile, &ctx, json!({"path": "f"})).await;
    let args = json!({"path":"f", "content":format!("{}\r", original.replace("old", "new"))});
    let preview = WriteFile.preview(&args, &ctx).unwrap();
    assert!(preview.contains("\rold") && preview.contains("\rnew"));
    assert!(preview.contains("\n-end\n") && preview.contains("\n+end\r"));
}

#[tokio::test]
async fn both_sides_stay_aligned_when_only_the_new_line_exceeds_the_limit() {
    let (_dir, ctx) = setup();
    let prefix = "x".repeat(1999);
    write(&ctx, "f", format!("{prefix}A\n"));
    ok(&ReadFile, &ctx, json!({"path": "f"})).await;
    let args = json!({"path": "f", "content": format!("{prefix}BC\n")});
    let preview = WriteFile.preview(&args, &ctx).unwrap();
    let context = "x".repeat(100);
    assert!(preview.lines().any(|s| s == format!("-{context}A")));
    assert!(preview.lines().any(|s| s == format!("+{context}BC")));
}

#[tokio::test]
async fn both_omissions_are_marked_and_their_hidden_characters_reported() {
    let (_dir, ctx) = setup();
    let padding = "x".repeat(4000);
    let text = format!("\u{200b}{padding}old{padding}\u{202e}\n");
    write(&ctx, "f", text);
    ok(&ReadFile, &ctx, json!({"path": "f"})).await;
    let args = json!({"path": "f", "old_string": "old", "new_string": "new"});
    let preview = EditFile.preview(&args, &ctx).unwrap();
    assert_eq!(preview.matches("line cut, first").count(), 2);
    assert_eq!(preview.matches("line cut, last").count(), 2);
    assert_eq!(
        preview.matches("invisible or control characters").count(),
        4
    );
    assert!(!preview.contains(['\u{200b}', '\u{202e}']));
    assert!(preview.contains("xoldx") && preview.contains("xnewx"));
}

#[tokio::test]
async fn the_diff_pairs_lines_in_a_block_and_keeps_an_appended_character() {
    let (_dir, ctx) = setup();
    let a = "a".repeat(3000);
    let b = "b".repeat(5000);
    write(&ctx, "long.txt", format!("{a}old\n{b}"));
    ok(&ReadFile, &ctx, json!({"path": "long.txt"})).await;
    let args = json!({"path": "long.txt", "content": format!("{a}new\n{b}!")});
    let preview = WriteFile.preview(&args, &ctx).unwrap();
    for fragment in ["aold", "anew", "b!"] {
        assert!(preview.contains(fragment), "{fragment}");
    }
    let out = call(&WriteFile, &ctx, args).await;
    assert_eq!(out.display.unwrap(), preview);
}

#[tokio::test]
async fn edit_result_has_a_diff_and_display() {
    let (_dir, ctx) = setup();
    write(&ctx, "src/d.txt", "one\ntwo\nthree\n");
    ok(&ReadFile, &ctx, json!({"path": "src/d.txt"})).await;
    let out = call(
        &EditFile,
        &ctx,
        json!({"path": "src/d.txt", "old_string": "two", "new_string": "TWO"}),
    )
    .await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert!(out.text.contains("\n-two\n+TWO"), "{}", out.text);
    assert!(out.text.contains("a/src/d.txt"), "{}", out.text);
    let display = out.display.unwrap();
    assert!(
        display.contains("-two") && display.contains("+TWO"),
        "{display}"
    );
}

/// The approval preview of an edit is the diff the edit then writes; computing it changes
/// nothing on disk. A call that would fail has no preview.
#[tokio::test]
async fn edit_preview_is_the_diff_of_the_edit_and_changes_nothing() {
    let (_dir, ctx) = setup();
    let path = write(&ctx, "src/p.txt", "one\ntwo\nthree\n");
    let args = json!({"path": "src/p.txt", "old_string": "two", "new_string": "TWO"});
    // Not read yet: the edit would be refused, so there is nothing to preview.
    assert_eq!(EditFile.preview(&args, &ctx), None);
    ok(&ReadFile, &ctx, json!({"path": "src/p.txt"})).await;
    let mtime = fs::metadata(&path).unwrap().modified().unwrap();
    let preview = EditFile.preview(&args, &ctx).unwrap();
    assert!(preview.contains("\n-two\n+TWO"), "{preview}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "one\ntwo\nthree\n");
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), mtime);
    assert_eq!(dir_names(&root(&ctx).join("src")), ["p.txt"]);
    // Previewing twice gives the same; then the edit writes exactly that diff.
    assert_eq!(EditFile.preview(&args, &ctx).unwrap(), preview);
    let out = call(&EditFile, &ctx, args).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert_eq!(out.display.unwrap(), preview);
    for bad in [
        json!({"path": "src/p.txt", "old_string": "нет такого", "new_string": "x"}),
        json!({"path": "src/p.txt", "old_string": "e", "new_string": "3"}),
        json!({"path": "src/p.txt"}),
        json!({"path": "src", "old_string": "a", "new_string": "b"}),
    ] {
        assert_eq!(EditFile.preview(&bad, &ctx), None, "{bad}");
    }
}

/// `write_file`'s preview: the diff against the file it replaces, or against nothing for a new
/// file (whose directories are not made by the preview).
#[tokio::test]
async fn write_preview_is_the_diff_of_the_write_and_changes_nothing() {
    let (_dir, ctx) = setup();
    let path = write(&ctx, "w.txt", "old\nsame\n");
    let args = json!({"path": "w.txt", "content": "new\nsame\n"});
    assert_eq!(WriteFile.preview(&args, &ctx), None);
    ok(&ReadFile, &ctx, json!({"path": "w.txt"})).await;
    let preview = WriteFile.preview(&args, &ctx).unwrap();
    assert!(preview.contains("-old\n+new"), "{preview}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "old\nsame\n");
    let out = call(&WriteFile, &ctx, args).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert_eq!(out.display.unwrap(), preview);

    let args = json!({"path": "new/dir/n.txt", "content": "a\nb\n"});
    let preview = WriteFile.preview(&args, &ctx).unwrap();
    assert!(preview.contains("+a\n+b"), "{preview}");
    assert!(!root(&ctx).join("new").exists());
    let out = call(&WriteFile, &ctx, args).await;
    assert_eq!(out.display.unwrap(), preview);
    assert_eq!(WriteFile.preview(&json!({"path": "x.txt"}), &ctx), None);
}

/// A preview is capped like the result's diff.
#[tokio::test]
async fn a_long_preview_is_capped_like_the_result() {
    let (_dir, ctx) = setup();
    let content: String = (0..300).map(|i| format!("{i}\n")).collect();
    let args = json!({"path": "big.txt", "content": content});
    let preview = WriteFile.preview(&args, &ctx).unwrap();
    let out = call(&WriteFile, &ctx, args).await;
    assert_eq!(out.display.unwrap(), preview);
    assert!(preview.lines().count() < 300, "{}", preview.lines().count());
}

#[tokio::test]
async fn edit_without_read_is_refused() {
    let (_dir, ctx) = setup();
    let path = write(&ctx, "n.txt", "abc\n");
    let text = err(
        &EditFile,
        &ctx,
        json!({"path": "n.txt", "old_string": "abc", "new_string": "x"}),
    )
    .await;
    assert_eq!(text, STALE);
    assert_eq!(fs::read_to_string(&path).unwrap(), "abc\n");
    // A missing file is a different error.
    let text = err(
        &EditFile,
        &ctx,
        json!({"path": "gone.txt", "old_string": "abc", "new_string": "x"}),
    )
    .await;
    assert!(text.contains("write_file"), "{text}");
}

#[tokio::test]
async fn a_failed_read_neither_grants_a_write_nor_refreshes_a_stale_read() {
    for read_first in [false, true] {
        let (_dir, ctx) = setup();
        let path = write(&ctx, "m.bsl", "first\nsecond\n");
        if read_first {
            ok(&ReadFile, &ctx, json!({"path": "m.bsl"})).await;
        }
        let before = ctx.read_tracker.get(&path);
        fs::write(&path, "mine\n").unwrap();
        let failure = err(&ReadFile, &ctx, json!({"path": "m.bsl", "offset": 2})).await;
        assert!(failure.contains("offset 2"), "{failure}");
        let args = json!({"path": "m.bsl", "content": "replacement\n"});
        assert_eq!(err(&WriteFile, &ctx, args).await, STALE);
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine\n");
        assert_eq!(ctx.read_tracker.get(&path), before);
    }
}

#[tokio::test]
async fn a_successful_read_of_an_empty_file_still_allows_a_write() {
    let (_dir, ctx) = setup();
    let path = write(&ctx, "empty.txt", "");
    ok(&ReadFile, &ctx, json!({"path": "empty.txt"})).await;
    let args = json!({"path": "empty.txt", "content": "first line"});
    ok(&WriteFile, &ctx, args).await;
    assert_eq!(fs::read_to_string(path).unwrap(), "first line");
}

#[tokio::test]
async fn same_size_and_mtime_do_not_hide_a_change_from_either_writer() {
    let (_dir, ctx) = setup();
    let path = write(&ctx, "m.bsl", "A = 1;");
    ok(&ReadFile, &ctx, json!({"path": "m.bsl"})).await;
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, "A = 2;").unwrap();
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), time);

    let rewrite = json!({"path": "m.bsl", "content": "B = 1;"});
    assert_eq!(WriteFile.preview(&rewrite, &ctx), None);
    assert_eq!(err(&WriteFile, &ctx, rewrite).await, STALE);
    let change = json!({"path": "m.bsl", "old_string": "A", "new_string": "B"});
    assert_eq!(EditFile.preview(&change, &ctx), None);
    assert_eq!(err(&EditFile, &ctx, change).await, STALE);
    assert_eq!(fs::read_to_string(path).unwrap(), "A = 2;");
}

#[tokio::test]
async fn edit_after_change_on_disk_is_refused() {
    let (_dir, ctx) = setup();
    let path = write(&ctx, "c.txt", "abc\n");
    ok(&ReadFile, &ctx, json!({"path": "c.txt"})).await;
    fs::write(&path, "abc changed elsewhere\n").unwrap();
    let text = err(
        &EditFile,
        &ctx,
        json!({"path": "c.txt", "old_string": "abc", "new_string": "x"}),
    )
    .await;
    assert_eq!(text, STALE);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "abc changed elsewhere\n"
    );
    // After reading again the edit goes through.
    ok(&ReadFile, &ctx, json!({"path": "c.txt"})).await;
    ok(
        &EditFile,
        &ctx,
        json!({"path": "c.txt", "old_string": "abc", "new_string": "x"}),
    )
    .await;
    assert_eq!(fs::read_to_string(&path).unwrap(), "x changed elsewhere\n");
}

#[tokio::test]
async fn a_new_utf8_module_keeps_its_bom_on_the_next_edit() {
    let (_dir, ctx) = setup();
    let args = json!({"path": "m.bsl", "content": "\u{feff}A = 1;\n"});
    ok(&WriteFile, &ctx, args).await;
    let path = root(&ctx).join("m.bsl");
    assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFA = 1;\n");
    let edit = json!({"path": "m.bsl", "old_string": "1", "new_string": "2"});
    ok(&EditFile, &ctx, edit).await;
    assert_eq!(fs::read(path).unwrap(), b"\xEF\xBB\xBFA = 2;\n");
}

#[tokio::test]
async fn adding_only_a_utf8_bom_is_a_visible_change() {
    let (_dir, ctx) = setup();
    let path = write(&ctx, "m.bsl", "same\n");
    ok(&ReadFile, &ctx, json!({"path": "m.bsl"})).await;
    let args = json!({"path": "m.bsl", "content": "\u{feff}same\n"});
    let preview = WriteFile.preview(&args, &ctx).unwrap();
    assert!(preview.contains("UTF-8 BOM") && !preview.contains("no changes"));
    assert_eq!(fs::read(&path).unwrap(), b"same\n");
    let out = call(&WriteFile, &ctx, args.clone()).await;
    assert!(out.text.ends_with(&preview));
    assert_eq!(out.display.unwrap(), preview);
    assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFsame\n");
    assert_eq!(WriteFile.preview(&args, &ctx).unwrap(), "(no changes)");
}

#[tokio::test]
async fn write_file_treats_a_leading_bom_as_encoding_information() {
    let (_dir, ctx) = setup();
    for (old, expected) in [
        (b"\xEF\xBB\xBFold".to_vec(), b"\xEF\xBB\xBFnew".to_vec()),
        (b"old".to_vec(), b"\xEF\xBB\xBFnew".to_vec()),
        (utf16le_bom("old"), utf16le_bom("new")),
        (vec![0xc0], b"new".to_vec()), // Windows-1251
    ] {
        let adds_bom = old == b"old";
        let path = write(&ctx, "m.bsl", old);
        ok(&ReadFile, &ctx, json!({"path": "m.bsl"})).await;
        let args = json!({"path": "m.bsl", "content": "\u{feff}new"});
        let preview = WriteFile.preview(&args, &ctx).unwrap();
        assert!(preview.contains("+new") && !preview.contains('\u{feff}'));
        assert_eq!(preview.contains("UTF-8 BOM"), adds_bom);
        let out = call(&WriteFile, &ctx, args).await;
        assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
        assert_eq!(out.display.unwrap(), preview);
        assert_eq!(fs::read(path).unwrap(), expected);
    }
}

#[tokio::test]
async fn write_file_rules() {
    let (_dir, ctx) = setup();
    let path = write(&ctx, "old.txt", b"\xEF\xBB\xBFone\r\ntwo\r\n");
    let text = err(
        &WriteFile,
        &ctx,
        json!({"path": "old.txt", "content": "new\n"}),
    )
    .await;
    assert_eq!(text, STALE);
    assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFone\r\ntwo\r\n");

    // After reading, the replacement keeps BOM and CRLF, and shows a diff.
    ok(&ReadFile, &ctx, json!({"path": "old.txt"})).await;
    let out = call(
        &WriteFile,
        &ctx,
        json!({"path": "old.txt", "content": "one\nthree\n"}),
    )
    .await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert!(
        out.text.contains("-two") && out.text.contains("+three"),
        "{}",
        out.text
    );
    assert!(out.display.is_some());
    assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFone\r\nthree\r\n");

    // A new file (in a new directory): UTF-8 without BOM, LF; then editable without a read.
    let out = ok(
        &WriteFile,
        &ctx,
        json!({"path": "new/dir/f.txt", "content": "привет\r\nмир\n"}),
    )
    .await;
    assert!(out.contains("+привет"), "{out}");
    let new_path = root(&ctx).join("new/dir/f.txt");
    assert_eq!(fs::read(&new_path).unwrap(), "привет\nмир\n".as_bytes());
    ok(
        &EditFile,
        &ctx,
        json!({"path": "new/dir/f.txt", "old_string": "мир", "new_string": "свет"}),
    )
    .await;
    assert_eq!(fs::read_to_string(&new_path).unwrap(), "привет\nсвет\n");
    // A new file has the mode of any other new file, under whatever umask the tests run.
    #[cfg(unix)]
    {
        let ordinary = write(&ctx, "new/ordinary.txt", "");
        assert_eq!(mode_of(&new_path), mode_of(&ordinary));
    }
}

#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The mode a new file is to get under the umask of [`umask_probe`], in octal.
#[cfg(unix)]
const UMASK_MODE: &str = "NAPARNIK_UMASK_TEST_MODE";

/// The umask belongs to the whole process, and other tests run in this one: the check runs in
/// this test binary started again by a shell that has set the umask.
#[cfg(unix)]
#[test]
fn a_new_file_follows_the_umask() {
    for (umask, mode) in [("077", "600"), ("002", "664")] {
        let out = std::process::Command::new("sh")
            .args(["-c", "umask \"$1\"; shift; exec \"$@\"", "sh", umask])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "umask_probe", "--ignored", "--nocapture"])
            .env(UMASK_MODE, mode)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "umask {umask}: {stdout}\n{stderr}");
        assert!(stdout.contains("1 passed"), "did not run: {stdout}");
    }
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "run by a_new_file_follows_the_umask under a umask of its own"]
async fn umask_probe() {
    use std::os::unix::fs::PermissionsExt;
    let expected = u32::from_str_radix(&std::env::var(UMASK_MODE).unwrap(), 8).unwrap();
    let (_dir, ctx) = setup();
    ok(
        &WriteFile,
        &ctx,
        json!({"path": "new.txt", "content": "1\n"}),
    )
    .await;
    assert_eq!(mode_of(&root(&ctx).join("new.txt")), expected);
    // A file that is there keeps its mode, whatever the umask is.
    let old = write(&ctx, "old.txt", "1\n");
    fs::set_permissions(&old, fs::Permissions::from_mode(0o600)).unwrap();
    ok(&ReadFile, &ctx, json!({"path": "old.txt"})).await;
    ok(
        &EditFile,
        &ctx,
        json!({"path": "old.txt", "old_string": "1", "new_string": "2"}),
    )
    .await;
    assert_eq!(mode_of(&old), 0o600);
}

#[cfg(unix)]
#[tokio::test]
async fn edit_keeps_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, ctx) = setup();
    let path = write(&ctx, "run.sh", "echo a\n");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    ok(&ReadFile, &ctx, json!({"path": "run.sh"})).await;
    ok(
        &EditFile,
        &ctx,
        json!({"path": "run.sh", "old_string": "a", "new_string": "b"}),
    )
    .await;
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o755
    );
}

#[tokio::test]
async fn atomic_write_leaves_no_temp_files() {
    let (_dir, ctx) = setup();
    write(&ctx, "w/a.txt", "1\n2\n3\n");
    ok(&ReadFile, &ctx, json!({"path": "w/a.txt"})).await;
    for (old, new) in [("1", "one"), ("2", "two"), ("3", "three")] {
        ok(
            &EditFile,
            &ctx,
            json!({"path": "w/a.txt", "old_string": old, "new_string": new}),
        )
        .await;
    }
    ok(
        &WriteFile,
        &ctx,
        json!({"path": "w/b.txt", "content": "b\n"}),
    )
    .await;
    assert_eq!(dir_names(&root(&ctx).join("w")), ["a.txt", "b.txt"]);
    assert_eq!(
        fs::read_to_string(root(&ctx).join("w/a.txt")).unwrap(),
        "one\ntwo\nthree\n"
    );
}

#[tokio::test]
async fn list_dir_sorts_and_marks_directories() {
    let (_dir, ctx) = setup();
    write(&ctx, "b.txt", "");
    write(&ctx, "a/x.txt", "");
    write(&ctx, "c/y.txt", "");
    write(&ctx, ".hidden", "");
    let out = ok(&ListDir, &ctx, json!({"path": "."})).await;
    assert_eq!(out, ".hidden\na/\nb.txt\nc/");
    assert!(
        err(&ListDir, &ctx, json!({"path": "nope"}))
            .await
            .contains("not found")
    );
}

/// A temp root with `.git`, `.gitignore` ignoring `target/` and `*.log`.
fn gitignored_tree(ctx: &ToolContext) {
    fs::create_dir_all(root(ctx).join(".git")).unwrap();
    write(ctx, ".git/HEAD", "needle in git\n");
    write(ctx, ".gitignore", "target/\n*.log\n");
    write(ctx, "src/main.bsl", "// needle one\nx = 1;\n");
    write(ctx, "src/sub/deep.bsl", "y = 2;\n// NEEDLE two\n");
    write(ctx, "src/readme.txt", "needle text\n");
    write(ctx, "target/out.bsl", "needle ignored\n");
    write(ctx, "debug.log", "needle ignored\n");
    write(ctx, "data.bin", b"needle\x00\x01binary");
}

#[tokio::test]
async fn glob_respects_gitignore() {
    let (_dir, ctx) = setup();
    gitignored_tree(&ctx);
    let out = ok(&Glob, &ctx, json!({"pattern": "**/*.bsl"})).await;
    assert_eq!(out, "src/main.bsl\nsrc/sub/deep.bsl");
    let out = ok(&Glob, &ctx, json!({"pattern": "*.bsl", "path": "src"})).await;
    assert_eq!(out, "main.bsl");
    let all = ok(&Glob, &ctx, json!({"pattern": "**/*"})).await;
    assert!(
        !all.contains("target/") && !all.contains("debug.log") && !all.contains(".git/"),
        "{all}"
    );
    assert!(all.contains(".gitignore"), "{all}");
    assert_eq!(
        ok(&Glob, &ctx, json!({"pattern": "*.xyz"})).await,
        "nothing found"
    );
}

#[tokio::test]
async fn glob_caps_output() {
    let (_dir, ctx) = setup();
    for i in 0..1005 {
        write(&ctx, &format!("many/f{i:04}.txt"), "");
    }
    let out = ok(&Glob, &ctx, json!({"pattern": "**/*.txt"})).await;
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 1001);
    assert_eq!(lines[0], "many/f0000.txt");
    assert_eq!(lines[1000], "… 5 more");
}

#[tokio::test]
async fn grep_respects_gitignore_and_skips_binary() {
    let (_dir, ctx) = setup();
    gitignored_tree(&ctx);
    let out = ok(&Grep, &ctx, json!({"pattern": "needle"})).await;
    assert_eq!(
        out,
        "src/main.bsl:1:// needle one\nsrc/readme.txt:1:needle text"
    );
    let out = ok(
        &Grep,
        &ctx,
        json!({"pattern": "needle", "ignore_case": true, "glob": "*.bsl"}),
    )
    .await;
    assert_eq!(
        out,
        "src/main.bsl:1:// needle one\nsrc/sub/deep.bsl:2:// NEEDLE two"
    );
    let out = ok(
        &Grep,
        &ctx,
        json!({"pattern": "NEEDLE", "path": "src/sub", "context": 1}),
    )
    .await;
    assert_eq!(out, "deep.bsl-1-y = 2;\ndeep.bsl:2:// NEEDLE two");
    let out = ok(
        &Grep,
        &ctx,
        json!({"pattern": "x = 1", "path": "src/main.bsl"}),
    )
    .await;
    assert_eq!(out, "src/main.bsl:2:x = 1;");
    assert_eq!(
        ok(&Grep, &ctx, json!({"pattern": "zzz"})).await,
        "no matches found"
    );
}

#[tokio::test]
async fn grep_reports_large_files_even_when_nothing_else_matches() {
    let (_dir, mut ctx) = setup();
    let body = "marker\n".to_owned() + &"x".repeat(21 * 1024 * 1024);
    write(&ctx, "large.xml", body);
    let named = json!({"path": "large.xml", "pattern": "marker"});
    let error = err(&Grep, &ctx, named).await;
    assert!(
        error.contains("large.xml") && error.contains("20 MiB"),
        "{error}"
    );
    let none = ok(&Grep, &ctx, json!({"pattern": "marker"})).await;
    assert!(
        none.contains("skipped 1 over 20 MiB (large.xml)") && none.contains("no matches found"),
        "{none}"
    );

    write(&ctx, "hits.txt", "marker\n".repeat(30));
    ctx.limits.max_output_chars = 160;
    let counts = json!({"pattern": "marker", "output_mode": "count"});
    let count = ok(&Grep, &ctx, counts).await;
    assert!(count.contains("large.xml") && count.contains("total: 30 matching lines"));
    let pages = grep_pages(&ctx, json!({"pattern": "marker"})).await;
    assert!(pages.len() > 1);
    for page in &pages {
        assert!(page.chars().count() <= 160, "{page}");
        assert!(
            page.contains("large.xml") && page.contains("20 MiB"),
            "{page}"
        );
    }
    let hits = entries(&pages)
        .into_iter()
        .filter(|line| line.starts_with("hits.txt:"))
        .count();
    assert_eq!(hits, 30);
}

#[tokio::test]
async fn grep_ignores_large_binaries_but_reports_large_utf16_files() {
    let (_dir, ctx) = setup();
    let large = |name, bytes: &[u8]| {
        let path = write(&ctx, name, bytes);
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_len(21 * 1024 * 1024).unwrap();
    };
    large("binary.dat", b"\0data");
    let args = json!({"pattern": "needle"});
    assert_eq!(ok(&Grep, &ctx, args.clone()).await, "no matches found");
    large("wide.txt", &utf16le_bom("wide"));
    let text = ok(&Grep, &ctx, args).await;
    assert!(text.contains("skipped 1 over 20 MiB (wide.txt)"), "{text}");
}

#[tokio::test]
async fn grep_refuses_an_explicit_binary_file() {
    let (_dir, ctx) = setup();
    write(&ctx, "data.bin", b"marker\0binary");
    let named = json!({"path": "data.bin", "pattern": "marker"});
    let error = err(&Grep, &ctx, named).await;
    assert!(error.contains("binary file"), "{error}");
}

#[tokio::test]
async fn read_file_refuses_files_over_the_size_limit() {
    let (_dir, mut ctx) = setup();
    assert_eq!(ctx.limits.max_read_bytes, 10 * 1024 * 1024);
    ctx.limits.max_read_bytes = 100;
    write(&ctx, "fits.txt", "x".repeat(99) + "\n");
    write(&ctx, "big.txt", "x".repeat(100) + "\n");
    assert!(
        ok(&ReadFile, &ctx, json!({"path": "fits.txt"}))
            .await
            .starts_with("1\tx")
    );
    let text = err(&ReadFile, &ctx, json!({"path": "big.txt"})).await;
    assert!(
        text.contains("too large") && text.contains("101 bytes"),
        "{text}"
    );
    assert!(text.contains("grep"), "{text}");
    // Offsets do not get around the limit.
    let text = err(
        &ReadFile,
        &ctx,
        json!({"path": "big.txt", "offset": 1, "limit": 1}),
    )
    .await;
    assert!(text.contains("too large"), "{text}");
    // Nothing was recorded: the file cannot be edited on the strength of this attempt.
    let text = err(
        &EditFile,
        &ctx,
        json!({"path": "big.txt", "old_string": "x", "new_string": "y", "replace_all": true}),
    )
    .await;
    assert_eq!(text, STALE);
}

/// Opening a FIFO for reading blocks until a writer comes: `read_file` must refuse it up front.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn read_file_refuses_a_fifo() {
    let (_dir, ctx) = setup();
    let fifo = root(&ctx).join("pipe");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(status.success());
    let read = ReadFile.run(json!({"path": "pipe"}), &ctx);
    let out = match tokio::time::timeout(std::time::Duration::from_secs(5), read).await {
        Ok(out) => out,
        Err(_) => {
            // Release the blocked reader so the test can end, then fail.
            drop(fs::OpenOptions::new().write(true).open(&fifo));
            panic!("read_file blocked on a FIFO");
        }
    };
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
    assert!(out.text.contains("not a regular file"), "{}", out.text);
}

#[tokio::test]
async fn edits_are_refused_over_decoding_errors() {
    let (_dir, ctx) = setup();
    // UTF-8 with a BOM but invalid bytes; UTF-16 LE with an odd tail.
    let samples: [(&str, &[u8]); 2] = [
        ("bad8.txt", b"\xEF\xBB\xBFgood line\nbad \xFF\xFE byte\n"),
        ("bad16.txt", b"\xFF\xFEg\x00o\x00o\x00d\x00\n\x00x"),
    ];
    for (name, raw) in samples {
        let path = write(&ctx, name, raw);
        let shown = ok(&ReadFile, &ctx, json!({"path": name})).await;
        assert!(shown.contains('\u{FFFD}'), "{shown}");
        let text = err(
            &EditFile,
            &ctx,
            json!({"path": name, "old_string": "good", "new_string": "fine"}),
        )
        .await;
        assert!(text.contains("decoding errors"), "{text}");
        let text = err(&WriteFile, &ctx, json!({"path": name, "content": "new\n"})).await;
        assert!(text.contains("decoding errors"), "{text}");
        assert_eq!(fs::read(&path).unwrap(), raw, "{name} was changed");
    }
}

#[tokio::test]
async fn mixed_line_endings_keep_untouched_lines() {
    let (_dir, ctx) = setup();
    let path = write(&ctx, "mixed.txt", "one\r\ntwo\r\nthree\nfour\r\n");
    ok(&ReadFile, &ctx, json!({"path": "mixed.txt"})).await;
    ok(
        &EditFile,
        &ctx,
        json!({"path": "mixed.txt", "old_string": "two", "new_string": "TWO\nadded"}),
    )
    .await;
    // Untouched lines keep their own ending; the inserted text takes the majority (CRLF).
    assert_eq!(
        fs::read(&path).unwrap(),
        b"one\r\nTWO\r\nadded\r\nthree\nfour\r\n"
    );
    ok(
        &WriteFile,
        &ctx,
        json!({"path": "mixed.txt", "content": "zero\none\nTWO\nadded\nthree\nfour\n"}),
    )
    .await;
    assert_eq!(
        fs::read(&path).unwrap(),
        b"zero\r\none\r\nTWO\r\nadded\r\nthree\nfour\r\n"
    );
    // LF majority: a CRLF line far from the edit keeps its CRLF.
    let path = write(&ctx, "lf.txt", "a\nb\nc\r\nd\n");
    ok(&ReadFile, &ctx, json!({"path": "lf.txt"})).await;
    ok(
        &EditFile,
        &ctx,
        json!({"path": "lf.txt", "old_string": "a", "new_string": "A"}),
    )
    .await;
    assert_eq!(fs::read(&path).unwrap(), b"A\nb\nc\r\nd\n");
}

#[tokio::test]
async fn consecutive_edits_use_the_line_endings_left_by_the_first_edit() {
    let (_dir, ctx) = setup();
    let path = write(&ctx, "mixed.txt", "a\r\nb\r\nc\nd\ne\n");
    ok(&ReadFile, &ctx, json!({"path": "mixed.txt"})).await;
    let trim = json!({"path": "mixed.txt", "old_string": "c\nd\ne\n", "new_string": ""});
    ok(&EditFile, &ctx, trim.clone()).await;
    assert_eq!(fs::read(&path).unwrap(), b"a\r\nb\r\n");
    ok(
        &EditFile,
        &ctx,
        json!({"path": "mixed.txt", "old_string": "b", "new_string": "B"}),
    )
    .await;
    assert_eq!(fs::read(&path).unwrap(), b"a\r\nB\r\n");

    // The opposite change of majority, followed by a whole-file write.
    fs::write(&path, "a\nb\nc\r\nd\r\ne\r\n").unwrap();
    ok(&ReadFile, &ctx, json!({"path": "mixed.txt"})).await;
    ok(&EditFile, &ctx, trim).await;
    assert_eq!(fs::read(&path).unwrap(), b"a\nb\n");
    ok(
        &WriteFile,
        &ctx,
        json!({"path": "mixed.txt", "content": "a\nB\n"}),
    )
    .await;
    assert_eq!(fs::read(path).unwrap(), b"a\nB\n");
}

#[tokio::test]
async fn grep_skips_secret_files() {
    let (_dir, mut ctx) = setup();
    let secrets = [
        ".env",
        ".env.local",
        "id_rsa",
        "a.pem",
        "b.key",
        "sub/id_ed25519.pub",
        "conf/api_key",
    ];
    for name in secrets {
        write(&ctx, name, "TOPSECRET\n");
    }
    write(&ctx, "plain.txt", "visible\n");
    // The program key file is protected by path, like the policy does.
    let key = root(&ctx).join("conf/api_key");
    ctx.path_guard = Arc::new(PathGuard::new(root(&ctx), std::slice::from_ref(&key)));
    for args in [
        json!({"pattern": "."}),
        json!({"pattern": "TOPSECRET|visible", "glob": "*"}),
        json!({"pattern": "topsecret|visible", "ignore_case": true, "path": "."}),
    ] {
        assert_eq!(ok(&Grep, &ctx, args).await, "plain.txt:1:visible");
    }
    // `glob` still shows the names.
    let names = ok(&Glob, &ctx, json!({"pattern": "**/*"})).await;
    assert!(names.contains("b.key") && names.contains(".env"), "{names}");

    // An explicit secret path is denied by the policy as before, and the tool refuses it too.
    let policy = PermissionPolicy::new(
        PermissionMode::FullAuto,
        &PermissionRules::default(),
        root(&ctx),
        vec![key],
    )
    .unwrap();
    for name in secrets {
        let args = json!({"pattern": ".", "path": name});
        let decision = policy.decide(
            "grep",
            Grep.risk(&args, &ctx),
            &Grep.summary(&args, &ctx),
            &Grep.paths(&args, &ctx),
            &ctx.cwd,
        );
        assert!(
            matches!(decision, PolicyDecision::Deny { .. }),
            "{name}: {decision:?}"
        );
        let text = err(&Grep, &ctx, args).await;
        assert!(!text.contains("TOPSECRET"), "{text}");
    }
}

#[tokio::test]
async fn grep_reads_windows_1251_and_separates_context_groups() {
    let (_dir, ctx) = setup();
    let (raw, _, _) = encoding_rs::WINDOWS_1251.encode("а\nКлюч\nб\nв\nг\nд\nКлюч\n");
    write(&ctx, "k.bsl", &raw);
    let out = ok(&Grep, &ctx, json!({"pattern": "Ключ", "context": 1})).await;
    assert_eq!(
        out,
        "k.bsl-1-а\nk.bsl:2:Ключ\nk.bsl-3-б\n--\nk.bsl-6-д\nk.bsl:7:Ключ"
    );
}

#[tokio::test]
async fn grep_caps_output() {
    let (_dir, ctx) = setup();
    let body: String = (0..520).map(|i| format!("hit {i}\n")).collect();
    write(&ctx, "hits.txt", body);
    let out = ok(&Grep, &ctx, json!({"pattern": "^hit"})).await;
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 501);
    assert_eq!(lines[499], "hits.txt:500:hit 499");
    assert_eq!(lines[500], "… 20 more matches; to read on, pass offset=500");
    let rest = ok(&Grep, &ctx, json!({"pattern": "^hit", "offset": 500})).await;
    let lines: Vec<&str> = rest.lines().collect();
    assert_eq!(lines.len(), 20);
    assert_eq!(lines[0], "hits.txt:501:hit 500");
}

/// Every page of a `grep` from the start, each asked for by the `offset` the one before names.
async fn grep_pages(ctx: &ToolContext, args: Value) -> Vec<String> {
    let mut pages = Vec::new();
    let mut offset = 0;
    loop {
        let mut args = args.clone();
        args["offset"] = json!(offset);
        let page = ok(&Grep, ctx, args).await;
        let next = page
            .lines()
            .last()
            .and_then(|line| line.rsplit_once("pass offset="))
            .map(|(_, n)| n.parse::<usize>().unwrap());
        pages.push(page);
        let Some(next) = next else {
            return pages;
        };
        assert!(next > offset, "offset {offset} does not move");
        offset = next;
    }
}

/// The lines of all pages but those that name the next `offset`.
fn entries(pages: &[String]) -> Vec<&str> {
    pages
        .iter()
        .flat_map(|page| page.lines())
        .filter(|line| !line.contains("pass offset="))
        .collect()
}

#[tokio::test]
async fn grep_offset_walk_gives_every_path_once() {
    let (_dir, mut ctx) = setup();
    let names: Vec<String> = (0..1200)
        .map(|i| format!("Documents/Документ{i:04}.bsl"))
        .collect();
    for name in &names {
        write(&ctx, name, "hit\n");
    }
    let found = grep_pages(&ctx, json!({"pattern": "hit", "output_mode": "files"})).await;
    assert_eq!(found.len(), 3);
    assert_eq!(entries(&found), names);
    // A small limit on characters cuts by whole lines and leaves no marker inside.
    ctx.limits.max_output_chars = 4000;
    let lines: Vec<String> = names.iter().map(|name| format!("{name}:1:hit")).collect();
    let found = grep_pages(&ctx, json!({"pattern": "hit"})).await;
    for page in &found {
        assert!(page.chars().count() <= 4000, "{page}");
    }
    assert_eq!(entries(&found), lines);
}

#[tokio::test]
async fn grep_pages_with_context_repeat_and_lose_no_match() {
    let (_dir, mut ctx) = setup();
    let mut expected = Vec::new();
    for name in ["a.txt", "b.txt", "c.txt"] {
        let mut body = String::new();
        for i in 1..=120 {
            // Matches next to each other and apart, so that their contexts overlap or not.
            let word = if i % 11 < 2 || i % 17 == 5 {
                expected.push(format!("{name}:{i}:hit {i}"));
                "hit"
            } else {
                "x"
            };
            body.push_str(&format!("{word} {i}\n"));
        }
        write(&ctx, name, body);
    }
    for max in [40, 200, 1000, 30_000] {
        ctx.limits.max_output_chars = max;
        for context in [0, 1, 2, 5] {
            let found = grep_pages(&ctx, json!({"pattern": "^hit", "context": context})).await;
            let matches: Vec<&str> = entries(&found)
                .into_iter()
                .filter(|line| line.contains(".txt:"))
                .collect();
            assert_eq!(matches, expected, "max {max}, context {context}");
            // Under the smallest limit one match with its context is more than a page.
            for page in found.iter().filter(|_| max >= 200) {
                assert!(page.chars().count() <= max, "max {max}: {page}");
            }
        }
    }
}

#[tokio::test]
async fn grep_lists_files_or_counts_them() {
    let (_dir, ctx) = setup();
    write(&ctx, "a.txt", "hit\nx\nhit hit\nhit\n");
    write(&ctx, "b.txt", "hit\n");
    write(&ctx, "c.txt", "x\n");
    let call = |mode: &str, offset: usize| json!({"pattern": "hit", "output_mode": mode, "offset": offset});
    assert_eq!(ok(&Grep, &ctx, call("files", 0)).await, "a.txt\nb.txt");
    assert_eq!(
        ok(&Grep, &ctx, call("count", 0)).await,
        "a.txt:3\nb.txt:1\ntotal: 4 matching lines in 2 files"
    );
    assert_eq!(
        ok(&Grep, &ctx, call("count", 1)).await,
        "b.txt:1\ntotal: 4 matching lines in 2 files"
    );
    assert_eq!(
        err(&Grep, &ctx, call("files", 2)).await,
        "offset 2 is past the end (2 files in all)"
    );
    assert_eq!(
        err(&Grep, &ctx, call("content", 4)).await,
        "offset 4 is past the end (4 matches in all)"
    );
    assert_eq!(ok(&Grep, &ctx, call("content", 3)).await, "b.txt:1:hit");
    assert!(
        err(&Grep, &ctx, call("names", 0))
            .await
            .contains("output_mode")
    );
    let none = json!({"pattern": "zzz", "output_mode": "count"});
    assert_eq!(ok(&Grep, &ctx, none).await, "no matches found");
    // A file named like the separator of contexts is still listed.
    write(&ctx, "--", "alone\n");
    let named = json!({"pattern": "alone", "output_mode": "files"});
    assert_eq!(ok(&Grep, &ctx, named).await, "--");
}

#[tokio::test]
async fn glob_ignores_case_also_of_russian_letters() {
    let (_dir, ctx) = setup();
    write(&ctx, "CommonModules/КонтрагентыСервер.bsl", "hit\n");
    write(&ctx, "Справочники/Контрагенты.XML", "hit\n");
    write(&ctx, "Справочники/Номенклатура.xml", "hit\n");
    let both = "CommonModules/КонтрагентыСервер.bsl\nСправочники/Контрагенты.XML";
    for pattern in ["**/*контрагент*", "**/*КОНТРАГЕНТ*", "**/*Контрагент*"]
    {
        assert_eq!(ok(&Glob, &ctx, json!({"pattern": pattern})).await, both);
    }
    assert_eq!(
        ok(&Glob, &ctx, json!({"pattern": "справочники/*.xml"})).await,
        "Справочники/Контрагенты.XML\nСправочники/Номенклатура.xml"
    );
    assert_eq!(
        ok(&Glob, &ctx, json!({"pattern": "commonmodules/*.BSL"})).await,
        "CommonModules/КонтрагентыСервер.bsl"
    );
    // The filter of `grep` is the same pattern: by name without `/`, by path with it.
    for filter in ["*КОНТРАГЕНТЫ.xml", "СПРАВОЧНИКИ/контр*"] {
        let args = json!({"pattern": "hit", "glob": filter});
        assert_eq!(
            ok(&Grep, &ctx, args).await,
            "Справочники/Контрагенты.XML:1:hit"
        );
    }
}
