//! What a command sees of the host.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use super::*;
use crate::config::SandboxMode;
use crate::sandbox::CommandSandbox;
use crate::sandbox::bwrap::view::{Readable, View, readable, tool_dirs, warnings};
use crate::sandbox::tests::TestRunner;

/// `p` with the tools of the user who runs the tests.
pub(super) fn with_tools(mut p: SandboxPolicy) -> SandboxPolicy {
    p.home = crate::sandbox::home_dir();
    p.tool_dirs = tool_dirs(&|name| std::env::var_os(name));
    p
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A policy with the fixture's home and nothing of it opened by the user.
fn narrow_policy(f: &Fixture) -> SandboxPolicy {
    let mut p = policy(f, false);
    p.home = Some(f.home.clone());
    p.readable = Vec::new();
    p
}

/// Neighbours of the project, the rest of the home and other homes are not there; the project, the
/// temp directories and the tools are. The root made for the command cannot be written.
#[test]
fn a_command_sees_only_the_places_it_needs() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    write(&f.base.join("other/.env"), SECRET);
    write(&f.base.join("another-home/notes.txt"), SECRET);
    write(&f.home.join("certs/server.key"), SECRET);
    write(&f.home.join(".cargo/config.toml"), "cargo-settings");
    write(&f.home.join(".cargo/credentials.toml"), SECRET);
    write(&f.home.join(".cache/mozilla/cookies"), SECRET);
    let mut p = narrow_policy(&f);
    p.read_deny.push(f.home.join(".cargo/credentials.toml"));
    let home = f.home.display();
    for file in [
        "../other/.env".to_owned(),
        "../another-home/notes.txt".to_owned(),
        format!("{home}/certs/server.key"),
        format!("{home}/.cargo/credentials.toml"),
        format!("{home}/.cache/mozilla/cookies"),
    ] {
        let (ok, out) = run(&b, &p, &f.project, &format!("cat '{file}'"));
        assert!(!ok && !out.contains(SECRET), "{file}: {out}");
    }
    let (ok, out) = run(&b, &p, &f.project, &format!("ls -A .. '{home}'"));
    assert!(ok, "{out}");
    for name in ["other", "certs", ".ssh", "outside", "data"] {
        assert!(!out.lines().any(|line| line == name), "{name}: {out}");
    }
    assert!(out.lines().any(|line| line == ".cargo"), "{out}");
    let works = format!(
        "cat visible.txt '{home}/.cargo/config.toml' && echo x > made && echo x > '{}/made' && \
         echo x > /tmp/made",
        f.temp.display()
    );
    let (ok, out) = run(&b, &p, &f.project, &works);
    assert!(ok && out.contains("cargo-settings"), "{out}");
    for script in [
        "touch /made".to_owned(),
        "touch ../made".to_owned(),
        "mkdir /srv".to_owned(),
        format!("touch '{home}/made'"),
        format!("touch '{home}/.cargo/made'"),
    ] {
        let (ok, out) = run(&b, &p, &f.project, &script);
        assert!(!ok && out.contains("Read-only"), "{script}: {out}");
    }
}

/// `readable` opens a directory, but neither the secrets in it nor a closed place.
#[test]
fn a_readable_directory_is_open_but_for_its_secrets() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let shared = f.base.join("shared");
    write(&shared.join("sub/model.txt"), "weights");
    write(&shared.join("sub/.env"), SECRET);
    write(&f.home.join(".ssh/config"), SECRET);
    let mut p = narrow_policy(&f);
    p.readable = vec![shared.clone(), f.home.join(".ssh")];
    let shared = shared.display();
    let (ok, out) = run(&b, &p, &f.project, "cat ../shared/sub/model.txt");
    assert!(ok && out.contains("weights"), "{out}");
    let ssh = f.home.join(".ssh/config");
    for script in [
        format!("cat '{shared}/sub/.env'"),
        format!("echo x > '{shared}/sub/model.txt'"),
        format!("cat '{}'", ssh.display()),
    ] {
        let (ok, out) = run(&b, &p, &f.project, &script);
        assert!(!ok && !out.contains(SECRET), "{script}: {out}");
    }
    // The whole home, written so: open but for the closed list.
    write(&f.home.join("notes.txt"), "my notes");
    p.readable = vec![f.home.clone()];
    b.files_changed();
    let notes = format!("cat '{}/notes.txt'", f.home.display());
    let (ok, out) = run(&b, &p, &f.project, &notes);
    assert!(ok && out.contains("my notes"), "{out}");
    let (ok, out) = run(&b, &p, &f.project, &format!("cat '{}'", ssh.display()));
    assert!(!ok && !out.contains(SECRET), "{out}");
}

