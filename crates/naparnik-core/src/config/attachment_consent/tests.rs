use super::*;
use naparnik_api::ClientBuilder;

fn consent_for(dirs: &Dirs, address: &str, key: &ApiKey) -> Consent {
    let client = ClientBuilder::new(key.clone())
        .base_url(address)
        .build()
        .unwrap();
    Consent::new(dirs, &client, key).unwrap()
}

fn pictures() -> [Arc<CheckedAttachment>; 1] {
    let gif = b"GIF89a\x02\0\x03\0\x80\0\0";
    let picture = CheckedAttachment::picture(r"C:\private-folder\макет.gif", gif.to_vec()).unwrap();
    [Arc::new(picture)]
}

#[test]
fn the_question_names_the_file_and_cancel_is_the_default() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("test-only").unwrap();
    let consent = consent_for(&dirs, "https://example.org", &key);
    assert!(!consent.is_granted().unwrap());
    let question = consent.question(&pictures()).unwrap();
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
    let advance = consent.advance_question();
    assert_eq!(advance.text(), text::question(&[]));
    assert!(!advance.answer(Choice::default()).unwrap());
    assert!(!consent.is_granted().unwrap());
    assert!(consent.advance_question().answer(Choice::Allow).unwrap());
    assert!(consent.is_granted().unwrap());
}

#[test]
fn consent_is_personal_per_address_key_and_warning_and_can_be_withdrawn() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let address = "https://example.org";
    let key = ApiKey::parse("example-test-only").unwrap();
    let other = ApiKey::parse("another-test-only").unwrap();
    let first = consent_for(&dirs, address, &key);
    assert!(
        first
            .question(&pictures())
            .unwrap()
            .answer(Choice::Allow)
            .unwrap()
    );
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
    let again = consent_for(&dirs, address, &key);
    assert!(again.is_granted().unwrap());
    let changed = consent_for(&dirs, "https://example.org/prefix", &key);
    assert!(!changed.is_granted().unwrap());
    let mut later = consent_for(&dirs, address, &key);
    later.entry.version += 1;
    assert!(!later.is_granted().unwrap());
    let second = consent_for(&dirs, address, &other);
    assert!(!second.is_granted().unwrap());
    second
        .question(&pictures())
        .unwrap()
        .answer(Choice::Allow)
        .unwrap();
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
    let consent = consent_for(&dirs, "https://example.org", &key);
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
        .question(&pictures())
        .unwrap()
        .answer(Choice::Allow)
        .unwrap_err();
    assert_eq!(err, ConsentError::Damaged);
    let refused = pictures()[0].require_consent(&consent).unwrap_err();
    assert!(refused.to_string().contains("макет.gif"));
    assert!(refused.to_string().contains(&err.to_string()));
    assert!(!format!("{refused:?} {refused}").contains("private-folder"));
    assert!(
        err.to_string()
            .contains("attachment-consent.toml повреждён")
    );
    assert!(!err.to_string().contains("private-data"));
    assert!(!format!("{err:?}").contains(&root.path().display().to_string()));
    assert_eq!(fs::read_to_string(file).unwrap(), broken);
    assert!(consent.is_granted().is_err());
}

#[cfg(unix)]
#[test]
fn status_reads_the_grant_in_a_read_only_directory() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("invented").unwrap();
    let consent = consent_for(&dirs, "https://example.org", &key);
    consent.advance_question().answer(Choice::Allow).unwrap();
    let original = dirs.config.metadata().unwrap().permissions();
    fs::set_permissions(&dirs.config, fs::Permissions::from_mode(0o500)).unwrap();
    let status = consent.status();
    let upload = consent.is_granted();
    fs::set_permissions(&dirs.config, original).unwrap();
    let status = status.unwrap();
    assert!(status.saved);
    assert_eq!(status.unavailable, upload.err());
}

#[cfg(unix)]
#[test]
fn only_the_data_file_needs_a_single_name() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("invented").unwrap();
    let consent = consent_for(&dirs, "https://example.org", &key);
    consent.advance_question().answer(Choice::Allow).unwrap();
    fs::hard_link(dirs.config.join(LOCK), root.path().join("alias-lock")).unwrap();
    consent.withdraw().unwrap();
    assert!(!consent.is_granted().unwrap());
    fs::hard_link(dirs.config.join(FILE), root.path().join("alias")).unwrap();
    assert_eq!(consent.is_granted(), Err(ConsentError::NotFile(FILE)));
}

