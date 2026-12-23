//! The screen texts of the second layer of the Linux sandbox.

pub(super) fn landlock_active(version: u32) -> String {
    format!("Второй слой песочницы (Landlock): включён, версия {version}")
}
pub(super) const LANDLOCK_NO_KERNEL: &str = "Второй слой песочницы (Landlock): нет, ядро его не \
    поддерживает или он выключен при загрузке; команды защищает только bwrap";
pub(super) const LANDLOCK_TOO_OLD: &str = "Второй слой песочницы (Landlock): нет, нужно ядро 5.19 \
    или новее; команды защищает только bwrap";
pub(super) const LANDLOCK_NO_PROGRAM: &str = "Второй слой песочницы (Landlock): нет, программа \
    naparnik не запускается внутри песочницы; команды защищает только bwrap";
pub(super) fn landlock_timed_out(why: &str) -> String {
    format!("Второй слой песочницы (Landlock): нет, {why}; команды защищает только bwrap")
}
