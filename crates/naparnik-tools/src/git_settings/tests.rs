use super::*;

/// The output of [`LIST_SETTINGS`] for (scope, key and value).
fn listing(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (scope, text) in entries {
        out.extend_from_slice(scope.as_bytes());
        out.push(0);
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

/// The user's filters are off when the repository has a setting git-lfs may take for an extension,
/// the user's hooks stay on.
#[test]
fn extensions_of_git_lfs_in_the_repository_switch_the_filters_of_the_user_off() {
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
    ] {
        assert_eq!(switched_off(&with(text)).unwrap(), off, "{text:?}");
    }
    for text in [&b"lfs.url\nx"[..], b"some.text\nabout lfs.extension.x"] {
        let kept = switched_off(&with(text)).unwrap();
        assert_eq!(kept, Vec::<String>::new(), "{text:?}");
    }
}

#[test]
fn a_listing_of_another_form_is_refused() {
    for listed in [&b"local"[..], b"local\0", b"local\0a.b\0local\0", b"\0"] {
        assert_eq!(switched_off(listed), Err(SettingsError::Listing));
    }
}
