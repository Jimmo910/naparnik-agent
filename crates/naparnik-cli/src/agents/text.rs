//! Screen texts of the agents (Russian).

use std::path::Path;

use naparnik_core::permissions::shown_root;
use naparnik_tools::worktree::{Error, Litter};

use super::list;
use super::runner::{Ran, Timeout};
use super::store::{Project, Record};
use crate::copy::text::{Argument, directory_argument, no_worktree};

pub(super) const WAITING: &str = "ждёт: одновременно работают не больше трёх агентов";
pub(super) const STARTED: &str = "запущен";
pub(super) const REJECTED: &str = "отклонено";
pub(super) const WARNING: &str = "предупреждение";

pub(super) const DONE: &str = "готово";
pub(super) const FINISHING: &str = "заканчивает и отдаёт найденное";
pub(super) const EARLY: &str = "закончен раньше по вашей просьбе";
pub(super) const NOT_STARTED: &str = "не запущен: вы попросили агентов закончить";
pub(super) const STOPPED: &str = "остановлен";
pub(super) const LIMIT: &str =
    "остановлен по лимиту раундов, вызовов серверных инструментов или расхода ключа";

pub(super) const BAD_ARGUMENTS: &str = "неверные аргументы: нужны название, задача и роль агента";

pub(super) fn unknown_agent(name: &str) -> String {
    format!("нет агента {name}")
}

pub(super) const DELETE_TIMEOUT: &str = "сервер не ответил вовремя";

pub(super) const FAILURE: &str = "сбой";

pub(super) fn no_final_answer(early: bool, has_message: bool) -> String {
    let mut note = if early {
        format!("{EARLY} без итогового ответа")
    } else {
        "закончил работу без итогового ответа".to_owned()
    };
    if has_message {
        note.push_str(". В отчёте последнее непустое сообщение");
    }
    note
}

pub(super) fn early(timeout: Option<Timeout>) -> String {
    let detail = match timeout {
        None => return EARLY.to_owned(),
        Some(Timeout::Previous) => {
            "Заключительный ответ не пришёл за 90 секунд. В отчёте — последнее полученное сообщение"
        }
        Some(Timeout::Cut) => {
            "За 90 секунд пришла только часть заключительного ответа. В отчёте — последнее полученное сообщение (ответ оборван)"
        }
        Some(Timeout::Empty) => {
            "Заключительный ответ не пришёл за 90 секунд. У агента нет сообщений с текстом"
        }
    };
    format!("{EARLY}. {detail}")
}

pub(super) fn failed(why: &str) -> String {
    format!("{FAILURE}: {why}")
}

/// Added to the outcome when the answer has references.
pub(super) fn references(verified: usize, missing: usize, listed: &[String]) -> String {
    let mut line = format!(", ссылок подтверждено: {verified}");
    if missing > 0 {
        line.push_str(&format!(
            ", не подтверждено: {missing} ({})",
            listed.join(", ")
        ));
    }
    line
}

/// The reason of an agent's question: whose question it is, about which tool, and why.
pub(super) fn question_reason(
    title: &str,
    tool: Option<&str>,
    cwd: Option<&Path>,
    reason: Option<&str>,
) -> String {
    let mut line = format!("агент \"{title}\"");
    if let Some(tool) = tool {
        line.push_str(&format!(", {tool}"));
    }
    if let Some(dir) = cwd {
        line.push_str(&format!(", каталог команды \"{}\"", shown_root(dir)));
    }
    if let Some(reason) = reason {
        line.push_str(&format!(": {reason}"));
    }
    line
}

pub(super) fn creation_pending(title: &str) -> String {
    format!("Сервер не ответил вовремя. Диалог агента \"{title}\" мог остаться на сервере.")
}

pub(super) fn not_deleted(title: &str, why: &str) -> String {
    format!("разговор агента \"{title}\" не удалён на сервере: {why}")
}

/// Why a code agent has no copy of the project.
pub(super) fn no_copy(error: &Error) -> String {
    let why = no_worktree(error);
    format!("агенту с ролью code нужна копия проекта через git: {why}")
}

fn project_location(project: &Project) -> String {
    match project {
        Project::Available(path) => format!("Каталог проекта — \"{}\".", path.display()),
        Project::Unavailable(path) => format!("Каталог проекта \"{}\" недоступен.", path.display()),
        Project::Unknown => "Путь к проекту неизвестен.".to_owned(),
    }
}

