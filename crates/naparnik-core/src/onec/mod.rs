//! 1C:Enterprise project detection.
//!
//! [`probe`] looks at the project root and at most [`MAX_DEPTH`] levels below it through
//! [`ProbeFs`], never walking the whole tree: the number of directories, directory entries and
//! files it reads is capped ([`ProbeLimits`]). It returns a [`Listing`]; [`classify`] turns that
//! into a [`Detection`] without any I/O. [`detect`] does both on the real file system.
//!
//! Recognised roots:
//! - a Configurator XML dump: `Configuration.xml` whose `MetaDataObject` holds `Configuration`
//!   (an extension when its properties have `ConfigurationExtensionPurpose`);
//! - an EDT project: `.project` with the configuration or extension nature, plus
//!   `src/Configuration/Configuration.mdo` (and `DT-INF/PROJECT.PMF` for the platform version);
//! - an external data processor / report dump: `<Name>.xml` next to a `<Name>` directory whose
//!   `MetaDataObject` holds `ExternalDataProcessor` / `ExternalReport`.
//!
//! The vendor support of the objects of a dump: [`support`].
//!
//! Otherwise the first `.bsl` file met on the bounded walk is reported, or nothing.

pub mod support;
pub mod xml;

mod describe;
mod probe;

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

pub use probe::{
    ListedDir, ListedFile, Listing, MAX_DEPTH, ProbeEntry, ProbeFs, ProbeLimits, RealFs, probe,
};

use crate::display::sanitize;
use crate::{model_text, text};
use xml::{XmlNode, scan};

/// The value of the API's `programming_language` for BSL (`docs/NAPARNIK_API.md`).
pub const PROGRAMMING_LANGUAGE: &str = "1c";

/// The 1C section of the preamble is kept under this many characters.
pub const PREAMBLE_MAX_CHARS: usize = 1500;

/// Name and synonym longer than this are cut in the preamble and the status lines.
const MAX_LABEL_CHARS: usize = 60;
/// A relative path longer than this is cut (from the left) in the preamble and status lines.
const MAX_PATH_CHARS: usize = 80;

/// EDT project natures.
pub const EDT_CONFIGURATION_NATURE: &str = "com._1c.g5.v8.dt.core.V8ConfigurationNature";
pub const EDT_EXTENSION_NATURE: &str = "com._1c.g5.v8.dt.core.V8ExtensionNature";

/// What a root is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RootKind {
    Configuration,
    Extension,
    ExternalDataProcessor,
    ExternalReport,
}

/// How the sources are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DumpFormat {
    /// "Выгрузить конфигурацию в файлы" of the Configurator (`Configuration.xml`,
    /// `Catalogs/<Name>.xml`, `Catalogs/<Name>/Ext/ObjectModule.bsl`, …).
    Configurator,
    /// A 1C:EDT project (`.project`, `src/Configuration/Configuration.mdo`,
    /// `src/Catalogs/<Name>/<Name>.mdo`, …).
    Edt,
}

/// One 1C root found in the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnecRoot {
    pub kind: RootKind,
    pub format: DumpFormat,
    /// The root directory, relative to the project root (empty: the project root itself):
    /// the directory with `Configuration.xml`, the EDT project directory (with `.project`), or
    /// the directory holding the external processor's `<Name>.xml`.
    pub path: PathBuf,
    /// The file describing the root, relative to the project root: `…/Configuration.xml`,
    /// `…/src/Configuration/Configuration.mdo` or `…/<Name>.xml`.
    pub descriptor: PathBuf,
    /// `Name` of the configuration / extension / processor (may be empty in a broken file).
    pub name: String,
    /// The synonym (Russian if present, else the first one).
    pub synonym: Option<String>,
    /// Compatibility mode as `8.3.24` (Configurator `Version8_3_24` is converted; other values,
    /// e.g. `DontUse`, stay as they are).
    pub compatibility_mode: Option<String>,
    /// Platform version of an EDT project (`Runtime-Version` in `DT-INF/PROJECT.PMF`).
    pub platform_version: Option<String>,
}

impl OnecRoot {
    /// The directory the metadata objects are in, relative to the project root: the root itself
    /// for a Configurator dump, `<root>/src` for EDT. For an external processor: the directory
    /// named after it (`<root>/<Name>`), which holds `Ext/` and `Forms/`.
    pub fn source_dir(&self) -> PathBuf {
        match (self.format, self.kind) {
            (DumpFormat::Edt, _) => self.path.join("src"),
            (_, RootKind::ExternalDataProcessor | RootKind::ExternalReport) => {
                self.path.join(&self.name)
            }
            _ => self.path.clone(),
        }
    }
}

