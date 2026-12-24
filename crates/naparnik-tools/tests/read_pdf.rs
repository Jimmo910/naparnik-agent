#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `read_file` on PDF files and pictures. Every file is made here, byte by byte.

use std::fs;

use lopdf::{
    Document, EncryptionState, EncryptionVersion, Object, Permissions, Stream, dictionary,
};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome, ToolOutput};
use naparnik_tools::fs::{MAX_PDF_BYTES, MAX_PDF_PAGES, ReadFile};
use serde_json::{Value, json};
use tempfile::TempDir;

/// The fonts of [`pdf`]: `/F1` with Latin letters, `/F2` whose two-byte codes a table maps to
/// characters, `/F3` with such codes and no table.
const FONTS: &str = "/Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 7 0 R >> \
     /XObject << /Form 8 0 R >> >>";

const CHARACTERS: &str = "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
     /CMapName /Test def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\n\
     endcodespacerange\n3 beginbfrange\n<0020> <007E> <0020>\n<0400> <04FF> <0400>\n\
     <FB00> <FB04> <FB00>\nendbfrange\nendcmap\nCMapName currentdict /CMap defineresource pop\nend\nend";

fn stream(entries: &str, content: &str) -> String {
    format!(
        "<< {entries} /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

/// A PDF with a page for each of `pages`, the drawings of the pages.
fn pdf(pages: &[&str]) -> Vec<u8> {
    let first = 9;
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", first + 2 * i))
        .collect();
    let wide = "/Type /Font /Subtype /Type0 /BaseFont /Test /Encoding /Identity-H \
         /DescendantFonts [6 0 R]";
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} /MediaBox [0 0 595 842] {FONTS} >>",
            kids.join(" "),
            pages.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
        format!("<< {wide} /ToUnicode 5 0 R >>"),
        stream("", CHARACTERS),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Test /DW 600 >>".to_owned(),
        format!("<< {wide} >>"),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
            "BT /F1 12 Tf 72 600 Td (In a form) Tj ET /Form Do",
        ),
    ];
    for (i, page) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /Contents {} 0 R >>",
            first + 2 * i + 1
        ));
        objects.push(stream("", page));
    }
    file_of(&objects)
}

/// The file with `objects`, numbered from 1, and the table of their places.
fn file_of(objects: &[String]) -> Vec<u8> {
    let mut out = String::from("%PDF-1.4\n");
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, object) in objects.iter().enumerate() {
        table.push_str(&format!("{:010} 00000 n \n", out.len()));
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", i + 1));
    }
    let at = out.len();
    out.push_str(&table);
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{at}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

/// A PDF with one page that draws `page` with the font `/F`, the object 5; `more` are the objects
/// from 6 on.
fn with_font(font: &str, more: &[String], page: &str) -> Vec<u8> {
    let font = format!("<< /Type /Font {font} >>");
    let more = [&[font], more].concat();
    with_resources("/Font << /F 5 0 R >>", &more, page)
}

/// A PDF with one page that draws `page`; `more` are the objects from 5 on.
fn with_resources(resources: &str, more: &[String], page: &str) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << {resources} >> >>"),
        stream("", page),
    ];
    objects.extend_from_slice(more);
    file_of(&objects)
}

/// The drawing of one line.
fn line(text: &str) -> String {
    format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET")
}

/// `text` in the two-byte codes of `/F2`.
fn codes(text: &str) -> String {
    text.encode_utf16().map(|c| format!("{c:04X}")).collect()
}

fn setup() -> (TempDir, ToolContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let ctx = ToolContext::new(root.clone(), root);
    (dir, ctx)
}

async fn read(ctx: &ToolContext, bytes: &[u8], args: Value) -> ToolOutput {
    fs::write(ctx.project_root.join("a.pdf"), bytes).unwrap();
    let mut all = json!({"path": "a.pdf"});
    let more = args.as_object().unwrap().clone();
    all.as_object_mut().unwrap().extend(more);
    ReadFile.run(all, ctx).await
}

async fn ok(ctx: &ToolContext, bytes: &[u8], args: Value) -> String {
    let out = read(ctx, bytes, args).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    out.text
}

async fn err(ctx: &ToolContext, bytes: &[u8]) -> ToolOutput {
    let out = read(ctx, bytes, json!({})).await;
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
    out
}

#[tokio::test]
async fn pages_come_under_their_markers() {
    let (_dir, ctx) = setup();
    let second = format!(
        "BT /F2 12 Tf 72 720 Td <{}> Tj ET",
        // The last word has the sign that joins "f" and "i" in print.
        codes("Привет, мир: ёж, \u{FB01}le")
    );
    let file = pdf(&[
        "BT /F1 12 Tf 72 720 Td (First page) Tj 0 -14 Td (second line) Tj ET",
        &second,
        &line("The end"),
    ]);
    assert_eq!(
        ok(&ctx, &file, json!({})).await,
        "--- page 1 of 3 ---\nFirst page\nsecond line\n--- page 2 of 3 ---\nПривет, мир: ёж, file\n\
         --- page 3 of 3 ---\nThe end"
    );
    // The name does not matter, the content does.
    fs::write(ctx.project_root.join("named.txt"), &file).unwrap();
    let out = ReadFile.run(json!({"path": "named.txt"}), &ctx).await;
    assert!(out.text.contains("page 3 of 3"), "{}", out.text);
}

