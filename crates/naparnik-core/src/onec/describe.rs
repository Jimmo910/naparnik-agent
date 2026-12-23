//! One line per 1C root, in two audiences: Russian for the screen (`naparnik doctor`, `/status`)
//! and English for the model (the 1C section of the preamble, the 1C tools' results).

use super::{DumpFormat, MAX_LABEL_CHARS, OnecRoot, RootKind, display_path, label};
use crate::{model_text, text};

impl RootKind {
    /// Russian name, e.g. `Конфигурация`.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Configuration => text::ONEC_KIND_CONFIGURATION,
            Self::Extension => text::ONEC_KIND_EXTENSION,
            Self::ExternalDataProcessor => text::ONEC_KIND_EXTERNAL_PROCESSOR,
            Self::ExternalReport => text::ONEC_KIND_EXTERNAL_REPORT,
        }
    }

    /// English name for the model, e.g. `Configuration`.
    pub fn describe_for_model(self) -> &'static str {
        match self {
            Self::Configuration => model_text::ONEC_KIND_CONFIGURATION,
            Self::Extension => model_text::ONEC_KIND_EXTENSION,
            Self::ExternalDataProcessor => model_text::ONEC_KIND_EXTERNAL_PROCESSOR,
            Self::ExternalReport => model_text::ONEC_KIND_EXTERNAL_REPORT,
        }
    }
}

impl DumpFormat {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Configurator => text::ONEC_FORMAT_CONFIGURATOR,
            Self::Edt => text::ONEC_FORMAT_EDT,
        }
    }

    pub fn describe_for_model(self) -> &'static str {
        match self {
            Self::Configurator => model_text::ONEC_FORMAT_CONFIGURATOR,
            Self::Edt => model_text::ONEC_FORMAT_EDT,
        }
    }
}

/// The words of a root line for one audience.
struct RootWords {
    kind: fn(RootKind) -> &'static str,
    format: fn(DumpFormat) -> &'static str,
    file: &'static str,
    path: &'static str,
    compatibility: &'static str,
    platform: &'static str,
}

const SCREEN: RootWords = RootWords {
    kind: RootKind::describe,
    format: DumpFormat::describe,
    file: text::ONEC_FILE,
    path: text::ONEC_PATH,
    compatibility: text::ONEC_COMPATIBILITY,
    platform: text::ONEC_PLATFORM,
};

const MODEL: RootWords = RootWords {
    kind: RootKind::describe_for_model,
    format: DumpFormat::describe_for_model,
    file: model_text::ONEC_FILE,
    path: model_text::ONEC_PATH,
    compatibility: model_text::ONEC_COMPATIBILITY,
    platform: model_text::ONEC_PLATFORM,
};

impl OnecRoot {
    /// One line in Russian (for the screen): kind, name, synonym, format, location, versions.
    /// Names come from the project files: control characters are replaced, long values cut.
    pub fn describe(&self) -> String {
        self.describe_with(&SCREEN)
    }

    /// [`Self::describe`] in English, for the model (the preamble, the 1C tools' results).
    pub fn describe_for_model(&self) -> String {
        self.describe_with(&MODEL)
    }

    fn describe_with(&self, words: &RootWords) -> String {
        format!("{} {}", (words.kind)(self.kind), self.details_with(words))
    }

    /// [`Self::describe`] without the kind.
    pub fn details(&self) -> String {
        self.details_with(&SCREEN)
    }

    fn details_with(&self, words: &RootWords) -> String {
        let mut out = format!("\"{}\"", label(&self.name, MAX_LABEL_CHARS));
        if let Some(synonym) = self.synonym.as_deref().filter(|s| *s != self.name) {
            out.push_str(&format!(" (\"{}\")", label(synonym, MAX_LABEL_CHARS)));
        }
        out.push_str(", ");
        out.push_str((words.format)(self.format));
        let (what, path) = match self.kind {
            RootKind::ExternalDataProcessor | RootKind::ExternalReport => {
                (words.file, &self.descriptor)
            }
            _ => (words.path, &self.path),
        };
        out.push_str(&format!(", {what} {}", display_path(path)));
        if let Some(mode) = &self.compatibility_mode {
            out.push_str(&format!(
                ", {} {}",
                words.compatibility,
                label(mode, MAX_LABEL_CHARS)
            ));
        }
        if let Some(version) = &self.platform_version {
            out.push_str(&format!(
                ", {} {}",
                words.platform,
                label(version, MAX_LABEL_CHARS)
            ));
        }
        out
    }
}
