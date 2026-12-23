//! `naparnik sandbox clean [path]`: takes the entries of the Windows sandbox off the access lists
//! (`naparnik_tools::command::clean`). Elsewhere the sandbox changes no access rights.

use std::path::Path;

use crate::cli::Cli;
use crate::errors::EXIT_OK;
use crate::text;

#[cfg(not(windows))]
pub fn clean(_cli: &Cli, _path: Option<&Path>) -> anyhow::Result<u8> {
    println!("{}", text::SANDBOX_CLEAN_ONLY_WINDOWS);
    Ok(EXIT_OK)
}

#[cfg(windows)]
pub fn clean(cli: &Cli, path: Option<&Path>) -> anyhow::Result<u8> {
    use anyhow::Context as _;

    let data = crate::context::Context::load(cli)?.dirs.data;
    let done = naparnik_tools::command::clean(&data, path).with_context(|| {
        let path = path.unwrap_or(&data);
        format!("{} {}", text::SANDBOX_CLEAN_NO_PATH, path.display())
    })?;
    if done.is_empty() {
        println!("{}", text::SANDBOX_CLEAN_NOTHING);
    }
    let mut code = EXIT_OK;
    for root in &done {
        if root.missing {
            println!("{}", text::sandbox_clean_missing(&root.path));
            continue;
        }
        if let Some((path, why)) = &root.failed {
            println!("{}", text::sandbox_clean_failed(path, why, root.failures));
            code = crate::errors::EXIT_ERROR;
        } else {
            println!("{}", text::sandbox_cleaned(&root.path, root.changed));
        }
    }
    Ok(code)
}