#[tokio::test]
async fn offset_and_limit_count_pages() {
    let (_dir, ctx) = setup();
    let file = pdf(&[&line("one"), &line("two"), &line("three")]);
    let part = ok(&ctx, &file, json!({"offset": 2, "limit": 1})).await;
    assert!(
        part.starts_with("--- page 2 of 3 ---\ntwo\n--- pages 2-2 of 3 shown"),
        "{part}"
    );
    assert!(part.contains("offset=3"), "{part}");
    let out = read(&ctx, &file, json!({"offset": 4})).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(out.text.contains("has 3 pages"), "{}", out.text);
}

#[tokio::test]
async fn at_most_so_many_pages_a_call() {
    let (_dir, ctx) = setup();
    let pages: Vec<String> = (1..=MAX_PDF_PAGES + 3)
        .map(|n| line(&format!("text {n}")))
        .collect();
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let file = pdf(&pages);
    let first = ok(&ctx, &file, json!({"limit": 500})).await;
    assert_eq!(first.matches("--- page ").count(), MAX_PDF_PAGES);
    let next = MAX_PDF_PAGES + 1;
    assert!(first.contains(&format!("offset={next}")), "{first}");
    let rest = ok(&ctx, &file, json!({"offset": next})).await;
    assert_eq!(rest.matches("--- page ").count(), 3, "{rest}");
    assert!(rest.ends_with(&format!("text {}", MAX_PDF_PAGES + 3)));
}

#[tokio::test]
async fn the_answer_keeps_to_its_size() {
    let (_dir, mut ctx) = setup();
    ctx.limits.max_output_chars = 1000;
    let long = line(&"word ".repeat(60));
    let five = pdf(&[long.as_str(); 5]);
    // The line that names the next page counts too: with it only two pages fit.
    let out = ok(&ctx, &five, json!({})).await;
    assert_eq!(out.matches("--- page ").count(), 2, "{out}");
    assert!(out.contains("pages 1-2 of 5") && out.contains("offset=3"));
    // A page that fits is whole, up to the last character.
    let page = "x".repeat(980);
    let out = ok(&ctx, &pdf(&[&line(&page)]), json!({})).await;
    assert_eq!(out, format!("--- page 1 of 1 ---\n{page}"));
    assert_eq!(out.chars().count(), 1000);
    // A page longer than the whole answer is cut, and the cut is said.
    let huge = line(&"word ".repeat(600));
    let out = ok(&ctx, &pdf(&[&huge, &long]), json!({})).await;
    assert_eq!(out.chars().count(), 1000);
    assert!(out.contains("\n--- page cut: it has 2999 characters"));
    assert!(out.contains("cannot be asked for") && out.contains("offset=2"));
    // No answer is longer than it may be, whatever fits.
    for most in 300..700 {
        ctx.limits.max_output_chars = most;
        let out = ok(&ctx, &five, json!({})).await;
        assert!(out.chars().count() <= most, "{most}: {out}");
        let last = out.matches("--- page ").count() - out.matches("--- page cut").count();
        assert!(out.contains(&format!("offset={}", last + 1)), "{most}");
    }
}

#[tokio::test]
async fn a_page_is_not_cut_for_a_line_that_is_not_needed() {
    let (_dir, mut ctx) = setup();
    ctx.limits.max_output_chars = 1000;
    let long = "x".repeat(920);
    let two = pdf(&[&line(&long), &line("y")]);
    assert_eq!(
        ok(&ctx, &two, json!({})).await,
        format!("--- page 1 of 2 ---\n{long}\n--- page 2 of 2 ---\ny")
    );
    // With a third page the line is needed, and there is room for its short form.
    let three = pdf(&[&line(&long), &line("y"), &line(&long)]);
    assert_eq!(
        ok(&ctx, &three, json!({})).await,
        format!("--- page 1 of 3 ---\n{long}\n--- next page: offset=2")
    );
    let longer = line(&"x".repeat(970));
    let out = ok(&ctx, &pdf(&[&longer, &longer]), json!({})).await;
    assert_eq!(out.chars().count(), 1000);
    assert!(
        out.contains("--- page cut") && out.contains("offset=2"),
        "{out}"
    );
}

/// A page is said to be cut only when a part of its text is missing.
#[tokio::test]
async fn a_whole_page_is_not_said_to_be_cut() {
    let (_dir, mut ctx) = setup();
    let next = line(&"word ".repeat(100));
    let unknown = "BT /F2 12 Tf 72 700 Td <0100> Tj ET";
    let short = pdf(&[&line("abcdef"), &next]);
    let unreadable = pdf(&[unknown, &next]);
    let text = "x".repeat(50);
    let partly = pdf(&[&format!("{} {unknown}", line(&text)), &next]);
    let whole_partly = format!("\n{text}\n\u{FFFD}");
    for most in 0..400 {
        ctx.limits.max_output_chars = most;
        let out = ok(&ctx, &short, json!({})).await;
        assert!(out.chars().count() <= most, "{most}: {out}");
        assert_eq!(out.contains("\nabcdef"), most >= 50, "{most}: {out}");
        assert!(most < 50 || !out.contains("page cut"), "{most}: {out}");

        let out = ok(&ctx, &unreadable, json!({})).await;
        assert!(out.chars().count() <= most, "{most}: {out}");
        let least = 44 + UNREADABLE.len();
        assert_eq!(out.contains(UNREADABLE), most >= least, "{most}: {out}");
        assert!(!out.contains("page cut"), "{most}: {out}");

        let out = ok(&ctx, &partly, json!({})).await;
        assert!(out.chars().count() <= most, "{most}: {out}");
        let cut = out.contains("page cut");
        assert!(!cut || !out.contains(&whole_partly), "{most}: {out}");
    }
}

