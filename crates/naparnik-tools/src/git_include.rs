//! The files that the settings of a repository include (`include.path`, `includeIf.<condition>.path`),
//! for a git that the program starts after it has looked at the settings. Git reads such a file again
//! each time. So each of them, and each that one of them includes, has to lie where commands cannot
//! change it ([`crate::git_place::outside`]), also when the condition does not hold now, and also when
//! nothing is there yet. What the files hold is checked like the settings of the repository itself.
//!
//! [`Includes`] starts nothing: the caller runs git with [`Includes::question`] and gives what it has
//! printed to [`Includes::answer`]. These questions run nothing of the settings. There is an end to
//! them ([`MAX_INCLUDES`], [`MAX_DEPTH`]), and the caller stops them after [`TIME_LIMIT`].

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::Duration;

use crate::git_place::outside::{Found, Outside, Refusal};
use crate::git_place::{Mounts, check_names};
use crate::git_settings::{Entry, SettingsError, entries};
use crate::worktree::Closed;

/// How many includes are looked at for one repository, whether the file is there or not. Those of a
/// file that is included again count again: git reads them again too.
pub const MAX_INCLUDES: usize = 16;

/// How deep files may include each other, as in git.
pub const MAX_DEPTH: usize = 10;

/// Bytes in one include path, both as written and after Git expands it.
pub const MAX_PATH_BYTES: usize = 4096;

/// How long all the questions about one repository may take together.
pub const TIME_LIMIT: Duration = Duration::from_secs(3);

/// The form of what git prints, as in [`crate::git_settings::LIST_SETTINGS`].
const FORM: [&str; 3] = ["--null", "--show-scope", "--show-origin"];

/// The setting with which git is asked what a path is that begins with `~` or `%(prefix)`.
const EXPANDED: &str = "naparnik.path";

/// A repository whose includes are looked at.
#[derive(Clone, Copy)]
pub struct Repository<'a> {
    /// The top of the work tree, where git is started.
    pub top: &'a Path,
    pub common_dir: &'a Path,
    pub git_dir: &'a Path,
    pub closed: &'a Closed,
    /// As for [`crate::git_place::check`].
    pub projects: &'a [PathBuf],
    /// It gets new worktrees. Git copies `config.worktree` into each of them, where a relative path
    /// stands for another file: such an include is refused.
    pub is_copied: bool,
}

/// The included files of one repository.
pub struct Includes {
    outside: Outside,
    /// The top of the work tree: git names its own files from there.
    top: PathBuf,
    /// The files that git reads without an include, canonical.
    own: Vec<PathBuf>,
    todo: Vec<Include>,
    /// How many there have been in [`Self::todo`].
    count: usize,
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
    /// 1 in a file that git reads without an include.
    depth: usize,
}

/// A file that is there and may be included.
struct Included {
    /// As git puts it together.
    path: PathBuf,
    real: PathBuf,
    /// The files it includes, as they are written there.
    includes: Vec<String>,
}

enum Question {
    /// Which path the include names.
    Expand(Include),
    /// The settings in the last one of [`Includes::files`], which is included at this depth.
    List(usize),
}

/// The directories where no included file may lie, whoever asks: those that commands may write or
/// could write before, the data of the program with the copies of all sessions, and the projects.
fn closed_dirs(repository: &Repository<'_>) -> Vec<PathBuf> {
    let data = std::slice::from_ref(&repository.closed.data);
    let roots = repository.closed.roots();
    [roots.as_slice(), data, repository.projects].concat()
}

