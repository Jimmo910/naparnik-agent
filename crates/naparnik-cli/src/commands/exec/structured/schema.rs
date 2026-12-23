//! The subset of JSON Schema of `exec --output-schema`: the check of the schema itself, before any
//! request, and the check of a value against it.

use std::cmp::Ordering;
use std::collections::HashMap;

use serde_json::{Map, Number, Value};

use super::text;

/// The deepest nesting of schemas, `$ref` followed.
const MAX_DEPTH: usize = 32;
/// The most schemas one check may meet, every `$ref` written out.
const MAX_SIZE: usize = 10_000;
/// The most errors of one value.
pub(super) const MAX_ERRORS: usize = 10;

const TYPES: [&str; 7] = [
    "object", "array", "string", "number", "integer", "boolean", "null",
];
/// Words that say nothing about a value.
const IGNORED: [&str; 6] = [
    "title",
    "description",
    "$schema",
    "$id",
    "examples",
    "default",
];
/// The one kind of `$ref`.
const REF_PREFIX: &str = "#/$defs/";

/// A schema that passed [`Schema::new`]: every word of it is known and has the right kind of value,
/// and its `$ref` do not go round in a circle.
#[derive(Debug)]
pub(super) struct Schema {
    root: Value,
}

/// One thing in a value that does not fit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mismatch {
    /// `$`, `$.items[0].name`.
    pub(super) path: String,
    pub(super) reason: Reason,
}