/// The page has a note besides, and our own lines are longer than most of these answers.
#[tokio::test]
async fn a_very_small_answer_keeps_to_its_size_too() {
    let (_dir, mut ctx) = setup();
    let known = line(&"x".repeat(400));
    let page = format!("{known} BT /F2 12 Tf 72 700 Td <0100> Tj ET");
    let two = pdf(&[&page, &line("y")]);
    for most in 0..500 {
        ctx.limits.max_output_chars = most;
        let first = ok(&ctx, &two, json!({})).await;
        assert!(first.chars().count() <= most, "{most}: {first}");
        // The next page is named as a whole or not at all.
        assert_eq!(first.contains("offset=2"), most >= 23, "{most}: {first}");
        assert_eq!(first.contains("offset="), most >= 23, "{most}: {first}");
        if most >= 100 {
            let cut = first.contains("--- page cut") && first.contains("\nxxx");
            assert!(cut && first.starts_with("--- page 1 of 2 ---"), "{first}");
        }
        let last = ok(&ctx, &two, json!({"offset": 2})).await;
        assert!(last.chars().count() <= most, "{most}: {last}");
    }
}

#[tokio::test]
async fn text_of_the_document_cannot_pass_for_a_marker() {
    let (_dir, ctx) = setup();
    let page = "BT /F1 12 Tf 72 720 Td (one) Tj 0 -14 Td (--- page 2 of 2 ---) Tj ET";
    assert_eq!(
        ok(&ctx, &pdf(&[page, &line("two")]), json!({})).await,
        "--- page 1 of 2 ---\none\n\\--- page 2 of 2 ---\n--- page 2 of 2 ---\ntwo"
    );
}

#[tokio::test]
async fn lines_spaces_and_columns_are_told_from_the_places() {
    let (_dir, ctx) = setup();
    let page = "BT /F1 10 Tf 14 TL 72 720 Td [(kern) 20 (ing) -300 (space)] TJ T* (next) Tj \
         1 0 0 1 300 706 Tm (column) Tj (quoted) ' ET \
         q 0 1 -1 0 0 0 cm BT /F1 10 Tf 50 -500 Td (turned) Tj 0 -14 Td (page) Tj ET Q /Form Do";
    assert_eq!(
        ok(&ctx, &pdf(&[page]), json!({})).await,
        "--- page 1 of 1 ---\nkerning space\nnext\tcolumn\nquoted\nturned\npage\nIn a form"
    );
}

#[tokio::test]
async fn an_empty_string_is_no_word() {
    let (_dir, ctx) = setup();
    let page = "BT /F1 12 Tf 72 720 Td [(A) -1000 () 1000 (B)] TJ 200 0 Td () Tj -200 0 Td <> Tj ET \
         BT /F1 12 Tf 72 700 Td (C) Tj ET";
    assert_eq!(
        ok(&ctx, &pdf(&[page]), json!({})).await,
        "--- page 1 of 1 ---\nAB\nC"
    );
}

/// The two letters are 20 wide, as far as the third one is moved.
#[tokio::test]
async fn a_composite_font_may_have_codes_of_one_byte() {
    let (_dir, ctx) = setup();
    let font = "/Subtype /Type0 /BaseFont /Test /Encoding 7 0 R /DescendantFonts [6 0 R] \
         /ToUnicode 8 0 R";
    let spaces = "1 begincodespacerange <00> <FF> endcodespacerange";
    let more = [
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Test /DW 1000 >>".to_owned(),
        stream(
            "/Type /CMap",
            &format!("{spaces} 1 begincidrange <00> <FF> 0 endcidrange"),
        ),
        stream(
            "",
            &format!("{spaces} 1 beginbfrange <00> <FF> <0000> endbfrange"),
        ),
    ];
    let page = "BT /F 10 Tf 72 720 Td (AB) Tj 20 0 Td (C) Tj 15 0 Td (D) Tj ET";
    assert_eq!(
        ok(&ctx, &with_font(font, &more, page), json!({})).await,
        "--- page 1 of 1 ---\nABC D"
    );
}

#[tokio::test]
async fn a_graphics_state_may_set_the_font() {
    let (_dir, ctx) = setup();
    let resources = "/ExtGState << /Latin << /Font [5 0 R 12] >> /Own << /Font [6 0 R 12] >> \
         /Line << /LW 2 >> /None << /Font null >> /Lost << /Font [99 0 R 12] >> \
         /Round << /Font 7 0 R >> /Text << /Font (F) >> /Empty << /Font [] >> >>";
    let fonts = [
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Differences [65 /Z] >> >>"
            .to_owned(),
        "7 0 R".to_owned(),
    ];
    let at = |y: usize, text: &str| format!("BT 72 {y} Td ({text}) Tj ET");
    let page = format!(
        "/Latin gs {} q /Own gs {} Q {} /Line gs /None gs /Missing gs {}",
        at(720, "A"),
        at(700, "A"),
        at(680, "A"),
        at(660, "B"),
    );
    assert_eq!(
        ok(&ctx, &with_resources(resources, &fonts, &page), json!({})).await,
        "--- page 1 of 1 ---\nA\nZ\nA\nB"
    );
    // The last font is not taken for one that cannot be read.
    for name in ["Lost", "Round", "Text", "Empty"] {
        let page = format!("/Latin gs {} /{name} gs {}", at(720, "A"), at(700, "A"));
        assert_eq!(
            ok(&ctx, &with_resources(resources, &fonts, &page), json!({})).await,
            format!("--- page 1 of 1 ---\nA\n\u{FFFD}\n{PARTLY}"),
            "{name}"
        );
    }
}

/// A part of a drawing with the replacement text `text`, as it stands in the file.
fn replaced(text: &str, part: &str) -> String {
    format!("/Span << /ActualText {text} >> BDC {part} EMC")
}

