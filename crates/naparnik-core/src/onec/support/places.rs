//! Where things are in a dump, and how a dump is told from another one.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::super::{DumpFormat, display_path, label};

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

pub(super) fn is_named(part: Option<&OsStr>, name: &str) -> bool {
    part.is_some_and(|part| part.eq_ignore_ascii_case(name))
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

/// The dump at `root` as seen from `project`: the same for a copy of the project.
pub(super) fn relative(root: &Path, project: &Path) -> PathBuf {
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
        label(&dump.display().to_string(), usize::MAX)
    } else {
        display_path(dump)
    };
    format!("{dump}/{name}")
}
