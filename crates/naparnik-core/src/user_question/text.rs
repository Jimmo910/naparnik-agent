//! Screen texts of the model's questions (Russian).

pub(super) const PLAN_TITLE: &str = "План от модели. Выполнить его?";
pub(super) const PLAN_ROWS: [&str; 3] = [
    "Выполнить, спрашивая о правках (режим ask)",
    "Выполнить, правки без вопросов (режим auto-edit)",
    "Доработать: написать, что изменить",
];
pub(super) const PLAN_FIELD: &str = "Что изменить:";
pub(super) const PLAN_LEAVE: &str = "остаться в режиме plan и остановиться";
/// The result of the call after that.
pub(crate) const PLAN_LEFT: &str = "План не утверждён, ход остановлен";

pub(super) const CHOICE_TITLE: &str = "Вопрос от модели (не запрос разрешения):";
pub(super) const OWN_ANSWER: &str = "Свой ответ";
pub(super) const CHOICE_FIELD: &str = "Ответ:";
pub(super) const CHOICE_LEAVE: &str = "не отвечать";
