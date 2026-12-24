//! The files of a 1C:EDT project. Its dump is the directory with the sources, `src`: an object is
//! described by `Catalogs/X/X.mdo`, its forms, templates and commands (`Catalogs/X/Forms/F`)
//! inside the same file, the configuration by `Configuration/Configuration.mdo`.

use std::path::{Path, PathBuf};

use super::super::DumpFormat;
use super::places::own_dir;
use super::{SUPPORT_FILE, occupied};

/// The support in the versions of EDT that do not write [`SUPPORT_FILE`].
pub(super) const DISTR: &str = "Configuration.distr";

/// The support file of the project with its sources at `root`.
pub(super) fn support_file(root: &Path) -> PathBuf {
    let dir = root.join(own_dir(DumpFormat::Edt));
    let distr = dir.join(DISTR);
    // One that cannot be looked at is not taken for a missing one.
    if occupied(&distr) {
        distr
    } else {
        dir.join(SUPPORT_FILE)
    }
}
