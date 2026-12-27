use naparnik_api::AttachmentStatus;

pub(crate) const NO_FILES: &str = "Вложений нет.";
pub(crate) const NEXT: &str = "К следующему вопросу";
pub(crate) const KNOWN: &str = "Загрузки этой сессии";
pub(crate) const LIMITS: &str =
    "Здесь нельзя посмотреть все файлы ключа API или удалить их с сервиса.";
pub(crate) const FORGOTTEN: &str =
    "Согласие отозвано. Перед следующей загрузкой программа спросит снова.";
pub(crate) const CANCELLED: &str = "Загрузка отменена. Файлы остались в черновике.";
pub(crate) const DETACH: &str =
    "Укажите номер вложения в /detach N или уберите все командой /detach all.";
pub(crate) const LIST: &str = "Введите /attachments или /attachments forget.";
pub(crate) const BAD_PATH: &str = "Укажите путь к одному файлу на этом компьютере.";
pub(crate) const FAILED: &str = "Не удалось проверить вложения. Попробуйте ещё раз.";
pub(crate) const REMOTE: &str =
    "В удалённом терминале буфер обмена недоступен. Сохраните картинку в файл и выполните /attach.";
pub(crate) const TERMINAL: &str = "Подтвердить выбор можно только в терминале.";

pub(crate) const USE_ATTACH: &str = "Чтобы прикрепить файл, укажите путь после /attach.";

pub(crate) const CLIPBOARD: &str = "Прикрепить картинку из буфера обмена?";

pub(crate) fn confirm(question: &str, code: &str, offer: bool) -> String {
    if offer {
        return format!(
            "\x1b[?2004h{question}\nПрикрепить — {code}. Оставить текстом — -{code}. Отмена — Enter > "
        );
    }
    format!("\x1b[?2004h{question}\nРазрешить — наберите {code}. Отмена — Enter > ")
}

pub(crate) fn shot(n: usize) -> String {
    format!("снимок-{n}.png")
}

pub(crate) fn status(status: &AttachmentStatus) -> &'static str {
    match status {
        AttachmentStatus::Uploaded => "загружен",
        AttachmentStatus::Processing => "в обработке",
        AttachmentStatus::Ready => "готов",
        AttachmentStatus::Failed => "ошибка обработки",
        AttachmentStatus::Unknown(_) => "состояние неизвестно",
    }
}