pub(super) fn copy_left(copy: &Path, error: &Error, project: &Project) -> String {
    let location = project_location(project);
    if let Error::Registration(why) = error {
        let Argument { word, note } = directory_argument(&copy.to_string_lossy());
        return format!(
            "Напарник удалил копию {}, но в git осталась запись о ней ({why}). {location} {note}\
             Если запись заблокирована, снимите блокировку командой git worktree unlock {word}. \
             Команда git worktree prune удалит устаревшие записи.",
            copy.display()
        );
    }
    let why = match error {
        Error::NotRepository => "репозиторий проекта не найден".to_owned(),
        Error::Ownership => "не удалось подтвердить, что это копия Напарника".to_owned(),
        other => no_worktree(other),
    };
    format!(
        "Не удалось удалить копию проекта {}. {location} Напарник попробует снова при следующем \
         запуске. Причина: {why}",
        copy.display()
    )
}

/// How the user removes a copy that the program keeps. Git takes `--force` twice for a locked one,
/// and refuses a copy whose project has been moved: its directory goes by hand first.
fn how_to_remove(copy: &str, project: &Project) -> String {
    let Argument { word, note } = directory_argument(copy);
    let command = format!("git worktree remove --force --force {word}");
    let steps = match project {
        Project::Available(path) => format!(
            "В каталоге проекта \"{}\" выполните команду удаления копии {command}",
            path.display()
        ),
        Project::Unavailable(_) => format!(
            "{} Удалите каталог копии \"{copy}\" вручную. Если проект перенесён, после этого \
             выполните в его новом каталоге команду, которая уберёт запись git о копии: {command}",
            project_location(project)
        ),
        Project::Unknown => format!(
            "{} Если найдёте проект, в его каталоге выполните команду удаления копии {command}",
            project_location(project)
        ),
    };
    format!("Сохраните из неё нужные файлы. {note}{steps}")
}

/// The work of the agent is saved, but the copy could not be marked for removal.
pub(super) fn not_released(copy: &Path, error: &std::io::Error, project: &Project) -> String {
    let copy = copy.display().to_string();
    format!(
        "Работа агента завершена, но Напарник не смог отметить копию {copy} для удаления ({error}) \
         и не удалит её автоматически. {}",
        how_to_remove(&copy, project)
    )
}

/// The notice about the work of an interrupted agent.
pub(super) fn partial_patch(title: &str, record: &Record) -> String {
    format!(
        "агент \"{title}\" остановлен, {}. Файлы патча — {}{}",
        patch_location(record),
        list(&record.files),
        ignored(record)
    )
}

/// Added to the outcome of a run agent.
pub(super) const NOTHING_RUN: &str = ", команд не выполнял";

pub(super) fn commands(count: usize) -> String {
    format!(", команд: {count}")
}

/// Added to the outcome of a code agent.
pub(super) const NO_CHANGES: &str = ", файлы не изменены";
pub(super) const ONLY_SUBMODULES: &str = ", изменены только подмодули, патча нет";
pub(super) const NO_COMMANDS: &str = "команд агент не выполнял, тесты не запускались";

pub(super) fn changed(count: usize, agent: &str) -> String {
    format!(", изменено файлов: {count}, патч {agent}")
}

pub(super) fn files(files: &[String]) -> String {
    format!("файлы: {}", list(files))
}

pub(super) fn patch(record: &Record) -> String {
    patch_location(record) + &ignored(record)
}

fn patch_location(record: &Record) -> String {
    let partial = if record.partial {
        "частичный "
    } else {
        ""
    };
    format!(
        "{partial}патч {} (в проект не внесён): {}",
        record.agent,
        record.patch.display()
    )
}

pub(super) fn ignored(record: &Record) -> String {
    super::work::ignored(
        &record.ignored,
        |pairs| {
            format!(
                "Патч удаляет исходные файлы. В копии остались похожие файлы, которые git игнорирует. \
                 Это могут быть результаты сборки или файлы с правками. Возможные переносы — {pairs}."
            )
        },
        |places| {
            format!("Напарнику не удалось проверить переносы в игнорируемые места ({places}).")
        },
        |paths| format!("В патч не вошли точные копии удалённых файлов ({paths})"),
        kept_copy,
    )
}

fn kept_copy(root: &Path) -> String {
    let copy = root.display().to_string();
    format!(
        "Напарник сохранил копию в {copy}. {}",
        how_to_remove(&copy, &Project::of_copy(root))
    )
}

pub(super) const PATCH_UNSAVED: &str = "патч не сохранён";

pub(super) fn patch_failed(error: &Error, copy: &Path, project: &Project) -> String {
    let why = match error {
        // The advice here is about removing the copy: a second command would only confuse.
        Error::Untrusted(_) => crate::text::GIT_OTHER_OWNER.to_owned(),
        other => no_worktree(other).replace('\n', " "),
    };
    let copy = copy.display().to_string();
    format!(
        "{PATCH_UNSAVED} ({why}). Напарник оставил копию в {copy} и не удалит её автоматически. {}",
        how_to_remove(&copy, project)
    )
}

