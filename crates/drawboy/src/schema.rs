//! Tool arguments at the trust boundary: what the model sent is normalized and checked against the
//! tool's own input schema before anything acts on it — before an approval card shows it to a
//! human, and before the tool runs. A violation becomes an error value the model reads and
//! corrects in its next round; the tool never sees malformed input.
//!
//! Normalization is lossless and schema-directed, covering the shapes models habitually emit:
//! a null for an optional field (dropped), an object double-encoded as a JSON string (parsed), and
//! a stringly scalar where the schema asks for a number, integer, or boolean (converted). Anything
//! the schema composes (`anyOf`, `oneOf`, `allOf`, `$ref`) is validated as sent.

use serde_json::{Map, Number, Value, json};

/// How many violations an error value lists — enough to fix several at once without flooding the
/// model's context.
const MAX_REPORTED_VIOLATIONS: usize = 10;

/// A tool's compiled input schema.
pub(crate) struct ArgumentSchema {
    schema: Value,
    validator: jsonschema::Validator,
}

impl ArgumentSchema {
    /// Compile a tool's declared schema. Fails only for a schema that is itself invalid — a host
    /// programming error.
    pub(crate) fn compile(schema: Value) -> Result<Self, String> {
        let validator = jsonschema::validator_for(&schema).map_err(|error| error.to_string())?;
        Ok(Self { schema, validator })
    }

    /// The declared schema, as the model reads it.
    pub(crate) fn schema(&self) -> &Value {
        &self.schema
    }

    /// Normalize `input` and validate it. `Ok` is the input the tool will receive; `Err` is the
    /// error the model reads, naming every violation.
    pub(crate) fn check(&self, tool: &str, input: Value) -> Result<Value, Value> {
        let input = normalize(&self.schema, input);
        let violations: Vec<Value> = self
            .validator
            .iter_errors(&input)
            .take(MAX_REPORTED_VIOLATIONS)
            .map(|error| {
                let path = error.instance_path().as_str();
                json!({
                    "path": if path.is_empty() { "/" } else { path },
                    "problem": error.masked_with("the value").to_string(),
                })
            })
            .collect();
        if violations.is_empty() {
            Ok(input)
        } else {
            Err(json!({
                "message": format!(
                    "the input of '{tool}' does not match its schema; correct it and call the tool again"
                ),
                "violations": violations,
            }))
        }
    }
}

