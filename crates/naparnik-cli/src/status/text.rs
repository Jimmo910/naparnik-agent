//! The texts of `/status` and `/agents`.

pub(super) const VERSION: &str = "Версия";
pub(super) const MODE: &str = "Режим";
pub(super) const CONTEXT: &str = "Контекст";
pub(super) const LIMITS: &str = "Лимиты";
pub(super) const LOOPS: &str = "Циклы";
pub(super) const GOAL: &str = "Цель";
pub(super) const JOURNAL: &str = "Журнал";
pub(super) const PROJECT: &str = "Проект";
pub(super) const SANDBOX: &str = "Песочница";
pub(super) const AGENTS: &str = "Агенты";
pub(super) const ONEC: &str = "1С";
pub(super) const RULES: &str = "Правила";
pub(super) const ATTENTION: &str = "Внимание";
pub(super) const MORE: &str = "Подробнее: /status all";

pub(super) const LESS_THAN_TENTH: &str = "меньше 0,1";
pub(super) const LIMITS_FAILED: &str = "не удалось получить:";
pub(super) const JOURNAL_ON: &str = "ведётся";
pub(super) const JOURNAL_OFF: &str = "не ведётся";
pub(super) const JOURNAL_OFF_SHORT: &str = "не ведётся, продолжить этот сеанс потом будет нельзя";
pub(super) const JOURNAL_INTERRUPTED: &str =
    "запись прервана из-за ошибки. Диалог до сбоя сохранился. Его можно продолжить.";
/// Before the settings an untrusted project does not get.
pub(super) const IGNORED: &str = "его настройки не действуют:";
/// Before the directories of `/add-dir`.
pub(super) const ADDED: &str = "добавлены до конца сеанса:";
pub(super) const SANDBOX_NETWORK_ON: &str = "включена, сеть командам разрешена";
pub(super) const SANDBOX_NETWORK_OFF: &str = "включена, сеть командам запрещена";
pub(super) const SANDBOX_WRITES_ONLY: &str =
    "закрывает только запись на дисках компьютера; сеть, сетевые диски и чтение файлов открыты";
pub(super) const SANDBOX_NONE: &str = "нет, команды выполняются с вашими правами";
pub(super) const SANDBOX_REFUSES: &str = "не работает, поэтому команды не выполняются";
pub(super) const AGENTS_FREE: &str = "без вопросов; вернуть вопросы: /agents ask";
pub(super) const AGENTS_FREE_IN_SANDBOX: &str =
    "без вопросов только в песочнице; отменить: /agents ask";

/// `/agents`.
pub(crate) const AGENTS_ARE_ASKING: &str = "Агенты этого проекта спрашивают разрешение. \
     Чтобы они работали без вопросов, ответьте a на вопрос агента.";
pub(crate) const AGENTS_ARE_FREE: &str =
    "Агенты этого проекта работают без вопросов. Вернуть вопросы: /agents ask";
pub(crate) const AGENTS_NEED_SANDBOX: &str = "Агенты этого проекта спрашивают разрешение: вы \
     разрешили работу без вопросов только в песочнице, а её сейчас нет. Отменить: /agents ask";

// ---- `/status all`
pub(super) const SECTION_SESSION: &str = "Сеанс";
pub(super) const SECTION_RULES: &str = "Правила и .workmate";
pub(super) const ID: &str = "Идентификатор";
pub(super) const CONVERSATION: &str = "Диалог";
pub(super) const NO_CONVERSATION: &str = "ещё не начат (начнётся со следующим сообщением)";
pub(super) const CONTEXT_UNKNOWN: &str = "нет данных (появятся после первого хода)";
pub(super) const ROOT: &str = "Каталог";
pub(super) const COPY: &str = "Копия";

/// `copy`: the copy in words, with its branch.
pub(super) fn copy_of(copy: &str, original: &str) -> String {
    format!("{copy}, исходный каталог {original}")
}

