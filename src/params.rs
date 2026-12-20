//! Constrained params schema: checks, defaults, validation (spec Section 5).

use serde_json::Value;

use crate::error::{Result, SkillError};

pub const ALLOWED_KEYWORDS: &[&str] = &[
    "type",
    "properties",
    "required",
    "enum",
    "default",
    "minimum",
    "maximum",
    "minLength",
    "maxLength",
    "pattern",
    "items",
    "additionalProperties",
    "description",
];

const TYPE_NAMES: &[&str] = &["string", "number", "integer", "boolean", "array", "object"];

fn perr(code: &'static str, path: &str, message: impl Into<String>) -> SkillError {
    SkillError::at(code, path, message)
}

pub fn check_schema(schema: &Value, path: &str) -> Result<()> {
    let Some(obj) = schema.as_object() else {
        return Err(perr(
            "E_PARAM_SCHEMA_UNSUPPORTED",
            path,
            "param schema must be an object",
        ));
    };
    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        if props.len() > 64 {
            return Err(perr(
                "E_LIMIT_EXCEEDED",
                path,
                "more than 64 params in one schema",
            ));
        }
    }
    let size = serde_json::to_string(schema).map(|s| s.len()).unwrap_or(0);
    if size > 64 * 1024 {
        return Err(perr(
            "E_LIMIT_EXCEEDED",
            path,
            "param schema exceeds 64 KiB",
        ));
    }
    for key in obj.keys() {
        if !ALLOWED_KEYWORDS.contains(&key.as_str()) {
            return Err(perr(
                "E_PARAM_SCHEMA_UNSUPPORTED",
                path,
                format!("unsupported keyword {key:?}"),
            ));
        }
    }
    if let Some(t) = obj.get("type") {
        let ok = t.as_str().map(|s| TYPE_NAMES.contains(&s)).unwrap_or(false);
        if !ok {
            return Err(perr("E_PARAM_SCHEMA_UNSUPPORTED", path, "bad type"));
        }
    }
    if let Some(props) = obj.get("properties") {
        let Some(props) = props.as_object() else {
            return Err(perr(
                "E_PARAM_SCHEMA_UNSUPPORTED",
                path,
                "properties must be a mapping",
            ));
        };
        for (name, sub) in props {
            check_schema(sub, &format!("{path}.properties.{name}"))?;
        }
        if let Some(required) = obj.get("required") {
            let Some(required) = required.as_array() else {
                return Err(perr(
                    "E_PARAM_SCHEMA_UNSUPPORTED",
                    path,
                    "required must be an array",
                ));
            };
            for name in required {
                let Some(name) = name.as_str() else {
                    return Err(perr(
                        "E_PARAM_SCHEMA_UNSUPPORTED",
                        path,
                        "required entries must be strings",
                    ));
                };
                if !props.contains_key(name) {
                    return Err(perr(
                        "E_PARAM_SCHEMA_UNSUPPORTED",
                        path,
                        format!("required names undefined property {name:?}"),
                    ));
                }
            }
        }
    } else if let Some(required) = obj.get("required") {
        // `required` without `properties` can never be satisfied.
        if required.as_array().map(|a| !a.is_empty()).unwrap_or(true) {
            return Err(perr(
                "E_PARAM_SCHEMA_UNSUPPORTED",
                path,
                "required needs properties",
            ));
        }
    }
    if let Some(items) = obj.get("items") {
        check_schema(items, &format!("{path}.items"))?;
    }
    if let Some(pattern) = obj.get("pattern").and_then(Value::as_str) {
        regex::Regex::new(pattern).map_err(|e| {
            perr(
                "E_PARAM_SCHEMA_UNSUPPORTED",
                path,
                format!("invalid pattern: {e}"),
            )
        })?;
    }
    Ok(())
}

pub fn apply_defaults(schema: &Value, value: &Value) -> Value {
    let typ = schema.get("type").and_then(Value::as_str);
    match typ {
        Some("object") if value.is_object() => {
            let mut out = value.as_object().cloned().unwrap_or_default();
            if let Some(props) = schema.get("properties").and_then(Value::as_object) {
                for (name, sub) in props {
                    if let Some(current) = out.get(name).cloned() {
                        out.insert(name.clone(), apply_defaults(sub, &current));
                    } else if let Some(default) = sub.get("default") {
                        out.insert(name.clone(), apply_defaults(sub, default));
                    }
                }
            }
            Value::Object(out)
        }
        Some("array") if value.is_array() => match schema.get("items") {
            Some(items) => Value::Array(
                value
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|item| apply_defaults(items, item))
                    .collect(),
            ),
            None => value.clone(),
        },
        _ => {
            if value.is_null() {
                if let Some(default) = schema.get("default") {
                    return default.clone();
                }
            }
            value.clone()
        }
    }
}

fn type_ok(typ: &str, value: &Value) -> bool {
    match typ {
        "string" => value.is_string(),
        "number" => value.is_number(),
        // JSON Schema counts integral floats (2.0) as integers.
        "integer" => {
            value.as_i64().is_some()
                || value.as_u64().is_some()
                || value
                    .as_f64()
                    .map(|f| f.is_finite() && f.fract() == 0.0)
                    .unwrap_or(false)
        }
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => false,
    }
}

/// JSON value equality as JSON Schema defines it: numbers compare by value
/// (`1` equals `1.0`), arrays and objects element-wise.
fn json_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| json_equal(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter().all(|(key, value)| {
                    y.get(key)
                        .map(|other| json_equal(value, other))
                        .unwrap_or(false)
                })
        }
        _ => a == b,
    }
}