#[tokio::test]
async fn a_marked_part_may_say_what_its_signs_mean() {
    let (_dir, ctx) = setup();
    let below = "BT /F1 12 Tf 72 700 Td (below) Tj ET";
    let two = "BT /F1 12 Tf 72 720 Td (ofXce) Tj (, open) Tj ET";
    let nested = format!("/P BMC {two} EMC {} /P /MC0 BDC EMC", replaced("(in)", two));
    let hyphen = format!(
        "BT /F1 12 Tf 72 720 Td (won) Tj {} (der) Tj ET",
        replaced("()", "(-) Tj")
    );
    // "A" is 6.67 wide.
    let nothing = |signs: &str, after: &str| {
        let signs = replaced("()", signs);
        format!("BT /F1 10 Tf 1 0 0 1 72 720 Tm (A) Tj {signs} {after} ET")
    };
    for (page, shown) in [
        (replaced("(office)", two), "office"),
        (replaced("<FEFF0416000D002D002D002D>", two), "Ж\n\\---"),
        (hyphen, "wonder"),
        // Signs that say nothing: the strings around them stand as if the signs were not there,
        // and signs that follow the text directly leave no gap.
        (
            nothing("1 0 0 1 172 720 Tm (X) Tj", "1 0 0 1 78.67 720 Tm (B) Tj"),
            "AB",
        ),
        (nothing("1 0 0 1 172 720 Tm (X) Tj", "(B) Tj"), "A\tB"),
        (nothing("(-) Tj (-) Tj", "(B) Tj"), "AB"),
        (nothing("(-) Tj", "[-1000 (B)] TJ"), "A B"),
        // The outer text stands for all inside it, a form too.
        (replaced("(out)", &nested), "out"),
        (replaced("(out)", "/Form Do"), "out"),
        // A picture of a letter.
        (
            format!("{} {}", line("a"), replaced("(W)", "0 0 1 1 re f")),
            "a W",
        ),
        // A text that is no text or is too long: the signs are read.
        (replaced("<FEFFD800>", two), "ofXce, open"),
        (replaced("<FEFFFFFD>", two), "ofXce, open"),
        (replaced("(\u{1})", two), "ofXce, open"),
        (replaced("12", two), "ofXce, open"),
        (
            replaced(&format!("({})", "x".repeat(70_000)), two),
            "ofXce, open",
        ),
        // Without a text of its own, and an end without a beginning.
        (
            format!("EMC /P << /MCID 0 >> BDC {two} EMC EMC"),
            "ofXce, open",
        ),
    ] {
        assert_eq!(
            ok(&ctx, &pdf(&[&format!("{page} {below}")]), json!({})).await,
            format!("--- page 1 of 1 ---\n{shown}\nbelow"),
            "{}",
            page.chars().take(100).collect::<String>()
        );
    }
}

#[tokio::test]
async fn replacement_texts_do_not_hold_the_reader() {
    let (_dir, ctx) = setup();
    let text = line("text");
    // A part without an end, and parts in parts.
    let deep = "/P BMC ".repeat(300_000);
    for open in [String::new(), deep.clone()] {
        let page = format!(
            "{text} /P << /ActualText (rest) >> BDC {open} BT /F1 12 Tf 72 700 Td (x) Tj ET"
        );
        assert_eq!(
            ok(&ctx, &pdf(&[&page]), json!({})).await,
            format!("--- page 1 of 1 ---\ntext\nrest\n{DAMAGED}")
        );
    }
    assert_eq!(
        ok(&ctx, &pdf(&[&format!("{deep} {text}")]), json!({})).await,
        "--- page 1 of 1 ---\ntext"
    );
    // The same long list by its name, again and again: with a text, and with one of no use.
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned();
    let resources = "/Font << /F1 5 0 R >> /Properties << /P 6 0 R /Round 7 0 R >>";
    let round = "<< /ActualText 7 0 R >>".to_owned();
    let page = |list: &str, count: usize| format!("{text} {}", list.repeat(count));
    for end in ["x", "\u{1}"] {
        let long = format!("<< /ActualText ({}{end}) >>", "x".repeat(60_000));
        let more = [font.clone(), long, round.clone()];
        let file = with_resources(resources, &more, &page("/Span /P BDC EMC ", 100_000));
        let out = ok(&ctx, &file, json!({})).await;
        assert!(out.starts_with("--- page 1 of 1 ---\ntext"), "{out}");
        assert!(out.ends_with("a part of it is too big to be read"), "{out}");
        let file = with_resources(resources, &more, &page("/Span /Round BDC EMC ", 100));
        let out = ok(&ctx, &file, json!({})).await;
        assert_eq!(out, "--- page 1 of 1 ---\ntext");
    }
}

#[tokio::test]
async fn a_pdf_without_text_is_said_to_be_a_scan() {
    let (_dir, ctx) = setup();
    let out = err(&ctx, &pdf(&["0 0 100 100 re f", ""])).await;
    assert!(
        out.text.contains("hold no text") && out.text.contains("cannot be recognised"),
        "{}",
        out.text
    );
    let shown = out.display.unwrap();
    assert!(
        shown.starts_with("на страницах 1-2 из 2 нет текста"),
        "{shown}"
    );
    // One page with text is enough to show them.
    let mixed = pdf(&["", &line("text")]);
    let out = ok(&ctx, &mixed, json!({})).await;
    assert!(
        out.contains("--- no text on this page\n--- page 2"),
        "{out}"
    );
    // Only the pages that were looked at are said to have none.
    let out = read(&ctx, &mixed, json!({"limit": 1})).await;
    let shown = out.display.unwrap();
    assert!(
        shown.starts_with("на странице 1 из 2 нет текста"),
        "{shown}"
    );
}

