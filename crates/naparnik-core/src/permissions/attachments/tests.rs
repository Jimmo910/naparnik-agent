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
fn pdf_padding_short_trailers_and_header_variants_are_accepted() {
    let project = Project::new();
    let path = project.root.join("list.pdf");
    for extra in [b"\0\0".as_slice(), &[0; 5000], b"\0 \t\r\n", b"short tail"] {
        fs::write(&path, [PDF, extra].concat()).unwrap();
        assert_eq!(
            project.check(&path).unwrap().kind(),
            AttachmentKind::Document
        );
    }
    for separator in [b"%note\n".as_slice(), b"\t", b""] {
        fs::write(&path, [&PDF[..8], separator, &PDF[9..]].concat()).unwrap();
        assert!(project.check(&path).is_ok());
    }
    for broken in [
        b"%PDF-1.7 is a header".as_slice(),
        b"%PDF-1.6\nstartxref\n%%EOF",
        b"%PDF-1.6\nstartxref\n41\n%%EOF\nstartxref\noops\n%%EOF",
    ] {
        fs::write(&path, broken).unwrap();
        assert!(project.check(&path).is_err());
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
        let err = project.check(&path).unwrap_err();
        assert_eq!(err.reason, Reason::Mismatch);
        assert!(err.to_string().contains(name));
    }
    for (name, bad, reason) in [
        ("x.png", GIF, Reason::Mismatch),
        ("x.png", jpeg, Reason::Mismatch),
        ("x.png", b"", Reason::Empty),
        ("x.gif", b"GIF89a a description", Reason::Damaged),
        ("x.webp", b"RIFF1234WAVE", Reason::Mismatch),
        ("x.jpg", PNG, Reason::Mismatch),
        ("x.pdf", b"%PDF-1.7 is a header", Reason::Damaged),
        ("x.txt", PDF, Reason::Unsupported),
        ("x.bmp", PNG, Reason::Unsupported),
        ("x", PNG, Reason::Unsupported),
    ] {
        fs::write(project.root.join(name), bad).unwrap();
        let err = project.check(Path::new(name)).unwrap_err();
        assert_eq!(err.reason, reason);
        assert!(err.to_string().contains(name));
        assert!(!format!("{err:?} {err}").contains("project"));
    }
    let err = CheckedAttachment::picture("book.pdf", PDF.to_vec()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Файл book.pdf — документ. Выберите PNG, JPEG, WebP или GIF."
    );
    assert!(CheckedAttachment::picture("scan.png", b"words".to_vec()).is_err());
}

#[test]
fn format_refusals_explain_what_was_wrong() {
    for (name, data, message) in [
        (
            "sheet.png",
            GIF,
            "Содержимое файла sheet.png не соответствует расширению .png.",
        ),
        ("sheet.gif", b"", "Файл sheet.gif пуст."),
        (
            "sheet.png",
            &PNG[..10],
            "Файл sheet.png повреждён или записан не полностью.",
        ),
        (
            "sheet.bmp",
            PNG,
            "Формат файла sheet.bmp не поддерживается. Выберите картинку, PDF, DOCX или XLSX.",
        ),
    ] {
        let err = CheckedAttachment::picture(&format!(r"private-area\{name}"), data.to_vec())
            .unwrap_err();
        assert_eq!(err.to_string(), message);
        assert!(!format!("{err:?}").contains("private-area"));
    }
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
        assert_eq!(err.to_string(), "Файл x.png не найден. Проверьте путь.");
        assert!(!format!("{err:?}").contains("private-area"));
    }
    let err = CheckedAttachment::picture("hidden/x\ny.png", PNG.to_vec()).unwrap_err();
    assert_eq!(err.reason, Reason::InvalidName);
    assert!(err.to_string().contains("x_y.png"));
    assert!(!format!("{err:?} {err}").contains("hidden"));
    assert!(CheckedAttachment::picture("x\u{202e}y.png", PNG.to_vec()).is_err());
    let err = CheckedAttachment::picture(r"folder\.env.png", PNG.to_vec()).unwrap_err();
    assert_eq!(err.reason, Reason::Secret);
    assert!(err.to_string().contains(".env.png"));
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
    assert_eq!(err, Refusal::new("drawing.png", Reason::Changed));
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
        Err(Refusal::new("original.gif", Reason::Changed))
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
        assert_eq!(err, Refusal::new("bird.gif", Reason::Denied));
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
    let err = file.recheck(&policy).unwrap_err();
    assert_eq!(err.reason, Reason::NeedsApproval);
    assert!(err.to_string().contains("paper.pdf"));
    let deny = project.policy(&PermissionRules {
        deny: vec!["read_file(paper.pdf)".into()],
        ..PermissionRules::default()
    });
    let err = file.recheck(&deny).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Настройки проекта запрещают чтение файла paper.pdf."
    );
    fs::rename(&path, project.root.join("moved.pdf")).unwrap();
    let err = file
        .recheck(&project.policy(&PermissionRules::default()))
        .unwrap_err();
    assert_eq!(err.to_string(), "Файл paper.pdf не найден. Проверьте путь.");
}

