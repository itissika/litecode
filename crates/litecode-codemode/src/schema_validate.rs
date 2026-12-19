use serde_json::{Map, Value};

const PREVIEW_CHARS: usize = 40;

pub fn parse_tool_arguments(arguments: &str) -> Result<Value, String> {
    serde_json::from_str(arguments).map_err(|e| format!("arguments were not valid JSON ({e})"))
}

pub fn invalid_input_for(tool: &str, detail: impl AsRef<str>) -> String {
    format!("invalid input for '{tool}': {}", detail.as_ref())
}

pub fn missing_parameter(path: &str) -> String {
    format!("missing required parameter '{path}'")
}

pub fn must_be_nonempty_string(path: &str) -> String {
    format!("parameter '{path}' must be a non-empty string")
}

pub fn must_be(path: &str, constraint: &str) -> String {
    format!("parameter '{path}' must be {constraint}")
}

pub fn unknown_parameter(path: &str) -> String {
    format!("unknown parameter '{path}'")
}

pub fn must_be_one_of(path: &str, allowed: &[&str], got: &str) -> String {
    let allowed: Vec<Value> = allowed.iter().map(|s| Value::String((*s).into())).collect();
    enum_error(path, &allowed, &Value::String(got.into()))
}

pub fn expected_type(path: &str, expected: &str, value: &Value) -> String {
    type_error(path, expected, value)
}

pub fn require_string<'a>(input: &'a Value, path: &str) -> Result<&'a str, String> {
    match input.get(path) {
        None => Err(missing_parameter(path)),
        Some(value) => require_string_value(value, path),
    }
}

pub fn require_string_value<'a>(value: &'a Value, path: &str) -> Result<&'a str, String> {
    value
        .as_str()
        .ok_or_else(|| type_error(path, "string", value))
}

pub fn require_nonempty_string<'a>(input: &'a Value, path: &str) -> Result<&'a str, String> {
    let s = require_string(input, path)?;
    if s.is_empty() {
        Err(must_be_nonempty_string(path))
    } else {
        Ok(s)
    }
}

pub fn require_nonempty_string_trimmed<'a>(
    input: &'a Value,
    path: &str,
) -> Result<&'a str, String> {
    let s = require_string(input, path)?;
    if s.trim().is_empty() {
        Err(must_be_nonempty_string(path))
    } else {
        Ok(s)
    }
}

pub fn schema_validate(schema: &Value, input: &Value) -> Result<(), String> {
    if is_unconstrained(schema) {
        return Ok(());
    }
    validate_node(schema, input, "")
}

fn is_unconstrained(schema: &Value) -> bool {
    let Some(obj) = schema.as_object() else {
        return true;
    };
    if obj.is_empty() {
        return true;
    }
    !obj.contains_key("type")
        && !obj.contains_key("enum")
        && !obj.contains_key("const")
        && !obj.contains_key("oneOf")
        && !obj.contains_key("anyOf")
        && !obj.contains_key("properties")
        && !obj.contains_key("items")
        && !obj.contains_key("required")
}

fn validate_node(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let Some(schema_obj) = schema.as_object() else {
        return Ok(());
    };
    if is_unconstrained(schema) {
        return Ok(());
    }

    if let Some(expected) = schema_obj.get("const")
        && expected != value
    {
        return Err(enum_error(path, std::slice::from_ref(expected), value));
    }

    if let Some(variants) = schema_obj.get("oneOf").and_then(Value::as_array) {
        let matches = variants
            .iter()
            .filter(|variant| validate_node(variant, value, path).is_ok())
            .count();
        if matches != 1 {
            return Err(one_of_error(path, value));
        }
    }

    if let Some(variants) = schema_obj.get("anyOf").and_then(Value::as_array) {
        let matched = variants
            .iter()
            .any(|variant| validate_node(variant, value, path).is_ok());
        if !matched {
            return Err(any_of_error(path, value));
        }
    }

    if let Some(enum_vals) = schema_obj.get("enum").and_then(Value::as_array)
        && !enum_vals.iter().any(|allowed| allowed == value)
    {
        return Err(enum_error(path, enum_vals, value));
    }

    if let Some(type_spec) = schema_obj.get("type") {
        match_type(type_spec, schema_obj, value, path)?;
    } else {
        if (schema_obj.contains_key("properties") || schema_obj.contains_key("required"))
            && let Value::Object(map) = value
        {
            validate_object(schema_obj, map, path)?;
        }
        if schema_obj.contains_key("items")
            && let Value::Array(items) = value
        {
            validate_array_items(schema_obj, items, path)?;
        }
    }
    Ok(())
}

fn match_type(
    type_spec: &Value,
    schema_obj: &Map<String, Value>,
    value: &Value,
    path: &str,
) -> Result<(), String> {
    let types = collect_types(type_spec);
    if types.is_empty() {
        return Ok(());
    }
    if types.iter().any(|t| type_matches(t, value)) {
        if types.contains(&"object")
            && let Value::Object(map) = value
        {
            validate_object(schema_obj, map, path)?;
        }
        if types.contains(&"array")
            && let Value::Array(items) = value
        {
            validate_array_items(schema_obj, items, path)?;
        }
        enforce_numeric_bounds(schema_obj, value, path)?;
        return Ok(());
    }
    Err(type_error(path, &expected_label(&types), value))
}