#[tokio::test]
async fn a_scan_is_said_in_a_small_answer_too() {
    let (_dir, mut ctx) = setup();
    let file = pdf(&["", ""]);
    for most in 0..300 {
        ctx.limits.max_output_chars = most;
        for (offset, next) in [(1, true), (2, false)] {
            let out = read(&ctx, &file, json!({"offset": offset, "limit": 1})).await;
            assert_eq!(out.status, ToolOutcome::Error);
            let text = out.text;
            assert!(text.chars().count() <= most, "{most}: {text}");
            // The next page is named as a whole or not at all.
            assert_eq!(text.contains("offset=2"), next && most >= 23, "{most}");
            assert_eq!(text.contains("offset="), next && most >= 23, "{most}");
            assert!(most < 60 || text.contains("hold no text"), "{most}: {text}");
        }
    }
}

const UNREADABLE: &str = "--- this page has text, but it cannot be read: its font does not say \
     which characters it shows";
const PARTLY: &str = "--- some text of this page cannot be read and is shown as \u{FFFD}: its font \
     does not say which characters it shows";

/// The one page of a PDF whose font `/F` shows `codes`.
async fn shown(font: &str, more: &[String], codes: &str) -> String {
    let (_dir, ctx) = setup();
    let page = format!("BT /F 12 Tf 72 720 Td <{codes}> Tj 0 -14 Td <{codes}> Tj ET");
    let out = ok(&ctx, &with_font(font, more, &page), json!({})).await;
    let page = out.strip_prefix("--- page 1 of 1 ---\n").unwrap();
    page.to_owned()
}

#[tokio::test]
async fn a_font_without_characters_is_not_guessed_and_is_no_scan() {
    let wide = "/Subtype /Type0 /BaseFont /Test /Encoding /Identity-H /DescendantFonts [6 0 R]";
    let behind = "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Test >>".to_owned();
    assert_eq!(
        shown(wide, std::slice::from_ref(&behind), "00410042").await,
        UNREADABLE
    );
    // The table is there, and it is no table.
    let font = format!("{wide} /ToUnicode 7 0 R");
    let more = [behind, stream("", "1 beginbfchar <0041")];
    assert_eq!(shown(&font, &more, "00410042").await, UNREADABLE);
    // A part of a font in the file, with codes of its own.
    let font = "/Subtype /TrueType /BaseFont /ABCDEF+Test /FontDescriptor 6 0 R";
    let more = [
        "<< /Type /FontDescriptor /Flags 4 /FontFile2 7 0 R >>".to_owned(),
        stream("", "a font"),
    ];
    assert_eq!(shown(font, &more, "010203").await, UNREADABLE);
}

#[tokio::test]
async fn known_characters_are_read_and_unknown_ones_are_marked() {
    let latin = "/Subtype /Type1 /BaseFont /Helvetica";
    let two = |line: &str| format!("{line}\n{line}\n{PARTLY}");
    // Names nobody knows among those of the lists.
    let font =
        format!("{latin} /Encoding << /Differences [1 /g12 /afii10017 /uni0411 /.notdef] >>");
    assert_eq!(shown(&font, &[], "0203014142").await, two("АБ\u{FFFD}AB"));
    // A table with some of the codes.
    let table = stream(
        "",
        "2 beginbfchar <01> <0416> <0002> <0436> endbfchar 1 beginbfchar <03> <FFFD> endbfchar",
    );
    let font = format!("{latin} /FontDescriptor 6 0 R /ToUnicode 7 0 R");
    let more = ["<< /FontFile3 8 0 R >>".to_owned(), table, stream("", "")];
    assert_eq!(
        shown(&font, &more, "01020341").await,
        two("Жж\u{FFFD}"),
        "the last two codes are one run"
    );
}

#[tokio::test]
async fn a_font_may_name_its_characters_in_its_program_or_be_a_common_one() {
    let font = "/Subtype /Type1 /BaseFont /ABCDEF+Test /FontDescriptor 6 0 R";
    let program = "%!PS-AdobeFont-1.0: Test\n/Encoding 256 array\n\
         0 1 255 {1 index exch /.notdef put} for\ndup 1 /ffi put\ndup 65/Zcaron put\n\
         readonly def\ncurrentfile eexec\ndup 66 /B put";
    let more = ["<< /FontFile 7 0 R >>".to_owned(), stream("", program)];
    assert_eq!(shown(font, &more, "0141").await, "ffiŽ\nffiŽ");
    let program = "/Encoding StandardEncoding 256 array copy dup 65 /B put readonly def";
    let more = ["<< /FontFile 7 0 R >>".to_owned(), stream("", program)];
    assert_eq!(shown(font, &more, "4143").await, "BC\nBC");
    let common = "/Subtype /Type1 /BaseFont /Helvetica";
    assert_eq!(shown(common, &[], "4142").await, "AB\nAB");
    let symbols = "/Subtype /Type1 /BaseFont /Symbol";
    assert_eq!(shown(symbols, &[], "4142").await, UNREADABLE);
}