pub(super) const ADDED_DIRS: &str = "Добавлены";
pub(super) const TRUST: &str = "Доверие";
pub(super) const NOT_APPLIED: &str = "Не действуют";
pub(super) const SUPPORT: &str = "Поддержка";
pub(super) const SEARCH: &str = "Поиск";
pub(super) const SEARCH_CUT: &str = "ограничен: просмотрены не все каталоги";
pub(super) const WORKMATE: &str = ".workmate";
pub(super) const COMMANDS: &str = "Команды";
pub(super) const SKILLS: &str = "Навыки";
pub(super) const QUESTIONS: &str = "Вопросы";
pub(super) const QUESTIONS_ASKED: &str = "задают";
pub(super) const QUESTIONS_NONE: &str = "не задают, в том числе без песочницы";
pub(super) const QUESTIONS_NONE_IN_SANDBOX: &str =
    "не задают, пока команды выполняются в песочнице";
pub(super) const QUESTIONS_NEED_SANDBOX: &str =
    "задают: без вопросов можно только в песочнице, а её сейчас нет";
pub(super) const QUESTIONS_BACK: &str = "Вернуть";
pub(super) const QUESTIONS_BACK_HOW: &str = "/agents ask";
pub(super) const SAVED: &str = "Ответ";
pub(super) const SAVED_NOT: &str = "не сохранён, действует до конца сеанса";
pub(super) fn saved_in(file: &str) -> String {
    format!("сохранён в {file}")
}

/// "1 файл", "2 файла", "5 файлов".
type Forms = [&'static str; 3];
const FILES: Forms = ["файл", "файла", "файлов"];
const CONFIGURATIONS: Forms = ["конфигурация", "конфигурации", "конфигураций"];
const EXTENSIONS: Forms = ["расширение", "расширения", "расширений"];
const PROCESSORS: Forms = [
    "внешняя обработка",
    "внешние обработки",
    "внешних обработок",
];
const REPORTS: Forms = ["внешний отчёт", "внешних отчёта", "внешних отчётов"];

fn form(n: usize, [one, few, many]: Forms) -> &'static str {
    match (n % 10, n % 100) {
        (_, 11..=14) => many,
        (1, _) => one,
        (2..=4, _) => few,
        _ => many,
    }
}

/// `AGENTS.md`, `AGENTS.md (2 файла)`.
pub(super) fn files(name: &str, n: usize) -> String {
    if n == 1 {
        name.to_owned()
    } else {
        format!("{name} ({n} {})", form(n, FILES))
    }
}

/// `3 расширения`, `конфигурация и 2 расширения`; the counts of configurations, extensions,
/// external processors and external reports.
pub(super) fn roots(counts: [usize; 4]) -> String {
    let kinds = [CONFIGURATIONS, EXTENSIONS, PROCESSORS, REPORTS];
    let mut parts: Vec<String> = counts
        .into_iter()
        .zip(kinds)
        .filter(|(n, _)| *n > 0)
        .map(|(n, forms)| match n {
            1 => forms[0].to_owned(),
            n => format!("{n} {}", form(n, forms)),
        })
        .collect();
    let last = parts.pop().unwrap_or_default();
    if parts.is_empty() {
        last
    } else {
        format!("{} и {last}", parts.join(", "))
    }
}

/// One skill names `tools` naparnik lacks.
pub(super) fn skill_lacks(skill: &str, tools: &[&str]) -> String {
    let what = if tools.len() == 1 {
        "нет инструмента"
    } else {
        "нет инструментов"
    };
    format!("навык {skill}: {what} {}", tools.join(", "))
}

/// Several do.
pub(super) fn skills_lack(skills: &[String]) -> String {
    format!("навыки {}: нет нужных инструментов", skills.join(", "))
}

/// Problems found while reading `.workmate`.
pub(super) fn workmate_problems(n: usize) -> String {
    format!(".workmate: предупреждений {n}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_said_in_russian() {
        for (counts, said) in [
            ([0, 3, 0, 0], "3 расширения"),
            ([1, 2, 0, 0], "конфигурация и 2 расширения"),
            ([1, 0, 0, 0], "конфигурация"),
            (
                [2, 1, 5, 0],
                "2 конфигурации, расширение и 5 внешних обработок",
            ),
            ([0, 11, 0, 0], "11 расширений"),
            ([0, 21, 0, 2], "21 расширение и 2 внешних отчёта"),
            ([0, 112, 0, 0], "112 расширений"),
        ] {
            assert_eq!(roots(counts), said);
        }
        assert_eq!(files("AGENTS.md", 1), "AGENTS.md");
        assert_eq!(files("AGENTS.md", 2), "AGENTS.md (2 файла)");
    }
}