fn collect_types(type_spec: &Value) -> Vec<&str> {
    match type_spec {
        Value::String(s) => vec![s.as_str()],
        Value::Array(arr) => arr.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "integer" => is_json_integer(value),
        "number" => value.is_number(),
        _ => true,
    }
}

fn is_json_integer(value: &Value) -> bool {
    let Value::Number(n) = value else {
        return false;
    };
    if n.is_i64() || n.is_u64() {
        return true;
    }
    n.as_f64()
        .is_some_and(|f| f.is_finite() && f.fract() == 0.0)
}

fn enforce_numeric_bounds(
    schema_obj: &Map<String, Value>,
    value: &Value,
    path: &str,
) -> Result<(), String> {
    let Some(actual) = value.as_f64() else {
        return Ok(());
    };
    if let Some(min) = schema_obj.get("minimum").and_then(Value::as_f64)
        && actual < min
    {
        return Err(must_be(path, &format!("greater than or equal to {min}")));
    }
    if let Some(max) = schema_obj.get("maximum").and_then(Value::as_f64)
        && actual > max
    {
        return Err(must_be(path, &format!("less than or equal to {max}")));
    }
    Ok(())
}

fn validate_object(
    schema_obj: &Map<String, Value>,
    map: &Map<String, Value>,
    path: &str,
) -> Result<(), String> {
    if let Some(required) = schema_obj.get("required").and_then(Value::as_array) {
        for key in required.iter().filter_map(Value::as_str) {
            if !map.contains_key(key) {
                return Err(missing_parameter(&child_path(path, key)));
            }
        }
    }
    let properties = schema_obj.get("properties").and_then(Value::as_object);
    if schema_obj.get("additionalProperties") == Some(&Value::Bool(false)) {
        let unknown = map
            .keys()
            .filter(|key| properties.is_none_or(|props| !props.contains_key(*key)))
            .min();
        if let Some(key) = unknown {
            return Err(unknown_parameter(&child_path(path, key)));
        }
    }
    let Some(properties) = properties else {
        return Ok(());
    };
    for (key, prop_schema) in properties {
        let Some(child) = map.get(key) else {
            continue;
        };
        validate_node(prop_schema, child, &child_path(path, key))?;
    }
    Ok(())
}

fn validate_array_items(
    schema_obj: &Map<String, Value>,
    items: &[Value],
    path: &str,
) -> Result<(), String> {
    if let Some(min_items) = schema_obj.get("minItems").and_then(Value::as_u64)
        && (items.len() as u64) < min_items
    {
        return Err(must_be(
            path,
            &format!("an array with at least {min_items} item(s)"),
        ));
    }
    let Some(items_schema) = schema_obj.get("items") else {
        return Ok(());
    };
    match items_schema {
        Value::Array(tuple) => {
            for (i, (schema, value)) in tuple.iter().zip(items.iter()).enumerate() {
                validate_node(schema, value, &index_path(path, i))?;
            }
        }
        schema => {
            for (i, value) in items.iter().enumerate() {
                validate_node(schema, value, &index_path(path, i))?;
            }
        }
    }
    Ok(())
}

fn child_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

fn index_path(path: &str, i: usize) -> String {
    if path.is_empty() {
        format!("[{i}]")
    } else {
        format!("{path}[{i}]")
    }
}

fn type_error(path: &str, expected: &str, value: &Value) -> String {
    let got = got_clause(value);
    if path.is_empty() {
        format!("expected {expected}, got {got}")
    } else {
        format!("parameter '{path}' expected {expected}, got {got}")
    }
}

fn one_of_error(path: &str, value: &Value) -> String {
    variant_error(path, "exactly one matching oneOf", value)
}

fn any_of_error(path: &str, value: &Value) -> String {
    variant_error(path, "at least one matching anyOf", value)
}

fn variant_error(path: &str, expected: &str, value: &Value) -> String {
    let got = got_clause(value);
    if path.is_empty() {
        format!("expected {expected} variant, got {got}")
    } else {
        format!("parameter '{path}' expected {expected} variant, got {got}")
    }
}

fn enum_error(path: &str, allowed: &[Value], value: &Value) -> String {
    let names = allowed
        .iter()
        .map(enum_token)
        .collect::<Vec<_>>()
        .join(", ");
    let got = got_clause(value);
    if path.is_empty() {
        format!("expected one of {names}, got {got}")
    } else {
        format!("parameter '{path}' expected one of {names}, got {got}")
    }
}

fn enum_token(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn expected_label(types: &[&str]) -> String {
    if types.len() == 1 {
        types[0].to_string()
    } else {
        types.join(" or ")
    }
}

fn got_clause(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(b) => format!("boolean {b}"),
        Value::Number(n) => {
            let kind = if is_json_integer(value) {
                "integer"
            } else {
                "number"
            };
            format!("{kind} {n}")
        }
        Value::String(s) => format!("string {}", preview_string(s)),
        Value::Array(_) => format!("array {}", truncate_json(value)),
        Value::Object(_) => format!("object {}", truncate_json(value)),
    }
}

fn preview_string(s: &str) -> String {
    truncate_json(&Value::String(s.to_string()))
}

fn truncate_json(value: &Value) -> String {
    let raw = value.to_string();
    if raw.chars().count() <= PREVIEW_CHARS {
        return raw;
    }
    let kept: String = raw.chars().take(PREVIEW_CHARS).collect();
    format!("{kept}…")
}