impl Mismatch {
    pub(super) fn new(path: &str, reason: Reason) -> Self {
        Self {
            path: path.to_owned(),
            reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Reason {
    /// The answer is not one JSON value.
    NotJson,
    /// An object of the answer has this key twice.
    RepeatedKey(String),
    Type {
        wanted: String,
        found: &'static str,
    },
    Missing(String),
    /// A property that `additionalProperties: false` forbids.
    Extra,
    NotListed,
    NotConst,
    MinItems(u64),
    MaxItems(u64),
    MinLength(u64),
    MaxLength(u64),
    Minimum(Number),
    Maximum(Number),
    NoVariant,
}

impl Schema {
    /// `Err`: what is wrong with the schema, for the screen.
    pub(super) fn new(root: Value) -> Result<Self, String> {
        inspect(&root)?;
        Ok(Self { root })
    }

    /// At most [`MAX_ERRORS`] errors of `value`; none: it fits.
    pub(super) fn check(&self, value: &Value) -> Vec<Mismatch> {
        let mut found = Vec::new();
        self.node(&self.root, value, "$", &mut found);
        found.truncate(MAX_ERRORS);
        found
    }

    fn node(&self, schema: &Value, value: &Value, path: &str, found: &mut Vec<Mismatch>) {
        let Value::Object(words) = schema else {
            return;
        };
        if found.len() >= MAX_ERRORS {
            return;
        }
        for (word, wanted) in words {
            match word.as_str() {
                "$ref" => self.reference(wanted, value, path, found),
                "anyOf" => self.any_of(wanted, value, path, found),
                "properties" => self.properties(wanted, value, path, found),
                "items" => self.items(wanted, value, path, found),
                "required" => required(wanted, value, path, found),
                "additionalProperties" => extra(words, wanted, value, path, found),
                word => found
                    .extend(plain(word, wanted, value).map(|reason| Mismatch::new(path, reason))),
            }
        }
    }

    fn reference(&self, wanted: &Value, value: &Value, path: &str, found: &mut Vec<Mismatch>) {
        let target = wanted
            .as_str()
            .and_then(|r| r.strip_prefix(REF_PREFIX))
            .and_then(|name| self.root.get("$defs")?.get(name));
        if let Some(schema) = target {
            self.node(schema, value, path, found);
        }
    }

    fn any_of(&self, wanted: &Value, value: &Value, path: &str, found: &mut Vec<Mismatch>) {
        let fits = wanted.as_array().into_iter().flatten().any(|schema| {
            let mut own = Vec::new();
            self.node(schema, value, path, &mut own);
            own.is_empty()
        });
        if !fits {
            found.push(Mismatch::new(path, Reason::NoVariant));
        }
    }

    fn properties(&self, wanted: &Value, value: &Value, path: &str, found: &mut Vec<Mismatch>) {
        let (Some(schemas), Some(object)) = (wanted.as_object(), value.as_object()) else {
            return;
        };
        for (name, schema) in schemas {
            if let Some(member) = object.get(name) {
                self.node(schema, member, &format!("{path}.{name}"), found);
            }
        }
    }

    fn items(&self, wanted: &Value, value: &Value, path: &str, found: &mut Vec<Mismatch>) {
        for (i, member) in value.as_array().into_iter().flatten().enumerate() {
            if found.len() >= MAX_ERRORS {
                return;
            }
            self.node(wanted, member, &format!("{path}[{i}]"), found);
        }
    }
}

fn required(wanted: &Value, value: &Value, path: &str, found: &mut Vec<Mismatch>) {
    let Some(object) = value.as_object() else {
        return;
    };
    let names = wanted
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    for name in names.filter(|name| !object.contains_key(*name)) {
        found.push(Mismatch::new(path, Reason::Missing(name.to_owned())));
    }
}

/// `additionalProperties: false`: the properties that `properties` beside it does not name.
fn extra(
    words: &Map<String, Value>,
    wanted: &Value,
    value: &Value,
    path: &str,
    found: &mut Vec<Mismatch>,
) {
    if wanted.as_bool() != Some(false) {
        return;
    }
    let known = words.get("properties").and_then(Value::as_object);
    let names = value.as_object().into_iter().flat_map(Map::keys);
    for name in names.filter(|name| known.is_none_or(|known| !known.contains_key(name.as_str()))) {
        found.push(Mismatch::new(&format!("{path}.{name}"), Reason::Extra));
    }
}

/// The words that say something about the value itself.
fn plain(word: &str, wanted: &Value, value: &Value) -> Option<Reason> {
    match word {
        "type" => (!has_type(wanted, value)).then(|| Reason::Type {
            wanted: type_names(wanted),
            found: kind(value),
        }),
        "enum" => {
            let listed = wanted.as_array()?.iter().any(|one| same(one, value));
            (!listed).then_some(Reason::NotListed)
        }
        "const" => (!same(wanted, value)).then_some(Reason::NotConst),
        "minItems" | "maxItems" | "minLength" | "maxLength" => {
            length(word, wanted.as_u64()?, value)
        }
        "minimum" | "maximum" => bound(word, wanted.as_number()?, value.as_number()?),
        _ => None,
    }
}

/// Items of an array, characters of a string.
fn length(word: &str, limit: u64, value: &Value) -> Option<Reason> {
    let length = match word {
        "minItems" | "maxItems" => value.as_array()?.len(),
        _ => value.as_str()?.chars().count(),
    };
    let length = u64::try_from(length).unwrap_or(u64::MAX);
    match word {
        "minItems" => (length < limit).then_some(Reason::MinItems(limit)),
        "maxItems" => (length > limit).then_some(Reason::MaxItems(limit)),
        "minLength" => (length < limit).then_some(Reason::MinLength(limit)),
        _ => (length > limit).then_some(Reason::MaxLength(limit)),
    }
}

fn bound(word: &str, limit: &Number, number: &Number) -> Option<Reason> {
    let order = order(number, limit)?;
    match word {
        "minimum" => (order == Ordering::Less).then(|| Reason::Minimum(limit.clone())),
        _ => (order == Ordering::Greater).then(|| Reason::Maximum(limit.clone())),
    }
}

/// Integers of 64 bits are compared exactly, anything else as `f64`.
fn order(a: &Number, b: &Number) -> Option<Ordering> {
    match (integer(a), integer(b)) {
        (Some(a), Some(b)) => Some(a.cmp(&b)),
        _ => a.as_f64()?.partial_cmp(&b.as_f64()?),
    }
}

fn integer(n: &Number) -> Option<i128> {
    n.as_i64()
        .map(i128::from)
        .or_else(|| n.as_u64().map(i128::from))
}

/// `1.0` is an integer too.
fn is_whole(n: &Number) -> bool {
    integer(n).is_some() || n.as_f64().is_some_and(|f| f.fract() == 0.0)
}

fn has_type(wanted: &Value, value: &Value) -> bool {
    let one = |name: &Value| match name.as_str() {
        Some("integer") => value.as_number().is_some_and(is_whole),
        name => name == Some(kind(value)),
    };
    match wanted {
        Value::Array(names) => names.iter().any(one),
        name => one(name),
    }
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn type_names(wanted: &Value) -> String {
    match wanted {
        Value::Array(names) => names
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        name => name.as_str().unwrap_or_default().to_owned(),
    }
}

/// Equality of JSON values in which `1` and `1.0` are one number.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => order(a, b) == Some(Ordering::Equal),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(name, a)| b.get(name).is_some_and(|b| same(a, b)))
        }
        (a, b) => a == b,
    }
}

/// The check of the schema `root`: the words, the depth, the circles of `$ref`.
fn inspect(root: &Value) -> Result<(), String> {
    if root.get("type").and_then(Value::as_str) != Some("object") {
        return Err(text::ROOT_NOT_OBJECT.to_owned());
    }
    let defs = match root.get("$defs") {
        None => None,
        Some(Value::Object(defs)) => Some(defs),
        Some(_) => return Err(text::bad_value("$defs", "#")),
    };
    let mut walk = Walk {
        defs,
        done: HashMap::new(),
        open: Vec::new(),
    };
    walk.node(root, "#", 0)?;
    // The definitions nothing refers to are checked too.
    for name in defs.into_iter().flat_map(Map::keys) {
        walk.def(name, "#/$defs", 1)?;
    }
    Ok(())
}

/// The depth and the size of a schema with its `$ref` written out.
#[derive(Clone, Copy)]
struct Measure {
    depth: usize,
    size: usize,
}

impl Measure {
    const LEAF: Self = Self { depth: 1, size: 1 };

