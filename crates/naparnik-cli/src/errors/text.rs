//! The advice for a request the server refused as too frequent (HTTP 429).

use std::time::Duration;

use crate::text::plural;

/// File errors already contain retry instructions in the journal. Replace them as a whole.
pub(super) fn limited_error(detail: &str, limit: &naparnik_api::RateLimit) -> String {
    let advice = rate_limited(limit.wait);
    match &limit.filename {
        Some(name) => format!("Файл \"{name}\". {advice}"),
        None => format!("{}. {advice}", detail.trim_end_matches('.')),
    }
}

/// The advice for a request the server refused as too frequent (HTTP 429). `wait` is the server's
/// `Retry-After` when it is known and usable (`ApiError::retry_after`): seconds under a minute,
/// whole minutes rounded up otherwise. Without it the advice names no number.
pub(super) fn rate_limited(wait: Option<Duration>) -> String {
    const OPENING: &str = "Сервер просит отправлять запросы реже";
    let Some(wait) = wait else {
        return format!("{OPENING}; подождите и повторите позже");
    };
    let seconds = wait.as_secs();
    let (count, word) = if seconds < 60 {
        (seconds, plural(seconds, ["секунду", "секунды", "секунд"]))
    } else {
        let minutes = seconds.div_ceil(60);
        (minutes, plural(minutes, ["минуту", "минуты", "минут"]))
    };
    format!("{OPENING}; подождите {count} {word} и повторите")
}

#[cfg(test)]
#[test]
fn the_rate_limit_advice_names_the_wait_in_words() {
    let wait = |seconds: u64| rate_limited(Some(Duration::from_secs(seconds)));
    assert_eq!(
        wait(1),
        "Сервер просит отправлять запросы реже; подождите 1 секунду и повторите"
    );
    assert_eq!(
        wait(2),
        "Сервер просит отправлять запросы реже; подождите 2 секунды и повторите"
    );
    assert_eq!(
        wait(59),
        "Сервер просит отправлять запросы реже; подождите 59 секунд и повторите"
    );
    assert_eq!(
        wait(60),
        "Сервер просит отправлять запросы реже; подождите 1 минуту и повторите"
    );
    assert_eq!(
        wait(61),
        "Сервер просит отправлять запросы реже; подождите 2 минуты и повторите"
    );
    assert_eq!(
        wait(300),
        "Сервер просит отправлять запросы реже; подождите 5 минут и повторите"
    );
    assert_eq!(
        rate_limited(None),
        "Сервер просит отправлять запросы реже; подождите и повторите позже"
    );
}

#[cfg(test)]
#[test]
fn the_rate_limit_advice_has_the_form_of_its_number() {
    for (minutes, word) in [
        (1, "минуту"),
        (2, "минуты"),
        (5, "минут"),
        (11, "минут"),
        (21, "минуту"),
        (22, "минуты"),
        (25, "минут"),
        (111, "минут"),
        (112, "минут"),
    ] {
        let advice = rate_limited(Some(Duration::from_secs(minutes * 60)));
        assert!(
            advice.contains(&format!("подождите {minutes} {word} и повторите")),
            "{advice}"
        );
    }
    // Exactly a day is still a wait a person can be told about.
    assert!(rate_limited(Some(Duration::from_secs(86_400))).contains("1440 минут"));
}
