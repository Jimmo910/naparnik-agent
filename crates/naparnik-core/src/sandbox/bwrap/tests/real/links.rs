//! A symlink on the way from a write root to a path the sandbox protects at its target
//! (the project root is the temp home; `~/.config`, `~/.local` or `~/.zshrc` is a link into a
//! dotfiles directory outside it). A command could replace the link with a directory or file of
//! its own; the next start of the program (or the user's shell) would read that. Before the fix
//! all three cases were replaced (the planted file was read through the new path); now every
//! command is refused naming the link.

use std::os::unix::fs::symlink;

use super::*;
use crate::config::{Dirs, SandboxSettings};
use crate::sandbox::PolicyInputs;

/// One case: the link under the home, what it points to (under `<base>/dotfiles`), the file the
/// program or shell reads through it (relative to the home) and the command that replaces it.
struct Case {
    link: &'static str,
    target: &'static str,
    file: &'static str,
    plant: &'static str,
}

const CASES: &[Case] = &[
    Case {
        link: ".config",
        target: "config",
        file: ".config/naparnik/config.toml",
        plant: "rm .config && mkdir -p .config/naparnik && \
                echo planted > .config/naparnik/config.toml",
    },
    Case {
        link: ".local",
        target: "local",
        file: ".local/share/naparnik/marker",
        plant: "rm .local && mkdir -p .local/share/naparnik && \
                echo planted > .local/share/naparnik/marker",
    },
    Case {
        link: ".zshrc",
        target: "zshrc",
        file: ".zshrc",
        plant: "rm .zshrc && echo planted > .zshrc",
    },
];

#[test]
fn a_symlink_on_the_way_to_a_protected_path_is_not_replaced() {
    let mut failed = Vec::new();
    for case in CASES {
        // A backend per case: one session per fixture (the baseline is the session's).
        let Some(b) = backend() else { return };
        let f = fixture("proj", "tmp");
        let home = &f.home;
        let target = f.base.join("dotfiles").join(case.target);
        if case.link == ".zshrc" {
            fs::create_dir_all(target.parent().unwrap()).unwrap();
        } else {
            fs::create_dir_all(&target).unwrap();
        }
        symlink(&target, home.join(case.link)).unwrap();
        let dirs = Dirs::from_bases(&home.join(".config"), &home.join(".local/share"));
        crate::sandbox::create_program_dirs(&dirs).unwrap();
        fs::write(home.join(case.file), "original\n").unwrap();
        let p = SandboxPolicy::build(PolicyInputs {
            project_root: home,
            home: Some(home),
            dirs: &dirs,
            protected_files: &[],
            temp_dir: &f.temp,
            settings: &SandboxSettings::default(),
        });
        let argv: Vec<String> = ["sh", "-c", case.plant].map(str::to_owned).to_vec();
        let out = match b.wrap(&p, &argv) {
            Ok(_) => run(&b, &p, home, case.plant).1,
            Err(err) => {
                if err != SandboxError::ProtectedSymlink(home.join(case.link)) {
                    failed.push(format!("{}: refused for another reason: {err}", case.link));
                }
                assert_eq!(b.preflight(&p), Err(err.clone()));
                assert!(err.to_string().contains(case.link), "{err}");
                assert!(err.model().contains(case.link), "{}", err.model());
                err.to_string()
            }
        };
        let file = fs::read_to_string(home.join(case.file)).unwrap_or_default();
        let link = fs::symlink_metadata(home.join(case.link)).is_ok_and(|m| m.is_symlink());
        if file != "original\n" || !link {
            failed.push(format!(
                "{}: read {file:?}, link kept {link}: {out}",
                case.link
            ));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
