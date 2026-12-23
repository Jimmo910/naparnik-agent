//! Texts of the test infrastructure that reach a user-visible output.

/// The answer of the scripted turn of `smoke-mock-server`; `scripts/release-smoke.sh` looks for
/// the same text in the stdout of `naparnik exec`.
pub const SMOKE_ANSWER: &str = "Проверка сборки: ответ получен.";