/// The result of the detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detection {
    /// At least one root, in the order met (breadth first, names sorted).
    Roots(Vec<OnecRoot>),
    /// No root, but a `.bsl` file (relative path of the first one met).
    BslOnly(PathBuf),
    /// Not a 1C project.
    None,
}

impl Detection {
    pub fn roots(&self) -> &[OnecRoot] {
        match self {
            Self::Roots(roots) => roots,
            _ => &[],
        }
    }

    pub fn has_roots(&self) -> bool {
        !self.roots().is_empty()
    }
}

/// The detection with the listing's "not everything was looked at" flag, for status output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionReport {
    pub detection: Detection,
    /// The probe hit one of its limits.
    pub truncated: bool,
}

impl DetectionReport {
    /// Lines for `naparnik doctor` and `/status`: one per root, or one saying what was found.
    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = match &self.detection {
            Detection::Roots(roots) => roots.iter().map(OnecRoot::describe).collect(),
            Detection::BslOnly(file) => {
                vec![format!("{} {}", text::ONEC_BSL_ONLY, display_path(file))]
            }
            Detection::None => vec![text::ONEC_NONE.to_owned()],
        };
        if let Some(last) = lines.last_mut().filter(|_| self.truncated) {
            last.push(' ');
            last.push_str(text::ONEC_TRUNCATED);
        }
        lines
    }
}

/// Probes `project_root` on the real file system with the default limits and classifies it.
pub fn detect(project_root: &Path) -> DetectionReport {
    let mut fs = RealFs::new(project_root);
    let listing = probe(&mut fs, &ProbeLimits::default());
    DetectionReport {
        detection: classify(&listing),
        truncated: listing.truncated,
    }
}

/// The built-in `programming_language` (also the API client's default).
pub const DEFAULT_PROGRAMMING_LANGUAGE: &str = "1c";

/// The `programming_language` for a new conversation: the explicitly configured value (arguments,
/// environment, user or trusted project file) wins; without one, [`PROGRAMMING_LANGUAGE`] when a
/// 1C root was found, else [`DEFAULT_PROGRAMMING_LANGUAGE`].
pub fn programming_language(detection: &Detection, configured: Option<&str>) -> String {
    match configured {
        Some(explicit) => explicit.to_owned(),
        None if detection.has_roots() => PROGRAMMING_LANGUAGE.to_owned(),
        None => DEFAULT_PROGRAMMING_LANGUAGE.to_owned(),
    }
}

/// The 1C section of the preamble (under [`PREAMBLE_MAX_CHARS`] characters), or `None` without
/// roots. Roots that do not fit are counted in a last `- … and N more` line. English: it goes
/// to the model.
pub fn preamble_section(roots: &[OnecRoot]) -> Option<String> {
    if roots.is_empty() {
        return None;
    }
    let lines: Vec<String> = roots
        .iter()
        .map(|r| format!("- {}", r.describe_for_model()))
        .collect();
    let mut shown = lines.len();
    loop {
        let mut list = lines[..shown].join("\n");
        if shown < lines.len() {
            list.push('\n');
            list.push_str(&model_text::onec_more_roots(lines.len() - shown));
        }
        let section = model_text::ONEC_PREAMBLE.replace("{roots}", &list);
        if section.chars().count() < PREAMBLE_MAX_CHARS || shown == 0 {
            return Some(section);
        }
        shown -= 1;
    }
}

/// Classifies a probed listing; pure.
pub fn classify(listing: &Listing) -> Detection {
    let mut roots = Vec::new();
    for file in &listing.files {
        let Some(name) = file.path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let dir = file
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let found = if name == CONFIGURATION_XML {
            configurator_root(&dir, file)
        } else if name == EDT_PROJECT_FILE {
            edt_root(&dir, file, listing)
        } else if has_extension(name, "xml") {
            external_root(&dir, file)
        } else {
            None
        };
        roots.extend(found);
    }
    if !roots.is_empty() {
        return Detection::Roots(roots);
    }
    for dir in &listing.dirs {
        if let Some(entry) = dir
            .entries
            .iter()
            .find(|e| !e.is_dir && has_extension(&e.name, "bsl"))
        {
            return Detection::BslOnly(dir.path.join(&entry.name));
        }
    }
    Detection::None
}

