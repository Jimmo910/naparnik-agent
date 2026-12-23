//! Screen texts of the repository watch (Russian; the model's are in `model_text.rs`).

use std::path::PathBuf;

use super::RepoEvent;

/// Findings shown at most; the rest are counted.
const SHOWN: usize = 5;

/// `findings` as one line: the first [`SHOWN`], then how many more.
fn findings(findings: &[String]) -> String {
    let mut out = findings
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    if findings.len() > SHOWN {
        out.push_str(&format!("; и ещё {}", findings.len() - SHOWN));
    }
    out
}

fn renames(renamed: &[(PathBuf, PathBuf)]) -> String {
    renamed
        .iter()
        .map(|(old, new)| format!("{} -> {}", old.display(), new.display()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The commands that take `renamed` back, the last one first.
fn undo(renamed: &[(PathBuf, PathBuf)]) -> String {
    renamed
        .iter()
        .rev()
        .map(|(old, new)| format!("mv \"{}\" \"{}\"", new.display(), old.display()))
        .collect::<Vec<_>>()
        .join(" && ")
}

/// The warning on the screen for one event.
pub(super) fn event(event: &RepoEvent) -> String {
    match event {
        RepoEvent::Blocked {
            location,
            findings: found,
            renamed,
        } => format!(
            "ВНИМАНИЕ: команда в песочнице сделала репозиторий git {}, настройки которого \
             запускают программы ({}). Чтобы git вне песочницы (ваш, редактора, строки \
             приглашения оболочки) их не выполнил, naparnik переименовал: {}. Проверьте эти \
             настройки, прежде чем возвращать прежние имена. Если во время команды вы сами \
             работали в проекте (git clone, git submodule update), это мог быть ваш \
             репозиторий: тогда после проверки верните ему имя (mv <новое имя> <прежнее>).",
            location.display(),
            findings(found),
            renames(renamed)
        ),
        RepoEvent::MovedBlocked {
            location,
            findings: found,
            renamed,
        } => format!(
            "ВНИМАНИЕ: команда в песочнице перенесла ваш репозиторий git в {} и добавила в него \
             настройки, которые запускают программы. Теперь в нём: {}. Чтобы git вне песочницы их не \
             выполнил, naparnik переименовал: {}. Проверьте настройки и верните репозиторию прежние \
             имена: {}",
            location.display(),
            findings(found),
            renames(renamed),
            undo(renamed)
        ),
        RepoEvent::BlockFailed {
            location,
            findings: found,
            renamed,
            error,
        } => {
            let done = if renamed.is_empty() {
                String::new()
            } else {
                format!(" Уже переименовано: {}.", renames(renamed))
            };
            format!(
                "ВНИМАНИЕ: команда в песочнице сделала репозиторий git {}, настройки которого \
                 запускают программы ({}); обезвредить его не удалось ({error}): возможно, каталог \
                 в это время меняла другая команда.{done} Не запускайте git в этом каталоге и в \
                 каталогах под ним, пока не проверите или не удалите этот репозиторий.",
                location.display(),
                findings(found)
            )
        }
        RepoEvent::Undone { location, renamed } => format!(
            "ВНИМАНИЕ: команда в песочнице добавила в репозиторий git {} файлы, которые подменяют \
             его настройки и хуки или запускают программы. Чтобы git вне песочницы их не прочитал, \
             naparnik переименовал: {}. Если файл добавили вы сами, пока шла команда, проверьте его \
             и верните ему имя.",
            location.display(),
            renames(renamed)
        ),
        RepoEvent::Changed {
            location,
            findings: found,
        } => format!(
            "ВНИМАНИЕ: команда в песочнице изменила репозиторий git {}: появились настройки, \
             которые запускают программы ({}). Не запускайте git в этом каталоге, пока не \
             проверите их: git выполнит эти программы вне песочницы.",
            location.display(),
            findings(found)
        ),
        RepoEvent::Doubtful {
            location,
            findings: found,
        } => format!(
            "ВНИМАНИЕ: пока работала фоновая команда или сервер MCP в песочнице, появился или \
             изменился репозиторий git {}, настройки которого запускают программы ({}). Возможно, \
             это сделали они. naparnik ничего не переименовал. Если это не ваш репозиторий, не \
             запускайте в нём git, пока не проверите эти настройки: git выполнит программы вне \
             песочницы.",
            location.display(),
            findings(found)
        ),
        RepoEvent::Incomplete { limit } => format!(
            "ВНИМАНИЕ: команда могла создать репозиторий git с настройками, которые запускают \
             программы, а проверить это не удалось: в проекте и каталогах [sandbox] writable \
             больше {limit} записей, ничего не проверено и не переименовано. Не запускайте git \
             в каталогах, которые могла изменить команда, пока не проверите в них .git, HEAD, \
             config и hooks."
        ),
    }
}