pub fn validate(schema: &Value, value: &Value, path: &str) -> Result<()> {
    if let Some(t) = schema.get("type").and_then(Value::as_str) {
        if !type_ok(t, value) {
            return Err(perr("E_PARAM_INVALID", path, format!("expected {t}")));
        }
    }
    if let Some(options) = schema.get("enum").and_then(Value::as_array) {
        if !options.iter().any(|option| json_equal(option, value)) {
            return Err(perr(
                "E_PARAM_INVALID",
                path,
                "must be one of the enum values",
            ));
        }
    }
    if value.is_number() {
        let n = value.as_f64().unwrap_or(0.0);
        if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
            if n < min {
                return Err(perr("E_PARAM_INVALID", path, format!("must be >= {min}")));
            }
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
            if n > max {
                return Err(perr("E_PARAM_INVALID", path, format!("must be <= {max}")));
            }
        }
    }
    if let Some(s) = value.as_str() {
        if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
            if (s.chars().count() as u64) < min {
                return Err(perr("E_PARAM_INVALID", path, format!("shorter than {min}")));
            }
        }
        let max = schema
            .get("maxLength")
            .and_then(Value::as_u64)
            .unwrap_or(8_192);
        if (s.chars().count() as u64) > max {
            return Err(perr("E_PARAM_INVALID", path, format!("longer than {max}")));
        }
        if let Some(pattern) = schema.get("pattern").and_then(Value::as_str) {
            // Note: the Rust regex dialect is a subset of ECMA-262; divergence is
            // documented in the spec.
            let re = regex::Regex::new(pattern).map_err(|e| {
                perr(
                    "E_PARAM_SCHEMA_UNSUPPORTED",
                    path,
                    format!("invalid pattern: {e}"),
                )
            })?;
            if !re.is_match(s) {
                return Err(perr(
                    "E_PARAM_INVALID",
                    path,
                    format!("does not match {pattern:?}"),
                ));
            }
        }
    }
    if let Some(array) = value.as_array() {
        if array.len() > 64 {
            return Err(perr("E_PARAM_INVALID", path, "more than 64 items"));
        }
        if let Some(items) = schema.get("items") {
            for (i, item) in array.iter().enumerate() {
                validate(items, item, &format!("{path}[{i}]"))?;
            }
        }
    }
    if let Some(obj) = value.as_object() {
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for name in required {
                let name = name.as_str().unwrap_or("");
                if !obj.contains_key(name) {
                    return Err(perr(
                        "E_PARAM_INVALID",
                        &format!("{path}.{name}"),
                        "required property missing",
                    ));
                }
            }
        }
        let props = schema.get("properties").and_then(Value::as_object);
        for (name, item) in obj {
            match props.and_then(|p| p.get(name)) {
                Some(sub) => validate(sub, item, &format!("{path}.{name}"))?,
                None if schema.get("additionalProperties") == Some(&Value::Bool(false)) => {
                    return Err(perr(
                        "E_PARAM_INVALID",
                        &format!("{path}.{name}"),
                        format!("unexpected property {name:?}"),
                    ))
                }
                None => {}
            }
        }
    }
    Ok(())
}

pub fn validate_defaults(schema: &Value, path: &str) -> Result<()> {
    if let Some(default) = schema.get("default") {
        if let Err(exc) = validate(schema, default, path) {
            return Err(perr(
                "E_PARAM_DEFAULT_INVALID",
                path,
                format!("default does not validate: {}", exc.message),
            ));
        }
    }
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        for (name, sub) in props {
            validate_defaults(sub, &format!("{path}.{name}"))?;
        }
    }
    if let Some(items) = schema.get("items") {
        validate_defaults(items, &format!("{path}[]"))?;
    }
    Ok(())
}

/// Whether two param schemas describe clearly different values: different
/// JSON types (`integer` is a kind of `number`) or disjoint enums. Deliberately
/// conservative - it only reports mismatches that are unambiguous.
pub fn schemas_conflict(a: &Value, b: &Value) -> bool {
    fn type_name(schema: &Value) -> Option<&str> {
        schema.get("type").and_then(Value::as_str)
    }
    if let (Some(a_type), Some(b_type)) = (type_name(a), type_name(b)) {
        let numeric = |t: &str| t == "number" || t == "integer";
        if a_type != b_type && !(numeric(a_type) && numeric(b_type)) {
            return true;
        }
    }
    if let (Some(a_enum), Some(b_enum)) = (
        a.get("enum").and_then(Value::as_array),
        b.get("enum").and_then(Value::as_array),
    ) {
        if !a_enum.iter().any(|value| b_enum.contains(value)) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_and_validation() {
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["framework"],
            "properties": {
                "framework": {"type": "string", "enum": ["fastapi", "express"]},
                "severity": {"type": "string", "enum": ["low", "high"], "default": "low"}
            }
        });
        check_schema(&schema, "params").unwrap();
        validate_defaults(&schema, "params").unwrap();
        let value = apply_defaults(&schema, &json!({"framework": "fastapi"}));
        assert_eq!(value, json!({"framework": "fastapi", "severity": "low"}));
        validate(&schema, &value, "params").unwrap();
        let bad = apply_defaults(&schema, &json!({"framework": "rails"}));
        assert!(validate(&schema, &bad, "params").is_err());
    }

    #[test]
    fn rejects_unsupported_keywords() {
        let schema =
            json!({"type": "object", "properties": {"x": {"type": "string", "format": "uri"}}});
        assert!(check_schema(&schema, "params").is_err());
    }

    #[test]
    fn pattern_is_enforced() {
        let schema = json!({"type": "string", "pattern": "^[a-z]+$"});
        validate(&schema, &json!("abc"), "params").unwrap();
        assert!(validate(&schema, &json!("ABC"), "params").is_err());
    }
}