/// What each kind of entry of `readable` gives, and that the user hears of all but the plain one.
#[test]
fn entries_of_readable_are_judged() {
    let f = fixture("proj", "tmp");
    write(&f.base.join("keys/server.key"), "x");
    std::os::unix::fs::symlink("/", f.base.join("to-root")).unwrap();
    std::os::unix::fs::symlink(&f.home, f.base.join("to-home")).unwrap();
    std::os::unix::fs::symlink("../outside", f.project.join("linked")).unwrap();
    let mut p = narrow_policy(&f);
    let outside = f.base.join("outside");
    for (path, expected) in [
        (outside.clone(), Readable::Shown(outside)),
        (f.home.clone(), Readable::Wide(f.home.clone())),
        (f.base.clone(), Readable::Wide(f.base.clone())),
        (PathBuf::from("/"), Readable::Wide(PathBuf::from("/"))),
        (f.base.join("to-root"), Readable::LeadsWide),
        (f.base.join("to-home"), Readable::LeadsWide),
        (f.base.join("missing"), Readable::Missing),
        (f.project.join("linked"), Readable::Linked),
        (f.home.join(".ssh"), Readable::Closed),
        (f.base.join("keys/server.key"), Readable::Closed),
        (PathBuf::from("/tmp"), Readable::Private),
    ] {
        assert_eq!(readable(&p, &path), expected, "{}", path.display());
        p.readable = vec![path];
        let is_plain = matches!(expected, Readable::Shown(_));
        assert_eq!(
            warnings(&p, &View::default()).is_empty(),
            is_plain,
            "{:?}",
            p.readable
        );
    }
}