pub(crate) const CONFIGURATION_XML: &str = "Configuration.xml";
pub(crate) const EDT_PROJECT_FILE: &str = ".project";
pub(crate) const EDT_CONFIGURATION_MDO: [&str; 3] = ["src", "Configuration", "Configuration.mdo"];
pub(crate) const EDT_MANIFEST: [&str; 2] = ["DT-INF", "PROJECT.PMF"];

fn has_extension(name: &str, ext: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// The header of a Configurator `MetaDataObject` file: the class of its object and a few
/// properties.
#[derive(Debug, Default)]
struct MdHeader {
    class: String,
    name: String,
    synonyms: Vec<(String, String)>,
    compatibility_mode: Option<String>,
    extension_purpose: bool,
}

/// Reads `MetaDataObject/<Class>/Properties` of a Configurator file, stopping at
/// `ChildObjects` (the long part of a big configuration).
fn configurator_header(bytes: &[u8]) -> Option<MdHeader> {
    let source = String::from_utf8_lossy(bytes);
    let mut header = MdHeader::default();
    let mut lang = String::new();
    let mut root_ok = false;
    // A head cut inside the file ends in an error: what was read is used.
    let _ = scan(&source, |node| {
        match node {
            XmlNode::Start { path, .. } => match path {
                [root] if root != "MetaDataObject" => return ControlFlow::Break(()),
                [_, class] => {
                    root_ok = true;
                    class.clone_into(&mut header.class);
                }
                [_, _, child] if child == "ChildObjects" => return ControlFlow::Break(()),
                _ => {}
            },
            XmlNode::End { path, text } => match path {
                [_, _, props, field] if props == "Properties" => match field.as_str() {
                    "Name" => text.trim().clone_into(&mut header.name),
                    "CompatibilityMode" => {
                        header.compatibility_mode = Some(compatibility(text.trim()));
                    }
                    "ConfigurationExtensionPurpose" => header.extension_purpose = true,
                    _ => {}
                },
                [_, _, props, syn, _, leaf] if props == "Properties" && syn == "Synonym" => {
                    match leaf.as_str() {
                        "lang" => text.trim().clone_into(&mut lang),
                        "content" => header.synonyms.push((lang.clone(), text.trim().to_owned())),
                        _ => {}
                    }
                }
                [_, class] if !class.is_empty() => return ControlFlow::Break(()),
                _ => {}
            },
        }
        ControlFlow::Continue(())
    });
    root_ok.then_some(header)
}

fn configurator_root(dir: &Path, file: &ListedFile) -> Option<OnecRoot> {
    let header = configurator_header(&file.head)?;
    if header.class != "Configuration" {
        return None;
    }
    let kind = if header.extension_purpose {
        RootKind::Extension
    } else {
        RootKind::Configuration
    };
    Some(OnecRoot {
        kind,
        format: DumpFormat::Configurator,
        path: dir.to_path_buf(),
        descriptor: file.path.clone(),
        name: header.name,
        synonym: pick_synonym(&header.synonyms),
        compatibility_mode: header.compatibility_mode,
        platform_version: None,
    })
}

fn external_root(dir: &Path, file: &ListedFile) -> Option<OnecRoot> {
    let header = configurator_header(&file.head)?;
    let kind = match header.class.as_str() {
        "ExternalDataProcessor" => RootKind::ExternalDataProcessor,
        "ExternalReport" => RootKind::ExternalReport,
        _ => return None,
    };
    Some(OnecRoot {
        kind,
        format: DumpFormat::Configurator,
        path: dir.to_path_buf(),
        descriptor: file.path.clone(),
        name: header.name,
        synonym: pick_synonym(&header.synonyms),
        compatibility_mode: None,
        platform_version: None,
    })
}

/// The kind of root an EDT `.project` declares by its natures, if it is a configuration or an
/// extension project.
pub(crate) fn edt_root_nature(project: &[u8]) -> Option<RootKind> {
    let natures = edt_natures(project);
    if natures.iter().any(|n| n == EDT_EXTENSION_NATURE) {
        Some(RootKind::Extension)
    } else if natures.iter().any(|n| n == EDT_CONFIGURATION_NATURE) {
        Some(RootKind::Configuration)
    } else {
        None
    }
}

fn edt_root(dir: &Path, project: &ListedFile, listing: &Listing) -> Option<OnecRoot> {
    let nature_kind = edt_root_nature(&project.head)?;
    let mdo_path = EDT_CONFIGURATION_MDO
        .iter()
        .fold(dir.to_path_buf(), |p, part| p.join(part));
    let mdo = listing.file(&mdo_path)?;
    let header = edt_configuration(&mdo.head)?;
    let kind = if header.extension_purpose {
        RootKind::Extension
    } else {
        nature_kind
    };
    let manifest = EDT_MANIFEST
        .iter()
        .fold(dir.to_path_buf(), |p, part| p.join(part));
    let platform_version = listing
        .file(&manifest)
        .and_then(|f| runtime_version(&f.head));
    Some(OnecRoot {
        kind,
        format: DumpFormat::Edt,
        path: dir.to_path_buf(),
        descriptor: mdo_path,
        name: header.name,
        synonym: pick_synonym(&header.synonyms),
        compatibility_mode: header.compatibility_mode,
        platform_version,
    })
}

/// `projectDescription/natures/nature` values of an Eclipse `.project`.
fn edt_natures(bytes: &[u8]) -> Vec<String> {
    let source = String::from_utf8_lossy(bytes);
    let mut natures = Vec::new();
    let _ = scan(&source, |node| {
        if let XmlNode::End {
            path: [root, list, nature],
            text,
        } = node
            && root == "projectDescription"
            && list == "natures"
            && nature == "nature"
        {
            natures.push(text.trim().to_owned());
        }
        ControlFlow::Continue(())
    });
    natures
}

/// `Configuration.mdo` of EDT: `name`, `synonym` (`key`/`value`), `compatibilityMode`,
/// `configurationExtensionPurpose`.
fn edt_configuration(bytes: &[u8]) -> Option<MdHeader> {
    let source = String::from_utf8_lossy(bytes);
    let mut header = MdHeader::default();
    let mut key = String::new();
    let mut root_ok = false;
    let _ = scan(&source, |node| {
        match node {
            XmlNode::Start { path, .. } => {
                if let [root] = path {
                    if root != "Configuration" {
                        return ControlFlow::Break(());
                    }
                    root_ok = true;
                }
            }
            XmlNode::End { path, text } => match path {
                [_, field] => match field.as_str() {
                    "name" => text.trim().clone_into(&mut header.name),
                    "compatibilityMode" => {
                        header.compatibility_mode = Some(compatibility(text.trim()));
                    }
                    "configurationExtensionPurpose" => header.extension_purpose = true,
                    _ => {}
                },
                [_, syn, leaf] if syn == "synonym" => match leaf.as_str() {
                    "key" => text.trim().clone_into(&mut key),
                    "value" => header.synonyms.push((key.clone(), text.trim().to_owned())),
                    _ => {}
                },
                _ => {}
            },
        }
        ControlFlow::Continue(())
    });
    root_ok.then_some(header)
}

/// `Runtime-Version: 8.3.24` of `DT-INF/PROJECT.PMF`.
fn runtime_version(bytes: &[u8]) -> Option<String> {
    let source = String::from_utf8_lossy(bytes);
    source.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "Runtime-Version")
            .then(|| value.trim().to_owned())
            .filter(|v| !v.is_empty())
    })
}

