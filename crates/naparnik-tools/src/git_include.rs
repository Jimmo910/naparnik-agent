//! The files that the settings of a repository include (`include.path`, `includeIf.<condition>.path`),
//! for a git that the program starts after it has looked at the settings. Git reads such a file again
//! each time. So each of them, and each that one of them includes, has to lie where commands cannot
//! change it ([`crate::git_place::outside`]), also when the condition does not hold now, and also when
//! nothing is there yet. What the files hold is checked like the settings of the repository itself.
//!
//! [`Includes`] starts nothing: the caller runs git with [`Includes::question`] and gives what it has
//! printed to [`Includes::answer`]. These questions run nothing of the settings.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf, Prefix};

use crate::git_place::outside::{Found, Outside};
use crate::git_settings::{Entry, SettingsError, entries};

/// How many files one repository may include.
const MAX_FILES: usize = 32;

/// The form of what git prints, as in [`crate::git_settings::LIST_SETTINGS`].
const FORM: [&str; 3] = ["--null", "--show-scope", "--show-origin"];

/// The setting with which git is asked what a path is that begins with `~` or `%(prefix)`.
const EXPANDED: &str = "naparnik.path";

/// The included files of one repository.
pub struct Includes {
    outside: Outside,
    /// The top of the work tree: git names its own files from there.
    top: PathBuf,
    /// The files that git reads without an include, canonical.
    own: Vec<PathBuf>,
    todo: Vec<Include>,
    question: Option<Question>,
    files: Vec<Included>,
    /// Each include looked at: the canonical path of the file it is in, and its text.
    seen: HashSet<(PathBuf, Vec<u8>)>,
    settings: Vec<u8>,
}

struct Include {
    /// The file it is in.
    from: PathBuf,
    /// The file it names, as it is written there.
    file: String,
}

/// A file that is there and may be included.
#[derive(Clone)]
struct Included {
    /// As git puts it together.
    path: PathBuf,
    real: PathBuf,
}

enum Question {
    /// Which path the include names.
    Expand(Include),
    /// The settings in this file.
    List(Included),
}

impl Includes {
    /// The includes in `listing`, the output of [`crate::git_settings::LIST_SETTINGS`] of a git
    /// started in `top`. `None`: the repository includes no file; the includes of the user are no
    /// matter. `dirs`: the common directory and the git directory. The other arguments are those of
    /// [`crate::git_place::check`], which has to come first.
    pub fn find(
        listing: &[u8],
        top: &Path,
        dirs: [&Path; 2],
        writable: &[PathBuf],
        projects: &[PathBuf],
    ) -> Result<Option<Self>, SettingsError> {
        let listed = of_repository(listing)?;
        if !listed.iter().any(Entry::includes) {
            return Ok(None);
        }
        let [common_dir, git_dir] = dirs;
        let own = [common_dir.join("config"), git_dir.join("config.worktree")];
        let own = own.iter().filter_map(|file| file.canonicalize().ok());
        let mut includes = Self {
            outside: Outside::new(top, writable, projects)?,
            top: top.to_owned(),
            own: own.collect(),
            todo: Vec::new(),
            question: None,
            files: Vec::new(),
            seen: HashSet::new(),
            settings: Vec::new(),
        };
        for entry in listed.iter().filter(|entry| entry.includes()) {
            let from = includes.place(entry);
            let from = from.ok_or_else(|| entry.refused_include())?;
            // One in an included file is found when that is read.
            if includes.own.contains(&from.real) {
                includes.add(&from, entry)?;
            }
        }
        includes.go_on()?;
        Ok(Some(includes))
    }

    /// The arguments for the next git to start, `None` when all is known. Its settings do not matter,
    /// but it has to be started in the top of the work tree and with the environment of the others.
    pub fn question(&self) -> Option<Vec<String>> {
        let args = match self.question.as_ref()? {
            Question::Expand(include) => {
                let setting = format!("{EXPANDED}={}", include.file);
                let start = ["-c", setting.as_str(), "config"].into_iter();
                let start = start.chain(FORM);
                strings(start.chain(["--type=path", "--get", EXPANDED]))
            }
            Question::List(file) => {
                let path = file.path.to_string_lossy();
                let start = ["config", "--file", &*path, "--no-includes"];
                strings(start.into_iter().chain(FORM).chain(["--list"]))
            }
        };
        Some(args)
    }

    /// Takes what git has printed for [`Self::question`].
    pub fn answer(&mut self, printed: &[u8]) -> Result<(), SettingsError> {
        let listed = entries(printed)?;
        match self.question.take() {
            Some(Question::Expand(include)) => {
                let path = expanded(&listed).ok_or_else(|| include.refused())?;
                self.look(&include, Path::new(path))?;
            }
            Some(Question::List(file)) => self.read(&file, &listed)?,
            None => return Err(SettingsError::Listing),
        }
        self.go_on()
    }

    /// The settings of all the files, also of those whose condition does not hold now, in the form of
    /// [`crate::git_settings::LIST_SETTINGS`] and with the scope of the repository.
    pub fn settings(&self) -> &[u8] {
        &self.settings
    }