/// Lists of a font that name the same things again and again. Without limits each of them takes
/// far longer than a call may.
#[tokio::test]
async fn the_lists_of_a_font_do_not_hold_the_reader() {
    let wide = "/Subtype /Type0 /BaseFont /Test /Encoding /Identity-H /DescendantFonts [6 0 R] \
         /ToUnicode 7 0 R";
    let table =
        "2 beginbfrange <00000000> <FFFFFFFF> [<0041> <0042>] <0000> <00FF> <0000> endbfrange";
    let more = [
        format!(
            "<< /Type /Font /Subtype /CIDFontType2 /W [{}] >>",
            "0 8 0 R ".repeat(100_000)
        ),
        stream("", table),
        format!("[{}]", "500 ".repeat(65_536)),
    ];
    assert_eq!(shown(wide, &more, "00410042").await, "AB\nAB");
}

/// One entry of a table gives hundreds of kilobytes to each code of its range: with one-byte codes
/// that is far over 100 MB for a font, with two-byte ones each code of a string takes long.
#[tokio::test]
async fn a_long_entry_of_a_character_table_is_not_used() {
    let long = "4141".repeat(200_000);
    let table = stream("", &format!("beginbfrange <00> <FF> <{long}> endbfrange"));
    let font = "/Subtype /TrueType /BaseFont /Test /FontDescriptor 6 0 R /ToUnicode 8 0 R";
    let more = [
        "<< /Type /FontDescriptor /Flags 4 /FontFile2 7 0 R >>".to_owned(),
        stream("", "a font"),
        table,
    ];
    assert_eq!(shown(font, &more, "010203").await, UNREADABLE);
    let wide = "/Subtype /Type0 /BaseFont /Test /Encoding /Identity-H /DescendantFonts [6 0 R] \
         /ToUnicode 7 0 R";
    let more = [
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Test >>".to_owned(),
        stream(
            "",
            &format!("beginbfrange <0000> <FFFF> <FFFD{long}> endbfrange"),
        ),
    ];
    let codes = "0041".repeat(100_000);
    assert_eq!(shown(wide, &more, &codes).await, UNREADABLE);
}

#[tokio::test]
async fn text_that_a_table_gives_as_control_characters_is_no_scan() {
    let font = "/Subtype /TrueType /BaseFont /Test /FontDescriptor 6 0 R /ToUnicode 8 0 R";
    let more = [
        "<< /Type /FontDescriptor /Flags 4 /FontFile2 7 0 R >>".to_owned(),
        stream("", "a font"),
        stream("", "beginbfrange <01> <05> <0001> endbfrange"),
    ];
    assert_eq!(shown(font, &more, "010203").await, UNREADABLE);
}

#[tokio::test]
async fn tabs_and_line_breaks_of_a_table_are_text() {
    let table = "beginbfchar <01> <0041> <02> <0009> <03> <000D000A> <04> <000D> <05> <000A> \
         <06> <002D002D002D> endbfchar";
    let font = "/Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R";
    for (codes, text) in [
        ("010201", "A\tA"),
        ("0103010401050104", "A\nA\nA\nA"),
        ("01040501", "A\nA"),
        // A line break of the table makes no marker either.
        ("010406", "A\n\\---"),
    ] {
        assert_eq!(
            shown(font, &[stream("", table)], codes).await,
            format!("{text}\n{text}"),
            "{codes}"
        );
    }
    // The two halves of a line break may stand in two strings.
    let (_dir, ctx) = setup();
    for (strings, text) in [
        ("<0104> <0501>", "A\nA"),
        ("<0104> <> 10 <0501>", "A\nA"),
        ("<0104> <04> <0501>", "A\n\nA"),
        ("<0104> <0505> <01>", "A\n\nA"),
        ("<0105> <0401>", "A\n\nA"),
    ] {
        let page = format!("BT /F 12 Tf 72 720 Td [{strings}] TJ ET");
        let file = with_font(font, &[stream("", table)], &page);
        assert_eq!(
            ok(&ctx, &file, json!({})).await,
            format!("--- page 1 of 1 ---\n{text}"),
            "{strings}"
        );
    }
}

#[tokio::test]
async fn a_line_that_ends_in_a_no_break_space_ends() {
    let table = "beginbfchar <01> <0041> <02> <00A0> endbfchar";
    let font = "/Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R";
    assert_eq!(shown(font, &[stream("", table)], "0102").await, "A\nA");
}

#[tokio::test]
async fn words_stay_apart_in_a_common_font_without_widths() {
    let (_dir, ctx) = setup();
    // "little " is 2.056 of the font size wide in Helvetica.
    let page = "BT /F1 100 Tf 0 700 Td (little) Tj 205.6 0 Td (word) Tj ET";
    let out = ok(&ctx, &pdf(&[page]), json!({})).await;
    assert!(out.ends_with("\nlittle word"), "{out}");
}

const DAMAGED: &str = "--- this page is incomplete: a part of it is damaged and could not be read";

#[tokio::test]
async fn a_page_that_is_not_in_the_file_is_not_said_to_be_empty() {
    let (_dir, ctx) = setup();
    // The object 9 is not there, the object 5 is no page.
    for lost in [9, 5] {
        let file = file_of(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            format!("<< /Type /Pages /Count 2 /Kids [3 0 R {lost} 0 R] >>"),
            "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 6 0 R >> >> >>"
                .to_owned(),
            stream("", &line("text")),
            "(a string)".to_owned(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ]);
        assert_eq!(
            ok(&ctx, &file, json!({})).await,
            format!("--- page 1 of 2 ---\ntext\n--- page 2 of 2 ---\n{DAMAGED}"),
            "{lost}"
        );
        assert_eq!(
            ok(&ctx, &file, json!({"offset": 2})).await,
            format!("--- page 2 of 2 ---\n{DAMAGED}"),
            "{lost}"
        );
    }
}

