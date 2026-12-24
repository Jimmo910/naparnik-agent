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
        part.starts_with("--- page 2 of 3 ---\ntwo\n… pages 2-2 of 3 shown"),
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
    let out = ok(&ctx, &pdf(&[long.as_str(); 5]), json!({})).await;
    assert_eq!(out.matches("--- page ").count(), 3, "{out}");
    assert!(out.contains("offset=4"), "{out}");
    // A page longer than the whole answer is cut, and the cut is said.
    let huge = line(&"word ".repeat(600));
    let out = ok(&ctx, &pdf(&[&huge, &long]), json!({})).await;
    assert!(out.chars().count() <= 1000, "{}", out.len());
    assert!(out.contains("page cut, 2999 characters"), "{out}");
    assert!(out.contains("offset=2"), "{out}");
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
async fn a_pdf_without_text_is_said_to_be_a_scan() {
    let (_dir, ctx) = setup();
    let out = err(&ctx, &pdf(&["0 0 100 100 re f", ""])).await;
    assert!(
        out.text.contains("hold no text") && out.text.contains("cannot be recognised"),
        "{}",
        out.text
    );
    assert!(out.display.unwrap().contains("нет текста"));
    // One page with text is enough to show them.
    let mixed = ok(&ctx, &pdf(&["", &line("text")]), json!({})).await;
    assert!(mixed.contains("(no text on this page)\n--- page 2"));
}

#[tokio::test]
async fn text_in_a_font_without_characters_is_not_guessed() {
    let (_dir, ctx) = setup();
    let page = "BT /F3 12 Tf 72 720 Td <00410042> Tj ET";
    let out = ok(&ctx, &pdf(&[page]), json!({})).await;
    assert!(out.contains("cannot be read"), "{out}");
}

#[tokio::test]
async fn a_damaged_pdf_is_an_error() {
    let (_dir, ctx) = setup();
    let whole = pdf(&[&line("text")]);
    for bytes in [
        b"%PDF-1.7\n\x00\x01\x02 nothing of a document".as_slice(),
        b"%PDF-",
        &whole[..200],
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
        out.contains("(this page is too big to be read)\n--- page 2 of 2 ---\nafter"),
        "{out}"
    );
    // Lists in lists, in the drawing and in the document itself.
    let deep = "[".repeat(100_000);
    let out = ok(&ctx, &pdf(&[&deep, &line("after")]), json!({})).await;
    assert!(out.ends_with("after"), "{out}");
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

#[tokio::test]
async fn a_picture_is_refused_by_its_content() {
    let (_dir, ctx) = setup();
    // The name says text, and there is no NUL byte that would make the file "binary".
    fs::write(ctx.project_root.join("shot.txt"), b"GIF89a\x01\x01 pixels").unwrap();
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
