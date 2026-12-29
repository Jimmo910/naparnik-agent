use naparnik_api::AttachmentStatus;

pub(crate) const CHILD_COMMAND: &str = "В дочерней команде Напарника нельзя загружать вложения или давать согласие на загрузку. \
    Терминал редактора или tmux тоже может унаследовать метку NAPARNIK_CHILD_COMMAND. \
    Откройте новый терминал из меню системы. Если работаете через SSH или tmux, начните новый сеанс. \
    Запустите Напарник в новом сеансе или терминале.";
pub(crate) const COMMAND: &str =
    "Согласие на загрузку вложений для этого ключа API и адреса сервиса";
pub(crate) const CONSENT: &str = "Разрешить загрузку вложений для этого ключа API";
pub(crate) const FORGET: &str = "Отозвать согласие на загрузку вложений";
pub(crate) const STATUS: &str = "Проверить, сохранено ли согласие на загрузку вложений";
pub(crate) const ATTACH: &str = "Прикрепить файл к задаче. Повторите для каждого файла (до 10)";
pub(crate) const GRANTED: &str = "Согласие сохранено для этого ключа API и адреса сервиса.";
pub(crate) const NOT_GRANTED: &str = "Согласие не сохранено для этого ключа API и адреса сервиса.";
pub(crate) const UPLOAD_UNAVAILABLE: &str = "Загрузка сейчас невозможна.";
pub(crate) const UNCHANGED: &str = "Отмена. Согласие не изменилось.";
pub(crate) const EXEC_CONSENT: &str = "Ничего не отправлено. Чтобы разрешить загрузку, выполните в терминале naparnik attachments consent.";
pub(crate) const EXEC_OUTSIDE: &str =
    "Файл вне проекта. Для отправки нужно отдельное разрешение. Воспользуйтесь /attach в диалоге.";
pub(crate) const EXEC_ASK: &str =
    "Для чтения файла нужно разрешение. Воспользуйтесь /attach в диалоге.";

pub(crate) fn buffered(summary: &str, count: usize) -> String {
    format!(
        "{summary}\nПрограмма пропустила следующие строки ввода ({count}). Отправить этот вопрос с файлами?"
    )
}

pub(crate) const NO_FILES: &str = "Вложений нет.";
pub(crate) const NEXT: &str = "К следующему вопросу";
pub(crate) const KNOWN: &str = "Загрузки этой сессии";
pub(crate) const LIMITS: &str =
    "Здесь нельзя посмотреть все файлы ключа API или удалить их с сервиса.";
pub(crate) const FORGOTTEN: &str =
    "Согласие отозвано. Перед следующей загрузкой программа спросит снова.";
pub(crate) const CANCELLED: &str = "Загрузка отменена. Файлы остались в черновике.";
pub(crate) const UPLOAD_CANCELLED: &str = "Загрузка отменена.";
pub(crate) const DETACH: &str =
    "Укажите номер вложения в /detach N или уберите все командой /detach all.";
pub(crate) const LIST: &str = "Введите /attachments или /attachments forget.";
pub(crate) const BAD_PATH: &str = "Укажите путь к одному файлу на этом компьютере.";
pub(crate) const FAILED: &str = "Не удалось проверить вложения. Попробуйте ещё раз.";
pub(crate) const REMOTE: &str =
    "В удалённом терминале буфер обмена недоступен. Сохраните картинку в файл и выполните /attach.";
pub(crate) const TERMINAL: &str = "Подтвердить выбор можно только в терминале.";

pub(crate) const CLIPBOARD: &str = "Прикрепить картинку из буфера обмена?";

pub(crate) fn confirm(question: &str, code: &str) -> String {
    format!("{question}\nРазрешить — наберите {code}. Отмена — Enter > ")
}

pub(crate) const SEND_PATH: &str = "/text";
pub(crate) const PATH_ANSWER_RETRY: &str =
    "Ответ не принят. Чтобы указать другой путь, нажмите Enter и введите путь заново.";

pub(crate) fn path_choice(question: &str, code: Option<&str>) -> String {
    let select = match code {
        Some(code) => format!("Чтобы прикрепить файл, наберите {code}."),
        None => "После отмены можно выбрать файл через /attach.".to_owned(),
    };
    format!(
        "{question}\n{select}\n\
         Отправить путь как текст без вложений — {SEND_PATH}.\nОтмена — Enter > "
    )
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
