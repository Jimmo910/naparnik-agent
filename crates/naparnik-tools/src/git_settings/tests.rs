use super::*;

/// The output of [`LIST_SETTINGS`] for (scope, key and value), all from one file.
fn listing(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (scope, text) in entries {
        out.extend_from_slice(scope.as_bytes());
        out.extend_from_slice(b"\0file:config\0");
        out.extend_from_slice(text);
        out.push(0);
    }
    out
}

/// Those of the repository, once each and in order; the user's own are kept, and a key without a
/// name is not one.
#[test]
fn filters_and_hooks_of_the_repository_are_switched_off_by_name() {
    let listed = listing(&[
        ("global", b"hook.own.command\nx"),
        ("command", b"filter.own.clean\nx"),
        ("local", b"hook.jobs\n2"),
        ("local", b"filter.required"),
        ("local", b"core.bare\nfalse"),
        ("local", b"hook.a.b.command\nx.y"),
        ("worktree", b"hook.a.b.event\npost-checkout"),
        ("local", b"filter.\xd0\xb8\xd0\xbc\xd1\x8f \"x\".clean\nx"),
        ("local", b"filter..required"),
        ("some new scope", b"hook.C.enabled\ntrue"),
    ]);
    assert_eq!(
        switched_off(&listed).unwrap(),
        [
            "hook.a.b.enabled=false",
            "filter.имя \"x\".clean=",
            "filter.имя \"x\".smudge=",
            "filter.имя \"x\".process=",
            "filter.имя \"x\".required=false",
            "filter..clean=",
            "filter..smudge=",
            "filter..process=",
            "filter..required=false",
            "hook.C.enabled=false",
        ]
    );
    assert_eq!(switched_off(b"").unwrap(), Vec::<String>::new());
}

#[test]
fn a_name_that_cannot_be_passed_back_exactly_is_refused() {
    let cases: [(&[u8], &str); 5] = [
        (b"filter.\xff.clean\nx", "filter.\u{fffd}"),
        (b"filter.a\xffb.process\nx", "filter.a\u{fffd}b"),
        (b"hook.\xff.command\nx", "hook.\u{fffd}"),
        (b"filter.a=b.clean\nx", "filter.a=b"),
        (b"hook.a=b.command\nx", "hook.a=b"),
    ];
    for (text, name) in cases {
        let refused = Err(SettingsError::Name(name.to_owned()));
        assert_eq!(switched_off(&listing(&[("local", text)])), refused);
        assert_eq!(switched_off(&listing(&[("worktree", text)])), refused);
        // The user's own is not switched off, so its name does not matter.
        assert_eq!(switched_off(&listing(&[("global", text)])), Ok(Vec::new()));
    }
}

/// The user's filters are off when the repository has a setting git-lfs may take for an extension
/// or for its storage, the user's hooks stay on.
#[test]
fn settings_of_git_lfs_in_the_repository_switch_the_filters_of_the_user_off() {
    let own: [(&str, &[u8]); 3] = [
        ("global", b"filter.lfs.clean\ngit-lfs clean -- %f"),
        ("global", b"hook.own.command\nx"),
        ("global", b"lfs.extension.own.clean\nx"),
    ];
    let with = |text: &'static [u8]| listing(&[own.as_slice(), &[("local", text)]].concat());
    let off = [
        "filter.lfs.clean=",
        "filter.lfs.smudge=",
        "filter.lfs.process=",
        "filter.lfs.required=false",
    ];
    for text in [
        &b"lfs.extension.x.clean\nx"[..],
        b"lfs.Extension.x.priority\n0",
        b"some.text\nfirst\nlfs.extension.x.clean=x",
        b"lfs.extens\xc4\xb0on.x.clean\nx",
        b"lfs.storage\n../x",
        b"some.text\nfirst\nLFS.storage=../x",
    ] {
        assert_eq!(switched_off(&with(text)).unwrap(), off, "{text:?}");
    }
    for text in [&b"lfs.url\nx"[..], b"some.text\nabout lfs.extension.x"] {
        let kept = switched_off(&with(text)).unwrap();
        assert_eq!(kept, Vec::<String>::new(), "{text:?}");
    }
}

/// Only microsoft/git reads it, and the tests have no such git: this is all of the rule that they
/// show.
#[test]
fn a_repository_with_virtual_files_is_refused() {
    let key: &[u8] = b"core.virtualfilesystem";
    let of_repository: [(&str, &[u8]); 3] =
        [("local", b"\nx"), ("worktree", b"\nx"), ("local", b"")];
    for (scope, value) in of_repository {
        let listed = listing(&[(scope, &[key, value].concat())]);
        let refused = Err(SettingsError::VirtualFiles);
        assert_eq!(switched_off(&listed), refused, "{scope} {value:?}");
        let refused = Err(SettingsError::VirtualFiles);
        assert_eq!(check_in_force(&listed, []), refused);
    }
    let others: [(&str, &[u8]); 3] = [("global", b"\nx"), ("system", b"\nx"), ("local", b"\n")];
    for (scope, value) in others {
        let listed = listing(&[(scope, &[key, value].concat())]);
        assert_eq!(switched_off(&listed), Ok(Vec::new()), "{scope} {value:?}");
    }
}

