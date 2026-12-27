use std::fs;
use std::path::PathBuf;

use super::*;
use crate::config::{PermissionMode, PermissionRules};
use crate::permissions::{Confirmations, shown_root};

const GIF: &[u8] = b"GIF89a\x02\0\x03\0\x80\0\0";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03\x08\x02\0\0\0";
const PDF: &[u8] = b"%PDF-1.6\n1 0 obj\n<<>>\nendobj\nstartxref\n10\n%%EOF\n";

struct Project {
    tmp: tempfile::TempDir,
    root: PathBuf,
    protected: PathBuf,
}

impl Project {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        let protected = tmp.path().join("closed");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&protected).unwrap();
        Self {
            tmp,
            root,
            protected,
        }
    }

    fn policy(&self, rules: &PermissionRules) -> PermissionPolicy {
        PermissionPolicy::new(
            PermissionMode::FullAuto,
            rules,
            &self.root,
            vec![self.protected.clone()],
        )
        .unwrap()
        .with_confirmations(Confirmations::SkipAll)
    }

    fn check(&self, path: &Path) -> Result<CheckedAttachment, Refusal> {
        let policy = self.policy(&PermissionRules::default());
        CheckedAttachment::from_path(&policy, &self.root, path, |_| ReadAnswer::Cancel)
    }
}

#[test]
fn an_extension_and_matching_content_are_both_required() {
    let project = Project::new();
    let jpeg = b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01\x01\0\0\x01\0\x01\0\0";
    for (name, content) in [
        ("icon.PnG", PNG),
        ("view.jpg", jpeg.as_slice()),
        ("view.jpeg", jpeg),
        ("view.WEBP", b"RIFF\x0c\0\0\0WEBPVP8L\0\0\0\0"),
        ("view.gif", GIF),
        ("view87.gif", b"GIF87a\x04\0\x03\0\0\0\0"),
        ("paper.pdf", PDF),
    ] {
        let path = project.root.join(name);
        fs::write(&path, content).unwrap();
        let file = project.check(Path::new(name)).unwrap();
        assert_eq!(file.filename(), name);
        assert_eq!(file.size_bytes(), content.len() as u64);
        assert_eq!(file.sha256(), &<[u8; 32]>::from(Sha256::digest(content)));
        let kind = if name.ends_with(".pdf") {
            AttachmentKind::Document
        } else {
            AttachmentKind::Image
        };
        assert_eq!(file.kind(), kind);
        fs::write(&path, b"just a caption").unwrap();
        assert!(matches!(project.check(&path), Err(Refusal::Format)));
    }
    for (name, bad) in [
        ("x.png", GIF),
        ("x.png", b""),
        ("x.gif", b"GIF89a a description"),
        ("x.webp", b"RIFF1234WAVE"),
        ("x.jpg", PNG),
        ("x.pdf", b"%PDF-1.7 is a header"),
        ("x.txt", PDF),
        ("x.bmp", PNG),
        ("x", PNG),
    ] {
        fs::write(project.root.join(name), bad).unwrap();
        let err = project.check(Path::new(name)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Формат файла не поддерживается. Выберите картинку, PDF, DOCX или XLSX."
        );
    }
    assert!(CheckedAttachment::picture("book.pdf", PDF.to_vec()).is_err());
    assert!(CheckedAttachment::picture("scan.png", b"words".to_vec()).is_err());
}

#[test]
fn only_the_file_name_survives_in_metadata_and_diagnostics() {
    let project = Project::new();
    for name in [
        "private-area/x.png",
        r"C:\private-area\x.png",
        r"\\example.invalid\private-area\x.png",
        "D:x.png",
    ] {
        let file = CheckedAttachment::picture(name, PNG.to_vec()).unwrap();
        assert_eq!(file.filename(), "x.png");
        assert!(!format!("{file:?}").contains("private-area"));
        let err = check_size(file.filename(), u64::MAX).unwrap_err();
        assert!(!format!("{err:?} {err}").contains("private-area"));
    }
    for path in ["private-area/x.png", r"private-area\x.png"] {
        let err = project.check(Path::new(path)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Не удалось прочитать x.png. Проверьте путь и права доступа."
        );
        assert!(!format!("{err:?}").contains("private-area"));
    }
    assert!(CheckedAttachment::picture("x\ny.png", PNG.to_vec()).is_err());
    assert!(CheckedAttachment::picture("x\u{202e}y.png", PNG.to_vec()).is_err());
    assert!(matches!(
        CheckedAttachment::picture(r"folder\.env.png", PNG.to_vec()),
        Err(Refusal::Secret)
    ));
}

