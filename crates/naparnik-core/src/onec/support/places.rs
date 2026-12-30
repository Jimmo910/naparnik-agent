//! Where things are in a dump, and how a dump is told from another one.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::super::{CONFIGURATION_XML, DumpFormat, display_path, label};
use crate::names::file_key;
use crate::permissions::{resolve_path, shown_root};

pub(super) const EXT: &str = "Ext";

/// The directories a dump keeps the objects of a configuration in.
pub const METADATA_DIRS: &[&str] = &[
    "AccountingRegisters",
    "AccumulationRegisters",
    "Bots",
    "BusinessProcesses",
    "CalculationRegisters",
    "Catalogs",
    "ChartsOfAccounts",
    "ChartsOfCalculationTypes",
    "ChartsOfCharacteristicTypes",
    "CommandGroups",
    "CommonAttributes",
    "CommonCommands",
    "CommonForms",
    "CommonModules",
    "CommonPictures",
    "CommonTemplates",
    "Constants",
    "DataProcessors",
    "DefinedTypes",
    "DocumentJournals",
    "DocumentNumerators",
    "Documents",
    "Enums",
    "EventSubscriptions",
    "ExchangePlans",
    "ExternalDataSources",
    "FilterCriteria",
    "FunctionalOptions",
    "FunctionalOptionsParameters",
    "HTTPServices",
    "InformationRegisters",
    "IntegrationServices",
    "Interfaces",
    "Languages",
    "PaletteColors",
    "Reports",
    "Roles",
    "ScheduledJobs",
    "Sequences",
    "SessionParameters",
    "SettingsStorages",
    "StyleItems",
    "Styles",
    "Subsystems",
    "Tasks",
    "WSReferences",
    "WebServices",
    "WebSocketClients",
    "XDTOPackages",
];

/// The directories inside that of an object with objects of their own.
const PARTS: [&str; 9] = [
    "Commands",
    "Cubes",
    "DimensionTables",
    "Forms",
    "Functions",
    "Recalculations",
    "Subsystems",
    "Tables",
    "Templates",
];

/// Some file system may take `part` for `name`.
pub(super) fn is_named(part: Option<&OsStr>, name: &str) -> bool {
    part.is_some_and(|part| {
        part.eq_ignore_ascii_case(name)
            || (!part.is_ascii() && file_key(&part.to_string_lossy()) == file_key(name))
    })
}

/// The first part of `path` below `root`.
fn first<'a>(path: &'a Path, root: &Path) -> Option<&'a OsStr> {
    path.strip_prefix(root).ok()?.iter().next()
}

/// The directory with the files of the configuration itself.
pub(super) fn own_dir(format: DumpFormat) -> &'static str {
    match format {
        DumpFormat::Configurator => EXT,
        DumpFormat::Edt => "Configuration",
    }
}

/// `path` is in the directory of the configuration itself.
pub(super) fn is_of_configuration(path: &Path, root: &Path, format: DumpFormat) -> bool {
    is_named(first(path, root), own_dir(format))
}

/// `path` is where the dump at `root` keeps its configuration: nothing else belongs there.
pub(super) fn in_metadata(path: &Path, root: &Path, format: DumpFormat) -> bool {
    let first = first(path, root);
    is_of_configuration(path, root, format) || METADATA_DIRS.iter().any(|dir| is_named(first, dir))
}

/// The directories of the objects `file` belongs to by its place, the outermost first: pairs of a
/// collection and a name, `Catalogs/X/Forms/F`. The file `Catalogs/X.xml` of a Configurator dump
/// lies beside the directory of its object and belongs to it, `Ext` has the files of an object.
pub(super) fn object_dirs(file: &Path, root: &Path, format: DumpFormat) -> Vec<PathBuf> {
    let configurator = format == DumpFormat::Configurator;
    let inside = if configurator && is_named(file.extension(), "xml") {
        file.with_extension("")
    } else {
        // The last part is the file, not an object.
        file.parent().unwrap_or(file).to_owned()
    };
    let inside = inside.strip_prefix(root).unwrap_or(Path::new(""));
    let parts: Vec<&OsStr> = inside.iter().collect();
    let mut dir = root.to_owned();
    let mut dirs = Vec::new();
    for [collection, name] in parts.as_chunks::<2>().0 {
        if configurator && is_named(Some(collection), EXT) {
            break;
        }
        dir.extend([collection, name]);
        dirs.push(dir.clone());
    }
    dirs
}

