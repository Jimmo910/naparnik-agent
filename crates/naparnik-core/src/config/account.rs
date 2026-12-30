//! The user chooses a label independently of the API key.

use serde::{Deserialize, Deserializer, de};

pub(crate) fn default_account() -> String {
    "naparnik".to_owned()
}

pub(super) fn read<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    let invalid = || de::Error::custom(crate::text::BAD_ACCOUNT);
    let value = String::deserialize(input).map_err(|_| invalid())?;
    if (1..=32).contains(&value.chars().count())
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        Ok(Some(value))
    } else {
        Err(invalid())
    }
}