impl Includes {
    /// The includes in `listing`, the output of [`crate::git_settings::LIST_SETTINGS`] of a git
    /// started at the top of `repository`, for which [`crate::git_place::check`] has to come first.
    /// `None`: it includes no file; the includes of the user are no matter.
    pub fn find(
        listing: &[u8],
        repository: Repository<'_>,
        mounts: Mounts,
    ) -> Result<Option<Self>, SettingsError> {
        let listed = of_repository(listing)?;
        let listed: Vec<&Entry<'_>> = listed.iter().filter(|entry| entry.includes()).collect();
        if listed.is_empty() {
            return Ok(None);
        }
        if listed.len() > MAX_INCLUDES {
            return Err(SettingsError::ManyIncludes);
        }
        let top = repository.top;
        let real = |dir: &Path, file: &str| dir.join(file).canonicalize().ok();
        let config = real(repository.common_dir, "config");
        let of_worktree = real(repository.git_dir, "config.worktree");
        let closed = closed_dirs(&repository);
        let mut includes = Self {
            outside: Outside::new(top, &closed, repository.projects)?.with_mounts(mounts),
            top: top.to_owned(),
            own: config.into_iter().chain(of_worktree.clone()).collect(),
            todo: Vec::new(),
            count: 0,
            question: None,
            files: Vec::new(),
            seen: HashSet::new(),
            settings: Vec::new(),
        };
        for entry in listed {
            let from = includes.place(entry);
            let (path, real) = from.ok_or_else(|| entry.refused_include())?;
            // One in an included file is found when that is read.
            if !includes.own.contains(&real) {
                continue;
            }
            let is_moved = repository.is_copied && of_worktree.as_ref() == Some(&real);
            let include = includes.note(path, real, entry, 1)?;
            if is_moved && include.is_relative() {
                return Err(include.refused());
            }
            includes.add(include)?;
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
            Question::List(_) => {
                let path = self.files.last()?.path.to_string_lossy();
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
            Some(Question::List(depth)) => self.read(&listed, depth)?,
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
            let is_known = place
                .as_ref()
                .is_some_and(|(_, real)| self.knows(real, entry));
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

    /// The file that `entry` is in: its path as git names it, and the canonical one.
    fn place(&self, entry: &Entry<'_>) -> Option<(PathBuf, PathBuf)> {
        let path = self.top.join(entry.file()?);
        let real = path.canonicalize().ok()?;
        Some((path, real))
    }

    /// Writes down that `entry`, an include in the file `path` (`real`), is looked at.
    fn note(
        &mut self,
        path: PathBuf,
        real: PathBuf,
        entry: &Entry<'_>,
        depth: usize,
    ) -> Result<Include, SettingsError> {
        let value = entry.value().ok_or_else(|| entry.refused_include())?;
        if value.len() > MAX_PATH_BYTES {
            return Err(SettingsError::ManyIncludes);
        }
        let file = std::str::from_utf8(value).ok();
        let file = file.filter(|it| !it.is_empty());
        let file = file.ok_or_else(|| entry.refused_include())?.to_owned();
        self.seen.insert((real, entry.text().to_owned()));
        Ok(Include {
            from: path,
            file,
            depth,
        })
    }

    /// Puts `include` on the list of those to look at.
    fn add(&mut self, include: Include) -> Result<(), SettingsError> {
        self.count += 1;
        if self.count > MAX_INCLUDES || include.depth > MAX_DEPTH {
            return Err(SettingsError::ManyIncludes);
        }
        self.todo.push(include);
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
        if path.as_os_str().len() > MAX_PATH_BYTES {
            return Err(SettingsError::ManyIncludes);
        }
        let base = include.from.parent().unwrap_or(&include.from);
        let real = match self.outside.locate(base, &path) {
            Ok(Found::File(real)) => real,
            Ok(Found::Nothing) => return Ok(()),
            Err(Refusal::Path) => return Err(include.refused()),
            Err(Refusal::UnknownDisk(path)) => {
                return Err(SettingsError::UnknownIncludeDisk {
                    file: include.file.clone(),
                    path,
                });
            }
        };
        check_names(real.clone())?;
        let path = base.join(path);
        let known = self.files.iter().find(|file| file.path == path);
        if let Some(files) = known.map(|file| file.includes.clone()) {
            return self.add_again(files, &path, include.depth + 1);
        }
        if path.to_str().is_none() {
            return Err(include.refused());
        }
        self.files.push(Included {
            path,
            real,
            includes: Vec::new(),
        });
        self.question = Some(Question::List(include.depth));
        Ok(())
    }

    /// Adds the includes `files` of the file `path`, which was read before, at another `depth`.
    fn add_again(
        &mut self,
        files: Vec<String>,
        path: &Path,
        depth: usize,
    ) -> Result<(), SettingsError> {
        files.into_iter().try_for_each(|file| {
            self.add(Include {
                from: path.to_owned(),
                file,
                depth,
            })
        })
    }

    /// Takes the settings `listed` of the last file, which is included at `depth`.
    fn read(&mut self, listed: &[Entry<'_>], depth: usize) -> Result<(), SettingsError> {
        let last = self.files.last().ok_or(SettingsError::Listing)?;
        let (path, real) = (last.path.clone(), last.real.clone());
        let mut files = Vec::new();
        for entry in listed {
            self.settings.extend_from_slice(b"local\0file:\0");
            self.settings.extend_from_slice(entry.text());
            self.settings.push(0);
            if entry.includes() {
                let include = self.note(path.clone(), real.clone(), entry, depth + 1)?;
                files.push(include.file.clone());
                self.add(include)?;
            }
        }
        if let Some(last) = self.files.last_mut() {
            last.includes = files;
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

    /// Whether the name stands for a path from the file it is written in.
    fn is_relative(&self) -> bool {
        !self.needs_git() && !Path::new(&self.file).has_root()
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
