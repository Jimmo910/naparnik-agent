use serde_json::{Value, json};

use super::*;

/// The errors of `value` as the property `x` of an object, `schema` being the schema of `x`.
#[cfg(test)]
fn of_x(schema: &Value, value: &Value) -> Vec<Mismatch> {
    let root = json!({"type": "object", "properties": {"x": schema}});
    Schema::new(root).unwrap().check(&json!({ "x": value }))
}

#[cfg(test)]
fn refusal(root: Value) -> String {
    Schema::new(root).unwrap_err()
}

/// `fits` passes `schema`, `wrong` gets the one error `reason`.
#[cfg(test)]
fn one_word(schema: &Value, fits: &Value, wrong: &Value, reason: Reason) {
    assert_eq!(of_x(schema, fits), [], "{schema}");
    assert_eq!(
        of_x(schema, wrong),
        [Mismatch::new("$.x", reason)],
        "{schema}"
    );
}

#[test]
fn the_types() {
    let both = json!(["string", "null"]);
    for (types, shown, fits, wrong, found) in [
        (json!("string"), "string", json!("a"), json!(1), "number"),
        (both, "string, null", json!(null), json!([]), "array"),
        (
            json!("integer"),
            "integer",
            json!(2.0),
            json!(2.5),
            "number",
        ),
        (json!("number"), "number", json!(2.5), json!("2"), "string"),
        (
            json!("boolean"),
            "boolean",
            json!(false),
            json!({}),
            "object",
        ),
        (json!("array"), "array", json!([]), json!(null), "null"),
        (json!("object"), "object", json!({}), json!(true), "boolean"),
    ] {
        let reason = Reason::Type {
            wanted: shown.to_owned(),
            found,
        };
        one_word(&json!({ "type": types }), &fits, &wrong, reason);
    }
}

#[test]
fn each_word_about_a_value() {
    let cases = [
        (
            json!({"enum": ["a", 1, {"b": [2]}]}),
            json!({"b": [2.0]}),
            json!("c"),
            Reason::NotListed,
        ),
        (json!({"const": 1}), json!(1.0), json!(2), Reason::NotConst),
        (
            json!({"minItems": 2}),
            json!([1, 2]),
            json!([1]),
            Reason::MinItems(2),
        ),
        (
            json!({"maxItems": 1}),
            json!([1]),
            json!([1, 2]),
            Reason::MaxItems(1),
        ),
        (
            json!({"minLength": 3}),
            json!("три"),
            json!("да"),
            Reason::MinLength(3),
        ),
        (
            json!({"maxLength": 3}),
            json!("три"),
            json!("четыре"),
            Reason::MaxLength(3),
        ),
        (
            json!({"minimum": -1}),
            json!(-1),
            json!(-1.5),
            Reason::Minimum((-1).into()),
        ),
        (
            json!({"maximum": 10}),
            json!(10),
            json!(11),
            Reason::Maximum(10.into()),
        ),
        (
            json!({"anyOf": [{"type": "string"}, {"minimum": 5, "type": "number"}]}),
            json!(7),
            json!(3),
            Reason::NoVariant,
        ),
    ];
    for (schema, fits, wrong, reason) in cases {
        one_word(&schema, &fits, &wrong, reason);
    }
}

#[test]
fn words_about_one_kind_say_nothing_about_another() {
    for schema in [
        json!({"minItems": 2}),
        json!({"minLength": 2}),
        json!({"minimum": 2}),
        json!({"required": ["a"]}),
        json!({"additionalProperties": false}),
        json!({"properties": {"a": {"type": "string"}}}),
        json!({"items": {"type": "string"}}),
    ] {
        assert_eq!(of_x(&schema, &json!(true)), [], "{schema}");
    }
}

