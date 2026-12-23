//! What the user reads about the session options.

/// A session option before a command without a session.
pub fn without_session(option: &str) -> String {
    format!("{option} действует только в диалоге, resume и exec: у этой команды нет сеанса")
}

/// A session option given before the subcommand and after it with different values.
pub fn twice(option: &str) -> String {
    format!("{option} задан до команды и после неё с разными значениями: оставьте одно")
}