pub(super) fn unsaved(copy: &Path, project: &Project) -> String {
    let copy = copy.display().to_string();
    format!(
        "В копии {copy} могли остаться несохранённые изменения агента. Напарник не удалит её \
         автоматически. {}",
        how_to_remove(&copy, project)
    )
}

/// Git did not get as far as the files of the patch.
pub(super) fn not_applied(error: &Error) -> String {
    format!("патч не применён: {}", no_worktree(error))
}

pub(super) fn submodules(names: &[String]) -> String {
    format!(
        "изменения подмодулей в проект не переносятся, сделайте их в самом проекте: {}",
        list(names)
    )
}

/// The warning about the work of an interrupted agent.
pub(super) fn stopped_with_submodules(title: &str, names: &[String]) -> String {
    format!("агент \"{title}\" остановлен; {}", submodules(names))
}

pub(super) fn litter(litter: &Litter) -> String {
    format!(
        "побочные файлы программ в патч не взяты, файлов: {} ({})",
        litter.files,
        list(&litter.places)
    )
}

/// The notice about the by-products of an interrupted agent.
pub(super) fn stopped_with_litter(title: &str, left_out: &Litter) -> String {
    format!("агент \"{title}\" остановлен; {}", litter(left_out))
}

pub(super) fn overlap(agent: &str, files: &[String]) -> String {
    format!("те же файлы меняет патч {agent}: {}", list(files))
}

pub(super) fn command(ran: &Ran) -> String {
    let exit = ran.exit.as_deref();
    let exit = exit.unwrap_or("нет кода возврата: отклонена, не запустилась или остановлена");
    format!("команда: {} -> {exit}", ran.command)
}

pub(super) fn more_commands(n: usize) -> String {
    format!("… ещё команд до этих: {n}")
}

pub(super) fn untracked(count: usize, files: &[String]) -> String {
    let more = if files.len() < count { ", …" } else { "" };
    format!(
        "неотслеживаемых файлов, которых не было в копии: {count} ({}{more})",
        list(files)
    )
}

pub(super) const NO_PATCH: &str = "такого патча нет";
pub(super) const ALREADY_APPLIED: &str = "этот патч уже применён";
pub(super) const CLOSING: &str = "сеанс завершается, патч не применён";
pub(super) const BUSY: &str = "дождитесь результата предыдущего патча и повторите попытку";
pub(crate) const PATCH_RUNNING: &str = "Ход прерван, но git ещё работает с патчем агента. \
     Дождитесь результата, прежде чем менять файлы.";
pub(super) const WAIT_FOR_PATCH: &str = "git ещё работает с патчем агента, дождитесь результата.";
pub(super) const DAMAGED: &str =
    "файл патча повреждён или изменился после сохранения. Напарник не менял файлы проекта.";

pub(super) fn patches_left(dir: &Path) -> String {
    format!(
        "У сеанса нет журнала. Напарник сохранил патчи агентов в каталоге {}. \
         Проверьте патчи и примените нужные командой git apply. \
         Если в каталоге нет нужных файлов, его можно удалить.",
        dir.display()
    )
}

/// The reason of the question about a patch from another project.
pub(super) fn made_elsewhere(project: &Path) -> String {
    format!("патч сделан в другом проекте: {}", shown_root(project))
}

/// Git takes another directory than the one whose files were checked as the top.
pub(super) fn other_top(project: &Path, git: &Path) -> String {
    format!(
        "патч не применён: его файлы проверены в {}, а git считает корнем этого репозитория {} \
         (проверьте core.worktree и файл .git)",
        shown_root(project),
        shown_root(git)
    )
}

pub(super) fn conflict(why: &str) -> String {
    format!("конфликт, ничего не изменено:\n{why}")
}

pub(super) fn patch_warning(agent: &str, message: &str) -> String {
    format!("Патч {agent}: {message}")
}

pub(super) fn agent_warning(agent: &str, message: &str) -> String {
    format!("{agent}: {message}")
}

pub(super) fn partly_applied(why: &str) -> String {
    format!("патч применён не полностью. Проверьте файлы.\n{why}")
}

pub(super) fn unknown_state(error: &Error, files: &str) -> String {
    let why = match error {
        Error::Timeout(_) => "Время на применение патча истекло.".to_owned(),
        other => no_worktree(other),
    };
    format!(
        "Git мог записать только часть файлов, поэтому состояние проекта неизвестно. \
         Проверьте файлы перед повторной попыткой.\n{why}\n{files}"
    )
}

/// Git has written the files of the patch and could not compare them with it.
pub(super) fn unverified(error: &Error) -> String {
    format!(
        "изменения из патча уже в проекте, но Напарник не проверил, все ли они внесены. Посмотрите файлы \
         сами. Причина: {}",
        no_worktree(error)
    )
}

pub(super) fn applied(agent: &str, files: &str) -> String {
    format!("патч {agent} применён: {files}")
}
