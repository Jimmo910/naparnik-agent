use std::future::pending;
use std::pin::pin;

use lopdf::{Object, Stream, dictionary};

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
    let stop = CancellationToken::new();
    for (size, missing) in [
        (page::MAX_DRAWING_BYTES, None),
        (page::MAX_DRAWING_BYTES + 1, Some(Missing::TooBig)),
    ] {
        let (doc, page) = one_page(vec![b' '; size]);
        let read = Pages::new(&doc, &stop).read(page).unwrap();
        assert_eq!(read.missing, missing, "{size}");
    }
}