    /// With `child` inside.
    fn hold(&mut self, child: Self) {
        self.depth = self.depth.max(child.depth + 1);
        self.size = self.size.saturating_add(child.size);
    }
}

struct Walk<'a> {
    defs: Option<&'a Map<String, Value>>,
    /// The `$defs` measured already.
    done: HashMap<&'a str, Measure>,
    /// The `$defs` being measured: a `$ref` to one of them is a circle.
    open: Vec<&'a str>,
}

impl<'a> Walk<'a> {
    /// The schema at `place`; `level` bounds the recursion of the walk itself.
    fn node(&mut self, schema: &'a Value, place: &str, level: usize) -> Result<Measure, String> {
        if level > MAX_DEPTH {
            return Err(text::too_deep(MAX_DEPTH, place));
        }
        let Value::Object(words) = schema else {
            return Err(text::not_schema(place));
        };
        let mut measure = Measure::LEAF;
        for (word, value) in words {
            self.word(word, value, place, level, &mut measure)?;
        }
        if measure.depth > MAX_DEPTH {
            return Err(text::too_deep(MAX_DEPTH, place));
        }
        if measure.size > MAX_SIZE {
            return Err(text::too_large(place));
        }
        Ok(measure)
    }

    fn word(
        &mut self,
        word: &str,
        value: &'a Value,
        place: &str,
        level: usize,
        measure: &mut Measure,
    ) -> Result<(), String> {
        let right = match word {
            "type" => is_type(value),
            "required" => value
                .as_array()
                .is_some_and(|names| names.iter().all(Value::is_string)),
            "additionalProperties" => value.is_boolean(),
            "enum" => value.as_array().is_some_and(|values| !values.is_empty()),
            "const" => true,
            "minItems" | "maxItems" | "minLength" | "maxLength" => value.is_u64(),
            "minimum" | "maximum" => value.is_number(),
            "items" => {
                measure.hold(self.node(value, &format!("{place}/items"), level + 1)?);
                true
            }
            "properties" => self.named(value, place, level, measure)?,
            "anyOf" => self.variants(value, place, level, measure)?,
            "$ref" => {
                let name = value
                    .as_str()
                    .and_then(|r| r.strip_prefix(REF_PREFIX))
                    .ok_or_else(|| text::bad_ref(place))?;
                measure.hold(self.def(name, place, level + 1)?);
                true
            }
            // Its schemas are walked by `inspect`.
            "$defs" if level == 0 => true,
            "$defs" => return Err(text::defs_below_root(place)),
            word if IGNORED.contains(&word) => true,
            _ => return Err(text::unknown_word(word, place)),
        };
        if right {
            Ok(())
        } else {
            Err(text::bad_value(word, place))
        }
    }

    /// `properties`; `false`: not an object.
    fn named(
        &mut self,
        value: &'a Value,
        place: &str,
        level: usize,
        measure: &mut Measure,
    ) -> Result<bool, String> {
        let Value::Object(schemas) = value else {
            return Ok(false);
        };
        for (name, schema) in schemas {
            let place = format!("{place}/properties/{name}");
            measure.hold(self.node(schema, &place, level + 1)?);
        }
        Ok(true)
    }

    /// `anyOf`; `false`: not a list of schemas.
    fn variants(
        &mut self,
        value: &'a Value,
        place: &str,
        level: usize,
        measure: &mut Measure,
    ) -> Result<bool, String> {
        let Some(schemas) = value.as_array().filter(|schemas| !schemas.is_empty()) else {
            return Ok(false);
        };
        for (i, schema) in schemas.iter().enumerate() {
            let place = format!("{place}/anyOf/{i}");
            measure.hold(self.node(schema, &place, level + 1)?);
        }
        Ok(true)
    }

    /// The definition `name` that `place` refers to.
    fn def(&mut self, name: &str, place: &str, level: usize) -> Result<Measure, String> {
        let Some((name, schema)) = self.defs.and_then(|defs| defs.get_key_value(name)) else {
            return Err(text::no_def(name, place));
        };
        if let Some(measure) = self.done.get(name.as_str()) {
            return Ok(*measure);
        }
        if self.open.contains(&name.as_str()) {
            return Err(text::ref_circle(name, place));
        }
        self.open.push(name);
        let measure = self.node(schema, &format!("{REF_PREFIX}{name}"), level)?;
        self.open.pop();
        self.done.insert(name, measure);
        Ok(measure)
    }
}

fn is_type(value: &Value) -> bool {
    let known = |name: &Value| name.as_str().is_some_and(|name| TYPES.contains(&name));
    match value {
        Value::Array(names) => !names.is_empty() && names.iter().all(known),
        name => known(name),
    }
}

#[cfg(test)]
mod tests;
