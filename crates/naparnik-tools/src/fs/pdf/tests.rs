use std::future::pending;
use std::pin::pin;

use lopdf::{Object, Stream, dictionary};
use naparnik_core::tool::Tool;

use super::super::ReadFile;
use super::*;

#[tokio::test]
async fn the_time_and_an_interrupt_end_any_work() {
    let cancel = CancellationToken::new();
    let time = pin!(tokio::time::sleep(Duration::from_millis(5)));
    let ended = in_time(&cancel, time, pending::<()>()).await;
    assert_eq!(ended, Err(Ended::TimeOver));
    cancel.cancel();
    let time = pin!(tokio::time::sleep(Duration::from_secs(600)));
    // Also when the work is done already.
    let ended = in_time(&cancel, time, async {}).await;
    assert_eq!(ended, Err(Ended::Interrupted));
}

#[test]
fn a_line_like_one_of_ours_gets_a_backslash() {
    for (text, shown) in [
        ("a\n--- page 2 of 3 ---\nb", "a\n\\--- page 2 of 3 ---\nb"),
        (" \u{200B}---\n", "\\ \u{200B}---\n"),
        ("a --- b\n-- c", "a --- b\n-- c"),
        ("", ""),
    ] {
        assert_eq!(escaped(text), shown);
    }
    for alike in [
        "-\u{200B}-- page 2 of 3 ---",
        "\u{3164}--- page 2 of 3 ---",
        "\u{1160}\u{2800} -\u{AD}-\u{FE0F}- page",
        "——— page 2 of 3 ———",
        "\u{2212}\u{2212}\u{2212} page 2 of 3",
        "\u{2022} \u{2010}-\u{FF0D} page",
    ] {
        assert_eq!(escaped(alike), format!("\\{alike}"));
    }
    // A dialogue, and signs that are not seen but needed.
    for text in ["— Привет", "— — да", "می\u{200C}خواهم", "- -- a"] {
        assert_eq!(escaped(text), text);
    }
}

/// The only thread for blocking work is busy until the returned sender is dropped.
async fn busy() -> std::sync::mpsc::Sender<()> {
    let (free, wait) = std::sync::mpsc::channel::<()>();
    let (started, starts) = tokio::sync::oneshot::channel();
    tokio::task::spawn_blocking(move || {
        _ = started.send(());
        _ = wait.recv();
    });
    starts.await.unwrap();
    free
}

/// The state of a call that is not carried on by anything else.
async fn now(call: Pin<&mut impl Future<Output = ToolOutput>>) -> Option<ToolOutput> {
    tokio::select! {
        biased;
        out = call => Some(out),
        () = tokio::task::yield_now() => None,
    }
}

/// `read_file` with a file system that does not answer: one time counts for the look at the file
/// and for the reading, and an interrupt ends both.
#[test]
fn the_look_at_the_file_is_under_the_deadline_too() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .max_blocking_threads(1)
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.pdf"), "%PDF-1.7\n\0").unwrap();
    let args = || serde_json::json!({"path": "a.pdf"});
    let part = Duration::from_secs(20);
    runtime.block_on(async {
        let ctx = ToolContext::new(dir.path().to_path_buf(), dir.path().to_path_buf());
        // The look does not end.
        let first = busy().await;
        let mut call = pin!(ReadFile.run(args(), &ctx));
        assert!(now(call.as_mut()).await.is_none());
        tokio::time::advance(part).await;
        assert!(now(call.as_mut()).await.is_none());
        tokio::time::advance(part).await;
        let out = now(call.as_mut()).await.expect("the time is over");
        assert!(out.text.contains("did not open in 30 s"), "{}", out.text);
        drop(first);

        // The look takes 20 seconds, the reading the rest.
        let first = busy().await;
        let mut call = pin!(ReadFile.run(args(), &ctx));
        assert!(now(call.as_mut()).await.is_none());
        tokio::time::advance(part).await;
        let second = busy();
        let mut second = pin!(second);
        // Takes its place behind the look.
        tokio::select! {
            biased;
            _ = second.as_mut() => panic!("the thread is busy"),
            () = tokio::task::yield_now() => {}
        }
        drop(first);
        let second = second.await;
        assert!(now(call.as_mut()).await.is_none());
        tokio::time::advance(part).await;
        let out = now(call.as_mut()).await.expect("the time is over");
        assert!(out.text.contains("was not read in 30 s"), "{}", out.text);

        // An interrupt does not wait for the look.
        let mut call = pin!(ReadFile.run(args(), &ctx));
        assert!(now(call.as_mut()).await.is_none());
        ctx.cancel.cancel();
        let out = now(call.as_mut()).await.expect("interrupted");
        assert_eq!(out.text, "interrupted");
        drop(second);
    });
}

fn one_page(drawing: Vec<u8>) -> (Document, ObjectId) {
    let mut doc = Document::new();
    let pages = doc.new_object_id();
    let drawing = doc.add_object(Stream::new(dictionary! {}, drawing));
    let page = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "Contents" => drawing,
    });
    let tree = dictionary! {
        "Type" => "Pages",
        "Kids" => Object::Array(vec![page.into()]),
        "Count" => 1,
    };
    doc.objects.insert(pages, tree.into());
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
    (doc, page)
}

#[test]
fn nothing_is_read_after_the_stop() {
    let (doc, page) = one_page(b"BT (text) Tj ET".to_vec());
    let stop = CancellationToken::new();
    assert_eq!(page_ids(&doc, &stop), Ok(vec![page]));
    assert!(Pages::new(&doc, &stop).read(page).is_ok());
    stop.cancel();
    assert_eq!(page_ids(&doc, &stop), Err(Cancelled));
    assert_eq!(Pages::new(&doc, &stop).read(page).err(), Some(Cancelled));
}

#[test]
fn a_drawing_over_the_limit_is_said_to_be_too_big() {
    const MB: usize = 1024 * 1024;
    let stop = CancellationToken::new();
    // The numbers themselves: a drawing takes up to 200 times its size in memory.
    for (size, missing) in [(4 * MB, None), (4 * MB + 1, Some(Missing::TooBig))] {
        let (doc, page) = one_page(vec![b' '; size]);
        let read = Pages::new(&doc, &stop).read(page).unwrap();
        assert_eq!(read.missing, missing, "{size}");
    }
}
