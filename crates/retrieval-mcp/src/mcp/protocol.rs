use serde::Serialize;
use serde_json::{Value, json};

pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";

pub fn negotiate_protocol(client_version: Option<&str>) -> &'static str {
    if let Some(v) = client_version {
        for &supported in SUPPORTED_PROTOCOL_VERSIONS {
            if supported == v {
                return supported;
            }
        }
    }
    DEFAULT_PROTOCOL_VERSION
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: String,
    pub title: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub annotations: ToolAnnotations,
}

#[derive(Debug, Clone)]
pub struct ToolCallOutcome {
    pub is_error: bool,
    pub text: String,
    pub structured: Option<Value>,
}

impl ToolCallOutcome {
    pub fn ok(text: impl Into<String>, structured: Value) -> Self {
        Self {
            is_error: false,
            text: text.into(),
            structured: Some(structured),
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            is_error: true,
            text: msg.into(),
            structured: None,
        }
    }

    pub fn into_mcp_result(self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "content".into(),
            json!([{ "type": "text", "text": self.text }]),
        );
        if let Some(s) = self.structured {
            obj.insert("structuredContent".into(), s);
        }
        if self.is_error {
            obj.insert("isError".into(), Value::Bool(true));
        }
        Value::Object(obj)
    }
}

pub fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

pub fn jsonrpc_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}