#[test]
fn every_git_gets_the_fixed_settings() {
    let hooks = if cfg!(windows) {
        "core.hooksPath=C:/<none>"
    } else {
        "core.hooksPath=/dev/null"
    };
    let settings = [
        "core.fsmonitor=false",
        "core.useBuiltinFSMonitor=false",
        hooks,
        "fetch.parallel=-1",
        "core.unsetenvvars=PERL5LIB",
        "core.useGvfsHelper=false",
    ];
    assert_eq!(FIXED_SETTINGS, settings);
}

/// Nobody can make the directory of [`NO_HOOKS_SETTING`], nor a file in it.
#[test]
fn there_can_be_no_hooks_in_the_directory_for_them() {
    let (_, dir) = NO_HOOKS_SETTING.split_once('=').unwrap();
    let hook = std::path::Path::new(dir).join("post-checkout");
    assert!(std::fs::create_dir_all(dir).is_err());
    assert!(std::fs::create_dir_all(&hook).is_err());
    assert!(std::fs::write(&hook, "").is_err());
    if cfg!(windows) {
        // The form that Windows does not change before it asks the file system.
        let exact = format!(r"\\?\{}", dir.replace('/', r"\"));
        assert!(std::fs::create_dir(exact).is_err());
    }
}

#[test]
fn a_listing_of_another_form_is_refused() {
    for listed in [
        &b"local"[..],
        b"local\0",
        b"local\0a.b\0",
        b"local\0file:x\0a.b\0local\0",
        b"\0",
    ] {
        assert_eq!(switched_off(listed), Err(SettingsError::Listing));
        assert_eq!(check_in_force(listed, []), Err(SettingsError::Listing));
    }
}

/// The length is that of what git writes: `'a.b'='c' `, and `'\''` for a `'`.
#[test]
fn too_many_settings_are_refused() {
    assert_eq!(written("a.b=c"), r"'a.b'='c' ".len());
    assert_eq!(written("a.b='!"), r"'a.b'=''\'''\!'' ".len());
    let long = format!("a.b={}", "c".repeat(MAX_LENGTH - "a.b=".len() - 5));
    assert_eq!(check_length([long.as_str()]), Ok(()));
    assert_eq!(
        check_length([long.as_str(), "a.c="]),
        Err(SettingsError::TooLong)
    );
    let quotes = format!("filter.{}.clean=", "'".repeat(MAX_LENGTH / 4));
    assert_eq!(check_length([quotes.as_str()]), Err(SettingsError::TooLong));
    let names: Vec<String> = (0..500)
        .map(|it| format!("hook.{it}.enabled=false"))
        .collect();
    let names = names.iter().map(String::as_str);
    assert_eq!(check_length(names), Err(SettingsError::TooLong));
}

/// Every setting has to be in the second list, from `-c` and after any other of its key.
#[test]
fn a_setting_git_has_not_taken_is_named() {
    let given = ["core.hooksPath=/dev/null", "filter.A.b.clean="];
    let of_repository: [(&str, &[u8]); 2] = [
        ("local", b"core.hookspath\nhooks"),
        ("local", b"filter.A.b.clean\nx"),
    ];
    let hooks: (&str, &[u8]) = ("command", b"core.hookspath\n/dev/null");
    let clean: (&str, &[u8]) = ("command", b"filter.A.b.clean\n");
    let check = |more: &[(&str, &[u8])]| {
        let listed = listing(&[of_repository.as_slice(), more].concat());
        let off = ["filter.A.b.smudge=", "filter.A.b.process="];
        let off = off.into_iter().chain(["filter.A.b.required=false"]);
        // The other settings of the filter are in the list each time.
        let others: Vec<u8> = off
            .clone()
            .flat_map(|it| listing(&[("command", it.replacen('=', "\n", 1).as_bytes())]))
            .collect();
        check_in_force(&[listed, others].concat(), given.into_iter().chain(off))
    };
    let missing = |setting: &str| Err(SettingsError::NotInForce(setting.to_owned()));
    assert_eq!(check(&[hooks, clean]), Ok(()));
    assert_eq!(check(&[clean]), missing(given[0]));
    assert_eq!(check(&[hooks]), missing(given[1]));
    assert_eq!(check(&[hooks, clean, of_repository[0]]), missing(given[0]));
    let other: (&str, &[u8]) = ("command", b"filter.A.b.clean\ny");
    assert_eq!(check(&[hooks, clean, other]), missing(given[1]));
    // A hook that was not there when the first list was made.
    let new: (&str, &[u8]) = ("local", b"hook.new.command\nx");
    assert_eq!(
        check(&[new, hooks, clean]),
        missing("hook.new.enabled=false")
    );
}
