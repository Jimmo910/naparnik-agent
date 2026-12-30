//! The mounts as arguments of `bwrap` (the order of the operations: [`super`]).

use std::path::{Path, PathBuf};

use super::{BwrapMounts, View};
use crate::sandbox::SandboxError;

/// `path` as one argument: UTF-8, absolute (Unix form) and without `..`; otherwise refused.
pub(super) fn path_arg(path: &Path) -> Result<String, SandboxError> {
    let unsafe_path = || SandboxError::UnsafePath(path.to_path_buf());
    let text = path.to_str().ok_or_else(unsafe_path)?;
    if !text.starts_with('/') || text.split('/').any(|part| part == "..") {
        return Err(unsafe_path());
    }
    Ok(text.to_owned())
}

/// Inside another of `dirs` (that one's tmpfs hides it anyway; mounting it after would need a
/// mount point in a read-only tmpfs).
fn covered(path: &Path, dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|dir| dir != path && path.starts_with(dir))
}

/// The argument list that runs `argv` under `program` (bwrap) with `mounts`. Pure: no file
/// system access, the same on every OS.
pub fn bwrap_args(
    program: &Path,
    mounts: &BwrapMounts,
    argv: &[String],
) -> Result<Vec<String>, SandboxError> {
    let mut args = vec![path_arg(program)?];
    args.extend(["--die-with-parent", "--new-session"].map(str::to_owned));
    args.extend(["--unshare-pid", "--unshare-ipc"].map(str::to_owned));
    if !mounts.network {
        args.push("--unshare-net".to_owned());
    }
    push_root(&mounts.view, &mut args)?;
    push_binds(mounts, &mut args)?;
    // After the read-write binds: no bind can cover the fresh ones.
    args.extend(["--dev", "/dev", "--proc", "/proc"].map(str::to_owned));
    for path in &mounts.read_only {
        super::private_tmp::check_read_only(mounts, path)?;
        let path = path_arg(path)?;
        args.extend(["--ro-bind".to_owned(), path.clone(), path]);
    }
    for file in &mounts.hidden_files {
        if covered(file, &mounts.hidden_dirs) {
            continue;
        }
        args.extend([
            "--ro-bind".to_owned(),
            "/dev/null".to_owned(),
            path_arg(file)?,
        ]);
    }
    let mut done: Vec<&PathBuf> = Vec::new();
    for dir in &mounts.hidden_dirs {
        if covered(dir, &mounts.hidden_dirs) || done.contains(&dir) {
            continue;
        }
        done.push(dir);
        let dir = path_arg(dir)?;
        args.extend([
            "--tmpfs".to_owned(),
            dir.clone(),
            "--remount-ro".to_owned(),
            dir,
        ]);
    }
    if !mounts.view.is_whole() {
        // The last one: the mount points above are made in it.
        args.extend(["--remount-ro", "/"].map(str::to_owned));
    }
    args.push("--".to_owned());
    args.extend(argv.iter().cloned());
    Ok(args)
}

/// The links and the empty directories of the root.
fn push_root(view: &View, args: &mut Vec<String>) -> Result<(), SandboxError> {
    for (target, link) in &view.links {
        // The target may be relative; it is only written into the link.
        let target = target
            .to_str()
            .ok_or_else(|| SandboxError::UnsafePath(target.clone()))?;
        args.extend(["--symlink".to_owned(), target.to_owned(), path_arg(link)?]);
    }
    for dir in &view.dirs {
        args.extend(["--dir".to_owned(), path_arg(dir)?]);
    }
    Ok(())
}

/// The binds of the view, the write roots, the rename guards and the private temp directories.
fn push_binds(mounts: &BwrapMounts, args: &mut Vec<String>) -> Result<(), SandboxError> {
    let shown = mounts.view.shown.iter().map(|p| ("--ro-bind", p, p));
    let writable = mounts.write_roots.iter().chain(&mounts.guards);
    let private = mounts.private_tmp.iter();
    // (flag, source, destination).
    let mut binds: Vec<(&str, &PathBuf, &PathBuf)> = shown
        .chain(writable.map(|p| ("--bind", p, p)))
        .chain(private.map(|(src, dest)| ("--bind", src, dest)))
        .collect();
    // Parents first: a later bind of a parent would cover the child's (bwrap binds recursively
    // from the host's tree, without the mounts made before).
    binds.sort_by_key(|(_, _, dest)| dest.components().count());
    for (flag, src, dest) in binds {
        args.extend([flag.to_owned(), path_arg(src)?, path_arg(dest)?]);
    }
    Ok(())
}
