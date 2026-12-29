//! User-facing strings of this crate (Russian): activity lines, warnings, summaries and the
//! screen form of the check block. Texts that go to the model are in `model_text.rs` (English).

// ---- Checks after edits -----------------------------------------------------------------------
// The screen form of the check block (the edit's display); the model gets the English one.

/// The separator before the output of one check in the result of `edit_file` / `write_file`.
pub(crate) fn check_header(command: &str) -> String {
    format!("\n\n--- проверка после правки: {command} ---\n")
}

/// The activity line while a check runs.
pub(crate) fn check_started(command: &str) -> String {
    format!("проверка: {command}\n")
}

/// The activity line when a check has ended.
pub(crate) fn check_finished(head: &str) -> String {
    format!("проверка: {head}\n")
}

pub(crate) const CHECK_SPAWN_FAILED: &str = "exit code: нет - не удалось запустить проверку";

pub(crate) fn command_marker() -> String {
    let message = "Напарник не смог поставить или проверить метку процесса. \
        Дочерним командам нельзя загружать вложения. Напарник распознаёт их по метке в окружении. \
        Если вы не прикрепляете файлы, ничего делать не нужно. \
        Если прикрепляете, включите песочницу и проверяйте запросы на запуск команд.";
    #[cfg(target_os = "macos")]
    {
        let uid = rustix::process::geteuid().as_raw();
        format!(
            "{message} Для работы с вложениями также проверьте, что каталог /private/var/tmp/naparnik-{uid} \
             принадлежит вам и права на него есть только у вас (0700)."
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        message.to_owned()
    }
}

/// First line when a check's timeout fired.
pub(crate) fn check_timed_out_line(secs: u64) -> String {
    format!(
        "exit code: нет - проверка не завершилась за {secs} с и прервана по таймауту, \
         процессы остановлены; вывод до прерывания:"
    )
}

/// Why the sandbox does not work here: its probe did not end.
pub(crate) fn probe_timed_out(secs: u64) -> String {
    format!("проба не завершилась за {secs} с")
}

/// Interrupted before the sandbox was ready for the command.
pub(crate) const SANDBOX_CUT_SHORT: &str =
    "команда не запущена: её прервали, пока готовилась песочница";

/// The sandbox panicked while it prepared a command.
pub(crate) const SANDBOX_BROKE: &str =
    "команда не запущена: при подготовке песочницы произошла внутренняя ошибка naparnik";

pub(crate) const CHECK_CANCELLED_LINE: &str =
    "exit code: нет - проверка прервана пользователем, процессы остановлены";

/// The one warning per session about project checks that do not run.
pub(crate) const CHECKS_UNTRUSTED: &str = "проверки после правок из файла проекта \
     не запускаются без доверия к проекту (/trust или --trust-project)";

pub(crate) const CHECKS_TRUST_CHANGED: &str = "проверки после правок из файла проекта \
     не запускаются, файл настроек проекта изменился. Подтвердите доверие заново (/trust или \
     --trust-project)";

pub(crate) const CHECK_BAD_GLOB: &str = "неверный шаблон glob в [[checks]]";

// ---- Hooks --------------------------------------------------------------------------------------

/// The one warning per session about project hooks that do not run.
pub(crate) const HOOKS_UNTRUSTED: &str = "хуки из файла проекта не запускаются без доверия к \
     проекту (/trust или --trust-project)";
pub(crate) const HOOKS_TRUST_CHANGED: &str = "хуки из файла проекта не запускаются, файл настроек \
     проекта изменился. Подтвердите доверие заново (/trust или --trust-project)";

pub(crate) fn hook_file_changed(command: &str, file: &str) -> String {
    format!(
        "хук \"{command}\" не запускается: файл {file} изменился после ответа о доверии. \
         Проверьте его и подтвердите доверие заново (/trust)"
    )
}

pub(crate) fn hook_failed(command: &str, why: &str) -> String {
    format!("хук \"{command}\": {why}")
}

pub(crate) fn hook_output_too_long(command: &str, limit: usize) -> String {
    format!("хук \"{command}\" вывел больше {limit} байт. Напарник не передал ответ модели")
}

pub(crate) const HOOK_NO_REASON: &str = "причина не названа";
pub(crate) const HOOK_NOT_STARTED: &str = "не удалось запустить";
pub(crate) const HOOK_CANCELLED: &str = "прерван";

pub(crate) fn hook_timed_out(secs: u64) -> String {
    format!("не завершился за {secs} с и остановлен")
}

pub(crate) fn hook_exited(status: &str, errors: &str) -> String {
    if errors.is_empty() {
        format!("завершился с ошибкой ({status})")
    } else {
        format!("завершился с ошибкой ({status}): {errors}")
    }
}

// ---- File tools ---------------------------------------------------------------------------------
// The screen form of "not found"; the model gets the English one.

pub(crate) fn not_found(path: &str) -> String {
    format!("файла нет: {path}")
}

pub(crate) fn dir_not_found(path: &str) -> String {
    format!("каталога нет: {path}")
}

// The screen form of a refusal to read a PDF.

pub(crate) fn pdf_damaged(path: &str) -> String {
    format!("PDF повреждён, прочитать его нельзя: {path}")
}

pub(crate) fn pdf_encrypted(path: &str) -> String {
    format!("PDF защищён паролем, прочитать его нельзя: {path}")
}

/// The pages `from` to `to` of `total` were looked at.
pub(crate) fn pdf_no_text(path: &str, from: usize, to: usize, total: usize) -> String {
    let pages = if from == to {
        format!("на странице {from}")
    } else {
        format!("на страницах {from}-{to}")
    };
    format!("{pages} из {total} нет текста (похоже на скан), картинки не распознаются: {path}")
}

pub(crate) const CHILDREN_RUNNING: &str = "Время ожидания истекло. Оболочка завершилась, \
    запущенные ею программы ещё работают. При выходе из Напарника они остановятся.";

// ---- Background commands ------------------------------------------------------------------------

pub(crate) const ATTACHMENT_COMMAND: &str =
    "Команда может запустить Напарник или затрагивает настройки вложений. Проверьте её.";

/// In the question about a command.
pub(crate) const RUNS_IN_BACKGROUND: &str =
    "Останется работать в фоне, пока её не остановят (/ps stop)";

pub(crate) fn started_in_background(id: u32) -> String {
    format!("работает в фоне, номер {id} (/ps)")
}

pub(crate) fn moved_to_background(id: u32) -> String {
    format!("переведена в фон, номер {id} (/ps)")
}

// ---- Summaries of calls -------------------------------------------------------------------------

/// The summary line of a `loop_next` call.
pub(crate) fn loop_next_summary(seconds: u64, reason: &str) -> String {
    format!("через {seconds} с: {reason}")
}

/// The summary line of a `goal_check` call.
pub(crate) fn goal_check_summary(met: Option<bool>, reason: &str) -> String {
    let met = match met {
        Some(true) => "выполнено",
        Some(false) => "не выполнено",
        None => "нет ответа",
    };
    format!("{met}: {reason}")
}

/// The summary line of an `update_plan` call.
pub(crate) fn plan_summary(steps: usize) -> String {
    format!("план: шагов {steps}")
}