#[tokio::test]
async fn a_form_that_is_not_in_the_file_is_said_to_be_missing() {
    let (_dir, ctx) = setup();
    let page = format!("{} /Lost Do", line("text"));
    assert_eq!(
        ok(&ctx, &pdf(&[&page]), json!({})).await,
        format!("--- page 1 of 1 ---\ntext\n{DAMAGED}")
    );
}

#[tokio::test]
async fn a_pdf_may_have_other_bytes_before_its_header() {
    let (_dir, ctx) = setup();
    for before in [b"\xEF\xBB\xBF\n".as_slice(), b"from a printer \0\n"] {
        let file = [before, &pdf(&[&line("text")])].concat();
        let out = ok(&ctx, &file, json!({})).await;
        assert_eq!(out, "--- page 1 of 1 ---\ntext");
    }
}

#[tokio::test]
async fn a_damaged_page_keeps_what_was_read_and_says_so() {
    let (_dir, ctx) = setup();
    let before = line("before");
    let stray = format!("{before} ) {}", line("lost"));
    let unfinished = format!("{before} [(lost) 12");
    let number = format!("{before} 12");
    let image = format!("{before} BI /W 1 /H 1 /BPC 8 /CS /G ID x");
    for page in [&stray, &unfinished, &number, &image] {
        assert_eq!(
            ok(&ctx, &pdf(&[page, &line("after")]), json!({})).await,
            format!("--- page 1 of 2 ---\nbefore\n{DAMAGED}\n--- page 2 of 2 ---\nafter"),
            "{page}"
        );
    }
    // Lists in lists.
    let deep = "[".repeat(100_000);
    assert_eq!(
        ok(&ctx, &pdf(&[&deep, &line("after")]), json!({})).await,
        format!("--- page 1 of 2 ---\n{DAMAGED}\n--- page 2 of 2 ---\nafter")
    );
    // A whole drawing may end in a comment.
    let whole = format!("{before} % end");
    let out = ok(&ctx, &pdf(&[&whole]), json!({})).await;
    assert!(out.ends_with("\nbefore"), "{out}");
}

#[tokio::test]
async fn a_damaged_pdf_is_an_error() {
    let (_dir, ctx) = setup();
    let whole = pdf(&[&line("text")]);
    for bytes in [
        b"%PDF-1.7\n\x00\x01\x02 nothing of a document".as_slice(),
        &[&whole[..200], b"\0"].concat(),
    ] {
        let out = err(&ctx, bytes).await;
        assert!(out.text.contains("is damaged"), "{}", out.text);
        assert!(out.display.unwrap().contains("повреждён"));
    }
    // A wrong table of places alone is repaired.
    let text = String::from_utf8(whole).unwrap();
    let (body, _) = text.split_once("startxref").unwrap();
    let shifted = format!("{body}startxref\n7\n%%EOF\n");
    let out = ok(&ctx, shifted.as_bytes(), json!({})).await;
    assert!(out.ends_with("\ntext"), "{out}");
}

#[tokio::test]
async fn a_password_is_needed_only_when_the_file_asks_for_one() {
    let (_dir, ctx) = setup();
    for user in ["secret", ""] {
        let mut doc = Document::load_mem(&pdf(&[&line("hidden")])).unwrap();
        let id = Object::string_literal("0123456789abcdef");
        doc.trailer.set("ID", vec![id.clone(), id]);
        let state = EncryptionState::try_from(EncryptionVersion::V2 {
            document: &doc,
            owner_password: "owner",
            user_password: user,
            key_length: 128,
            permissions: Permissions::all(),
        })
        .unwrap();
        doc.encrypt(&state).unwrap();
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let out = read(&ctx, &bytes, json!({})).await;
        if user.is_empty() {
            assert!(out.text.ends_with("\nhidden"), "{}", out.text);
        } else {
            assert_eq!(out.status, ToolOutcome::Error);
            assert!(out.text.contains("is encrypted"), "{}", out.text);
            assert!(out.display.unwrap().contains("паролем"));
        }
    }
}

#[tokio::test]
async fn a_pdf_over_the_size_limit_is_not_opened() {
    let (_dir, ctx) = setup();
    let path = ctx.project_root.join("big.pdf");
    fs::write(&path, pdf(&[&line("text")])).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(MAX_PDF_BYTES + 1).unwrap();
    let out = ReadFile.run(json!({"path": "big.pdf"}), &ctx).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(out.text.contains("the PDF is too large"), "{}", out.text);
}

/// Small files that ask for a lot of memory or for an endless walk.
#[tokio::test]
async fn hostile_files_end_in_a_text() {
    let (_dir, ctx) = setup();
    // A drawing that unpacks to 40 MB; the next page is still read.
    let mut doc = Document::load_mem(&pdf(&[&line("bomb"), &line("after")])).unwrap();
    let mut bomb = Stream::new(dictionary! {}, vec![b' '; 40 << 20]);
    bomb.compress().unwrap();
    assert!(bomb.content.len() < 100_000);
    doc.objects.insert((10, 0), Object::Stream(bomb));
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    let out = ok(&ctx, &bytes, json!({})).await;
    assert!(
        out.contains("a part of it is too big to be read\n--- page 2 of 2 ---\nafter"),
        "{out}"
    );
    // More pages than there is memory for, by the number in the file.
    let counted = file_of(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /Contents 5 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [] /Count 576460752303423488 >>".to_owned(),
        stream("", "BT ET"),
    ]);
    let out = err(&ctx, &counted).await;
    assert!(out.text.contains("pages 1-1 of 1"), "{}", out.text);
    // Lists in lists.
    let deep = "[".repeat(100_000);
    let nested = file_of(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Count 1 /Kids {deep} >>"),
    ]);
    err(&ctx, &nested).await;
    // Pages that contain each other.
    let round = file_of(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [2 0 R] >>".to_owned(),
    ]);
    err(&ctx, &round).await;
}

