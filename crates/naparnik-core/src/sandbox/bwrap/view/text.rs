//! What the user reads about the view of a command.

use std::path::Path;

/// A warning about an entry of `[sandbox] readable`: one of the reasons below.
pub(in crate::sandbox) fn readable_entry(path: &Path, why: &str) -> String {
    format!("[sandbox] readable, {}: {why}", path.display())
}
pub(in crate::sandbox) const READABLE_WIDE: &str = "командам снова видно всё, что там \
     есть, кроме закрытых каталогов; файлы с секретными именами (.env, *.key) скрываются только в проекте";
pub(in crate::sandbox) const READABLE_MISSING: &str = "такого пути нет, командам он не открыт";
pub(in crate::sandbox) const READABLE_LINKED: &str = "путь идёт через ссылку в каталоге, куда команды могут \
     писать, и не открыт: команда могла бы её подменить; укажите путь, на который ведёт ссылка";
pub(in crate::sandbox) const READABLE_CLOSED: &str =
    "это место закрыто от команд всегда, настройка его не открывает";
pub(in crate::sandbox) const READABLE_LEADS_WIDE: &str = "путь ведёт в корень или в \
     домашний каталог и не открыт; если это нужно, напишите \"/\" или \"~\" прямо";
pub(in crate::sandbox) const READABLE_PRIVATE: &str =
    "у команд свои /tmp и /var/tmp, каталоги системы они не видят";
/// A directory of `PATH` or of the user's skills that commands do not see: more than `limit` entries.
pub(in crate::sandbox) fn too_big(dir: &Path, limit: usize) -> String {
    format!(
        "каталог {} командам не виден: в нём больше {limit} файлов, и секретные имена среди них \
         перед каждой командой не найти. Открыть его: readable в разделе [sandbox] своих настроек",
        dir.display()
    )
}
/// Before the list of the places commands see.
pub(in crate::sandbox) const VISIBLE: &str = "Команды видят только";
pub(in crate::sandbox) const VISIBLE_ALL: &str =
    "Команды видят всю файловую систему, кроме закрытых каталогов и секретов проекта";
/// A failed command (or the start of a server) named `path`, which commands do not see; `open`: what to add to the setting.
pub(in crate::sandbox) fn hidden_path(path: &str, open: &str) -> String {
    format!(
        "{path} есть на диске, но песочница его скрывает. Открыть для чтения: readable = \
         [\"{open}\"] в разделе [sandbox] своих настроек, затем перезапустить naparnik"
    )
}
/// The refusal where bwrap does not start with the narrow view (`why`: what it said).
pub(in crate::sandbox) fn view_fails(why: &str) -> String {
    format!(
        "bwrap не запускается, когда команде видна только часть файловой системы: {why}; \
         если проба не успела завершиться, перезапустите naparnik; показать всю: \
         readable = [\"/\"] в [sandbox] своих настроек, выключить песочницу: mode = \"off\""
    )
}
