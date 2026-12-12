use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::config::schema::McpServerDefinition;
use crate::mcp::{McpConnectionPool, McpToolAnnotations, McpToolSchema};
use crate::tool::Tool;
use crate::types::{MediaSource, ToolCallResult, ToolOutputPart};

pub struct McpServerConnection {
    pub tool_name: String,
    pub server_name: String,
    pub def: McpServerDefinition,
    pub cwd: Option<std::path::PathBuf>,
    pub pool: Arc<McpConnectionPool>,
}

pub struct McpTool {
    tool_name: String,
    tool_description: String,
    input_schema: Value,
    output_schema: Option<Value>,
    annotations: McpToolAnnotations,
    server_connection: McpServerConnection,
}

impl McpTool {
    pub fn new(
        server_id: &str,
        description: String,
        input_schema: Value,
        server_connection: McpServerConnection,
    ) -> Self {
        let tool_name = format!("{server_id}.{}", server_connection.tool_name);
        Self {
            tool_name,
            tool_description: description,
            input_schema,
            output_schema: None,
            annotations: McpToolAnnotations::default(),
            server_connection,
        }
    }

    pub fn from_schema(
        server_id: &str,
        schema: &McpToolSchema,
        server_connection: McpServerConnection,
    ) -> Self {
        let description = if schema.description.is_empty() {
            format!("MCP tool {} from server '{server_id}'", schema.name)
        } else {
            schema.description.clone()
        };
        Self::new(
            server_id,
            description,
            schema.input_schema.clone(),
            server_connection,
        )
        .with_output_schema(schema.output_schema.clone())
        .with_annotations(schema.annotations.clone())
    }

    pub fn with_output_schema(mut self, output_schema: Option<Value>) -> Self {
        self.output_schema = output_schema;
        self
    }

    pub fn with_annotations(mut self, annotations: McpToolAnnotations) -> Self {
        self.annotations = annotations;
        self
    }

    pub fn annotations(&self) -> &McpToolAnnotations {
        &self.annotations
    }
}

impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.tool_name
    }

    fn dynamic_code_spec(&self) -> Option<crate::tool::DynamicCodeSpec> {
        Some(crate::tool::DynamicCodeSpec {
            description: self.tool_description.clone(),
            input_schema: self.input_schema.clone(),
            output_schema: self.output_schema.clone(),
        })
    }

    fn mcp_annotations(&self) -> Option<&crate::mcp::McpToolAnnotations> {
        Some(&self.annotations)
    }

    fn execute(
        &self,
        input: Value,
        execution: crate::tool::trait_::ToolExecutionContext,
    ) -> Pin<Box<dyn Future<Output = ToolCallResult> + Send + '_>> {
        let pool = Arc::clone(&self.server_connection.pool);
        let meta = (!execution.session_id.is_empty())
            .then(|| serde_json::json!({ "session_id": execution.session_id }));
        let call = hub_call(&self.server_connection, input, meta, execution.cancel);
        Box::pin(async move {
            match pool.on_hub(call).await {
                Ok(output) => output,
                Err(e) => ToolCallResult::error(e.to_string()),
            }
        })
    }

    fn call_inner(&self, input: Value) -> ToolCallResult {
        let pool = Arc::clone(&self.server_connection.pool);
        match pool.block_on_hub(hub_call(
            &self.server_connection,
            input,
            None,
            CancellationToken::new(),
        )) {
            Ok(output) => output,
            Err(e) => ToolCallResult::error(e.to_string()),
        }
    }

    fn timeout(&self) -> Option<std::time::Duration> {
        Some(std::time::Duration::from_secs(
            self.server_connection
                .def
                .call_timeout_secs()
                .saturating_add(30),
        ))
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        self.annotations.is_read_only()
    }
}


