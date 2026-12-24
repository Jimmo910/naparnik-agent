//! Texts of the `.workmate` support shown to the user (Russian). Texts for the model are in
//! `model_text.rs`.

use std::path::Path;

use crate::display::sanitize;

pub(super) const LEVEL_USER: &str = "пользователь";
pub(super) const LEVEL_WORKSPACE: &str = "рабочая область";
pub(super) const LEVEL_PROJECT: &str = "проект";

pub(super) const PROBLEM_IO: &str = "не удалось прочитать";
pub(super) const PROBLEM_TOO_BIG: &str = "файл больше";
pub(super) const BYTES: &str = "байт";
pub(super) const PROBLEM_NOT_UTF8: &str = "файл не в кодировке UTF-8";
pub(super) const PROBLEM_EMPTY: &str = "пустой файл";
pub(super) const PROBLEM_BAD_NAME: &str =
    "имя нельзя набрать как команду (пробел, косая черта, управляющий или невидимый символ)";
pub(super) const PROBLEM_NO_COLON: &str = "строка заголовка (между ---) без двоеточия";
pub(super) const PROBLEM_UNCLOSED: &str = "заголовок не закрыт строкой ---";
pub(super) const PROBLEM_TOOL_NAME: &str = "нет поля name";
pub(super) const PROBLEM_OUTSIDE: &str = "ссылка ведёт за пределы проекта";
pub(super) const PROBLEM_SECRET: &str = "файл с секретами";

pub(super) const PROBLEM_AGENT_RESERVED: &str =
    "имена ask, run и free заняты словами команды /agents";
pub(super) const PROBLEM_NO_DESCRIPTION: &str = "в заголовке агента нет description";
pub(super) const PROBLEM_NO_SKILL_DESCRIPTION: &str = "в заголовке нет description";
pub(super) const PROBLEM_NO_INSTRUCTIONS: &str = "после заголовка нет указаний агенту";

pub(super) fn agent_too_long(max: usize) -> String {
    format!("указания агенту длиннее {max} символов")
}

pub(super) fn agent_role_unknown(role: &str) -> String {
    format!(
        "нет роли \"{}\" (есть research, run и code)",
        sanitize(role)
    )
}

pub(super) fn agent_without_tools(role: &str) -> String {
    format!("в tools нет ни одного инструмента роли {role}")
}

/// Entries of `tools` the role of the agent lacks.
pub(super) fn agent_tools_refused(path: &Path, role: &str, refused: &[String]) -> String {
    format!(
        ".workmate: {}: у роли {role} нет инструментов {} - агент их не получит",
        path_text(path),
        sanitize(&refused.join(", "))
    )
}

pub(super) fn agents_untrusted(dir: &Path) -> String {
    format!(
        ".workmate: {}: агенты проекта не действуют, проект не доверенный (/trust)",
        path_text(dir)
    )
}

/// The `skills` directory of a project that is not trusted.
pub(super) fn open_skills_untrusted(dir: &Path) -> String {
    format!(
        "навыки: {}: не загружены, проект не доверенный (/trust)",
        path_text(dir)
    )
}

/// A skipped open skill, or a whole directory of them.
pub(super) fn open_skill_problem(path: &Path, what: &str) -> String {
    format!("навыки: {}: {what} - пропущен", path_text(path))
}

pub(super) fn name_from_header(path: &Path, id: &str) -> String {
    format!(
        "навыки: {}: имя в заголовке не совпадает с каталогом, вызывается как /{}",
        path_text(path),
        sanitize(id)
    )
}

pub(super) fn name_from_dir(path: &Path, id: &str) -> String {
    format!(
        "навыки: {}: имя в заголовке не годится для команды, вызывается как /{}",
        path_text(path),
        sanitize(id)
    )
}

/// `names`: `/name` of the user's skills that lost to skills of the project.
pub(super) fn user_skills_taken(names: &[String]) -> String {
    format!(
        "навыки: вместо ваших действуют навыки проекта с теми же именами: {}",
        names.join(", ")
    )
}

