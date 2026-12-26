//! What the user reads when the conversation is gone or the results are refused.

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
