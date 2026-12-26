//! What the user reads when the conversation is gone or the results are refused.

use naparnik_api::ToolCall;

pub(super) const WAITING: &str = "Сообщение не отправлено. Напарник сохранил результаты инструментов \
    и повторит отправку перед следующим сообщением. Чтобы продолжить без этих результатов, \
    начните новый диалог командой /new или вернитесь к предыдущему сообщению командой /rewind.";

pub(super) fn unconfirmed(calls: &[&ToolCall]) -> String {
    let list = calls
        .iter()
        .map(|call| format!("{} ({})", call.name, call.id))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Сервис не подтвердил результаты вызовов {list}. Напарник сообщит модели, что они выполнились."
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
