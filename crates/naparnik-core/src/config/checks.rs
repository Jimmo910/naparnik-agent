//! `[[checks]]`: commands run after a successful `edit_file` / `write_file` on a matching path.
//!
//! ```toml
//! [[checks]]
//! glob = "**/*.bsl"                       # relative to the project root, `/` as separator
//! command = ["bsl-check", "--file={path}"] # an argument list, never a shell string
//! timeout_sec = 30                         # default 30
//! max_output = 4000                        # characters of output kept, default 4000
//! ```
//!
//! `{path}` in any argument is replaced by the absolute path of the edited file, `{dir}` by that
//! of its directory; the argument stays one argument whatever the path contains. Checks of all layers add up; each remembers
//! the layer that defined it, because project checks run only in a trusted project.

use serde::Deserialize;

use crate::text;

/// Default of `timeout_sec` of a check.
pub const DEFAULT_CHECK_TIMEOUT_SEC: u64 = 30;
/// Default of `max_output` of a check, in characters.
pub const DEFAULT_CHECK_MAX_OUTPUT: usize = 4000;
/// The placeholder replaced by the absolute path of the edited file.
pub const CHECK_PATH_PLACEHOLDER: &str = "{path}";
/// The placeholder replaced by the absolute path of the edited file's directory.
pub const CHECK_DIR_PLACEHOLDER: &str = "{dir}";

/// The settings file a check comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CheckOrigin {
    /// The user's file: always runs.
    #[default]
    User,
    /// project settings: runs only in a trusted project.
    Project,
}

/// One validated `[[checks]]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "CheckEntry")]
pub struct Check {
    /// Glob over the path relative to the project root (`*` stays inside one directory, `**`
    /// crosses directories).
    pub glob: String,
    /// Program and arguments; `{path}` is substituted in each argument.
    pub command: Vec<String>,
    pub timeout_sec: u64,
    /// Output given to the model, in characters (head and tail kept).
    pub max_output: usize,
    /// Set by [`super::load`]; a parsed entry is [`CheckOrigin::User`].
    pub origin: CheckOrigin,
}

impl Check {
    /// The glob compiled the way checks match: `*` and `?` do not cross `/`; case-insensitive
    /// on Windows.
    pub fn matcher(glob: &str) -> Result<globset::GlobMatcher, globset::Error> {
        Ok(globset::GlobBuilder::new(glob)
            .literal_separator(true)
            .case_insensitive(cfg!(windows))
            .build()?
            .compile_matcher())
    }
}

/// `[[checks]]` as written in the file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckEntry {
    glob: String,
    command: Vec<String>,
    timeout_sec: Option<u64>,
    max_output: Option<usize>,
}

impl TryFrom<CheckEntry> for Check {
    type Error = String;

    fn try_from(entry: CheckEntry) -> Result<Self, Self::Error> {
        if entry
            .command
            .first()
            .is_none_or(|program| program.trim().is_empty())
        {
            return Err(text::CHECK_NO_COMMAND.to_owned());
        }
        if let Err(e) = Self::matcher(&entry.glob) {
            return Err(format!(
                "{} {:?}: {}",
                text::CHECK_BAD_GLOB,
                entry.glob,
                e.kind()
            ));
        }
        let timeout_sec = entry.timeout_sec.unwrap_or(DEFAULT_CHECK_TIMEOUT_SEC);
        if timeout_sec == 0 {
            return Err(text::CHECK_BAD_TIMEOUT.to_owned());
        }
        let max_output = entry.max_output.unwrap_or(DEFAULT_CHECK_MAX_OUTPUT);
        if max_output == 0 {
            return Err(text::CHECK_BAD_MAX_OUTPUT.to_owned());
        }
        Ok(Self {
            glob: entry.glob,
            command: entry.command,
            timeout_sec,
            max_output,
            origin: CheckOrigin::User,
        })
    }
}
