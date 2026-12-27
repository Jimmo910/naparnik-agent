use std::fs;

use naparnik_api::{ApiKey, AttachmentKind};
use naparnik_core::config::Dirs;
use naparnik_core::config::attachment_consent::Choice;

use super::*;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03\x08\x02\0\0\0";

#[test]
fn a_duplicate_keeps_the_first_name_and_the_entire_draft() {
    let mut draft = Draft::default();
    draft.add_picture("эскиз.png", PNG.to_vec()).unwrap();
    let err = draft.add_picture("second.png", PNG.to_vec()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Этот файл уже прикреплён под именем эскиз.png."
    );
    assert_eq!(draft.files().len(), 1);
    assert_eq!(draft.files()[0].kind(), AttachmentKind::Image);
    assert_eq!(draft.files()[0].size_bytes(), PNG.len() as u64);
}

#[test]
fn ten_files_fit_and_the_eleventh_is_refused_before_a_read() {
    let mut draft = Draft::default();
    for width in 1..=10 {
        let mut png = PNG.to_vec();
        png[19] = width;
        draft.add_picture(&format!("{width}.png"), png).unwrap();
    }
    let err = draft.add_picture("extra.png", vec![]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "К сообщению можно прикрепить до 10 файлов."
    );
    assert_eq!(draft.files().len(), 10);
    draft.remove(0);
    assert_eq!(draft.files()[0].filename(), "2.png");
}

#[test]
fn permission_to_read_does_not_grant_upload_and_last_file_can_stop_the_whole_batch() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::fixture(root.path(), "https://example.org", "invented").unwrap();
    let policy = file_policy(&ctx).unwrap();
    let mut draft = Draft::default();
    let path = ctx.cwd.join("page.png");
    fs::write(&path, PNG).unwrap();
    draft
        .add_file(&policy, &ctx.cwd, &path, |_| ReadAnswer::Cancel)
        .unwrap();
    let duplicate = draft.add_picture("other.png", PNG.to_vec()).unwrap_err();
    assert!(duplicate.to_string().contains("page.png"));
    let other = ctx.cwd.join("sheet.png");
    let mut png = PNG.to_vec();
    png[19] = 9;
    fs::write(&other, &png).unwrap();
    draft
        .add_file(&policy, &ctx.cwd, &other, |_| ReadAnswer::Cancel)
        .unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("invented").unwrap();
    let consent = Consent::new(&dirs, "https://example.org", &key);
    assert!(draft.preflight(&policy, &consent).is_err());
    let first = &draft.files()[0];
    assert!(first.reader(&policy, &consent).is_err());
    consent.question(first).answer(Choice::Allow).unwrap();
    draft.preflight(&policy, &consent).unwrap();
    fs::write(&other, PNG).unwrap();
    let error = draft.preflight(&policy, &consent).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Файл sheet.png изменился. Выберите его заново."
    );
    assert_eq!(draft.files().len(), 2);
    assert!(draft.files()[1].reader(&policy, &consent).is_err());
    let frozen = first.reader(&policy, &consent).unwrap();
    consent.withdraw().unwrap();
    assert_eq!(
        first.reader(&policy, &consent).unwrap_err(),
        Refusal::NoConsent
    );
    consent.question(first).answer(Choice::Allow).unwrap();
    fs::write(&path, png).unwrap();
    assert_eq!(&**frozen.get_ref(), PNG);
    assert!(first.reader(&policy, &consent).is_err());
}
