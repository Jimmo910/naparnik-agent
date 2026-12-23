//! The properties of an object that decide where code goes: posting and register records of a
//! document, the contexts of a common module, the source, event and handler of an event
//! subscription, the method of a scheduled job, the periodicity, write mode and type of a
//! register.
//!
//! The element names of the two formats differ only in letter case (`ReturnValuesReuse`,
//! `returnValuesReuse`); the register records are `xr:Item` children in Configurator and a
//! repeated element in EDT. EDT leaves out a value that is the platform's default, so the
//! defaults are printed for neither format. Two answers are always given, as silence would be
//! ambiguous: `Posting` of a document and `Use` of a scheduled job. An adopted object of an
//! extension says them only if its file does: the extended configuration decides the rest.

use super::TypeDesc;
use super::model_text as mt;
use crate::onec::{kinds, label};

/// Most names of one list (register records, sources); the rest is only counted.
const MAX_NAMES: usize = 50;

/// Where a common module runs, in the order of the output.
const CONTEXTS: [&str; 4] = [
    "Server",
    "ClientManagedApplication",
    "ClientOrdinaryApplication",
    "ExternalConnection",
];

/// The other switches: of a common module, then of a scheduled job.
const FLAGS: [&str; 4] = ["Global", "ServerCall", "Privileged", "Predefined"];

/// Read from the object's own properties; what its kind does not have stays empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::onec) struct Props {
    /// The switches that are on, from [`CONTEXTS`] and [`FLAGS`].
    on: Vec<&'static str>,
    posting: String,
    register_records: Vec<String>,
    source: Vec<String>,
    event: String,
    handler: String,
    method: String,
    usage: String,
    reuse: String,
    periodicity: String,
    write_mode: String,
    register_type: String,
}

impl Props {
    /// One property of the object: its path below the object in lowercase, and its text.
    pub(super) fn property(&mut self, rel: &[&str], value: &str) {
        match rel {
            _ if value.is_empty() => {}
            // `Type`, `TypeSet`, `TypeId`, EDT `types`: a source is shown however it is spelled.
            ["source"] | ["source", _] => self.source.push(value.to_owned()),
            ["registerrecords"] | ["registerrecords", "item"] => {
                self.register_records.push(value.to_owned());
            }
            [name] => self.single(name, value),
            _ => {}
        }
    }

    fn single(&mut self, name: &str, value: &str) {
        let field = match name {
            "posting" => &mut self.posting,
            "event" => &mut self.event,
            "handler" => &mut self.handler,
            "methodname" => &mut self.method,
            "use" => &mut self.usage,
            "returnvaluesreuse" => &mut self.reuse,
            "informationregisterperiodicity" => &mut self.periodicity,
            "writemode" => &mut self.write_mode,
            "registertype" => &mut self.register_type,
            _ => return self.switch(name, value),
        };
        value.clone_into(field);
    }

    /// `<Server>true</Server>`: a switch of [`CONTEXTS`] or [`FLAGS`] that is on.
    fn switch(&mut self, name: &str, value: &str) {
        if value != "true" {
            return;
        }
        let mut known = CONTEXTS.into_iter().chain(FLAGS);
        self.on.extend(known.find(|k| k.eq_ignore_ascii_case(name)));
    }

    /// The switches of `names` that are on, in that order.
    fn on_of(&self, names: &[&'static str]) -> Vec<&'static str> {
        names
            .iter()
            .copied()
            .filter(|n| self.on.contains(n))
            .collect()
    }

    /// The property lines of an object of the kind `kind` (English name), each after a line
    /// break. A common module always says where it runs.
    pub(in crate::onec) fn text(&self, kind: &str, adopted: bool) -> String {
        let records = &self.register_records;
        let sources = &self.source;
        let source = |name: &str| label(&TypeDesc::default().one(name));
        let posting_known = kind == "Document" && !adopted;
        let usage_known = kind == "ScheduledJob" && !adopted;
        let lines = [
            line(
                mt::POSTING,
                or_default(&self.posting, "Allow", posting_known),
                "",
            ),
            (!records.is_empty()).then(|| list(mt::REGISTER_RECORDS, records, record_name)),
            (kind == "CommonModule").then(|| mt::contexts(&self.on_of(&CONTEXTS))),
            (!sources.is_empty()).then(|| list(mt::SOURCE, sources, source)),
            line(mt::EVENT, &self.event, ""),
            line(mt::HANDLER, &self.handler, ""),
            line(mt::METHOD, &self.method, ""),
            line(mt::USE, or_default(&self.usage, "false", usage_known), ""),
            mt::flags(&self.on_of(&FLAGS)),
            line(mt::REUSE, &self.reuse, "DontUse"),
            line(mt::PERIODICITY, &self.periodicity, "Nonperiodical"),
            line(mt::WRITE_MODE, &self.write_mode, "Independent"),
            line(mt::REGISTER_TYPE, &self.register_type, "Balance"),
        ];
        lines
            .into_iter()
            .flatten()
            .fold(String::new(), |mut out, l| {
                out.push('\n');
                out.push_str(&l);
                out
            })
    }
}

/// `value`, or the platform's default for one the file leaves out, if that is what it means.
fn or_default<'a>(value: &'a str, default: &'a str, known: bool) -> &'a str {
    if value.is_empty() && known {
        default
    } else {
        value
    }
}

/// `Title: value`; nothing for an empty value or the platform's default.
fn line(title: &str, value: &str, default: &str) -> Option<String> {
    (!value.is_empty() && value != default).then(|| format!("{title}: {}", label(value)))
}

/// The first [`MAX_NAMES`] names as `show` writes them, with the count of all.
fn list(title: &str, names: &[String], show: impl Fn(&str) -> String) -> String {
    let shown: Vec<String> = names.iter().take(MAX_NAMES).map(|n| show(n)).collect();
    mt::list(title, names.len(), &shown)
}

/// `AccumulationRegister.Продажи` -> `РегистрНакопления.Продажи`, as objects are named here.
fn record_name(raw: &str) -> String {
    let named = raw.split_once('.').and_then(|(english, name)| {
        kinds::by_english(english).map(|kind| format!("{}.{name}", kind.russian))
    });
    label(named.as_deref().unwrap_or(raw))
}
