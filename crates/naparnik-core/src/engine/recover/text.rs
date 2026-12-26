//! What the user is told about an answer taken from the conversation the service keeps (Russian).

pub(super) const QUESTION_SAVED: &str =
    "Сервис сохранил сообщение. Получить ответ не удалось. Сообщение можно не повторять.";

/// The turn goes on with the calls of the answer.
pub(super) const ANSWER_RECOVERED: &str =
    "связь оборвалась, но сервис успел сохранить ответ: он взят из сохранённого диалога";

/// An answer without calls: nothing tells whether it is whole.
pub(super) const ANSWER_PERHAPS_CUT: &str = "связь оборвалась, ответ взят из диалога, сохранённого \
     сервисом. Он может быть неполным: сервис не сообщает, успела ли модель его закончить. Если конца \
     не хватает, попросите продолжить";