#[tokio::test]
async fn an_interrupted_turn_does_not_wait_for_the_file() {
    let (_dir, ctx) = setup();
    ctx.cancel.cancel();
    let out = err(&ctx, &pdf(&[&line("text")])).await;
    assert_eq!(out.text, "interrupted");
}

/// The end of the test waits for the thread that reads: it stops too.
#[tokio::test]
async fn an_interrupt_ends_the_reading_of_a_long_page() {
    let (_dir, ctx) = setup();
    let file = pdf(&["0 Tc ".repeat(700_000).as_str(); 3]);
    let cancel = ctx.cancel.clone();
    let interrupt = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        cancel.cancel();
    };
    let (out, ()) = tokio::join!(read(&ctx, &file, json!({})), interrupt);
    assert_eq!(out.text, "interrupted");
}

#[tokio::test]
async fn a_text_that_begins_like_a_pdf_or_a_picture_is_a_text() {
    let (_dir, ctx) = setup();
    for text in [
        "%PDF-format examples",
        "%PDF-1.7 is the header, startxref 123 stands near the end.",
        "GIF89a is the newer GIF revision",
    ] {
        let out = ok(&ctx, text.as_bytes(), json!({})).await;
        assert_eq!(out, format!("1\t{text}"));
    }
}

const AS_TEXT: &str = "… this looks like a cut or damaged PDF: its pages cannot be read, so the \
     file is shown as text; offset and limit count lines";

/// The lines of `text` with their numbers.
fn numbered(text: &str) -> String {
    let lines = text.lines().enumerate();
    let lines: Vec<String> = lines
        .map(|(i, line)| format!("{}\t{line}", i + 1))
        .collect();
    lines.join("\n")
}

#[tokio::test]
async fn a_cut_pdf_is_shown_as_text_and_said_to_be_cut() {
    let (_dir, ctx) = setup();
    let whole = String::from_utf8(pdf(&[&line("text")])).unwrap();
    let half = &whole[..whole.len() / 2];
    for part in [half, "%PDF-1.4\n1 0 obj\n<< /Type /Cat"] {
        assert_eq!(
            ok(&ctx, part.as_bytes(), json!({})).await,
            format!("{AS_TEXT}\n{}", numbered(part))
        );
    }
    let total = half.lines().count();
    assert_eq!(
        ok(&ctx, half.as_bytes(), json!({"offset": 2, "limit": 1})).await,
        format!("{AS_TEXT}\n2\t1 0 obj\n… lines 2-2 of {total} shown; to read on, pass offset=3")
    );
    // Only the place of the table is lost: the pages are still found.
    let (most, _) = whole.split_once("startxref").unwrap();
    assert_eq!(
        ok(&ctx, most.as_bytes(), json!({})).await,
        "--- page 1 of 1 ---\ntext"
    );
}

#[tokio::test]
async fn a_cut_pdf_with_binary_data_is_an_error() {
    let (_dir, ctx) = setup();
    // Neither in the first nor in the last bytes, by which the kind of a file is told.
    let blanks = " ".repeat(70_000);
    let file = format!("%PDF-1.4\n1 0 obj\n{blanks}\0{blanks}");
    let out = err(&ctx, file.as_bytes()).await;
    assert!(out.text.contains("is damaged"), "{}", out.text);
}

#[tokio::test]
async fn the_line_about_a_cut_pdf_counts_in_the_size_of_the_answer() {
    let (_dir, mut ctx) = setup();
    let file = pdf(&[&line("text")]);
    let half = &file[..file.len() / 2];
    for most in 0..500 {
        ctx.limits.max_output_chars = most;
        let out = ok(&ctx, half, json!({})).await;
        assert!(out.chars().count() <= most, "{most}: {out}");
        let room = 2 * (AS_TEXT.chars().count() + 1);
        assert_eq!(out.starts_with(AS_TEXT), most >= room, "{most}: {out}");
        if most >= 80 {
            assert!(out.contains("cut or damaged PDF"), "{most}: {out}");
            assert!(out.contains("\n1\t%PDF-1.4"), "{most}: {out}");
            assert!(out.contains("offset="), "{most}: {out}");
        }
    }
}

#[tokio::test]
async fn a_text_about_objects_of_a_pdf_has_no_line_about_a_cut_one() {
    let (_dir, ctx) = setup();
    for text in [
        "%PDF-1.7 is the header, 1 0 obj an object.\nThe end is lost.",
        "%PDF-1.7 begins a file:\n1 0 obj\n<< /Type /Catalog >>",
        "%PDF-1.7\n1 0 obj begins an object",
    ] {
        assert_eq!(ok(&ctx, text.as_bytes(), json!({})).await, numbered(text));
    }
}

#[tokio::test]
async fn a_picture_is_refused_by_its_content() {
    let (_dir, ctx) = setup();
    let gif = b"GIF89a\x01\0\x01\0\0\0\0 pixels";
    fs::write(ctx.project_root.join("shot.txt"), gif).unwrap();
    fs::write(
        ctx.project_root.join("shot.png"),
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
    )
    .unwrap();
    for path in ["shot.txt", "shot.png"] {
        let out = ReadFile.run(json!({"path": path}), &ctx).await;
        assert_eq!(out.status, ToolOutcome::Error);
        assert!(
            out.text.contains("does not accept pictures") && !out.text.contains("pixels"),
            "{}",
            out.text
        );
        assert!(out.display.unwrap().contains("картинки не принимает"));
    }
}
