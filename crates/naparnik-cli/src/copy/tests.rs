use super::*;
use naparnik_core::session::{JournalWriter, SessionMeta};
use naparnik_tools::git_settings::SettingsError;
use naparnik_tools::worktree::{Directories, Staging};
use serde_json::json;
use std::process::Command;

struct Place {
    tmp: tempfile::TempDir,
    dirs: Dirs,
    project: PathBuf,
}

fn git(root: &Path, args: &[&str]) -> String {
    let nothing = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", nothing)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {error}");
    String::from_utf8(out.stdout).unwrap()
}

impl Place {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        fs::create_dir(&project).unwrap();
        git(&project, &["init", "-q"]);
        fs::write(project.join("a.txt"), "one\n").unwrap();
        git(&project, &["add", "."]);
        git(&project, &["commit", "-qm", "first"]);
        Self {
            dirs: Dirs::from_bases(tmp.path(), tmp.path()),
            tmp,
            project,
        }
    }

    async fn open(&self, name: &str) -> anyhow::Result<SessionCopy> {
        SessionCopy::open(&self.dirs, &self.project, &self.project, name, &[]).await
    }

    /// [`Self::open`] from `cwd` after the copy was dropped. On Unix a program that another test
    /// is just starting may hold the released lock for a moment.
    async fn reopen(&self, cwd: &Path, name: &str) -> SessionCopy {
        self.retry(cwd, cwd, name).await
    }

    async fn retry(&self, cwd: &Path, shell: &Path, name: &str) -> SessionCopy {
        for _ in 0..50 {
            match SessionCopy::open(&self.dirs, cwd, shell, name, &[]).await {
                Err(e) if e.to_string().contains("занята") => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                other => return other.unwrap(),
            }
        }
        panic!("{name} stays locked");
    }
}

impl SessionCopy {
    async fn close(&mut self) -> String {
        self.end(std::future::pending()).await
    }
}

#[tokio::test]
async fn a_reset_in_the_original_leaves_the_last_branch_and_names_its_commit() {
    let place = Place::new();
    git(&place.project, &["commit", "-qm", "keep", "--allow-empty"]);
    let commit = git(&place.project, &["rev-parse", "HEAD"]);
    let mut copy = place.open("fix").await.unwrap();
    git(&place.project, &["reset", "--hard", "HEAD~1"]);
    let line = copy.close().await;
    assert!(!copy.tree.root().exists());
    assert_eq!(git(&place.project, &["rev-parse", "naparnik/fix"]), commit);
    for part in [
        commit.trim(),
        "git branch -D naparnik/fix",
        "сохранил ветку",
    ] {
        assert!(line.contains(part), "{line}");
    }
}

#[tokio::test]
async fn the_end_of_a_copy_counts_directories_added_during_the_dialogue() {
    use naparnik_core::sandbox::CommandSandbox;
    use std::sync::Arc;

    let place = Place::new();
    let shared = tempfile::tempdir().unwrap();
    let file = shared.path().join("shared.cfg");
    fs::write(&file, "[core]\n\tabbrev = 12\n").unwrap();
    let name = file.to_str().unwrap();
    git(&place.project, &["config", "include.path", name]);
    let mut control = place.open("control").await.unwrap();
    assert!(control.close().await.contains("удалены"));

    let mut copy = place.open("fix").await.unwrap();
    let sandbox = Arc::new(CommandSandbox::off());
    let end = crate::session::SandboxEnd::new(Arc::clone(&sandbox), Some(copy.roots.clone()));
    sandbox.add_root(shared.path(), None).unwrap();
    drop(end);
    let line = copy.close().await;
    let error = Error::Settings(SettingsError::Include(name.to_owned()));
    let root = copy.tree.root();
    for part in [
        text::not_removed(root, "naparnik/fix", &error),
        text::how_to_remove(&copy.original, root, "naparnik/fix", None),
    ] {
        assert!(line.contains(&part), "{line}");
    }
    assert!(line.contains("/add-dir"), "{line}");
    assert!(root.join("a.txt").is_file());
}