#[test]
fn questions_bind_to_the_selected_file_and_not_a_replacement() {
    let project = Project::new();
    let path = project.tmp.path().join("drawing.png");
    fs::write(&path, PNG).unwrap();
    let policy = project.policy(&PermissionRules::default());
    let err = CheckedAttachment::from_path(&policy, &project.root, &path, |question| {
        assert_eq!(question.reason(), ReadReason::Outside);
        fs::write(&path, GIF).unwrap();
        ReadAnswer::AllowOnce
    })
    .unwrap_err();
    assert_eq!(err, Refusal::Changed("drawing.png".into()));
    assert!(!format!("{err:?} {err}").contains(&project.tmp.path().display().to_string()));
}

#[test]
fn the_same_length_and_timestamp_do_not_hide_changed_bytes() {
    let project = Project::new();
    let path = project.root.join("original.gif");
    fs::write(&path, GIF).unwrap();
    let checked = project.check(&path).unwrap();
    let before = path.metadata().unwrap().modified().unwrap();
    let mut changed = GIF.to_vec();
    changed[6] = 7;
    fs::write(&path, changed).unwrap();
    let writer = fs::OpenOptions::new().write(true).open(&path).unwrap();
    writer.set_modified(before).unwrap();
    drop(writer);
    let policy = project.policy(&PermissionRules::default());
    assert_eq!(
        checked.recheck(&policy),
        Err(Refusal::Changed("original.gif".into()))
    );
}

#[cfg(windows)]
#[test]
fn windows_absolute_verbatim_and_relative_names_share_the_read_rule() {
    let project = Project::new();
    let path = project.root.join("images").join("bird.gif");
    fs::create_dir(project.root.join("images")).unwrap();
    fs::write(&path, GIF).unwrap();
    let policy = project.policy(&PermissionRules {
        deny: vec!["read_file(IMAGES/*.gif)".into()],
        ..PermissionRules::default()
    });
    for named in [
        PathBuf::from(r"images\bird.gif"),
        path.canonicalize().unwrap(),
        path,
    ] {
        assert_eq!(project.check(&named).unwrap().filename(), "bird.gif");
        let err =
            CheckedAttachment::from_path(&policy, &project.root, &named, |_| panic!()).unwrap_err();
        assert_eq!(err, Refusal::Denied);
    }
}

#[test]
fn recheck_rejects_new_rules_and_a_missing_file() {
    let project = Project::new();
    let path = project.root.join("paper.pdf");
    fs::write(&path, PDF).unwrap();
    let file = project.check(&path).unwrap();
    let policy = project.policy(&PermissionRules {
        ask: vec!["read_file(paper.pdf)".into()],
        ..PermissionRules::default()
    });
    assert!(file.recheck(&policy).is_err());
    fs::rename(&path, project.root.join("moved.pdf")).unwrap();
    assert!(
        file.recheck(&project.policy(&PermissionRules::default()))
            .is_err()
    );
}

#[test]
fn directories_and_missing_files_are_unreadable() {
    let project = Project::new();
    let path = project.root.join("folder.pdf");
    fs::create_dir(&path).unwrap();
    for file in [&path, &project.root.join("missing.pdf")] {
        let err = project.check(file).unwrap_err();
        assert!(err.to_string().contains("Проверьте путь и права доступа."));
        assert!(!format!("{err:?}").contains("project"));
    }
}

#[test]
fn missing_clipboard_and_an_oversized_picture_are_refused() {
    assert_eq!(
        Refusal::Clipboard.to_string(),
        "Не удалось получить картинку из буфера. Сохраните её в файл и выполните /attach."
    );
    let size = naparnik_api::attachment_size_limit("large.gif") + 1;
    let err = CheckedAttachment::picture("large.gif", vec![0; size as usize]).unwrap_err();
    assert!(matches!(err, Refusal::TooLarge { .. }));
    assert!(err.to_string().contains("Вместе с заголовками"));
}

#[test]
fn the_limit_includes_the_actual_utf8_multipart_envelope() {
    let project = Project::new();
    let name = "чертёж.pdf";
    let path = project.root.join(name);
    let max = naparnik_api::attachment_size_limit(name);
    let mut bytes = b"%PDF-1.6\n1 0 obj\n<<>>\nendobj\n".to_vec();
    let end = b"startxref\n10\n%%EOF\n";
    bytes.resize(max as usize - end.len(), b' ');
    bytes.extend(end);
    fs::write(&path, bytes).unwrap();
    assert_eq!(project.check(&path).unwrap().size_bytes(), max);
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(max + 1).unwrap();
    assert!(matches!(
        project.check(&path),
        Err(Refusal::TooLarge { .. })
    ));
    file.set_len(28 * 1024 * 1024).unwrap();
    let err = project.check(&path).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Файл чертёж.pdf занимает 28 МБ. Можно прикрепить до 25 МБ."
    );
    assert!(!format!("{err:?}").contains("project"));
}