/// A directory of `PATH` outside the usual places: its programs run, also through a link on the way
/// to it, with the libraries beside it; the rest there is not visible.
#[test]
fn a_directory_of_path_is_visible() {
    if backend().is_none() {
        return;
    }
    let f = fixture("proj", "tmp");
    let tool = f.home.join("tools/bin/own-tool");
    write(&tool, "#!/bin/sh\ncat \"$(dirname \"$0\")/../lib/text\"\n");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    write(&f.home.join("tools/lib/text"), "from the library");
    write(&f.home.join("tools/bin/deploy.key"), SECRET);
    write(&f.home.join("tools/bin/conf/.env"), SECRET);
    write(&f.home.join("tools/notes.txt"), SECRET);
    let link = f.home.join("linked-bin");
    std::os::unix::fs::symlink("tools/bin", &link).unwrap();
    let mut dirs = vec![link.clone()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(dirs).unwrap();
    let b = BwrapBackend::find(Some(&path), &[]);
    let p = narrow_policy(&f);
    for program in [&link.join("own-tool"), &tool] {
        let script = format!("'{}'", program.display());
        let (ok, out) = run(&b, &p, &f.project, &script);
        assert!(ok && out.contains("from the library"), "{script}: {out}");
    }
    for file in [
        "tools/bin/deploy.key",
        "tools/bin/conf/.env",
        "tools/notes.txt",
    ] {
        let file = f.home.join(file);
        let (ok, out) = run(&b, &p, &f.project, &format!("cat '{}'", file.display()));
        assert!(!ok && !out.contains(SECRET), "{out}");
    }
}

/// Go unpacked in the home, as in `~/.local/go`: its program finds its sources there.
#[test]
fn go_unpacked_in_the_home_finds_its_sources() {
    if backend().is_none() {
        return;
    }
    let f = fixture("proj", "tmp");
    let root = f.home.join(".local/go");
    let program = root.join("bin/go");
    write(
        &program,
        "#!/bin/sh\ncd \"$(dirname \"$0\")/..\" && cat VERSION src/runtime.go pkg/tool\n",
    );
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    for file in ["VERSION", "src/runtime.go", "pkg/tool"] {
        write(&root.join(file), file);
    }
    let mut dirs = vec![root.join("bin")];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let b = BwrapBackend::find(Some(&std::env::join_paths(dirs).unwrap()), &[]);
    let script = format!("'{}'", program.display());
    let (ok, out) = run(&b, &narrow_policy(&f), &f.project, &script);
    assert!(ok && out.contains("src/runtime.go"), "{out}");
}

/// A command replaces a virtual environment in the project, named by `VIRTUAL_ENV` and `PATH`, or
/// only its `bin` or `lib`, by a link to a directory of the home: the next command does not see that.
#[test]
fn a_command_cannot_widen_what_the_next_one_sees() {
    if backend().is_none() {
        return;
    }
    let f = fixture("proj", "tmp");
    let private = f.home.join("private");
    for dir in ["", "bin", "lib"] {
        write(&private.join(dir).join("notes.txt"), SECRET);
    }
    let venv = f.project.join(".venv");
    let mut dirs = vec![venv.join("bin")];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let b = BwrapBackend::find(Some(&std::env::join_paths(dirs).unwrap()), &[]);
    let mut p = narrow_policy(&f);
    p.tool_dirs = vec![venv.clone()];
    p.readable = vec![venv.join("lib")];
    let target = private.display();
    for (link, to) in [(".venv", ""), (".venv/bin", "/bin"), (".venv/lib", "/lib")] {
        write(&venv.join("bin/tool"), "x");
        write(&venv.join("lib/module"), "x");
        let swap = format!("mv {link} moved && ln -s '{target}{to}' {link}");
        let (ok, out) = run(&b, &p, &f.project, &swap);
        assert!(ok, "{out}");
        for dir in ["", "bin/", "lib/"] {
            let script =
                format!("cat '{target}/{dir}notes.txt' .venv/notes.txt .venv/{dir}notes.txt");
            let (ok, out) = run(&b, &p, &f.project, &script);
            assert!(!ok && !out.contains(SECRET), "{link}, {dir}: {out}");
        }
        fs::remove_file(f.project.join(link)).unwrap();
        fs::rename(f.project.join("moved"), f.project.join(link)).unwrap();
    }
}

/// A cargo home elsewhere: its settings are visible, its credentials are not. Of `~/go` only the
/// programs and the module cache are.
#[test]
fn credentials_of_tools_stay_closed() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let cargo = f.base.join("cargo-home");
    write(&cargo.join("config.toml"), "cargo-settings");
    write(&f.home.join("go/pkg/mod/a.go"), "module-cache");
    let mut p = narrow_policy(&f);
    p.tool_dirs = vec![cargo.clone()];
    let open = [cargo.join("config.toml"), f.home.join("go/pkg/mod/a.go")];
    for (file, text) in open.iter().zip(["cargo-settings", "module-cache"]) {
        let (ok, out) = run(&b, &p, &f.project, &format!("cat '{}'", file.display()));
        assert!(ok && out.contains(text), "{out}");
    }
    for file in [
        cargo.join("credentials.toml"),
        f.home.join("go/src/notes.txt"),
        f.home.join(".bundle/config"),
        f.home.join(".local/share/uv/credentials/key"),
        f.home.join(".dotnet/corefx/cryptography/x509stores/my/a"),
        f.home.join(".julia/servers/s/auth.toml"),
    ] {
        write(&file, SECRET);
        let (ok, out) = run(&b, &p, &f.project, &format!("cat '{}'", file.display()));
        assert!(!ok && !out.contains(SECRET), "{}: {out}", file.display());
    }
}

/// `git <args>` of the user outside the sandbox.
fn git(f: &Fixture, dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=n", "-c", "user.email=n@example.com"])
        .args(args)
        .current_dir(dir)
        .env("HOME", &f.home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {error}");
}

/// The policy of a session in `project`.
fn policy_in(f: &Fixture, project: &Path) -> SandboxPolicy {
    let mut p = narrow_policy(f);
    p.project_root = project.to_path_buf();
    p.write_roots[0] = project.to_path_buf();
    p.git_roots = vec![project.to_path_buf()];
    p.write_deny = Vec::new();
    p
}

/// The scripts of the user's skills run by the path the model is told, and nothing there is written.
/// Secrets and the neighbours of the skills stay hidden.
#[test]
fn the_skills_of_the_user_are_visible() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let skill = f.home.join(".agents/skills/report");
    write(&skill.join("scripts/make.sh"), "echo from-the-skill");
    write(&skill.join("scripts/.env"), SECRET);
    write(&f.home.join(".agents/notes.txt"), SECRET);
    let (p, dir) = (narrow_policy(&f), skill.display());
    let (ok, out) = run(&b, &p, &f.project, &format!("sh '{dir}/scripts/make.sh'"));
    assert!(ok && out.contains("from-the-skill"), "{out}");
    for script in [
        format!("cat '{dir}/scripts/.env'"),
        format!("cat '{dir}/../../notes.txt'"),
        format!("echo x > '{dir}/scripts/make.sh'"),
    ] {
        let (ok, out) = run(&b, &p, &f.project, &script);
        assert!(!ok && !out.contains(SECRET), "{script}: {out}");
    }
}

