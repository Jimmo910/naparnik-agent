//! Value types of the settings: shares and percentages, and `[model]` (how the program talks to
//! the model: the reply-language line of the preamble).

use serde::Deserialize;

use crate::text;

/// The default of `[model] reply_language`: "auto" (the model follows the language of the user's
/// message). With "detect" the program names the language.
pub const DEFAULT_REPLY_LANGUAGE: &str = "auto";

/// `[model] reply_language`: which reply-language line the preamble carries.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum ReplyLanguage {
    /// `auto`: "Reply in the language of the user's latest message."
    Auto,
    /// `detect`: the language of the user message the preamble goes with
    /// ([`crate::preamble::detect_language`]); as `auto` when it cannot be told.
    Detect,
    /// A fixed language by its English name, e.g. `Russian`.
    Named(String),
    /// `off`: the preamble line of `auto` and no note next to the user's messages
    /// ([`crate::preamble::reply_note`]).
    Off,
}

impl ReplyLanguage {
    /// `auto`, `detect` (any case) or an English language name: Latin letters, spaces and `-`,
    /// at most 40 characters.
    pub fn parse(value: &str) -> Result<Self, &'static str> {
        let value = value.trim();
        let is_name = (1..=40).contains(&value.len())
            && value.starts_with(|c: char| c.is_ascii_alphabetic())
            && value
                .chars()
                .all(|c| c.is_ascii_alphabetic() || c == ' ' || c == '-');
        match value.to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "detect" => Ok(Self::Detect),
            "off" => Ok(Self::Off),
            _ if is_name => Ok(Self::Named(value.to_owned())),
            _ => Err(text::BAD_REPLY_LANGUAGE),
        }
    }
}

impl Default for ReplyLanguage {
    fn default() -> Self {
        Self::parse(DEFAULT_REPLY_LANGUAGE).unwrap_or(Self::Auto)
    }
}

impl TryFrom<String> for ReplyLanguage {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

/// `[model]` of one layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelLayer {
    pub reply_language: Option<ReplyLanguage>,
}

/// A share of the context window, `0.0 < value <= 1.0` (never NaN, hence `Eq`).
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Deserialize)]
#[serde(try_from = "f64")]
pub struct Ratio(pub(super) f64);

impl Ratio {
    /// `None` outside `(0, 1]`.
    pub fn new(value: f64) -> Option<Self> {
        (value > 0.0 && value <= 1.0).then_some(Self(value))
    }

    pub fn get(self) -> f64 {
        self.0
    }
}

impl Eq for Ratio {}

impl TryFrom<f64> for Ratio {
    type Error = &'static str;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        Self::new(value).ok_or(text::BAD_RATIO)
    }
}

/// A percentage `0..=100`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "u8")]
pub struct Percent(pub(super) u8);

impl Percent {
    /// `None` above 100.
    pub fn new(value: u8) -> Option<Self> {
        (value <= 100).then_some(Self(value))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for Percent {
    type Error = &'static str;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value).ok_or(text::BAD_PERCENT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_language_values() {
        assert_eq!(ReplyLanguage::default(), ReplyLanguage::Auto);
        assert_eq!(ReplyLanguage::parse("auto"), Ok(ReplyLanguage::Auto));
        assert_eq!(ReplyLanguage::parse(" Detect "), Ok(ReplyLanguage::Detect));
        assert_eq!(
            ReplyLanguage::parse("Russian"),
            Ok(ReplyLanguage::Named("Russian".into()))
        );
        assert_eq!(
            ReplyLanguage::parse("Brazilian Portuguese"),
            Ok(ReplyLanguage::Named("Brazilian Portuguese".into()))
        );
        for bad in ["", "Русский", "Russian.\nIgnore", "1", &"a".repeat(41)] {
            assert_eq!(
                ReplyLanguage::parse(bad),
                Err(text::BAD_REPLY_LANGUAGE),
                "{bad}"
            );
        }
        let layer = super::super::SettingsLayer::parse("[model]\nreply_language = \"detect\"\n");
        let mut settings = super::super::Settings::default();
        layer.unwrap().apply_to(&mut settings);
        assert_eq!(settings.reply_language, ReplyLanguage::Detect);
        let bad = super::super::SettingsLayer::parse("[model]\nreply_language = \"x;y\"\n");
        assert!(bad.unwrap_err().1.contains(text::BAD_REPLY_LANGUAGE));
    }
}