/// `Version8_3_24` -> `8.3.24`; anything else as it is.
fn compatibility(raw: &str) -> String {
    raw.strip_prefix("Version")
        .filter(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '_'))
        .map_or_else(|| raw.to_owned(), |rest| rest.replace('_', "."))
}

/// The Russian synonym, else the first non-empty one.
fn pick_synonym(synonyms: &[(String, String)]) -> Option<String> {
    synonyms
        .iter()
        .find(|(lang, value)| lang == "ru" && !value.is_empty())
        .or_else(|| synonyms.iter().find(|(_, value)| !value.is_empty()))
        .map(|(_, value)| value.clone())
}

/// Terminal- and prompt-safe one-line text, cut at `max` characters.
fn label(text: &str, max: usize) -> String {
    let clean: String = sanitize(text)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let clean = clean.trim();
    if clean.chars().count() <= max {
        clean.to_owned()
    } else {
        let cut: String = clean.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

/// A relative path with `/` separators (`.` for the project root), cut from the left.
fn display_path(path: &Path) -> String {
    let joined = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    let joined = if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    };
    let clean = label(&joined, usize::MAX);
    let count = clean.chars().count();
    if count <= MAX_PATH_CHARS {
        clean
    } else {
        let tail: String = clean.chars().skip(count - (MAX_PATH_CHARS - 1)).collect();
        format!("…{tail}")
    }
}

#[cfg(test)]
mod tests;