#[test]
fn withdrawal_preserves_other_grants_and_foreign_objects() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("invented").unwrap();
    let first = consent_for(&dirs, "https://example.org", &key);
    let second = consent_for(&dirs, "https://example.com", &key);
    for consent in [&first, &second] {
        consent.advance_question().answer(Choice::Allow).unwrap();
    }
    let path = dirs.config.join(LOCK);
    let original = root.path().join("original");
    fs::rename(&path, &original).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("keep"), "user data").unwrap();
    assert!(pictures()[0].require_consent(&first).is_err());
    let error = first.advance_question().answer(Choice::Allow).unwrap_err();
    assert_eq!(error, ConsentError::NotFile(LOCK));
    assert!(error.to_string().contains("Переименуйте"));
    first.withdraw().unwrap();
    assert!(!first.is_granted().unwrap());
    assert_eq!(fs::read_to_string(path.join("keep")).unwrap(), "user data");
    fs::rename(&path, root.path().join("foreign")).unwrap();
    fs::rename(original, &path).unwrap();
    assert!(!first.is_granted().unwrap());
    assert!(second.is_granted().unwrap());
}

#[cfg(unix)]
#[test]
fn withdrawal_leaves_a_symbolic_link_and_its_target_alone() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("invented").unwrap();
    let consent = consent_for(&dirs, "https://example.org", &key);
    consent.advance_question().answer(Choice::Allow).unwrap();
    let path = dirs.config.join(LOCK);
    let target = root.path().join("target");
    fs::rename(&path, &target).unwrap();
    fs::write(&target, "leave alone").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(consent.is_granted().is_err());
    consent.withdraw().unwrap();
    assert!(!consent.is_granted().unwrap());
    assert_eq!(fs::read_link(path).unwrap(), target);
    assert_eq!(fs::read_to_string(target).unwrap(), "leave alone");
}

#[test]
fn withdrawal_with_the_primary_lock_removes_the_saved_answer() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("test-only").unwrap();
    let consent = consent_for(&dirs, "https://example.org", &key);
    consent.advance_question().answer(Choice::Allow).unwrap();
    let recovery = dirs.config.join(RECOVERY);
    let held = lock_file(&recovery, RECOVERY).unwrap();
    assert_eq!(consent.withdraw(), Err(ConsentError::WithdrawalLocked));
    drop(held);
    fs::rename(&recovery, root.path().join("previous")).unwrap();
    fs::create_dir(&recovery).unwrap();
    assert!(consent.advance_question().answer(Choice::Allow).is_err());
    consent.withdraw().unwrap();
    fs::rename(&recovery, root.path().join("other")).unwrap();
    let fresh = consent_for(&dirs, "https://example.org", &key);
    assert!(!fresh.is_granted().unwrap());
}

#[test]
fn updates_share_the_withdrawal_lock_across_sessions() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("invented").unwrap();
    let first = consent_for(&dirs, "https://example.org", &key);
    let second = consent_for(&dirs, "https://example.com", &key);
    first.advance_question().answer(Choice::Allow).unwrap();
    let path = dirs.config.join(LOCK);
    fs::rename(&path, root.path().join("original")).unwrap();
    fs::create_dir(&path).unwrap();
    let withdrawal = update_lock(&dirs.config, false).unwrap();
    fs::rename(&path, root.path().join("other")).unwrap();
    let error = first.is_granted().unwrap_err();
    assert_eq!(error, ConsentError::WithdrawalLocked);
    assert!(error.to_string().contains(RECOVERY));
    assert_eq!(
        second.advance_question().answer(Choice::Allow),
        Err(ConsentError::WithdrawalLocked)
    );
    drop(withdrawal);
    first.withdraw().unwrap();
    second.advance_question().answer(Choice::Allow).unwrap();
    assert!(!first.is_granted().unwrap());
    assert!(second.is_granted().unwrap());
}

#[test]
fn an_unavailable_lock_suspends_saved_consent() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("invented").unwrap();
    let consent = consent_for(&dirs, "https://example.org", &key);
    consent.advance_question().answer(Choice::Allow).unwrap();
    let held = lock(&dirs.config.join(LOCK)).unwrap();
    assert_eq!(consent.withdraw(), Err(ConsentError::Locked));
    let other_session = consent_for(&dirs, "https://example.org", &key);
    assert!(other_session.is_granted().is_err());
    drop(held);
    assert!(consent.status().unwrap().saved);
    assert!(!consent.checked_grant(true).unwrap());
    assert!(!consent.is_granted().unwrap());
    consent.withdraw().unwrap();
    assert!(!other_session.is_granted().unwrap());
    other_session
        .advance_question()
        .answer(Choice::Allow)
        .unwrap();
    assert!(consent.is_granted().unwrap());
}

