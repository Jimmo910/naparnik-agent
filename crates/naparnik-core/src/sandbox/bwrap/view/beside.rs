//! What the programs of a `bin` need of the directory around it.

use std::path::{Path, PathBuf};

use super::under;

/// What a program in `<somewhere>/bin` needs of `<somewhere>`.
const BESIDE_BIN: &[&str] = &["lib", "lib64", "libexec", "include", "pyvenv.cfg"];

/// And what more where `<somewhere>` is a whole installation: (the program in `bin`, the file
/// beside `bin` that such an installation has, what the program needs).
const INSTALLATIONS: &[(&str, &str, &[&str])] = &[
    ("go", "VERSION", &["src", "pkg", "VERSION", "go.env"]),
    ("java", "release", &["conf", "jre", "release"]),
];

/// The paths to show beside `bin`, a directory of `base`; they need not exist. `~/go` is a
/// `GOPATH`, whatever lies there, and no installation: its `src` holds the user's projects.
pub(super) fn paths(bin: &Path, base: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = under(base, BESIDE_BIN);
    if home.is_some_and(|home| base == home.join("go")) {
        return paths;
    }
    for (program, mark, needed) in INSTALLATIONS {
        if bin.join(program).is_file() && base.join(mark).is_file() {
            paths.extend(under(base, needed));
        }
    }
    paths
}
