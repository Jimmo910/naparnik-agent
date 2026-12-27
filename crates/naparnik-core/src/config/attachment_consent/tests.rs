use super::*;
use crate::permissions::attachments::CheckedAttachment;

fn picture() -> CheckedAttachment {
    let gif = b"GIF89a\x02\0\x03\0\x80\0\0";
    CheckedAttachment::picture(r"C:\private-folder\макет.gif", gif.to_vec()).unwrap()
}

#[test]
fn the_question_names_the_file_and_cancel_is_the_default() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("test-only").unwrap();
    let consent = Consent::new(&dirs, "https://example.org", &key);
    assert!(!consent.is_granted().unwrap());
    let question = consent.question(&picture());
    assert_eq!(
        question.text(),
        concat!(
            "макет.gif · 13 байт\n",
            "Сервис 1С:Напарник хранит загруженные файлы бессрочно. ",
            "При удалении диалога файлы остаются на сервере. ",
            "Удалить их через эту программу нельзя. ",
            "Это касается и файлов, после загрузки которых сообщение не удалось отправить. ",
            "Разрешить загрузку файлов для этого ключа API?"
        )
    );
    assert_eq!(Choice::Allow.label(), "Разрешить");
    assert_eq!(Choice::default(), Choice::Cancel);
    assert_eq!(Choice::Cancel.label(), "Отмена");
    assert!(!question.answer(Choice::default()).unwrap());
    assert!(!consent.is_granted().unwrap());
    assert!(!dirs.config.exists());
}

#[test]
fn consent_is_personal_per_address_key_and_warning_and_can_be_withdrawn() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let address = "https://example.org";
    let key = ApiKey::parse("example-test-only").unwrap();
    let other = ApiKey::parse("another-test-only").unwrap();
    let first = Consent::new(&dirs, address, &key);
    assert!(first.question(&picture()).answer(Choice::Allow).unwrap());
    let file = dirs.config.join("attachment-consent.toml");
    let raw = fs::read_to_string(&file).unwrap();
    assert!(raw.contains(&trust::sha256_hex(key.expose_secret().as_bytes())));
    assert!(!raw.contains(key.expose_secret()));
    assert!(!raw.contains("макет"));
    assert!(!raw.contains("private-folder"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    let again = Consent::new(&dirs, address, &key);
    assert!(again.is_granted().unwrap());
    let changed = Consent::new(&dirs, "https://example.org/prefix", &key);
    assert!(!changed.is_granted().unwrap());
    let mut later = Consent::new(&dirs, address, &key);
    later.entry.version += 1;
    assert!(!later.is_granted().unwrap());
    let second = Consent::new(&dirs, address, &other);
    assert!(!second.is_granted().unwrap());
    second.question(&picture()).answer(Choice::Allow).unwrap();
    assert!(again.is_granted().unwrap());
    first.withdraw().unwrap();
    assert!(!again.is_granted().unwrap());
    assert!(second.is_granted().unwrap());
    first.withdraw().unwrap();
    second.withdraw().unwrap();
    assert!(!second.is_granted().unwrap());
}

#[test]
fn malformed_data_and_non_files_fail_closed_without_disclosing_paths() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("invented").unwrap();
    let consent = Consent::new(&dirs, "https://example.org", &key);
    let file = dirs.config.join("attachment-consent.toml");
    fs::create_dir_all(&file).unwrap();
    assert!(consent.is_granted().is_err());
    fs::rename(&file, dirs.config.join("previous")).unwrap();
    let broken = "grant=true\nprivate-data";
    fs::write(&file, broken).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let err = consent
        .question(&picture())
        .answer(Choice::Allow)
        .unwrap_err();
    assert!(!err.to_string().contains("private-data"));
    assert!(!format!("{err:?}").contains(&root.path().display().to_string()));
    assert_eq!(fs::read_to_string(file).unwrap(), broken);
    assert!(consent.is_granted().is_err());
}

#[cfg(unix)]
#[test]
fn a_link_cannot_supply_or_capture_consent() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("invented").unwrap();
    let consent = Consent::new(&dirs, "https://example.org", &key);
    consent.question(&picture()).answer(Choice::Allow).unwrap();
    let saved = dirs.config.join("attachment-consent.toml");
    let moved = root.path().join("somewhere");
    fs::rename(&saved, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, saved).unwrap();
    assert!(consent.is_granted().is_err());
    assert!(consent.withdraw().is_err());
}
