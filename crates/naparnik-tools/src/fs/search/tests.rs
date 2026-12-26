use naparnik_core::tool::ToolOutcome;

use super::grep_page::FILE_READS;
use super::*;

fn run(ctx: &ToolContext, args: &Value) -> ToolOutput {
    FILE_READS.set(0);
    grep(ctx, &grep_args(args).unwrap())
}

fn next(args: &mut Value, page: &str) {
    let last = page.lines().last().unwrap();
    let (_, offset) = last.rsplit_once("pass offset=").unwrap();
    args["offset"] = json!(offset.parse::<usize>().unwrap());
    if let Some((_, rest)) = last.split_once("cursor=") {
        args["cursor"] = json!(rest.split_whitespace().next().unwrap());
    }
}

#[test]
fn an_empty_cursor_is_absent_for_directories_and_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    std::fs::write(root.join("a"), "hit\n").unwrap();
    let ctx = ToolContext::new(root.clone(), root);
    let check = |plain: Value, empty: Value| {
        let expected = run(&ctx, &plain);
        assert_eq!(expected.status, ToolOutcome::Ok);
        let actual = run(&ctx, &empty);
        assert_eq!(actual.status, expected.status);
        assert_eq!(actual.text, expected.text);
    };
    check(
        json!({"pattern":"hit"}),
        json!({"pattern":"hit","path":"","glob":"","cursor":"","offset":0}),
    );
    check(
        json!({"pattern":"hit","path":"a"}),
        json!({"pattern":"hit","path":"a","cursor":""}),
    );
}

#[test]
fn page_two_reads_only_the_last_of_501_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    for i in 0..501 {
        std::fs::write(root.join(format!("{i:03}")), "hit\nhit\n").unwrap();
    }
    let ctx = ToolContext::new(root.clone(), root);
    for mode in ["files", "count"] {
        let mut args = json!({"pattern":"hit", "output_mode": mode});
        let first = run(&ctx, &args).text;
        assert_eq!(FILE_READS.get(), 501);
        assert!(first.contains("1 more files"));
        if mode == "count" {
            assert!(first.contains("total: 1002 matching lines in 501 files"));
        }
        next(&mut args, &first);
        let last = run(&ctx, &args);
        assert_eq!(FILE_READS.get(), 1);
        assert_eq!(last.status, ToolOutcome::Ok);
        let line = if mode == "count" { "500:2" } else { "500" };
        assert_eq!(last.text.lines().next(), Some(line));
        assert!(!last.text.contains("offset="));
    }
}

#[test]
fn a_continuation_checks_the_query_the_walk_and_the_split_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let ctx = ToolContext::new(root.clone(), root.clone());
    std::fs::write(root.join("a"), "hit\n").unwrap();
    let file = root.join("b");
    std::fs::write(&file, "hit\n".repeat(500)).unwrap();
    let mut args = json!({"pattern":"hit"});
    let first = run(&ctx, &args).text;
    next(&mut args, &first);
    assert!(run(&ctx, &args).text.starts_with("b:500:hit\n"));
    let restart = |args: &Value| {
        let result = run(&ctx, args);
        assert_eq!(result.status, ToolOutcome::Error);
        assert!(result.text.contains("repeat the search"), "{}", result.text);
        assert!(result.text.contains("narrow path or glob"));
    };
    let mut changed = args.clone();
    changed["ignore_case"] = json!(true);
    restart(&changed);
    changed = args.clone();
    changed["offset"] = json!(499);
    restart(&changed);
    let saved = file.metadata().unwrap().modified().unwrap();
    std::fs::write(&file, "hit\n".repeat(499) + "xxx\n").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(saved)
        .unwrap();
    restart(&args);

    std::fs::write(&file, "hit\n".repeat(500)).unwrap();
    let first = run(&ctx, &json!({"pattern":"hit"})).text;
    next(&mut args, &first);
    let missing = run(&ctx, &json!({"pattern":"hit","offset":500,"cursor":"bad"}));
    assert_eq!(missing.status, ToolOutcome::Error);
    std::fs::write(root.join("a"), "miss\n").unwrap();
    restart(&args);
    let first = run(&ctx, &json!({"pattern":"hit"})).text;
    assert!(!first.contains("pass offset="));
    std::fs::write(root.join("a"), "hit\n").unwrap();
    let first = run(&ctx, &json!({"pattern":"hit"})).text;
    next(&mut args, &first);
    std::fs::write(root.join("0"), "hit\n").unwrap();
    restart(&args);
}

#[test]
fn a_continuation_skips_secret_files_after_the_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let ctx = ToolContext::new(root.clone(), root.clone());
    std::fs::write(root.join("a"), "hit\n".repeat(500)).unwrap();
    std::fs::write(root.join("b"), "hit\n").unwrap();
    let mut args = json!({"pattern":"hit"});
    let first = run(&ctx, &args).text;
    next(&mut args, &first);
    assert!(args["cursor"].is_string());
    std::fs::create_dir(root.join("c")).unwrap();
    std::fs::write(root.join("c/.env"), "hit hidden\n").unwrap();
    std::fs::write(root.join("c/open"), "hit visible\n").unwrap();
    let last = run(&ctx, &args);
    assert_eq!(last.status, ToolOutcome::Ok);
    assert!(last.text.starts_with("b:1:hit\nc/open:1:hit visible\n"));
    assert!(!last.text.contains("hidden"));
    assert_eq!(FILE_READS.get(), 2);
}

#[test]
fn changes_after_the_cursor_are_read_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let ctx = ToolContext::new(root.clone(), root.clone());
    std::fs::write(root.join("a"), "hit\n".repeat(500)).unwrap();
    std::fs::write(root.join("b"), "hit\n").unwrap();
    std::fs::write(root.join("c"), "hit old\n").unwrap();
    let mut args = json!({"pattern":"hit"});
    let first = run(&ctx, &args).text;
    assert!(first.contains("2 more matches"));
    next(&mut args, &first);
    std::fs::write(root.join("c"), "hit new\nhit again\n").unwrap();
    let last = run(&ctx, &args);
    assert!(
        last.text
            .starts_with("b:1:hit\nc:1:hit new\nc:2:hit again\n")
    );
    assert!(last.text.contains("repeat the search"));
    assert_eq!(FILE_READS.get(), 2);
}

#[test]
fn small_pages_resume_inside_a_file_and_stop_before_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let mut ctx = ToolContext::new(root.clone(), root.clone());
    ctx.limits.max_output_chars = 300;
    let mut expected = Vec::new();
    for i in 0..25 {
        let name = format!("{i:02}.txt");
        std::fs::write(root.join(&name), "x\nhit\nhit\n".repeat(5)).unwrap();
        for n in (1..=15).filter(|n| n % 3 != 1) {
            expected.push(format!("{name}:{n}:hit"));
        }
    }
    let mut args = json!({"pattern":"hit", "context":1});
    let mut found = Vec::new();
    for page in 0..=expected.len() {
        let text = run(&ctx, &args).text;
        assert!(
            text.chars().count() <= ctx.limits.max_output_chars,
            "{text}"
        );
        if page > 0 {
            assert!(FILE_READS.get() <= 4, "{text}");
        }
        found.extend(
            text.lines()
                .filter(|l| l.contains(".txt:"))
                .map(String::from),
        );
        if !text.contains("pass offset=") {
            break;
        }
        next(&mut args, &text);
    }
    assert_eq!(found, expected);
}
