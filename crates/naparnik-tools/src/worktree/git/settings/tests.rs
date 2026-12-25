use super::*;
use crate::worktree::Error;

/// The output of `LIST_SETTINGS` for (scope, key and value).
fn listing(entries: &[(&str, &str)]) -> Vec<u8> {
    let entries = entries.iter();
    let texts = entries.map(|(scope, text)| format!("{scope}\0{text}\0"));
    texts.collect::<String>().into_bytes()
}

/// [`listing`] of a Git with [`fixed`] and `more` for its `-c` settings.
fn taken(entries: &[(&str, &str)], more: &[&str]) -> Vec<u8> {
    let given = fixed().chain(more.iter().copied()).map(|setting| {
        let (key, value) = setting.split_once('=').unwrap();
        format!("command\0{}\n{value}\0", key.to_ascii_lowercase())
    });
    let given: String = given.collect();
    [listing(entries), given.into_bytes()].concat()
}

fn error(result: Result<()>) -> SettingsError {
    match result {
        Err(Error::Settings(error)) => error,
        other => panic!("{other:?}"),
    }
}

/// The values of the user that hold in the repository, and the directories only the user can trust.
#[test]
fn the_settings_of_the_user_are_passed_on() {
    let listed = listing(&[
        ("system", "core.autocrlf\ntrue"),
        ("system", "safe.directory\n/before"),
        ("global", "core.autocrlf\ninput"),
        ("global", "core.eol\nlf"),
        ("global", "core.safecrlf"),
        ("global", "core.excludesfile\n~/ignore"),
        ("global", "core.pager\nless"),
        ("global", "safe.directory"),
        ("global", "safe.directory\n/one"),
        ("global", "safe.directory\n/two"),
        ("global", "safe.directory\n/one"),
        ("global", "hook.own.command\nx"),
        ("global", "filter.own.clean\nx"),
        ("local", "core.eol\ncrlf"),
        ("local", "safe.directory\n*"),
    ]);
    let settings = [
        "core.autocrlf=input",
        "core.safecrlf=true",
        "core.excludesfile=~/ignore",
        "safe.directory=/one",
        "safe.directory=/two",
    ];
    assert_eq!(of(&listed).unwrap(), settings);
}

/// However long the values of the repository are, they take no room of the settings for `-c`. The
/// user's do, and too many are a refusal.
#[test]
fn values_of_the_repository_are_not_passed_on() {
    let long = format!("core.excludesfile\n{}", "'".repeat(30_000));
    let hook = ("local", "hook.a.command\nx");
    let listed = listing(&[("global", "core.excludesfile\nx"), ("local", &long), hook]);
    assert_eq!(of(&listed).unwrap(), ["hook.a.enabled=false"]);
    let refused = of(&listing(&[("global", &long)])).map(|_| ());
    assert_eq!(error(refused), SettingsError::TooLong);
    // The fixed ones count too.
    let room: usize = 8_000 - "'core.eol'='' ".len();
    let nearly = format!("core.eol\n{}", "x".repeat(room));
    let refused = of(&listing(&[("global", &nearly)])).map(|_| ());
    assert_eq!(error(refused), SettingsError::TooLong);
}

/// Also a filter that only the second list has, whatever its scope. The setting of git-lfs switches
/// off no filter by name here: none is read.
#[test]
fn a_filter_of_the_repository_is_refused() {
    let filter = |name: &str| SettingsError::Filter(name.to_owned());
    let own = ("global", "filter.lfs.clean\nx");
    let settings = of(&listing(&[own, ("local", "lfs.storage\nx")])).unwrap();
    assert!(settings.is_empty(), "{settings:?}");
    for (text, name) in [
        ("filter.a.b.smudge\nx", "filter.a.b"),
        ("filter.a=b.smudge\nx", "filter.a=b"),
        ("filter.required", "filter.required"),
    ] {
        let refused = of(&listing(&[own, ("local", text)])).map(|_| ());
        assert_eq!(error(refused), filter(name));
        let refused = check(&taken(&[("worktree", text)], &[]), &[]);
        assert_eq!(error(refused), filter(name));
    }
    let refused = check(&taken(&[own], &[]), &[]);
    assert_eq!(error(refused), filter("filter.lfs"));
}

/// Those of the user are followed: of them only the first list knows.
#[test]
fn an_include_of_the_repository_is_refused() {
    let own = [
        ("global", "include.path\n~/shared"),
        ("system", "includeif.gitdir:~/work/.path\nwork"),
    ];
    assert_eq!(of(&listing(&own)).unwrap(), Vec::<String>::new());
    for (text, file) in [
        ("include.path\n../shared", "../shared"),
        ("include.path\n", ""),
        ("include.path", "include.path"),
        ("includeif.gitdir:/a.b/.path\nshared", "shared"),
        ("includeif.onbranch:main.path\nshared", "shared"),
    ] {
        let include = SettingsError::Include(file.to_owned());
        for scope in ["local", "worktree"] {
            let refused = of(&listing(&[own[0], (scope, text)])).map(|_| ());
            assert_eq!(error(refused), include);
            let refused = check(&taken(&[(scope, text)], &[]), &[]);
            assert_eq!(error(refused), include);
        }
    }
    // Others of these sections are nothing to Git.
    let others = [("local", "include.other\nx"), ("local", "includeif.x\ny")];
    check(&taken(&others, &[]), &[]).unwrap();
}

/// Each fixed setting and each hook is looked for, but not what a copy only needs.
#[test]
fn a_protection_git_has_not_taken_is_an_error() {
    let hook = ("local", "hook.a.command\nx");
    let own = ["hook.a.enabled=false", "core.eol=lf"].map(str::to_owned);
    check(&taken(&[hook], &["hook.a.enabled=false"]), &own).unwrap();
    let missing = |setting: &str| SettingsError::NotInForce(setting.to_owned());
    let refused = check(&taken(&[hook], &[]), &own);
    assert_eq!(error(refused), missing("hook.a.enabled=false"));
    let refused = check(&listing(&[]), &[]);
    assert_eq!(error(refused), missing("core.fsmonitor=false"));
    // A hook that only the second list has.
    let refused = check(&taken(&[hook], &[]), &[]);
    assert_eq!(error(refused), missing("hook.a.enabled=false"));
    for setting in fixed() {
        let (key, _) = setting.split_once('=').unwrap();
        let changed = format!("{key}=other");
        let refused = check(&taken(&[], &[changed.as_str()]), &[]);
        assert_eq!(error(refused), missing(setting));
    }
}
