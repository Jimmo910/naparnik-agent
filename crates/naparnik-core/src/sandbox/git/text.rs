//! Texts for the screen (Russian): why no command runs because of what a `.git` is.

use std::path::Path;

/// The common directory named in a worktree's `commondir` is unavailable.
pub(in crate::sandbox) fn common_dir(file: &Path, dir: &Path) -> String {
    format!(
        "не удалось открыть общий каталог Git {}. Проверьте путь в файле {} и права доступа к каталогу",
        dir.display(),
        file.display()
    )
}

/// The refusal when a `.git` under the write roots is a symlink
/// ([`crate::sandbox::SandboxError::GitSymlink`]).
pub(in crate::sandbox) fn symlink(path: &Path) -> String {
    format!(
        "{} - символическая ссылка. Замените её файлом .git с одной строкой \
         \"gitdir: <каталог репозитория>\"",
        path.display()
    )
}

/// The refusal when a `.git` file or a `commondir` cannot be read
/// ([`crate::sandbox::SandboxError::GitPathFile`]).
pub(in crate::sandbox) fn path_file(path: &Path) -> String {
    format!(
        "песочница не может узнать, какой каталог git защищать: {} - ссылка или не файл, либо он \
         больше 256 КиБ или закрыт для чтения; замените его обычным файлом с одной строкой, как \
         его пишет git, или выключите песочницу",
        path.display()
    )
}