/// Derive the MCP RPC safety-net timeout from the server's configured base
/// timeout and any per-call `timeout_ms` / `seconds` argument so MCP servers
/// can self-manage long-running tool budgets without being cut short at 60s.
fn effective_call_timeout_secs(base_secs: u64, input: &Value) -> u64 {
    const MAX_MCP_CALL_TIMEOUT_SECS: u64 = 1_800;
    const GRACE_SECS: u64 = 15;
    let mut requested_secs: u64 = 0;
    if let Some(ms) = input.get("timeout_ms").and_then(Value::as_f64) {
        if ms.is_finite() && ms > 0.0 {
            requested_secs = requested_secs.max((ms / 1000.0).ceil() as u64);
        }
    }
    if let Some(secs) = input.get("seconds").and_then(Value::as_f64) {
        if secs.is_finite() && secs > 0.0 {
            requested_secs = requested_secs.max(secs.ceil() as u64);
        }
    }
    let eff = if requested_secs > 0 {
        base_secs.max(requested_secs.saturating_add(GRACE_SECS))
    } else {
        base_secs
    };
    eff.min(MAX_MCP_CALL_TIMEOUT_SECS)
}

fn hub_call(
    conn: &McpServerConnection,
    input: Value,
    meta: Option<Value>,
    cancel: CancellationToken,
) -> impl Future<Output = ToolCallResult> + Send + 'static {
    let pool = Arc::clone(&conn.pool);
    let mcp_tool_name = conn.tool_name.clone();
    let def = conn.def.clone();
    let server_cwd = conn.cwd.clone();
    let server_key = conn.server_name.clone();
    let timeout_secs = effective_call_timeout_secs(def.call_timeout_secs(), &input);
    async move {
        match pool
            .call_on_hub(
                &server_key,
                &def,
                server_cwd,
                &mcp_tool_name,
                input,
                meta,
                timeout_secs,
                cancel,
            )
            .await
        {
            Ok(value) => convert_mcp_result(value),
            Err(e) => ToolCallResult::error(e.to_string()),
        }
    }
}

fn convert_mcp_result(value: Value) -> ToolCallResult {
    let is_error = value
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let structured = value
        .get("structuredContent")
        .filter(|v| !v.is_null())
        .cloned();

    let mut texts: Vec<String> = Vec::new();
    let mut parts: Vec<ToolOutputPart> = Vec::new();
    let mut non_text_items: Vec<Value> = Vec::new();

    if let Some(items) = value.get("content").and_then(Value::as_array) {
        for item in items {
            let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "text" => {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        texts.push(text.to_string());
                    }
                }
                "image" | "audio" | "video" | "document" | "pdf" => {
                    if let Some(part) = parse_mcp_media_item(kind, item) {
                        parts.push(part);
                    } else {
                        non_text_items.push(item.clone());
                    }
                }
                _ => non_text_items.push(item.clone()),
            }
        }
    } else if let Some(arr) = value.as_array() {
        for item in arr {
            if let Some(s) = item.as_str() {
                texts.push(s.to_string());
            } else if item.get("type").and_then(Value::as_str) == Some("text") {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    texts.push(text.to_string());
                }
            } else {
                non_text_items.push(item.clone());
            }
        }
    } else if let Some(s) = value.as_str() {
        texts.push(s.to_string());
    }

    let joined_text = texts.join("\n");
    if is_error {
        let msg = if !joined_text.is_empty() {
            joined_text
        } else {
            serde_json::to_string_pretty(&value)
                .unwrap_or_else(|_| "MCP tool returned isError".into())
        };
        return ToolCallResult::error(msg);
    }

    let data = if let Some(structured) = structured {
        structured
    } else if non_text_items.is_empty()
        && texts.len() == 1
        && let Ok(parsed @ (Value::Object(_) | Value::Array(_))) =
            serde_json::from_str::<Value>(&texts[0])
    {
        parsed
    } else if non_text_items.is_empty() {
        serde_json::json!({ "text": joined_text })
    } else {
        serde_json::json!({
            "text": joined_text,
            "items": non_text_items,
        })
    };

    let content = if !joined_text.is_empty() {
        joined_text
    } else {
        serde_json::to_string_pretty(&data).unwrap_or_default()
    };

    let mut result = if parts.is_empty() {
        ToolCallResult::ok(content)
    } else {
        ToolCallResult::ok_with_parts(content, parts)
    };
    result.data = Some(data);
    result
}