#[cfg(unix)]
#[test]
fn lost_read_access_does_not_report_a_changed_file() {
    use std::os::unix::fs::PermissionsExt;

    let project = Project::new();
    let path = project.root.join("sketch.gif");
    fs::write(&path, GIF).unwrap();
    let file = project.check(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = fs::File::open(&path).is_err();
    let result = file.recheck(&project.policy(&PermissionRules::default()));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    if denied {
        assert_eq!(
            result.unwrap_err().to_string(),
            "Нет прав на чтение файла sketch.gif."
        );
    }
}

#[test]
fn directories_and_missing_files_are_unreadable() {
    let project = Project::new();
    let path = project.root.join("folder.pdf");
    fs::create_dir(&path).unwrap();
    for (name, reason) in [
        ("folder.pdf", Reason::NotFile),
        ("missing.pdf", Reason::Missing),
    ] {
        let err = project.check(Path::new(name)).unwrap_err();
        assert_eq!(err.reason, reason);
        assert!(err.to_string().contains(name));
        assert!(!format!("{err:?}").contains("project"));
    }
}

#[test]
fn missing_clipboard_and_an_oversized_picture_are_refused() {
    assert_eq!(
        Refusal::clipboard("private-area/image.png").to_string(),
        "Не удалось получить картинку image.png из буфера. Сохраните её в файл и выполните /attach."
    );
    let size = naparnik_api::attachment_size_limit("large.gif") + 1;
    let err = CheckedAttachment::picture("large.gif", vec![0; size as usize]).unwrap_err();
    assert_eq!(err.reason, Reason::TooLarge(size));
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
    assert_eq!(
        project.check(&path).unwrap_err().reason,
        Reason::TooLarge(max + 1)
    );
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
            format!("Файл {name} похож на секретный. Напарник не будет его загружать.")
        );
    }
    for (path, expected) in [
        (project.protected.join("closed.pdf"), Reason::Protected),
        (project.root.join("folder/x.pdf"), Reason::Denied),
    ] {
        fs::write(&path, PDF).unwrap();
        let err =
            CheckedAttachment::from_path(&policy, &project.root, &path, |_| panic!()).unwrap_err();
        assert_eq!(err.reason, expected);
        assert!(
            err.to_string()
                .contains(path.file_name().unwrap().to_str().unwrap())
        );
        assert!(!format!("{err:?} {err}").contains(&project.tmp.path().display().to_string()));
    }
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
    assert_eq!(err, Refusal::new("inside.gif", Reason::Cancelled));
}

#[cfg(unix)]
#[test]
fn a_device_is_rejected_without_a_question() {
    let project = Project::new();
    let policy = project.policy(&PermissionRules::default());
    let err =
        CheckedAttachment::from_path(&policy, &project.root, Path::new("/dev/null"), |_| panic!())
            .unwrap_err();
    assert_eq!(err, Refusal::new("null", Reason::NotFile));
}

#[cfg(unix)]
#[test]
fn rules_match_an_inner_folder_link_below_a_link_to_the_project() {
    use std::os::unix::fs::symlink;

    let project = Project::new();
    let cwd = project.tmp.path().join("work");
    symlink(&project.root, &cwd).unwrap();
    let target = project.root.join("other");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("x.pdf"), PDF).unwrap();
    symlink(&target, project.root.join("docs")).unwrap();
    let path = Path::new("docs/x.pdf");
    let deny = project.policy(&PermissionRules {
        deny: vec!["read_file(docs/*)".into()],
        ..PermissionRules::default()
    });
    let ask = project.policy(&PermissionRules {
        ask: vec!["read_file(docs/*)".into()],
        ..PermissionRules::default()
    });
    for (base, named) in [(&cwd, path.to_owned()), (&project.root, cwd.join(path))] {
        let err = CheckedAttachment::from_path(&deny, base, &named, |_| panic!()).unwrap_err();
        assert_eq!(err.reason, Reason::Denied);
        let err = CheckedAttachment::from_path(&ask, base, &named, |q| {
            assert_eq!(q.reason(), ReadReason::Rule);
            ReadAnswer::Cancel
        })
        .unwrap_err();
        assert_eq!(err.reason, Reason::Cancelled);
    }
}

#[cfg(unix)]
#[test]
fn a_linked_working_directory_preserves_rules_on_the_alias() {
    use std::os::unix::fs::symlink;
    let project = Project::new();
    let cwd = project.tmp.path().join("work-link");
    symlink(&project.root, &cwd).unwrap();
    let target = project.root.join("real.pdf");
    fs::write(&target, PDF).unwrap();
    for name in ["ask.pdf", "deny.pdf"] {
        symlink(&target, project.root.join(name)).unwrap();
    }
    let policy = project.policy(&PermissionRules {
        deny: vec!["read_file(deny.pdf)".into()],
        ask: vec!["read_file(ask.pdf)".into()],
        ..PermissionRules::default()
    });
    let err = CheckedAttachment::from_path(&policy, &cwd, Path::new("deny.pdf"), |_| panic!())
        .unwrap_err();
    assert_eq!(err.reason, Reason::Denied);
    let err = CheckedAttachment::from_path(&policy, &cwd, Path::new("ask.pdf"), |q| {
        assert_eq!(q.for_screen(), "Прочитать и отправить файл ask.pdf?");
        ReadAnswer::Cancel
    })
    .unwrap_err();
    assert_eq!(err.reason, Reason::Cancelled);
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
        (project.root.join(".env"), Reason::Secret),
        (project.protected.join("z.pdf"), Reason::Protected),
        (project.root.join("hidden.pdf"), Reason::Denied),
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(&target, PDF).unwrap();
        let link = project.root.join(format!("link{i}.pdf"));
        symlink(&target, &link).unwrap();
        let err =
            CheckedAttachment::from_path(&policy, &project.root, &link, |_| panic!()).unwrap_err();
        assert_eq!(err, Refusal::new(&format!("link{i}.pdf"), error));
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