    /// Whether the settings in `listing`, a list made after all the questions, come from the files
    /// that were looked at, and whether these include nothing else.
    pub fn check(&self, listing: &[u8]) -> Result<(), SettingsError> {
        let listed = of_repository(listing)?;
        let mut places = HashMap::new();
        for entry in &listed {
            let place = places
                .entry(entry.file())
                .or_insert_with(|| self.place(entry));
            let is_known = place.as_ref().is_some_and(|it| self.knows(&it.real, entry));
            if !is_known {
                return Err(unknown(entry));
            }
        }
        Ok(())
    }

    /// Whether the file `real` was looked at, with this include if `entry` is one.
    fn knows(&self, real: &Path, entry: &Entry<'_>) -> bool {
        let mut files = self.files.iter().map(|file| &file.real).chain(&self.own);
        let include = (real.to_owned(), entry.text().to_owned());
        files.any(|file| file == real) && (!entry.includes() || self.seen.contains(&include))
    }

    /// The file that `entry` is in.
    fn place(&self, entry: &Entry<'_>) -> Option<Included> {
        let path = self.top.join(entry.file()?);
        let real = path.canonicalize().ok()?;
        Some(Included { path, real })
    }

    /// Notes the include `entry` of the file `from`.
    fn add(&mut self, from: &Included, entry: &Entry<'_>) -> Result<(), SettingsError> {
        let file = entry.value().and_then(|it| std::str::from_utf8(it).ok());
        let file = file.filter(|it| !it.is_empty());
        self.todo.push(Include {
            from: from.path.clone(),
            file: file.ok_or_else(|| entry.refused_include())?.to_owned(),
        });
        let text = entry.text().to_owned();
        self.seen.insert((from.real.clone(), text));
        Ok(())
    }

    /// Looks at the includes until there is a question.
    fn go_on(&mut self) -> Result<(), SettingsError> {
        while self.question.is_none() {
            let Some(include) = self.todo.pop() else {
                break;
            };
            if include.needs_git() {
                self.question = Some(Question::Expand(include));
            } else {
                self.look(&include, Path::new(&include.file))?;
            }
        }
        Ok(())
    }

    /// Looks where the file of `include` lies; `path` is what git makes of its name.
    fn look(&mut self, include: &Include, path: &Path) -> Result<(), SettingsError> {
        let path = on_disk_of(&self.top, path);
        let base = include.from.parent().unwrap_or(&include.from);
        let found = self.outside.find(base, &path);
        let Found::File(real) = found.ok_or_else(|| include.refused())? else {
            return Ok(());
        };
        let path = base.join(path);
        if self.files.iter().any(|file| file.path == path) {
            return Ok(());
        }
        if self.files.len() == MAX_FILES || path.to_str().is_none() {
            return Err(include.refused());
        }
        let file = Included { path, real };
        self.files.push(file.clone());
        self.question = Some(Question::List(file));
        Ok(())
    }

    /// Takes the settings `listed` of the included `file`.
    fn read(&mut self, file: &Included, listed: &[Entry<'_>]) -> Result<(), SettingsError> {
        for entry in listed {
            self.settings.extend_from_slice(b"local\0file:\0");
            self.settings.extend_from_slice(entry.text());
            self.settings.push(0);
            if entry.includes() {
                self.add(file, entry)?;
            }
        }
        Ok(())
    }
}

impl Include {
    fn refused(&self) -> SettingsError {
        SettingsError::Include(self.file.clone())
    }

    /// Whether only git knows which path the name stands for. On Windows some versions of git take a
    /// `/` at the beginning for their own directory.
    fn needs_git(&self) -> bool {
        let starts = |with: &str| self.file.starts_with(with);
        starts("~") || starts("%(prefix)/") || (cfg!(windows) && starts("/"))
    }
}

/// The refusal of an `entry` that was not there when the files were looked at.
fn unknown(entry: &Entry<'_>) -> SettingsError {
    if entry.includes() {
        return entry.refused_include();
    }
    SettingsError::Include(entry.file().unwrap_or_default().to_owned())
}

/// The settings of `listing` that are not the user's.
fn of_repository(listing: &[u8]) -> Result<Vec<Entry<'_>>, SettingsError> {
    let mut listed = entries(listing)?;
    listed.retain(|entry| !entry.of_user());
    Ok(listed)
}

/// The path in the answer to [`Question::Expand`]. A repository may have a setting of that name, but
/// not with the scope of `-c`.
fn expanded<'a>(listed: &[Entry<'a>]) -> Option<&'a str> {
    match listed {
        [entry] if entry.of_command() => std::str::from_utf8(entry.text()).ok(),
        _ => None,
    }
}

/// A `path` with a root and no disk is on the disk git is started on, that of `top` (Windows).
fn on_disk_of(top: &Path, path: &Path) -> PathBuf {
    match top.components().next() {
        Some(Component::Prefix(disk))
            if matches!(disk.kind(), Prefix::Disk(_)) && path.has_root() && !path.is_absolute() =>
        {
            Path::new(disk.as_os_str()).join(path)
        }
        _ => path.to_owned(),
    }
}

fn strings<'a>(args: impl Iterator<Item = &'a str>) -> Vec<String> {
    args.map(str::to_owned).collect()
}

#[cfg(test)]
mod tests;
