//! What the user reads where the words of the command-line library stood.

use clap::error::ErrorKind;

pub const HELP_FLAG: &str = "Показать справку";
pub const VERSION_FLAG: &str = "Показать версию";
pub const HELP_COMMAND: &str = "Показать эту справку или справку указанной команды";
/// Heads the usage lines. As wide as "Usage:": clap indents the second line by that width.
pub const USAGE: &str = "Вызов:";
pub const EXEC_USAGE: &str =
    "naparnik exec [ПАРАМЕТРЫ] <ЗАДАЧА>\n       naparnik exec [ПАРАМЕТРЫ] --attach <ФАЙЛ> [ЗАДАЧА]";
pub const COMMANDS: &str = "Команды";
pub const ARGUMENTS: &str = "Аргументы";
pub const OPTIONS: &str = "Параметры";
pub const VALUE_COMMAND: &str = "КОМАНДА";

/// The line above clap's message; `None`: what it prints is not an error.
pub fn usage_error(kind: ErrorKind) -> Option<&'static str> {
    let line = match kind {
        ErrorKind::DisplayHelp
        | ErrorKind::DisplayVersion
        | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => return None,
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => {
            "Ошибка в командной строке: неверное или пропущенное значение"
        }
        ErrorKind::UnknownArgument => "Ошибка в командной строке: неизвестный параметр",
        ErrorKind::InvalidSubcommand => "Ошибка в командной строке: неизвестная команда",
        ErrorKind::MissingRequiredArgument => {
            "Ошибка в командной строке: не задан обязательный аргумент"
        }
        ErrorKind::MissingSubcommand => "Ошибка в командной строке: не указана команда",
        ErrorKind::ArgumentConflict => "Ошибка в командной строке: так параметры задать нельзя",
        _ => "Ошибка в командной строке",
    };
    Some(line)
}
