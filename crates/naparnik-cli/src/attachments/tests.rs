use std::fs;

use naparnik_api::AttachmentKind;
use naparnik_core::config::attachment_consent::Choice;

use super::*;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03\x08\x02\0\0\0";

#[test]
fn the_upload_client_checks_consent_on_every_read() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::fixture(root.path(), "https://example.org", "invented").unwrap();
    let (_, consent) = client_with_consent(&ctx, ctx.key().unwrap()).unwrap();
    consent.advance_question().answer(Choice::Allow).unwrap();
    assert!(consent.is_granted().unwrap());
    let lock = ctx.dirs.config.join("attachment-consent.toml.lock");
    fs::hard_link(lock, ctx.cwd.join("lock-name")).unwrap();
    consent.withdraw().unwrap();
    assert!(!consent.is_granted().unwrap());
    consent.advance_question().answer(Choice::Allow).unwrap();
    let file = ctx.dirs.config.join("attachment-consent.toml");
    fs::hard_link(file, ctx.cwd.join("second-name")).unwrap();
    assert!(consent.is_granted().is_err());
    assert!(consent.advance_question().answer(Choice::Allow).is_err());
}

#[test]
fn a_duplicate_keeps_the_first_name_and_the_entire_draft() {
    let mut draft = Draft::default();
    draft.add_picture("эскиз.png", PNG.to_vec()).unwrap();
    let err = draft.add_picture("second.png", PNG.to_vec()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "У файла second.png то же содержимое, что у вложения эскиз.png."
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
    let err = draft
        .add_picture(r"private-area\extra.png", vec![])
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Не удалось прикрепить extra.png. К сообщению можно прикрепить до 10 файлов."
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
    let (_, consent) = client_with_consent(&ctx, ctx.key().unwrap()).unwrap();
    assert!(draft.preflight(&policy, &consent).is_err());
    let first = &draft.files()[0];
    assert!(first.reader(&policy, &consent).is_err());
    consent
        .question(draft.files())
        .unwrap()
        .answer(Choice::Allow)
        .unwrap();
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
        first.reader(&policy, &consent).unwrap_err().to_string(),
        "Для загрузки файла page.png нужно ваше согласие."
    );
    consent
        .question(draft.files())
        .unwrap()
        .answer(Choice::Allow)
        .unwrap();
    fs::write(&path, png).unwrap();
    assert_eq!(&**frozen.get_ref(), PNG);
    assert!(first.reader(&policy, &consent).is_err());
}

#[test]
fn the_first_question_lists_the_whole_message_in_order() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::fixture(root.path(), "https://example.org/public/v1", "invented").unwrap();
    let (client, consent) = client_with_consent(&ctx, ctx.key().unwrap()).unwrap();
    assert_eq!(client.base_url(), "https://example.org/");
    let mut draft = Draft::default();
    for width in 1..=3 {
        let mut png = PNG.to_vec();
        png[19] = width;
        png.resize(29 + width as usize, 0);
        draft
            .add_picture(&format!(r"private-area\{width}.png"), png)
            .unwrap();
    }
    let question = consent.question(draft.files()).unwrap();
    assert!(
        question
            .text()
            .starts_with("1.png · 30 байт\n2.png · 31 байт\n3.png · 32 байта\nСервис")
    );
    assert!(!question.text().contains("private-area"));
    assert_eq!(question.text().matches("бессрочно").count(), 1);
    assert!(!question.answer(Choice::Cancel).unwrap());
    assert!(!consent.is_granted().unwrap());
}

#[test]
fn a_shared_reader_outlives_detach_and_reports_refusals_as_text() {
    fn engine_reader(
        open: impl Fn(&PermissionPolicy) -> Result<Cursor<Arc<[u8]>>, String> + Send + Sync + 'static,
    ) -> impl Fn(&PermissionPolicy) -> Result<Cursor<Arc<[u8]>>, String> {
        open
    }
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::fixture(root.path(), "https://example.org", "invented").unwrap();
    let (_, consent) = client_with_consent(&ctx, ctx.key().unwrap()).unwrap();
    let policy = file_policy(&ctx).unwrap();
    let path = ctx.cwd.join("plot.png");
    fs::write(&path, PNG).unwrap();
    let mut draft = Draft::default();
    draft
        .add_file(&policy, &ctx.cwd, &path, |_| panic!())
        .unwrap();
    let open = engine_reader(upload_reader(
        Arc::clone(&draft.files()[0]),
        consent.clone(),
    ));
    assert_eq!(
        open(&policy).unwrap_err(),
        "Для загрузки файла plot.png нужно ваше согласие."
    );
    consent
        .question(draft.files())
        .unwrap()
        .answer(Choice::Allow)
        .unwrap();
    draft.preflight(&policy, &consent).unwrap();
    draft.remove(0);
    assert!(draft.files().is_empty());
    assert_eq!(&**open(&policy).unwrap().get_ref(), PNG);
    fs::rename(&path, ctx.cwd.join("moved.png")).unwrap();
    assert_eq!(
        open(&policy).unwrap_err(),
        "Файл plot.png не найден. Проверьте путь."
    );
}

#[tokio::test]
async fn a_read_answer_does_not_answer_the_storage_question() {
    use naparnik_core::slash::FileCommand;

    let root = tempfile::tempdir().unwrap();
    let ctx = Context::fixture(root.path(), "https://example.org", "test-only").unwrap();
    let policy = file_policy(&ctx).unwrap();
    let (_, consent) = client_with_consent(&ctx, ctx.key().unwrap()).unwrap();
    let mut uploads = Uploads::new(consent.clone(), None, false);
    let path = root.path().join("outside.png");
    fs::write(&path, PNG).unwrap();
    let add = || FileCommand::Add(path.to_string_lossy().into_owned());
    let mut prompts = Vec::new();
    let error = uploads
        .command(add(), &ctx.cwd, &policy, |screen: String| {
            prompts.push(screen);
            std::future::ready(false)
        })
        .await
        .unwrap_err();
    assert!(!error.contains(root.path().to_string_lossy().as_ref()));
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("вне проекта"));
    assert!(uploads.marks().is_empty());
    uploads
        .command(add(), &ctx.cwd, &policy, |_| std::future::ready(true))
        .await
        .unwrap();
    let mut image = PNG.to_vec();
    image[19] = 5;
    fs::write(ctx.cwd.join("local.png"), image).unwrap();
    uploads
        .command(
            FileCommand::Add("local.png".into()),
            &ctx.cwd,
            &policy,
            |_| std::future::ready(false),
        )
        .await
        .unwrap();
    let result = uploads
        .prepare("check".into(), &policy, |screen: String| {
            prompts.push(screen);
            std::future::ready(false)
        })
        .await;
    assert!(result.is_err());
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].contains("бессрочно"));
    assert!(prompts[1].contains("outside.png · 29 байт"));
    assert!(prompts[1].contains("local.png · 29 байт"));
    assert!(!prompts[1].contains(root.path().to_string_lossy().as_ref()));
    assert!(!consent.is_granted().unwrap());
    assert_eq!(uploads.marks().len(), 2);
    let draft = uploads
        .prepare("check".into(), &policy, |_| std::future::ready(true))
        .await
        .unwrap();
    assert_eq!(draft.files.len(), 2);
    assert!(consent.is_granted().unwrap());
    uploads
        .command(FileCommand::Forget, &ctx.cwd, &policy, |_| {
            std::future::ready(true)
        })
        .await
        .unwrap();
    assert!(!consent.is_granted().unwrap());
}
