//! `core.quotePath=false` for every git a command starts, so that git prints Russian paths as letters
//! and not as octal codes (`"\320\224..."`). It goes through the environment (`GIT_CONFIG_COUNT`,
//! `GIT_CONFIG_KEY_<n>`, `GIT_CONFIG_VALUE_<n>`; git 2.31, an older one ignores them): that wins over
//! the configuration files, and `git -c` wins over it.

use std::ffi::{OsStr, OsString};

const COUNT: &str = "GIT_CONFIG_COUNT";
const KEY: &str = "GIT_CONFIG_KEY_";
const VALUE: &str = "GIT_CONFIG_VALUE_";
const QUOTE_PATH: &str = "core.quotePath";

/// The variables to add to the environment `vars` of a command: the setting under the number after
/// those already there. Nothing when `vars` set it themselves, or when their count is not a number
/// (git refuses to run then, and that stays visible). `windows`: names are compared without case.
pub(super) fn plain_paths(
    vars: impl Iterator<Item = (OsString, OsString)>,
    windows: bool,
) -> Vec<(String, String)> {
    let mut count = OsString::new();
    let mut set_under = Vec::new();
    for (name, value) in vars {
        let Ok(mut name) = name.into_string() else {
            continue;
        };
        if windows {
            name.make_ascii_uppercase();
        }
        if name == COUNT {
            count = value;
        } else if let Some(number) = name.strip_prefix(KEY)
            && value.eq_ignore_ascii_case(QUOTE_PATH)
        {
            set_under.extend(number.parse::<u32>());
        }
    }
    let number = parsed(&count);
    let Some((number, next)) = number.and_then(|n| Some((n, n.checked_add(1)?))) else {
        return Vec::new();
    };
    // Git does not read the pairs from the count on.
    if set_under.iter().any(|&under| under < number) {
        return Vec::new();
    }
    vec![
        (COUNT.to_owned(), next.to_string()),
        (format!("{KEY}{number}"), QUOTE_PATH.to_owned()),
        (format!("{VALUE}{number}"), "false".to_owned()),
    ]
}

/// The value of `GIT_CONFIG_COUNT`; for git an empty one is 0.
fn parsed(count: &OsStr) -> Option<u32> {
    if count.is_empty() {
        return Some(0);
    }
    count.to_str()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn added(vars: &[(&str, &str)], windows: bool) -> Vec<String> {
        let vars = vars
            .iter()
            .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        plain_paths(vars, windows)
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect()
    }

    const FIRST: [&str; 3] = [
        "GIT_CONFIG_COUNT=1",
        "GIT_CONFIG_KEY_0=core.quotePath",
        "GIT_CONFIG_VALUE_0=false",
    ];
    const THIRD: [&str; 3] = [
        "GIT_CONFIG_COUNT=3",
        "GIT_CONFIG_KEY_2=core.quotePath",
        "GIT_CONFIG_VALUE_2=false",
    ];

    #[test]
    fn without_variables_of_the_user_it_is_the_first() {
        assert_eq!(added(&[("PATH", "/bin")], false), FIRST);
        assert_eq!(added(&[("GIT_CONFIG_COUNT", "")], false), FIRST);
        assert_eq!(added(&[("GIT_CONFIG_COUNT", "0")], false), FIRST);
    }

    #[test]
    fn it_follows_those_of_the_user() {
        let vars = [
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "user.name"),
            ("GIT_CONFIG_VALUE_0", "core.quotePath"),
            ("GIT_CONFIG_KEY_1", "color.ui"),
            ("GIT_CONFIG_VALUE_1", "never"),
        ];
        assert_eq!(added(&vars, false), THIRD);
    }

    #[test]
    fn a_count_that_is_no_number_changes_nothing() {
        for count in ["two", "-1", "1x", "4294967295"] {
            let none: [&str; 0] = [];
            assert_eq!(added(&[("GIT_CONFIG_COUNT", count)], false), none);
        }
    }

    #[test]
    fn the_same_setting_of_the_user_stays() {
        let none: [&str; 0] = [];
        let mut vars = [
            ("GIT_CONFIG_KEY_1", "Core.QuotePath"),
            ("GIT_CONFIG_VALUE_1", "true"),
            ("GIT_CONFIG_COUNT", "2"),
        ];
        assert_eq!(added(&vars, false), none);
        // Beyond the count git does not see it.
        vars[2].1 = "1";
        let second = [
            "GIT_CONFIG_COUNT=2",
            "GIT_CONFIG_KEY_1=core.quotePath",
            "GIT_CONFIG_VALUE_1=false",
        ];
        assert_eq!(added(&vars, false), second);
    }

    #[test]
    fn names_have_no_case_on_windows_only() {
        let two = [("Git_Config_Count", "2")];
        assert_eq!(added(&two, true), THIRD);
        assert_eq!(added(&two, false), FIRST);
        let set = [
            ("git_config_count", "1"),
            ("git_config_key_0", "core.quotepath"),
        ];
        let none: [&str; 0] = [];
        assert_eq!(added(&set, true), none);
    }
}