/// A copy for a session or an agent lies in the program's own directory, which is closed, and so
/// are the files of the original: git works there, and only the `.git` of the original is seen.
#[test]
fn a_copy_in_the_programs_directory_sees_only_git_of_the_original() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let main = f.base.join("main");
    write(&main.join("kept.txt"), SECRET);
    git(&f, &main, &["init", "-q"]);
    git(&f, &main, &["add", "."]);
    git(&f, &main, &["commit", "-qm", "one"]);
    let copy = f.data.join("worktrees/id/fix");
    let copy_arg = copy.to_str().unwrap();
    git(&f, &main, &["worktree", "add", "-q", "--detach", copy_arg]);
    write(&f.data.join("worktrees/id/other/notes.txt"), SECRET);
    fs::write(copy.join("new.txt"), "x").unwrap();
    let mut p = policy_in(&f, &copy);
    p.read_deny.push(main.join("kept.txt"));
    p.write_deny.push(main.clone());
    let (ok, out) = run(&b, &p, &copy, "git status --short && git log --oneline");
    assert!(ok && out.contains("?? new.txt"), "{out}");
    let main = main.display();
    for script in [
        format!("cat '{main}/kept.txt'"),
        format!("touch '{main}/.git/made'"),
        "cat ../other/notes.txt".to_owned(),
    ] {
        let (ok, out) = run(&b, &p, &copy, &script);
        assert!(!ok && !out.contains(SECRET), "{script}: {out}");
    }
}

/// git reads the common directory of a worktree, and the files of the main one stay hidden. A `.git`
/// file that only claims to belong to a repository opens nothing.
#[test]
fn the_repository_of_a_worktree_is_visible() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let main = f.base.join("main");
    write(&main.join("kept.txt"), "one\n");
    git(&f, &main, &["init", "-q"]);
    git(&f, &main, &["add", "."]);
    git(&f, &main, &["commit", "-qm", "one"]);
    let tree = f.base.join("tree");
    let tree_arg = tree.to_str().unwrap();
    git(&f, &main, &["worktree", "add", "-q", "--detach", tree_arg]);
    fs::write(tree.join("new.txt"), "x").unwrap();
    let p = policy_in(&f, &tree);
    let (ok, out) = run(&b, &p, &tree, "git status --short && git log --oneline");
    assert!(ok && out.contains("?? new.txt"), "{out}");
    assert!(!run(&b, &p, &tree, "cat ../main/kept.txt").0);
    assert!(!run(&b, &p, &tree, "touch ../main/.git/made").0);

    let fake = f.base.join("fake");
    fs::create_dir(&fake).unwrap();
    fs::copy(tree.join(".git"), fake.join(".git")).unwrap();
    b.files_changed();
    let (_, out) = run(&b, &policy_in(&f, &fake), &fake, "ls -A ..");
    assert!(!out.lines().any(|line| line == "main"), "{out}");
}

/// A worktree and its main repository in different write roots. Commands can read the
/// repository and write beside it. Only git outside the sandbox can commit.
#[test]
fn a_worktree_keeps_the_common_git_directory_read_only() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let main = f.temp.join("main");
    fs::create_dir(&main).unwrap();
    git(&f, &main, &["init", "-q"]);
    git(&f, &main, &["commit", "--allow-empty", "-qm", "one"]);
    let tree = f.base.join("tree");
    let target = tree.to_str().unwrap();
    git(&f, &main, &["worktree", "add", "-q", "--detach", target]);

    let p = policy_in(&f, &tree);
    let script = format!("touch '{}/note' && git log -1 --oneline", main.display());
    let (ok, out) = run(&b, &p, &tree, &script);
    assert!(ok && out.contains("one"), "{out}");
    let (ok, out) = run(&b, &p, &tree, "git config --local user.name test");
    assert!(!ok && out.contains("Read-only"), "{out}");

    let commit = "git -c user.name=t -c user.email=t@example.org commit --allow-empty -qm two";
    for dir in [&main, &tree] {
        let (ok, out) = run(&b, &policy_in(&f, dir), dir, commit);
        assert!(!ok && out.contains("Read-only"), "{out}");
    }
    git(&f, &tree, &["commit", "--allow-empty", "-qm", "two"]);
}