#[test]
fn nested_errors_have_their_paths_also_with_russian_keys() {
    let schema = Schema::new(json!({
        "type": "object",
        "required": ["замечания", "итог"],
        "additionalProperties": false,
        "properties": {
            "замечания": {"type": "array", "items": {"$ref": "#/$defs/finding"}},
            "итог": {"type": "string"}
        },
        "$defs": {"finding": {
            "type": "object",
            "required": ["строка"],
            "additionalProperties": false,
            "properties": {"строка": {"type": "integer", "minimum": 1}}
        }}
    }))
    .unwrap();
    let fits = json!({"замечания": [{"строка": 3}], "итог": "ок"});
    assert_eq!(schema.check(&fits), []);
    let wrong = json!({"замечания": [{"строка": 3}, {"строка": 0, "файл": "a"}, {}], "лишнее": 1});
    assert_eq!(
        schema.check(&wrong),
        [
            Mismatch::new("$.лишнее", Reason::Extra),
            Mismatch::new("$.замечания[1].файл", Reason::Extra),
            Mismatch::new("$.замечания[1].строка", Reason::Minimum(1.into())),
            Mismatch::new("$.замечания[2]", Reason::Missing("строка".into())),
            Mismatch::new("$", Reason::Missing("итог".into())),
        ]
    );
}

#[test]
fn additional_properties_without_properties_allow_nothing() {
    let found = of_x(&json!({"additionalProperties": false}), &json!({"a": 1}));
    assert_eq!(found, [Mismatch::new("$.x.a", Reason::Extra)]);
    let open = json!({"additionalProperties": true});
    assert_eq!(of_x(&open, &json!({"a": 1})), []);
}

#[test]
fn at_most_ten_errors() {
    let found = of_x(
        &json!({"items": {"type": "string"}}),
        &Value::from(vec![0; 50]),
    );
    assert_eq!(found.len(), MAX_ERRORS);
    assert_eq!(found[9].path, "$.x[9]");
}

#[test]
fn large_numbers_are_compared_exactly() {
    let edge = json!({"maximum": 9_007_199_254_740_993_u64});
    assert_eq!(of_x(&edge, &json!(9_007_199_254_740_993_u64)), []);
    assert_eq!(of_x(&edge, &json!(9_007_199_254_740_994_u64)).len(), 1);
    let top = json!({"minimum": u64::MAX});
    assert_eq!(of_x(&top, &json!(u64::MAX)), []);
    assert_eq!(of_x(&top, &json!(u64::MAX - 1)).len(), 1);
    assert_eq!(of_x(&json!({"maximum": 1e300}), &json!(u64::MAX)), []);
    assert_eq!(
        of_x(&json!({"const": u64::MAX}), &json!(u64::MAX - 1)).len(),
        1
    );
    assert_eq!(of_x(&json!({"type": "integer"}), &json!(1e300)), []);
}

#[test]
fn words_that_say_nothing_are_not_checked() {
    let schema = json!({
        "type": "object", "title": 1, "description": [], "$schema": "x", "$id": "y",
        "examples": {}, "default": null
    });
    assert!(Schema::new(schema).is_ok());
}

#[test]
fn an_unknown_word_is_named_with_its_place() {
    for (schema, word, place) in [
        (json!({"type": "object", "pattern": "x"}), "pattern", "#"),
        (
            json!({"type": "object", "properties": {"путь": {"format": "uri"}}}),
            "format",
            "#/properties/путь",
        ),
        (
            json!({"type": "object", "properties": {"a": {"items": {"oneOf": []}}}}),
            "oneOf",
            "#/properties/a/items",
        ),
        (
            json!({"type": "object", "anyOf": [{}, {"not": {}}]}),
            "not",
            "#/anyOf/1",
        ),
        (
            json!({"type": "object", "$defs": {"unused": {"allOf": []}}}),
            "allOf",
            "#/$defs/unused",
        ),
    ] {
        assert_eq!(refusal(schema), text::unknown_word(word, place));
    }
}