fn parse_mcp_media_item(kind: &str, item: &Value) -> Option<ToolOutputPart> {
    let default_mime = match kind {
        "audio" => "audio/wav",
        "video" => "video/mp4",
        "document" | "pdf" => "application/pdf",
        _ => "image/png",
    };
    let mime = item
        .get("mimeType")
        .or_else(|| item.get("mime_type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_mime)
        .to_string();
    let source = if let Some(data) = item
        .get("data")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        MediaSource::Url {
            url: format!("data:{mime};base64,{data}"),
        }
    } else if let Some(url) = item
        .get("url")
        .or_else(|| item.get("uri"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        MediaSource::Url {
            url: url.to_string(),
        }
    } else {
        return None;
    };
    match kind {
        "image" => Some(ToolOutputPart::image(source, mime)),
        "video" => Some(ToolOutputPart::video(source, mime)),
        "audio" => Some(ToolOutputPart::audio(source, mime)),
        "document" | "pdf" => Some(ToolOutputPart::pdf(source, mime)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::MediaKind;

    #[test]
    fn mcp_tool_extracts_structured_text_and_multimodal_parts() {
        let raw = serde_json::json!({
            "content": [
                { "type": "text", "text": "screenshot captured" },
                { "type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png" },
                { "type": "audio", "data": "UklGRg==", "mimeType": "audio/wav" }
            ],
            "isError": false
        });
        let result = convert_mcp_result(raw);
        assert!(result.error.is_none());
        assert_eq!(
            result.data,
            Some(serde_json::json!({ "text": "screenshot captured" }))
        );
        assert_eq!(result.parts.len(), 2);
        match &result.parts[0] {
            ToolOutputPart::Media { artifact } => {
                assert_eq!(artifact.kind, MediaKind::Image);
                assert_eq!(artifact.mime_type, "image/png");
            }
            other => panic!("expected image media part, got {other:?}"),
        }
        match &result.parts[1] {
            ToolOutputPart::Media { artifact } => {
                assert_eq!(artifact.kind, MediaKind::Audio);
                assert_eq!(artifact.mime_type, "audio/wav");
            }
            other => panic!("expected audio media part, got {other:?}"),
        }
    }

    #[test]
    fn mcp_is_error_produces_tool_error() {
        let raw = serde_json::json!({
            "content": [{ "type": "text", "text": "bad query" }],
            "isError": true
        });
        let result = convert_mcp_result(raw);
        assert!(result.error.is_some());
        assert_eq!(result.content, "bad query");
    }

    #[test]
    fn mcp_tool_forwards_output_schema_and_read_only_annotation() {
        let pool = Arc::new(McpConnectionPool::new());
        let schema = McpToolSchema {
            name: "read".into(),
            description: "Read file".into(),
            input_schema: serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
            output_schema: Some(
                serde_json::json!({ "type": "object", "properties": { "content": { "type": "string" } } }),
            ),
            annotations: McpToolAnnotations {
                read_only_hint: Some(true),
                destructive_hint: Some(false),
                ..Default::default()
            },
        };
        let tool = McpTool::from_schema(
            "coding",
            &schema,
            McpServerConnection {
                tool_name: "read".into(),
                server_name: "coding".into(),
                def: McpServerDefinition::default(),
                cwd: None,
                pool,
            },
        );
        assert!(tool.is_concurrency_safe(&serde_json::json!({})));
        let spec = tool.dynamic_code_spec().expect("dynamic spec");
        assert!(spec.output_schema.is_some());

        let write_schema = McpToolSchema {
            name: "write".into(),
            description: "Write file".into(),
            input_schema: serde_json::json!({ "type": "object" }),
            output_schema: None,
            annotations: McpToolAnnotations {
                read_only_hint: Some(false),
                destructive_hint: Some(true),
                ..Default::default()
            },
        };
        let write_tool = McpTool::from_schema(
            "coding",
            &write_schema,
            McpServerConnection {
                tool_name: "write".into(),
                server_name: "coding".into(),
                def: McpServerDefinition::default(),
                cwd: None,
                pool: Arc::new(McpConnectionPool::new()),
            },
        );
        assert!(!write_tool.is_concurrency_safe(&serde_json::json!({})));
    }
}