/// The JSON types a schema's `type` keyword allows (empty when it does not constrain the type).
fn declared_types(schema: &Value) -> Vec<&str> {
    match schema.get("type") {
        Some(Value::String(kind)) => vec![kind.as_str()],
        Some(Value::Array(kinds)) => kinds.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

/// Whether `value` already has one of `types` (JSON Schema semantics: an integer is a number).
fn has_type(value: &Value, types: &[&str]) -> bool {
    types.iter().any(|kind| match *kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        _ => false,
    })
}

fn normalize(schema: &Value, value: Value) -> Value {
    let types = declared_types(schema);
    let value = if types.is_empty() || has_type(&value, &types) {
        value
    } else {
        coerce(value, &types)
    };
    match value {
        Value::Object(object) => Value::Object(normalize_object(schema, object)),
        Value::Array(items) => match schema.get("items") {
            Some(item_schema) if item_schema.is_object() => Value::Array(
                items
                    .into_iter()
                    .map(|item| normalize(item_schema, item))
                    .collect(),
            ),
            _ => Value::Array(items),
        },
        other => other,
    }
}

fn normalize_object(schema: &Value, object: Map<String, Value>) -> Map<String, Value> {
    let properties = schema.get("properties").and_then(Value::as_object);
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    object
        .into_iter()
        .filter_map(|(key, value)| {
            let property = properties.and_then(|properties| properties.get(&key));
            if value.is_null()
                && !required.contains(&key.as_str())
                && property.is_some_and(|property| {
                    let types = declared_types(property);
                    !types.is_empty() && !types.contains(&"null")
                })
            {
                return None;
            }
            let value = match property {
                Some(property) => normalize(property, value),
                None => value,
            };
            Some((key, value))
        })
        .collect()
}

/// Convert a scalar the model sent as the wrong JSON type into the first declared type it
/// converts to losslessly; anything else is returned unchanged for validation to report.
fn coerce(value: Value, types: &[&str]) -> Value {
    for kind in types {
        let converted = match (*kind, &value) {
            ("object", Value::String(text)) => serde_json::from_str::<Value>(text.trim())
                .ok()
                .filter(Value::is_object),
            ("array", Value::String(text)) => serde_json::from_str::<Value>(text.trim())
                .ok()
                .filter(Value::is_array),
            ("integer", Value::String(text)) => {
                let text = text.trim();
                text.parse::<i64>()
                    .map(Value::from)
                    .or_else(|_| text.parse::<u64>().map(Value::from))
                    .ok()
            }
            ("number", Value::String(text)) => text
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .and_then(|number| {
                    // Keep integral values integral: "3" means 3, not 3.0.
                    if number.fract() == 0.0 && number.abs() < 9.0e15 {
                        Some(Value::from(number as i64))
                    } else {
                        Number::from_f64(number).map(Value::Number)
                    }
                }),
            ("boolean", Value::String(text)) => match text.trim() {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            ("string", Value::Number(number)) => Some(Value::String(number.to_string())),
            ("string", Value::Bool(flag)) => Some(Value::String(flag.to_string())),
            _ => None,
        };
        if let Some(converted) = converted {
            return converted;
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> ArgumentSchema {
        ArgumentSchema::compile(json!({
            "type": "object",
            "properties": {
                "title": { "type": "string", "minLength": 1 },
                "count": { "type": "integer" },
                "ratio": { "type": "number" },
                "pinned": { "type": "boolean" },
                "note": { "type": "string" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "meta": {
                    "type": "object",
                    "properties": { "depth": { "type": "integer" } },
                },
                "maybe": { "type": ["string", "null"] },
            },
            "required": ["title"],
            "additionalProperties": false,
        }))
        .unwrap()
    }

    #[test]
    fn stringly_scalars_and_optional_nulls_are_normalized() {
        let checked = schema()
            .check(
                "save_note",
                json!({
                    "title": "milk",
                    "count": " 3 ",
                    "ratio": "0.5",
                    "pinned": "true",
                    "note": null,
                    "tags": [7, true],
                    "meta": "{\"depth\": \"2\"}",
                    "maybe": null,
                }),
            )
            .unwrap();
        assert_eq!(
            checked,
            json!({
                "title": "milk",
                "count": 3,
                "ratio": 0.5,
                "pinned": true,
                "tags": ["7", "true"],
                "meta": { "depth": 2 },
                "maybe": null,
            })
        );
    }

    #[test]
    fn integral_numbers_stay_integral() {
        let checked = ArgumentSchema::compile(json!({"type": "number"}))
            .unwrap()
            .check("t", json!("4"))
            .unwrap();
        assert_eq!(checked, json!(4));
    }

    #[test]
    fn violations_become_a_model_facing_error_value() {
        let error = schema()
            .check(
                "save_note",
                json!({ "title": "", "count": "many", "extra": 1 }),
            )
            .unwrap_err();
        assert!(error["message"].as_str().unwrap().contains("save_note"));
        let paths: Vec<&str> = error["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|violation| violation["path"].as_str().unwrap())
            .collect();
        assert!(paths.contains(&"/title"), "{paths:?}");
        assert!(paths.contains(&"/count"), "{paths:?}");
        assert!(paths.contains(&"/"), "{paths:?}");
    }

    #[test]
    fn required_nulls_are_reported_not_dropped() {
        let error = schema()
            .check("save_note", json!({ "title": null }))
            .unwrap_err();
        assert_eq!(error["violations"][0]["path"], "/title");
    }

    #[test]
    fn an_invalid_schema_is_refused_at_compile_time() {
        assert!(ArgumentSchema::compile(json!({ "type": 12 })).is_err());
    }
}
