//! `[onec]`: work with 1C configurations.
//!
//! - `support`: an edit of an object that is on vendor support and locked (`crate::onec::support`)
//!   is asked about in every mode (`ask`, the default), refused (`deny`) or not checked (`off`). A
//!   project file, also a trusted one, may only make it stricter.

use serde::Deserialize;

/// `[onec] support`, from the weakest to the strictest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SupportMode {
    Off,
    #[default]
    Ask,
    Deny,
}

/// Effective `[onec]` settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OnecSettings {
    pub support: SupportMode,
}

/// `[onec]` of one layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnecLayer {
    pub support: Option<SupportMode>,
}

impl OnecLayer {
    pub(super) fn apply(&self, settings: &mut OnecSettings) {
        if let Some(v) = self.support {
            settings.support = v;
        }
    }

    /// Takes out a `support` weaker than the one in force; whether it was there.
    pub(super) fn drop_weaker(&mut self, current: OnecSettings) -> bool {
        self.support.take_if(|v| *v < current.support).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layer_may_only_get_stricter() {
        use SupportMode::{Ask, Deny, Off};
        for (current, wanted, dropped) in [
            (Ask, Off, true),
            (Deny, Off, true),
            (Deny, Ask, true),
            (Ask, Ask, false),
            (Ask, Deny, false),
            (Off, Ask, false),
        ] {
            let mut settings = OnecSettings { support: current };
            let mut layer = OnecLayer {
                support: Some(wanted),
            };
            assert_eq!(
                layer.drop_weaker(settings),
                dropped,
                "{current:?} {wanted:?}"
            );
            layer.apply(&mut settings);
            let expected = if dropped { current } else { wanted };
            assert_eq!(settings.support, expected, "{current:?} {wanted:?}");
        }
        let parsed = toml::from_str::<OnecLayer>("support = \"deny\"\n").unwrap();
        assert_eq!(parsed.support, Some(Deny));
        assert!(toml::from_str::<OnecLayer>("support = \"never\"\n").is_err());
    }
}