fn path_text(path: &Path) -> String {
    sanitize(&path.display().to_string()).into_owned()
}

/// A skipped file or directory.
pub(super) fn problem(path: &Path, what: &str) -> String {
    format!(".workmate: {}: {what} - пропущен", path_text(path))
}

pub(super) fn unknown(name: &str) -> String {
    format!("нет команды или навыка .workmate /{}", sanitize(name))
}

pub(super) fn missing_variables(skill: &str, names: &[String]) -> String {
    let list: Vec<String> = names.iter().map(|n| format!("${{{n}}}")).collect();
    let example: Vec<String> = names.iter().map(|n| format!("{n}=...")).collect();
    format!(
        "навык {skill} не отправлен: нет значений для {}. Передайте их параметрами: /{skill} {} -- текст",
        list.join(", "),
        example.join(";")
    )
}

pub(super) fn bad_params(skill: &str, piece: &str) -> String {
    format!(
        "навык {skill} не отправлен: \"{}\" перед -- не ключ=значение. Параметры: /{skill} ключ=значение;... -- текст",
        sanitize(piece)
    )
}

pub(super) fn skill_names_unavailable(id: &str, path: &Path, names: &[&str]) -> String {
    format!(
        ".workmate: навык {id} ({}) упоминает инструменты, которых нет в naparnik: {}",
        path_text(path),
        names.join(", ")
    )
}

pub(super) fn tool_not_run(skill: &str, tool: &str) -> String {
    format!(
        "навык {skill}: !tool {} не выполнен - нет такого инструмента в naparnik или он не только читает",
        sanitize(tool)
    )
}

pub(super) fn tool_untrusted(skill: &str, tool: &str) -> String {
    format!(
        "навык {skill}: !tool {} не выполнен - навык из .workmate проекта, а проект не доверенный",
        sanitize(tool)
    )
}

/// A `!tool` call the permission policy did not allow without a question.
pub(super) fn tool_refused(tool: &str) -> String {
    format!(
        "!tool: инструмент {tool} не выполнен - политика разрешений не позволяет его без вопроса"
    )
}

// ---- `/status`, `doctor`, `/help` (`status.rs`), `/agents`.
pub(super) const RULES: &str = "Правила";
pub(super) const RULES_NONE: &str = "файлов нет";
pub(super) const CHARS: &str = "симв.";
pub(super) const KIND_AGENTS: &str = "AGENTS.md";
pub(super) const KIND_WORKMATE: &str = "WORKMATE.md";
pub(super) const DISABLED: &str = "выключено настройкой [workmate] enabled = false";
pub(super) const NOT_GIVEN: &str = "не задана";
pub(super) const ABSENT: &str = "нет";
pub(super) const COMMANDS: &str = "Команды .workmate:";
pub(super) const SKILLS: &str = "Навыки .workmate:";
/// Before the list of agents in `/agents` and `/help`.
pub(super) const AGENTS: &str = "Агенты .workmate (запуск: /agents run <имя> <задача>):";
pub(super) const AGENTS_ROW: &str = "Агенты .workmate:";
pub(super) const SHADOWED_BY_BUILTIN: &str = "не вызывается: так называется встроенная команда";
pub(super) const SHADOWED_BY_COMMAND: &str = "не вызывается: так называется команда .workmate";
/// The skills of `.agents/skills` and `.claude/skills`.
pub(super) const OPEN_SKILLS: &str = "Навыки Agent Skills:";
pub(super) const OPEN_SKILLS_USAGE: &str = "/имя текст";
pub(super) const SERVER_PROMPTS: &str = "Запросы серверов MCP:";

pub(super) fn shadowed_by_skill(path: &Path) -> String {
    format!(
        "не вызывается: важнее навык с тем же именем {}",
        path_text(path)
    )
}

pub(super) const SKILL_PARAMS: &str = "навык; параметры: /имя ключ=значение;... -- текст";