/// `file` has the place of the description of an object or of a file that belongs to one. Nothing
/// else lies in the directories of a dump, but in the root of a repository a directory of the
/// project may be called like one of them: `tasks/2026/plan.md`, `Reports/Sales/readme.md`.
pub(super) fn is_of_object(file: &Path, root: &Path, format: DumpFormat) -> bool {
    let inside = file.strip_prefix(root).unwrap_or(Path::new(""));
    let parts: Vec<&OsStr> = inside.iter().collect();
    let [_, _, rest @ ..] = parts.as_slice() else {
        return false;
    };
    if format == DumpFormat::Edt {
        return !rest.is_empty();
    }
    let (pairs, single) = rest.as_chunks::<2>();
    let ext = pairs.iter().any(|[dir, _]| is_named(Some(dir), EXT));
    let described = pairs.last();
    let described = described.is_none_or(|[collection, _]| is_part_collection(Some(collection)));
    ext || (described && single.is_empty() && is_named(file.extension(), "xml"))
}

pub(super) fn is_part_collection(name: Option<&OsStr>) -> bool {
    PARTS.iter().any(|part| is_named(name, part))
}

/// The directory `dir`, inside that of an object, is where an object of its own would be.
pub(super) fn is_of_parts(dir: &Path) -> bool {
    is_part_collection(dir.parent().and_then(Path::file_name))
}

pub(crate) fn object_link(link: &Path) -> bool {
    let collection = link.parent().and_then(Path::file_name);
    is_of_parts(link) || METADATA_DIRS.iter().any(|dir| is_named(collection, dir))
}

/// The class of the objects in `collection`, one of [`METADATA_DIRS`], as descriptions call it.
pub fn class_of(collection: &str) -> String {
    if let Some(of) = collection.strip_prefix("ChartsOf") {
        return format!("ChartOf{of}");
    }
    match collection {
        "BusinessProcesses" => "BusinessProcess",
        "FilterCriteria" => "FilterCriterion",
        _ => collection.strip_suffix('s').unwrap_or(collection),
    }
    .to_owned()
}

/// Whether an object with the directory `dir` can be of `class`: a collection not known here can
/// have any.
pub(super) fn is_of_kind(dir: &Path, class: &str) -> bool {
    let collection = dir.parent().and_then(Path::file_name);
    let mut known = METADATA_DIRS.iter();
    let known = known.find(|dir| is_named(collection, dir));
    known.is_none_or(|known| class_of(known) == class)
}

/// The directory `dir` of an object is in a collection written as the dump writes it.
pub(super) fn is_in_collection(dir: &Path) -> bool {
    let collection = dir.parent().and_then(Path::file_name);
    METADATA_DIRS
        .iter()
        .any(|dir| collection == Some(OsStr::new(dir)))
}

/// Where the object with the directory `dir` is described, if it has a file of its own.
pub(super) fn description(dir: &Path, format: DumpFormat) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_owned();
    match format {
        DumpFormat::Configurator => {
            name.push(".xml");
            dir.with_file_name(name)
        }
        DumpFormat::Edt => {
            name.push(".mdo");
            dir.join(name)
        }
    }
}

/// Where the configuration is described.
pub(super) fn configuration_file(root: &Path, format: DumpFormat) -> PathBuf {
    match format {
        DumpFormat::Configurator => root.join(CONFIGURATION_XML),
        DumpFormat::Edt => description(&root.join(own_dir(format)), format),
    }
}

/// `file` is a part of the configuration itself, not of an object of it.
pub(super) fn is_configuration(file: &Path, root: &Path, format: DumpFormat) -> bool {
    let description = format == DumpFormat::Configurator
        && file.parent() == Some(root)
        && is_named(file.file_name(), CONFIGURATION_XML);
    description || is_of_configuration(file, root, format)
}

/// Whether an object with the directory `dir` inside another object is described in the file of
/// that one and has none of its own. So are the commands of an object everywhere: only a common
/// command has a file, `CommonCommands/C.xml` or `CommonCommands/C/C.mdo`.
pub(super) fn is_embedded(dir: &Path, format: DumpFormat) -> bool {
    let kinds: &[&str] = match format {
        DumpFormat::Configurator => &["Commands"],
        DumpFormat::Edt => &["Commands", "Forms", "Recalculations", "Templates"],
    };
    let collection = dir.parent().and_then(Path::file_name);
    kinds.iter().any(|kind| is_named(collection, kind))
}

/// The resolved dump root relative to the resolved project, shared by all names of the dump.
pub(super) fn relative(root: &Path, project: &Path) -> PathBuf {
    let resolved = root
        .canonicalize()
        .unwrap_or_else(|_| resolve_path(root, project));
    let root = resolved.as_path();
    if let Ok(inside) = root.strip_prefix(project) {
        return inside.to_owned();
    }
    match project.strip_prefix(root) {
        Ok(below) => below.iter().map(|_| "..").collect(),
        Err(_) => root.to_owned(),
    }
}

/// `name` of an object with the place of its dump, if that is not the project itself.
pub(super) fn full_name(dump: &Path, name: &str) -> String {
    if dump.as_os_str().is_empty() {
        return name.to_owned();
    }
    let dump = if dump.is_absolute() {
        label(&shown_root(dump), usize::MAX)
    } else {
        display_path(dump)
    };
    format!("{dump}/{name}")
}
