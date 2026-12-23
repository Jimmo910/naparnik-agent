//! Lenient argument parsing with Russian error messages for the model.

use serde_json::Value;

use crate::model_text;

fn object(args: &Value) -> Result<&serde_json::Map<String, Value>, String> {
    args.as_object()
        .ok_or_else(|| model_text::NOT_AN_OBJECT.to_owned())
}

/// A string argument; `null` counts as absent.
pub(crate) fn opt_str(args: &Value, name: &str) -> Result<Option<String>, String> {
    match object(args)?.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(model_text::not_a_string(name)),
    }
}

/// A required string argument (may be empty).
pub(crate) fn req_str(args: &Value, name: &str) -> Result<String, String> {
    opt_str(args, name)?.ok_or_else(|| model_text::missing_arg(name))
}

/// A required non-empty string argument.
pub(crate) fn req_nonempty(args: &Value, name: &str) -> Result<String, String> {
    let value = req_str(args, name)?;
    if value.is_empty() {
        return Err(model_text::empty_arg(name));
    }
    Ok(value)
}

/// An optional non-empty string argument (an empty string counts as absent).
pub(crate) fn opt_nonempty(args: &Value, name: &str) -> Result<Option<String>, String> {
    Ok(opt_str(args, name)?.filter(|s| !s.is_empty()))
}

/// A non-negative integer; numeric strings are accepted too.
pub(crate) fn opt_count(args: &Value, name: &str) -> Result<Option<usize>, String> {
    let value = match object(args)?.get(name) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Number(n)) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.fract() == 0.0 && *f >= 0.0 && *f <= u32::MAX as f64)
                .map(|f| f as u64)
        }),
        Some(Value::String(s)) => s.trim().parse::<u64>().ok(),
        Some(_) => None,
    };
    value
        .and_then(|v| usize::try_from(v).ok())
        .map(Some)
        .ok_or_else(|| model_text::not_a_count(name))
}

/// A boolean; `"true"` / `"false"` strings are accepted too.
pub(crate) fn opt_bool(args: &Value, name: &str) -> Result<Option<bool>, String> {
    match object(args)?.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("true") => Ok(Some(true)),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("false") => Ok(Some(false)),
        Some(_) => Err(model_text::not_a_bool(name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_leniently_and_reports_in_english() {
        let args = json!({"s": "x", "e": "", "n": 5, "ns": "7", "f": 2.0, "b": true, "bs": "False",
                          "neg": -1, "nul": null, "num": 3});
        assert_eq!(req_str(&args, "s").unwrap(), "x");
        assert_eq!(req_str(&args, "e").unwrap(), "");
        assert!(
            req_nonempty(&args, "e")
                .unwrap_err()
                .contains("must not be empty")
        );
        assert!(req_str(&args, "zz").unwrap_err().contains("zz"));
        assert!(
            req_str(&args, "num")
                .unwrap_err()
                .contains("must be a string")
        );
        assert_eq!(opt_nonempty(&args, "e").unwrap(), None);
        assert_eq!(opt_str(&args, "nul").unwrap(), None);
        assert_eq!(opt_count(&args, "n").unwrap(), Some(5));
        assert_eq!(opt_count(&args, "ns").unwrap(), Some(7));
        assert_eq!(opt_count(&args, "f").unwrap(), Some(2));
        assert!(opt_count(&args, "neg").is_err());
        assert!(opt_count(&args, "s").is_err());
        assert_eq!(opt_count(&args, "zz").unwrap(), None);
        assert_eq!(opt_bool(&args, "b").unwrap(), Some(true));
        assert_eq!(opt_bool(&args, "bs").unwrap(), Some(false));
        assert!(opt_bool(&args, "n").is_err());
        assert_eq!(
            req_str(&json!([1]), "s").unwrap_err(),
            model_text::NOT_AN_OBJECT
        );
    }
}
