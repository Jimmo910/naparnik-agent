use super::*;
use crate::worktree::Error;

/// The output of `LIST_SETTINGS` for (scope, key and value).
fn listing(entries: &[(&str, &str)]) -> Vec<u8> {
    let entries = entries.iter();
    let texts = entries.map(|(scope, text)| format!("{scope}\0file:config\0{text}\0"));
    texts.collect::<String>().into_bytes()
}

/// [`listing`] of a Git with [`fixed`] and `more` for its `-c` settings.
fn taken(entries: &[(&str, &str)], more: &[&str]) -> Vec<u8> {
    let given = fixed().chain(more.iter().copied()).map(|setting| {
        let (key, value) = setting.split_once('=').unwrap();
        let key = key.to_ascii_lowercase();
        format!("command\0command line:\0{key}\n{value}\0")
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

/// Those of the user are followed: of them only the first list knows. Where a file of the repository
/// lies is looked at later, and so is a filter that may come from it.
#[test]
fn includes_are_left_to_the_look_at_their_files() {
    let own = [
        ("global", "include.path\n~/shared"),
        ("system", "includeif.gitdir:~/work/.path\nwork"),
    ];
    assert_eq!(of(&listing(&own)).unwrap(), Vec::<String>::new());
    let refused = check(&taken(&own, &[]), &[]);
    assert_eq!(error(refused), SettingsError::Include("~/shared".into()));
    for text in ["include.path\nx", "includeif.onbranch:main.path\nx"] {
        let include = ("local", text);
        let filter = ("local", "filter.a.clean\nx");
        let settings = of(&listing(&[own[0], include, filter])).unwrap();
        assert_eq!(settings, Vec::<String>::new());
        check(&taken(&[include], &[]), &[]).unwrap();
        let refused = check(&taken(&[include, filter], &[]), &[]);
        assert_eq!(error(refused), SettingsError::Filter("filter.a".into()));
    }
}

/// The hooks of an included file are switched off too, each once, and a filter there is refused.
#[test]
fn the_settings_of_an_included_file_are_added() {
    let own = || vec!["hook.a.enabled=false".to_owned(), "core.eol=lf".to_owned()];
    let hooks = [("local", "hook.a.command\nx"), ("local", "hook.b.event\nx")];
    let mut settings = own();
    add(&mut settings, &listing(&hooks)).unwrap();
    let expected = [own(), vec!["hook.b.enabled=false".to_owned()]].concat();
    assert_eq!(settings, expected);
    let filter = listing(&[("local", "filter.a.process\nx")]);
    let refused = add(&mut own(), &filter);
    assert_eq!(error(refused), SettingsError::Filter("filter.a".into()));
    let long = format!("hook.{}.command\nx", "a".repeat(8_000));
    let refused = add(&mut own(), &listing(&[("local", &long)]));
    assert_eq!(error(refused), SettingsError::TooLong);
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
