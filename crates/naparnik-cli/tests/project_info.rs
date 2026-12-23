//! CLI regression tests for the local marker-only inspection.

use std::fs;
use std::path::Path;
use std::process::Command;

fn assert_result(root: &Path, expected: &str) -> anyhow::Result<()> {
    let run = Command::new(env!("CARGO_BIN_EXE_naparnik"))
        .arg("project-info")
        .env_remove("NAPARNIK_API_KEY")
        .env("NAPARNIK_BASE_URL", "not-a-url")
        .env("NAPARNIK_CONFIG_DIR", root.join("no-config"))
        .env("NAPARNIK_DATA_DIR", root.join("no-data"))
        .current_dir(root)
        .output()?;
    assert!(run.status.success(), "{:?}", run.stderr);
    assert_eq!(String::from_utf8(run.stdout)?.trim_end(), expected);
    assert!(run.stderr.is_empty());
    assert!(!root.join("no-config").exists());
    assert!(!root.join("no-data").exists());
    Ok(())
}

#[test]
fn distinguishes_ordinary_dump_edt_and_mixed_directories() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("nested"))?;
    fs::write(root.join("nested/Configuration.xml"), "")?;
    assert_result(
        root,
        "1С: признаки выгрузки Конфигуратора или проекта EDT не найдены",
    )?;

    // Contents are deliberately not metadata XML: this command does not parse them.
    fs::write(root.join("Configuration.xml"), "synthetic marker")?;
    assert_result(root, "1С: найдены признаки выгрузки Конфигуратора")?;

    fs::create_dir_all(root.join("src/Configuration"))?;
    fs::write(root.join("src/Configuration/Configuration.mdo"), "")?;
    assert_result(root, "1С: найдены признаки выгрузки Конфигуратора")?;

    fs::write(root.join(".project"), "")?;
    assert_result(
        root,
        "1С: найдены признаки и выгрузки Конфигуратора, и проекта EDT",
    )?;

    fs::remove_file(root.join("Configuration.xml"))?;
    assert_result(root, "1С: найдены признаки проекта EDT")?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn ignores_symlink_markers_and_symlink_directories() -> anyhow::Result<()> {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(outside.path().join("Configuration.xml"), "")?;
    fs::create_dir(outside.path().join("Configuration"))?;
    fs::write(outside.path().join("Configuration/Configuration.mdo"), "")?;
    symlink(
        outside.path().join("Configuration.xml"),
        root.join("Configuration.xml"),
    )?;
    symlink(outside.path(), root.join("src"))?;
    fs::write(root.join(".project"), "")?;
    assert_result(
        root,
        "1С: признаки выгрузки Конфигуратора или проекта EDT не найдены",
    )?;
    Ok(())
}
