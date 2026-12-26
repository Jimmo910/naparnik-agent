//! What the user reads when the conversation is gone or the results are refused.

use crate::session::UnconfirmedCall;

pub(super) fn waiting(suggest_new: bool) -> String {
    let mut warning = "Сообщение не отправлено. Перед следующим сообщением Напарник снова \
        попробует отправить ответы на вызовы инструментов."
        .to_owned();
    if suggest_new {
        warning.push_str(
            " Чтобы продолжить без этих ответов, начните новый диалог (в терминале /new). \
            В терминале можно также вернуться к предыдущему сообщению командой /rewind.",
        );
    }
    warning
}

pub(super) fn unconfirmed(calls: &[UnconfirmedCall]) -> String {
    let list = calls
        .iter()
        .map(|call| format!("{} ({})", call.name, call.id))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Сервис не подтвердил результаты вызовов {list}. Перед повтором проверьте, что уже изменилось."
    )
}

pub(super) fn refused(error: &str) -> String {
    format!(
        "Сервис отклонил результаты инструментов. Отправляю сообщение без них. Причина отказа: {error}"
    )
}

/// The user's message goes to a new conversation.
pub(super) const REPLACED: &str = "диалог не найден на сервере, отправляю сообщение в новый: \
     прежнего разговора модель не помнит (его можно выгрузить в файл командой /export)";

/// Results of tool calls got the 404.
pub(super) const LOST_IN_TURN: &str = "диалог не найден на сервере, результаты инструментов \
     отправить некуда, ход остановлен. Следующее сообщение начнёт новый диалог: прежнего \
     разговора модель не помнит (его можно выгрузить в файл командой /export)";