#[cfg(windows)]
#[test]
fn a_read_only_consent_file_suspends_uploads() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("invented").unwrap();
    let consent = consent_for(&dirs, "https://example.org", &key);
    consent.advance_question().answer(Choice::Allow).unwrap();
    let path = dirs.config.join(FILE);
    let original = path.metadata().unwrap().permissions();
    let mut restricted = original.clone();
    restricted.set_readonly(true);
    fs::set_permissions(&path, restricted).unwrap();
    let status = consent.status().unwrap();
    assert!(status.saved);
    assert_eq!(status.unavailable, Some(ConsentError::Access(FILE)));
    assert_eq!(consent.is_granted(), Err(ConsentError::Access(FILE)));
    assert_eq!(consent.withdraw(), Err(ConsentError::Access(FILE)));
    fs::set_permissions(&path, original).unwrap();
    assert!(!consent.is_granted().unwrap());
    consent.withdraw().unwrap();
}

#[cfg(unix)]
#[test]
fn a_link_cannot_supply_or_capture_consent() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("invented").unwrap();
    let consent = consent_for(&dirs, "https://example.org", &key);
    consent
        .question(&pictures())
        .unwrap()
        .answer(Choice::Allow)
        .unwrap();
    let saved = dirs.config.join("attachment-consent.toml");
    let moved = root.path().join("somewhere");
    fs::rename(&saved, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, saved).unwrap();
    assert!(consent.is_granted().is_err());
    assert!(consent.withdraw().is_err());
}

#[test]
fn consent_uses_the_upload_clients_address_and_checks_its_key() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("example-test-only").unwrap();
    let client = ClientBuilder::new(key.clone())
        .base_url("https://example.org/public/v1")
        .build()
        .unwrap();
    let consent = Consent::new(&dirs, &client, &key).unwrap();
    assert!(consent.question(&[]).is_none());
    assert_eq!(
        consent.entry.service_sha256,
        trust::sha256_hex(client.base_url().as_bytes())
    );
    let other = ApiKey::parse("another-test-only").unwrap();
    assert!(matches!(
        Consent::new(&dirs, &client, &other),
        Err(ConsentError::WrongKey)
    ));
    consent
        .question(&pictures())
        .unwrap()
        .answer(Choice::Allow)
        .unwrap();
    assert!(
        consent_for(&dirs, "https://example.org", &key)
            .is_granted()
            .unwrap()
    );
}

#[test]
fn a_busy_lock_is_reported_and_never_grants_consent() {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("test-only").unwrap();
    let consent = consent_for(&dirs, "https://example.org", &key);
    fs::create_dir_all(&dirs.config).unwrap();
    let held = lock(&dirs.config.join(LOCK)).unwrap();
    let allow = || consent.question(&pictures()).unwrap().answer(Choice::Allow);
    let error = allow().unwrap_err();
    assert_eq!(error, ConsentError::Locked);
    assert!(error.to_string().contains(LOCK));
    assert!(!consent.is_granted().unwrap());
    drop(held);
    assert!(allow().unwrap());
    assert!(consent.is_granted().unwrap());
}

#[test]
fn access_denied_and_other_io_errors_name_only_the_affected_file() {
    let error = io::Error::new(io::ErrorKind::PermissionDenied, "private-directory");
    for name in [FILE, LOCK] {
        let denied = store_error(name, &error);
        assert_eq!(denied, ConsentError::Access(name));
        assert!(denied.to_string().contains(name));
        assert!(denied.to_string().contains("прав"));
        assert!(!format!("{denied:?} {denied}").contains("private-directory"));
        let other = store_error(name, &io::Error::other("private-directory"));
        assert_eq!(other, ConsentError::Io(name));
        assert!(!other.to_string().contains("прав"));
    }
}

#[cfg(unix)]
#[test]
fn loose_lock_permissions_name_the_lock() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_bases(root.path(), root.path());
    let key = ApiKey::parse("test-only").unwrap();
    let consent = consent_for(&dirs, "https://example.org", &key);
    fs::create_dir_all(&dirs.config).unwrap();
    let path = dirs.config.join(LOCK);
    fs::write(&path, "").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
    let error = consent
        .advance_question()
        .answer(Choice::Allow)
        .unwrap_err();
    assert_eq!(error, ConsentError::NotPrivate(LOCK));
    assert!(error.to_string().contains(LOCK));
    consent.withdraw().unwrap();
}