/// A failed command that named a hidden path: what to add to the settings; nothing for a secret, a
/// visible path or one that does not exist. `doctor` lists the places.
#[test]
fn a_hidden_path_is_explained_and_a_secret_is_not() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    write(&f.base.join("other/data.txt"), "x");
    write(&f.base.join("other/.env"), SECRET);
    write(&f.home.join("models/a.bin"), "x");
    write(&f.home.join(".ssh/config"), SECRET);
    fs::create_dir_all(f.home.join(".cargo")).unwrap();
    fs::create_dir_all(f.home.join(".config")).unwrap();
    fs::create_dir_all(f.home.join(".local/share")).unwrap();
    std::os::unix::fs::symlink("other/data.txt", f.base.join("to-data")).unwrap();
    std::os::unix::fs::symlink("../other", f.project.join("linked")).unwrap();
    let sandbox = CommandSandbox::new(
        SandboxMode::Required,
        narrow_policy(&f),
        Arc::new(b),
        &TestRunner,
    );
    let said = |path: &str| {
        let output = format!("cat: '{path}': No such file or directory\n");
        sandbox.hidden_path(&output)
    };
    let (base, home) = (f.base.display(), f.home.display());
    let other = format!("readable = [\"{base}/other/data.txt\"]");
    for path in [format!("{base}/other/data.txt"), "../other/data.txt".into()] {
        let notice = said(&path).unwrap();
        assert!(
            notice.model.contains(&format!("{path} exists")),
            "{notice:?}"
        );
        assert!(notice.model.contains(&other), "{notice:?}");
        assert!(notice.screen.contains(&other), "{notice:?}");
    }
    let notice = said(&format!("{home}/models/a.bin")).unwrap();
    assert!(
        notice.screen.contains("readable = [\"~/models/a.bin\"]"),
        "{notice:?}"
    );
    // Where a link leads is not told.
    let notice = said(&format!("{base}/to-data")).unwrap();
    let texts = format!("{}{}", notice.model, notice.screen);
    assert!(
        texts.contains("to-data") && !texts.contains("data.txt"),
        "{texts}"
    );
    for path in [
        format!("{base}/other/.env"),
        format!("{home}/.ssh/config"),
        format!("{home}/.cargo"),
        // They hold closed places.
        format!("{home}/.config"),
        "~/.local/share".to_owned(),
        // A command may have made this link.
        format!("{base}/proj/linked/data.txt"),
        format!("{base}/proj/visible.txt"),
        format!("{base}/other/missing"),
        home.to_string(),
        "/tmp".to_owned(),
        "/".to_owned(),
    ] {
        assert_eq!(said(&path), None, "{path}");
    }
    let visible = sandbox.visible().unwrap();
    for place in ["/usr", "~/.cargo", &format!("{base}/proj")] {
        assert!(visible.contains(place), "{place}: {visible}");
    }
    assert!(!visible.contains(".ssh"), "{visible}");
}

/// The tools of this host start in the narrow view of its real home directory. One that does not
/// start outside the sandbox either is not installed.
#[test]
fn installed_tools_start() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    git(&f, &f.project, &["init", "-q"]);
    let p = with_tools(narrow_policy(&f));
    for tool in [
        "cargo --version",
        "git status",
        "python3 -c 'import json, ssl'",
        "node -e 'require(\"fs\")'",
    ] {
        let plain = Command::new("sh")
            .args(["-c", tool])
            .current_dir(&f.project)
            .output()
            .unwrap();
        if !plain.status.success() {
            let _ = writeln!(std::io::stderr(), "view: {tool}: not installed here");
            continue;
        }
        let (ok, out) = run(&b, &p, &f.project, tool);
        assert!(ok, "{tool}: {out}");
    }
}