#[test]
fn secrets_protected_files_and_denied_reads_cannot_be_approved() {
    let project = Project::new();
    let rules = PermissionRules {
        ask: vec!["read_file".into()],
        allow: vec!["read_file".into()],
        deny: vec!["read_file(folder/*)".into()],
    };
    let policy = project.policy(&rules);
    fs::create_dir(project.root.join("folder")).unwrap();
    for name in [
        ".env",
        ".env.pdf",
        "a.key",
        "b.PEM",
        "ID_RSA-backup.pdf",
        "id_ed25519.pdf",
    ] {
        let path = project.root.join(name);
        fs::write(&path, PDF).unwrap();
        let err = project.check(&path).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Файл похож на секретный. Напарник не будет его загружать."
        );
    }
    for (path, expected) in [
        (project.protected.join("closed.pdf"), Refusal::Secret),
        (project.root.join("folder/x.pdf"), Refusal::Denied),
    ] {
        fs::write(&path, PDF).unwrap();
        let err =
            CheckedAttachment::from_path(&policy, &project.root, &path, |_| panic!()).unwrap_err();
        assert_eq!(err, expected);
    }
    assert_eq!(
        Refusal::Denied.to_string(),
        "Настройки проекта запрещают чтение этого файла."
    );
}

#[test]
fn read_rules_and_outside_are_independent_one_time_questions_even_with_yolo() {
    let project = Project::new();
    let outside = project.tmp.path().join("outside.gif");
    fs::write(&outside, GIF).unwrap();
    let path = shown_root(&outside.canonicalize().unwrap());
    let policy = project.policy(&PermissionRules {
        allow: vec![format!("read_file({path})")],
        ask: vec!["read_file(*.gif)".into()],
        ..PermissionRules::default()
    });
    assert!(policy.skips_confirmations());
    for answer in [ReadAnswer::AllowOnce, ReadAnswer::default()] {
        let mut questions = Vec::new();
        let result = CheckedAttachment::from_path(&policy, &project.root, &outside, |q| {
            assert!(!format!("{q:?}").contains(&path));
            questions.push(q.for_screen().to_owned());
            if q.reason() == ReadReason::Outside {
                answer
            } else {
                ReadAnswer::AllowOnce
            }
        });
        assert_eq!(
            questions,
            [
                "Прочитать и отправить файл outside.gif?".to_owned(),
                format!("Файл находится вне проекта. Прочитать и отправить {path}?"),
            ]
        );
        assert_eq!(result.is_ok(), answer == ReadAnswer::AllowOnce);
        assert!(!format!("{result:?}").contains(&path));
    }
    let local = project.root.join("inside.gif");
    fs::write(&local, b"invalid content").unwrap();
    let err = CheckedAttachment::from_path(&policy, &project.root, &local, |q| {
        assert_eq!(q.reason(), ReadReason::Rule);
        ReadAnswer::Cancel
    })
    .unwrap_err();
    assert_eq!(err, Refusal::Cancelled);
}

#[cfg(unix)]
#[test]
fn a_link_never_bypasses_protection_rules_or_the_outside_question() {
    use std::os::unix::fs::symlink;

    let project = Project::new();
    let policy = project.policy(&PermissionRules {
        deny: vec!["read_file(hidden.pdf)".into()],
        ..PermissionRules::default()
    });
    for (i, (target, error)) in [
        (project.root.join(".env"), Refusal::Secret),
        (project.protected.join("z.pdf"), Refusal::Secret),
        (project.root.join("hidden.pdf"), Refusal::Denied),
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(&target, PDF).unwrap();
        let link = project.root.join(format!("link{i}.pdf"));
        symlink(&target, &link).unwrap();
        let err =
            CheckedAttachment::from_path(&policy, &project.root, &link, |_| panic!()).unwrap_err();
        assert_eq!(err, error);
    }
    let original = project.tmp.path().join("elsewhere.pdf");
    fs::write(&original, PDF).unwrap();
    let link = project.root.join("choice.pdf");
    symlink(&original, &link).unwrap();
    let file = CheckedAttachment::from_path(&policy, &project.root, &link, |q| {
        assert_eq!(q.reason(), ReadReason::Outside);
        assert!(q.for_screen().contains("elsewhere.pdf"));
        ReadAnswer::AllowOnce
    })
    .unwrap();
    assert_eq!(file.filename(), "choice.pdf");
    assert!(!format!("{file:?}").contains("elsewhere"));
    file.recheck(&policy).unwrap();
    fs::rename(&link, project.root.join("old-link.pdf")).unwrap();
    symlink(project.root.join("hidden.pdf"), &link).unwrap();
    assert!(file.recheck(&policy).is_err());
}