/// What the test above does by hand: the session itself hands its directories over at its end.
#[tokio::test]
async fn a_session_leaves_its_directories_for_the_end_of_the_copy() {
    use crate::session::{self, Mcp, Setup, Source};

    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake-key").unwrap();
    let roots = Roots::default();
    ctx.copy_roots = Some(roots.clone());
    let setup = Setup {
        mode: None,
        max_rounds: None,
        non_interactive: false,
        persist_rules: false,
        ignore_budget: true,
        prefetch_budget: false,
        yolo: false,
    };
    let new = Source::New { journal: false };
    let session = session::start(&ctx, setup, new, Mcp::Start).await.unwrap();
    let opened = tmp.path().join("opened");
    session.sandbox.add_root(&opened, None).unwrap();
    session.mcp.shutdown().await;
    assert!(!roots.0.lock().unwrap().contains(&opened));
    drop(session);
    assert!(roots.0.lock().unwrap().contains(&opened));
}

/// Ctrl+C while the copy is looked at ends that at once, and the copy stays whole.
#[tokio::test]
async fn an_interrupted_look_keeps_the_copy() {
    let place = Place::new();
    let mut copy = place.open("fix").await.unwrap();
    let line = copy.end(std::future::ready(())).await;
    assert!(line.contains("не удалена: прервано"), "{line}");
    assert!(copy.tree.root().join("a.txt").is_file());
    assert!(copy.close().await.contains("удалены"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_skipped_directory_keeps_the_copy_and_explains_how_to_continue() {
    use std::os::unix::fs::PermissionsExt;

    let place = Place::new();
    let mut copy = place.open("fix").await.unwrap();
    let dir = copy.tree.root().join("new work");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("notes"), "mine").unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = fs::read_dir(&dir).is_err();
    let line = copy.close().await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    if denied {
        for part in [
            "не удалена",
            "не смог открыть каталог \"new work\"",
            "Восстановите доступ",
            "naparnik --worktree fix",
            "git worktree remove --force",
        ] {
            assert!(line.contains(part), "{line}");
        }
        assert!(!line.contains("изменено файлов: 0"), "{line}");
    }
    assert!(copy.tree.root().join("a.txt").is_file());
}

#[tokio::test]
async fn a_locked_copy_with_pending_patches_gets_recovery_steps_before_removal() {
    let place = Place::new();
    let mut copy = place.open("fix").await.unwrap();
    let root = copy.tree.root().to_owned();
    git(
        &place.project,
        &["worktree", "lock", root.to_str().unwrap()],
    );
    let data = &place.dirs.data;
    let meta = SessionMeta::new(root.clone(), root.clone(), "http://x".into());
    drop(JournalWriter::create(data, &meta).unwrap());
    let dir = agents::dir_of(data, &meta.session_id);
    fs::create_dir_all(&dir).unwrap();
    let top = root.canonicalize().unwrap();
    let record = json!({"partial": false, "applied": false, "top": top, "files": ["a.txt"]});
    fs::write(dir.join("agent-2.json"), record.to_string()).unwrap();
    let normal = copy.close().await;
    git(&place.project, &["config", "include.path", "../shared.cfg"]);
    let refused = copy.close().await;
    assert!(refused.contains("include"), "{refused}");
    for line in [normal, refused] {
        let (before, _) = line.split_once("git worktree unlock").unwrap();
        assert!(before.contains("не применены патчи агентов"), "{line}");
        assert!(
            before.contains("agent-2 - naparnik --worktree fix resume"),
            "{line}"
        );
        assert!(line.contains("git worktree remove --force"), "{line}");
        assert!(!before.contains("git worktree remove"), "{line}");
    }
    assert!(root.join("a.txt").is_file());
}

#[tokio::test]
async fn an_incomplete_check_names_the_branch_and_warns_about_edits() {
    let place = Place::new();
    let copy = place.open("fix").await.unwrap();
    let error = Error::Unreadable(Directories {
        shown: vec!["src".into()],
        more: 0,
    });
    let line = copy.not_removed(&error, "");
    let (before, _) = line.split_once("git worktree remove").unwrap();
    assert!(before.contains("ветка naparnik/fix"), "{line}");
    assert!(before.contains("новые или изменённые файлы"), "{line}");
    assert!(before.contains("git worktree unlock"), "{line}");
}

#[tokio::test]
async fn a_busy_removal_lock_names_the_other_cleanup_and_how_to_return() {
    let place = Place::new();
    let mut copy = place.open("fix").await.unwrap();
    let parent = copy.tree.root().parent().unwrap();
    let held = SessionLock::acquire(&parent.join(".remove")).unwrap();
    let line = copy.close().await;
    assert!(line.contains("не удалена"), "{line}");
    assert!(line.contains("удаляет другую копию"), "{line}");
    assert!(line.contains("naparnik --worktree fix"), "{line}");
    assert!(!line.contains("сессия уже открыта"), "{line}");
    assert!(copy.tree.root().join("a.txt").is_file());
    assert!(!git(&place.project, &["branch", "--list", "naparnik/fix"]).is_empty());
    drop(held);
    assert!(copy.close().await.contains("удалены"));
}

#[tokio::test]
async fn a_clean_copy_waits_for_another_removal() {
    let place = Place::new();
    let mut copy = place.open("fix").await.unwrap();
    let parent = copy.tree.root().parent().unwrap();
    let held = SessionLock::acquire(&parent.join(".remove")).unwrap();
    let release = async {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        drop(held);
    };
    let (line, ()) = tokio::join!(copy.close(), release);
    assert!(line.contains("удалены"), "{line}");
    assert!(!copy.tree.root().exists());
}

#[tokio::test]
async fn a_copy_in_use_is_refused_and_then_goes_on() {
    let place = Place::new();
    let mut copy = place.open("a.b").await.unwrap();
    let error = place.open("a.b").await.unwrap_err().to_string();
    assert!(error.contains("копия a.b занята"), "{error}");
    let root = copy.tree.root().to_owned();
    // A name with the same beginning has a lock of its own.
    let mut other = place.open("a.c").await.unwrap();
    assert!(other.close().await.contains("naparnik/a.c удалены"));

    fs::write(root.join("new.txt"), "x").unwrap();
    let line = copy.close().await;
    for part in [
        root.to_str().unwrap(),
        "ветка naparnik/a.b,",
        "файлов: 1, коммитов: 0",
        "naparnik --worktree a.b.",
        "git branch -D naparnik/a.b",
    ] {
        assert!(line.contains(part), "{part}: {line}");
    }
    drop(copy);
    let mut again = place.reopen(&place.project, "a.b").await;
    assert!(again.tree.exists());
    assert_eq!(again.tree.root(), root);
    fs::rename(root.join("new.txt"), place.tmp.path().join("new.txt")).unwrap();
    assert!(again.close().await.contains("удалены"));
    assert!(!root.exists());
    assert_eq!(git(&place.project, &["branch", "--list", "naparnik/*"]), "");
}

#[tokio::test]
async fn a_copy_shows_its_original_and_branch() {
    let place = Place::new();
    let copy = place.open("").await.unwrap();
    let root = copy.tree.root();
    let (original, words) = about(&place.dirs, root).unwrap();
    assert_eq!(original, place.project);
    assert_eq!(
        words,
        format!("рабочая копия, ветка naparnik/{}", copy.name)
    );
    git(root, &["checkout", "-q", "--detach"]);
    let (_, words) = about(&place.dirs, root).unwrap();
    assert_eq!(words, "рабочая копия, без ветки");
    assert!(about(&place.dirs, &place.project).is_none());
}

/// The shell stands in the copy: the same name is the same copy, and it is not taken away.
#[tokio::test]
async fn a_start_inside_the_copy_keeps_it() {
    let place = Place::new();
    let first = place.open("fix").await.unwrap();
    let root = first.tree.root().to_owned();
    drop(first);
    let mut inside = place.reopen(&root, "fix").await;
    assert_eq!(inside.tree.root(), root);
    assert!(inside.close().await.contains("осталась"));
    assert!(root.join("a.txt").is_file());
}

/// `--cwd <copy>` is a start inside it too; the commits count although `HEAD` there has them.
#[tokio::test]
async fn a_start_with_cwd_in_the_copy_counts_and_keeps_the_work() {
    let place = Place::new();
    let first = place.open("fix").await.unwrap();
    let root = first.tree.root().to_owned();
    git(&root, &["commit", "-qm", "own", "--allow-empty"]);
    drop(first);
    let mut again = place.reopen(&root, "fix").await;
    assert!(again.close().await.contains("коммитов: 1"));
    drop(again);
    git(&place.project, &["merge", "-q", "naparnik/fix"]);
    // The shell is elsewhere.
    let mut again = place.retry(&root, &place.project, "fix").await;
    let line = again.close().await;
    assert!(line.contains("осталась") && line.contains("коммитов: 0"));
    let from = format!("из каталога {}", place.project.display());
    assert!(line.contains(&from), "{line}");
    assert!(root.is_dir());
}

/// A plain start or `resume` in the copy takes the lock of `--worktree`.
#[tokio::test]
async fn a_session_in_the_copy_without_the_flag_holds_it() {
    let place = Place::new();
    let copy = place.open("a.b").await.unwrap();
    let root = copy.tree.root().to_owned();
    let error = hold(&place.dirs, &root).unwrap_err().to_string();
    assert!(error.contains("копия a.b занята"), "{error}");
    assert!(hold(&place.dirs, &place.project).unwrap().is_none());
    drop(copy);
    let mut held = hold(&place.dirs, &root);
    for _ in 0..50 {
        if held.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        held = hold(&place.dirs, &root);
    }
    assert!(held.unwrap().is_some());
}

#[tokio::test]
async fn without_a_repository_nothing_is_made() {
    let place = Place::new();
    let plain = place.tmp.path().join("plain");
    fs::create_dir(&plain).unwrap();
    let error = SessionCopy::open(&place.dirs, &plain, &plain, "fix", &[]).await;
    let error = error.unwrap_err().to_string();
    assert!(error.contains("не в репозитории git"), "{error}");
    assert!(!place.dirs.data.exists());
}

/// The message names the file, and what to do about it.
#[tokio::test]
async fn settings_that_include_a_file_are_refused_by_its_name() {
    let place = Place::new();
    git(&place.project, &["config", "include.path", "../shared.cfg"]);
    let error = place.open("fix").await.unwrap_err().to_string();
    for part in ["(include)", ".git/config", "Файл: ../shared.cfg"] {
        assert!(error.contains(part), "{part}: {error}");
    }
    // The settings of the user are no place for a file of a repository.
    assert!(!error.contains("~/.gitconfig"), "{error}");
}

#[tokio::test]
async fn a_file_in_the_data_of_the_program_is_not_included() {
    let place = Place::new();
    let include = |file: &Path| {
        let file = file.to_str().unwrap();
        git(&place.project, &["config", "include.path", file]);
    };
    include(&place.dirs.data.join("shared.cfg"));
    let error = place.open("fix").await.unwrap_err().to_string();
    assert!(error.contains("(include)"), "{error}");
    include(&place.tmp.path().join("shared.cfg"));
    let mut copy = place.open("fix").await.unwrap();
    assert!(copy.close().await.contains("удалены"));
}

#[test]
fn cancellation_names_the_kept_directory_and_explains_the_next_start() {
    let tmp = tempfile::tempdir().unwrap();
    let name = "20260101T123456Z-abc234";
    let root = tmp.path().join(name);
    fs::create_dir(&root).unwrap();
    let message = creation_error(&Error::Cancelled, &root, name).to_string();
    assert!(
        message.contains(root.to_string_lossy().as_ref()),
        "{message}"
    );
    assert!(message.contains("с тем же именем"), "{message}");
    assert!(
        message.ends_with(&format!("\nnaparnik --worktree {name}")),
        "{message}"
    );
    assert!(message.contains("проверит"), "{message}");
}

#[test]
fn an_unfinished_copy_names_the_directory_and_warns_about_submodules() {
    let message = text::no_worktree(&Error::Unfinished("copies/fix".into()));
    for part in ["copies/fix", "подмодули", "сохраните свою работу"] {
        assert!(message.contains(part), "{message}");
    }
}

#[test]
fn a_refusal_of_many_includes_names_the_limits() {
    let message = text::no_worktree(&Error::Settings(SettingsError::ManyIncludes));
    for part in ["(include)", "16 подключений", "10 уровней", "4096 байт"] {
        assert!(message.contains(part), "{part}: {message}");
    }
}

#[test]
fn a_refusal_of_long_settings_names_what_to_shorten() {
    let message = text::no_worktree(&Error::Settings(SettingsError::TooLong));
    assert!(message.contains("core.excludesFile"), "{message}");
    assert!(message.contains("hook.<имя>"), "{message}");
    assert!(!message.contains("safe.directory"), "{message}");
}

#[test]
fn an_untrusted_or_nested_repository_is_named_with_its_directory() {
    let untrusted = text::no_worktree(&Error::Untrusted("/work/мой проект".into()));
    for part in ["другому пользователю", "Если вы доверяете"] {
        assert!(untrusted.contains(part), "{part}: {untrusted}");
    }
    let command = if cfg!(windows) {
        "git config --global --add safe.directory \"/work/мой проект\""
    } else {
        "git config --global --add safe.directory '/work/мой проект'"
    };
    assert!(untrusted.ends_with(command), "{untrusted}");
    assert!(!untrusted.contains("git init"), "{untrusted}");
    let nested = text::no_worktree(&nested_error(&["lib/inner"], 0));
    for part in ["lib/inner", "вложенный .git", "нет коммитов"] {
        assert!(nested.contains(part), "{part}: {nested}");
    }
}

fn nested_error(shown: &[&str], more: usize) -> Error {
    let shown = shown.iter().map(|&it| it.to_owned()).collect();
    Error::Staging(Box::new(Staging {
        nested: Directories { shown, more },
        ..Staging::default()
    }))
}

#[test]
fn several_nested_repositories_are_all_named() {
    let two = text::no_worktree(&nested_error(&["lib/a, b", "lib/b\nc"], 0));
    assert!(two.contains(r#""lib/a, b", "lib/b\nc""#), "{two}");
    assert!(!two.contains("и ещё"), "{two}");
    let many = text::no_worktree(&nested_error(&["lib/a", "lib/b"], 3));
    assert!(
        many.contains(r#""lib/a", "lib/b" и ещё в 3 есть"#),
        "{many}"
    );
}

#[test]
fn the_screen_names_every_cause_of_a_failed_add() {
    let error = Error::Staging(Box::new(Staging {
        nested: Directories {
            shown: vec!["a, b".into()],
            more: 0,
        },
        unreadable: Directories {
            shown: vec!["locked".into()],
            more: 2,
        },
        other: "error: cannot index work\nfatal: failed".into(),
    }));
    let message = text::no_worktree(&error);
    for part in [
        "\"a, b\"",
        "не смог открыть",
        "\"locked\" и ещё 2",
        "Восстановите доступ",
        "cannot index work",
        "fatal: failed",
    ] {
        assert!(message.contains(part), "{message}");
    }
    assert_eq!(message.lines().count(), 1);
}

#[test]
fn an_unidentified_disk_message_names_the_path_and_the_check() {
    let file = SettingsError::UnknownDisk(PathBuf::from("store/config"));
    let message = text::no_worktree(&Error::Settings(file));
    for part in [
        "локальный ли это диск",
        "настройки git на диске проекта или его оригинала",
        "git worktree repair",
        "Если диск локальный",
        "/proc/self/mountinfo",
        "диск FUSE, по точному имени типа",
        "store/config",
    ] {
        assert!(message.contains(part), "{message}");
    }
    assert!(!message.contains("сетев"), "{message}");
}

#[test]
fn the_include_message_names_the_setting_and_the_disk_to_use() {
    let error = SettingsError::UnknownIncludeDisk {
        file: "../../shared.cfg".to_owned(),
        path: PathBuf::from("storage/pool"),
    };
    let message = text::no_worktree(&Error::Settings(error));
    for part in [
        "include",
        "../../shared.cfg",
        "storage/pool",
        "на диске проекта или его оригинала",
        "вне проекта",
        "абсолютный путь к файлу без \"..\"",
    ] {
        assert!(message.contains(part), "{message}");
    }
    assert!(!message.contains("сетев"), "{message}");
}

#[test]
fn disk_messages_keep_the_file_name_at_the_end_of_a_long_path() {
    let path = format!("{}shared.cfg", "store/".repeat(40));
    for error in [
        SettingsError::Network(PathBuf::from(&path)),
        SettingsError::UnknownDisk(PathBuf::from(&path)),
        SettingsError::Include(path),
    ] {
        let message = text::no_worktree(&Error::Settings(error));
        assert!(message.contains("shared.cfg"), "{message}");
    }
}

#[test]
fn a_network_refusal_names_the_settings_path_and_the_project_disk() {
    let file = SettingsError::Network(PathBuf::from("store/config"));
    let message = text::no_worktree(&Error::Settings(file));
    for part in [
        "Перенесите проект и его репозиторий на один диск",
        "локальный или сетевой",
        "git worktree repair",
        "Путь: store/config",
    ] {
        assert!(message.contains(part), "{message}");
    }
    let include = SettingsError::Include("store/shared".to_owned());
    let message = text::no_worktree(&Error::Settings(include));
    for part in ["сетевом диске", "проект", "store/shared"] {
        assert!(message.contains(part), "{message}");
    }
}

/// A session without a copy works in such a repository, so the message is about copies and patches.
#[test]
fn a_place_of_the_settings_is_refused_for_copies_and_patches_only() {
    let place = PathBuf::from("store");
    let unread = SettingsError::Unread {
        file: place.clone(),
        error: "no such request".to_owned(),
    };
    for error in [
        SettingsError::Elsewhere(place.clone()),
        SettingsError::Shared(place.clone()),
        SettingsError::Temporary(place.clone()),
        SettingsError::NoWorktreeFile(place.clone()),
        SettingsError::UnknownDisk(place.clone()),
        SettingsError::UnknownIncludeDisk {
            file: "store/shared".to_owned(),
            path: place.clone(),
        },
        SettingsError::Network(place),
        unread,
    ] {
        let message = text::no_worktree(&Error::Settings(error));
        for part in ["копий такого репозитория", "патчи в него не", ": store"]
        {
            assert!(message.contains(part), "{part}: {message}");
        }
        assert!(!message.contains("не работает"), "{message}");
    }
}

/// What to do about a repository in the temporary directory; what the system said about a file,
/// without the claim that it has a second name.
#[test]
fn a_refusal_says_what_to_do_or_what_the_system_said() {
    let message = |error| text::no_worktree(&Error::Settings(error));
    let temporary = message(SettingsError::Temporary(PathBuf::from("store")));
    let advice = "Перенесите основной репозиторий из этого каталога";
    assert!(temporary.contains(advice), "{temporary}");
    let missing = message(SettingsError::NoWorktreeFile(PathBuf::from("store")));
    assert!(missing.contains("Создайте пустой файл"), "{missing}");
    let unread = message(SettingsError::Unread {
        file: PathBuf::from("config"),
        error: "no such request".to_owned(),
    });
    for part in ["Файл: config", "ошибка системы: no such request"] {
        assert!(unread.contains(part), "{part}: {unread}");
    }
    assert!(!unread.contains("есть второе имя"), "{unread}");
}

/// `[sandbox] writable` of the user is known before the session: no git is taken from there.
#[tokio::test]
async fn a_git_that_commands_may_write_is_refused() {
    let place = Place::new();
    let bin = place.tmp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let config = place.dirs.user_config_file();
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let settings = format!("[sandbox]\nwritable = ['{}']\n", bin.display());
    fs::write(&config, settings).unwrap();
    let closed = writable(&place.dirs, &place.project).unwrap();
    for dir in [&bin, &place.project, &std::env::temp_dir()] {
        assert!(closed.contains(&dir.canonicalize().unwrap()), "{closed:?}");
    }
    // The directory of the real git as such a one.
    let path = std::env::var_os("PATH");
    let found = naparnik_tools::git_program::find(path.as_deref(), &bin, &bin, &[]);
    let closed = [found.unwrap().parent().unwrap().to_owned()];
    let copy = SessionCopy::open(&place.dirs, &place.project, &place.project, "fix", &closed);
    let error = copy.await.unwrap_err().to_string();
    assert!(error.contains("куда могут писать команды"), "{error}");
}

#[tokio::test]
async fn ignored_files_keep_the_copy_and_three_are_named() {
    let place = Place::new();
    let info = place.project.join(".git/info");
    fs::create_dir_all(&info).unwrap();
    fs::write(info.join("exclude"), "*.skip\n").unwrap();
    let mut copy = place.open("fix").await.unwrap();
    let root = copy.tree.root().to_owned();
    for name in ["a.skip", "b.skip", "c.skip", "d.skip", "e.skip"] {
        fs::write(root.join(name), "mine").unwrap();
    }
    let line = copy.close().await;
    for part in [
        root.to_str().unwrap(),
        "ветка naparnik/fix",
        "(a.skip, b.skip, c.skip и ещё 2)",
        "naparnik --worktree fix.",
        "git branch -d naparnik/fix",
    ] {
        assert!(line.contains(part), "{part}: {line}");
    }
    let argument = text::quoted(&root);
    let command = format!("git worktree remove --force {},", argument.word);
    assert!(line.contains(&command), "{line}");
    assert!(line.contains(&argument.note), "{line}");
    assert_eq!(line.lines().count(), 1, "{line}");
    assert!(root.join("e.skip").is_file() && root.join("a.txt").is_file());
}

/// The patch was made in the copy, and only a session there can apply it.
#[tokio::test]
async fn a_patch_that_is_not_applied_keeps_the_copy() {
    let place = Place::new();
    let mut copy = place.open("fix").await.unwrap();
    let root = copy.tree.root().to_owned();
    let top = root.canonicalize().unwrap();
    let data = &place.dirs.data;
    let save = |top: &Path, applied: bool| {
        let meta = SessionMeta::new(root.clone(), root.clone(), "http://x".into());
        drop(JournalWriter::create(data, &meta).unwrap());
        let dir = agents::dir_of(data, &meta.session_id);
        fs::create_dir_all(&dir).unwrap();
        let record = json!({"partial": false, "applied": applied, "top": top, "files": ["a.txt"]});
        fs::write(dir.join("agent-2.json"), record.to_string()).unwrap();
        (meta.session_id, dir)
    };
    // Applied, and one of a session in the original.
    save(&top, true);
    save(&place.project, false);
    let (id, dir) = save(&top, false);

    let line = copy.close().await;
    for part in [
        root.to_str().unwrap(),
        "ветка naparnik/fix",
        &format!("agent-2 - naparnik --worktree fix resume {id}. "),
        "git branch -D naparnik/fix",
    ] {
        assert!(line.contains(part), "{part}: {line}");
    }
    assert_eq!(line.matches("agent-2").count(), 1, "{line}");
    assert!(root.join("a.txt").is_file());

    fs::rename(dir.join("agent-2.json"), place.tmp.path().join("done")).unwrap();
    assert!(copy.close().await.contains("удалены"));
    assert!(!root.exists());
}

#[test]
fn a_copy_timeout_names_the_limit_in_seconds() {
    let error = Error::Timeout(std::time::Duration::from_secs(1800));
    assert_eq!(
        text::no_copy(&error),
        "рабочая копия не создана: git не завершил работу за 1800 с"
    );
}

#[test]
fn timeouts_name_the_operation_even_when_git_never_ran() {
    let seconds = std::time::Duration::from_secs;
    for (error, expected) in [
        (Error::RemovalTimeout(seconds(10)), "удалить копию за 10 с"),
        (
            Error::CheckTimeout(seconds(3)),
            "проверить репозиторий за 3 с",
        ),
    ] {
        let message = text::no_worktree(&error);
        assert!(message.ends_with(expected), "{message}");
        assert!(!error.to_string().contains("git timed out"));
    }
}

#[test]
fn only_plain_windows_paths_go_into_commands() {
    for path in [
        "repo",
        "my project",
        "Проект 1",
        r"C:\a-b\c_d.1",
        "D:/путь",
        r"C:\Program Files (x86)\repo",
        "D:/Новая папка (2)",
    ] {
        assert!(!text::manual_path(path, true), "{path}");
    }
    for path in ["dir/$(name)", "%(prefix)///server/share", r"C:\", r"dir\x\"] {
        assert!(text::manual_path(path, true), "{path}");
    }
    let special = "\"'$&|<>^%!{}[];,@#*?~+=\x60\n\r\t";
    let quotes = "\u{2018}\u{2019}\u{201a}\u{201b}\u{201c}\u{201d}\u{201e}";
    for c in special.chars().chain(quotes.chars()) {
        let path = format!("dir/a{c}b/repo");
        assert!(text::manual_path(&path, true), "{c:?}");
        assert_eq!(text::manual_path(&path, false), c.is_control(), "{c:?}");
    }
}

#[cfg(windows)]
#[test]
fn windows_advice_lists_the_directory_once_for_all_steps() {
    for path in ["work/проект%1", "%(prefix)///server/share"] {
        let root = Path::new(path);
        let original = Path::new("work");
        let note = format!("Каталог для команды: {path}. Подставьте его вместо <каталог>");
        for (message, steps) in [
            (common::git_untrusted(root), 1),
            (text::how_to_remove(original, root, "topic", Some(true)), 2),
            (text::how_to_remove_ignored(original, root, "topic"), 1),
        ] {
            let (before, commands) = message.split_once(&note).unwrap();
            assert!(!before.contains("git config"), "{message}");
            assert!(commands.contains("в кавычках"), "{message}");
            assert_eq!(commands.matches("<каталог>").count(), steps, "{message}");
            assert_eq!(message.matches(path).count(), 1, "{message}");
            assert_eq!(message.lines().count(), 1, "{message}");
        }
    }
}

#[cfg(unix)]
#[test]
fn an_escaped_directory_is_not_a_shell_argument() {
    for path in ["a\x1bb", "a\u{202e}b", "a\nb", "a\tb"] {
        let argument = text::directory_argument(path);
        assert_eq!(argument.word, "<каталог>");
        assert!(argument.note.contains("исходный путь"));
        assert_eq!(argument.note.lines().count(), 1);
    }
}

#[cfg(unix)]
#[test]
fn a_path_is_one_word_for_the_shell() {
    let message = common::git_untrusted(Path::new("it's here"));
    assert!(message.ends_with(r"'it'\''s here'"), "{message}");
}