#[test]
fn a_word_with_a_wrong_value_is_refused() {
    for (word, value) in [
        ("type", json!("text")),
        ("type", json!([])),
        ("required", json!("a")),
        ("required", json!([1])),
        ("additionalProperties", json!({})),
        ("enum", json!([])),
        ("minItems", json!(-1)),
        ("maxLength", json!(1.5)),
        ("minimum", json!("1")),
        ("properties", json!([])),
        ("anyOf", json!([])),
    ] {
        let schema = json!({"type": "object", "properties": {"x": {word: value}}});
        assert_eq!(refusal(schema), text::bad_value(word, "#/properties/x"));
    }
    let schema = json!({"type": "object", "$defs": []});
    assert_eq!(refusal(schema), text::bad_value("$defs", "#"));
    let schema = json!({"type": "object", "properties": {"x": true}});
    assert_eq!(refusal(schema), text::not_schema("#/properties/x"));
    let schema = json!({"type": "object", "properties": {"x": {"$defs": {}}}});
    assert_eq!(refusal(schema), text::defs_below_root("#/properties/x"));
}

#[test]
fn the_root_is_an_object() {
    for schema in [
        json!({"type": "array"}),
        json!({"type": ["object"]}),
        json!({}),
        json!([]),
        json!(true),
    ] {
        assert_eq!(refusal(schema), text::ROOT_NOT_OBJECT);
    }
}

#[test]
fn references_are_local_exist_and_make_no_circle() {
    for target in ["#", "#/properties/x", "other.json#/$defs/a"] {
        let schema = json!({"type": "object", "properties": {"x": {"$ref": target}}});
        assert_eq!(refusal(schema), text::bad_ref("#/properties/x"));
    }
    let schema = json!({"type": "object", "properties": {"x": {"$ref": "#/$defs/a"}}});
    assert_eq!(refusal(schema), text::no_def("a", "#/properties/x"));
    let schema = json!({"type": "object", "$defs": {
        "a": {"$ref": "#/$defs/b"},
        "b": {"anyOf": [{"$ref": "#/$defs/a"}]}
    }});
    assert_eq!(refusal(schema), text::ref_circle("a", "#/$defs/b/anyOf/0"));
    let tree = json!({"type": "object", "$defs": {
        "node": {"properties": {"next": {"$ref": "#/$defs/node"}}}
    }});
    assert_eq!(
        refusal(tree),
        text::ref_circle("node", "#/$defs/node/properties/next")
    );
}

/// `levels` arrays inside the property `x`: `levels + 2` schemas deep with the root.
#[cfg(test)]
fn nested(levels: usize) -> Value {
    let mut schema = json!({"type": "string"});
    for _ in 0..levels {
        schema = json!({"items": schema});
    }
    json!({"type": "object", "properties": {"x": schema}})
}

#[test]
fn the_depth_and_the_written_out_size_are_limited() {
    assert!(Schema::new(nested(MAX_DEPTH - 2)).is_ok());
    let refused = refusal(nested(MAX_DEPTH - 1));
    assert_eq!(refused, text::too_deep(MAX_DEPTH, "#"));
    assert!(Schema::new(nested(100)).is_err());

    // A long chain of references, and one that doubles at every step.
    let chain: Map<String, Value> = (0..2000)
        .map(|i| {
            let next = format!("#/$defs/d{}", i + 1);
            (format!("d{i}"), json!({ "$ref": next }))
        })
        .chain([("d2000".to_owned(), json!({}))])
        .collect();
    assert!(Schema::new(json!({"type": "object", "$defs": chain})).is_err());
    // 12 steps: 25 schemas deep, within the depth, but 16381 of them written out.
    let doubling: Map<String, Value> = (0..12)
        .map(|i| {
            let next = json!({"$ref": format!("#/$defs/d{}", i + 1)});
            (format!("d{i}"), json!({"anyOf": [next, next]}))
        })
        .chain([("d12".to_owned(), json!({}))])
        .collect();
    let refused = refusal(json!({"type": "object", "$defs": doubling}));
    assert!(refused.starts_with("схема с раскрытыми"), "{refused}");
}
