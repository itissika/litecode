use std::path::PathBuf;

use serde::Serialize;
use serde_json::{Value, json};

use crate::bridges::{
    BridgeError, LspDiagnosticItem, LspLocation, LspQueryRequest, LspQueryResponse, LspSymbolItem,
};
use crate::fs_util::{display_path, resolve_path_sandboxed};
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::{ToolContext, diagnostic_item_schema};

fn is_false(b: &bool) -> bool {
    !*b
}

fn readonly_annotations() -> ToolAnnotations {
    ToolAnnotations {
        read_only_hint: true,
        destructive_hint: false,
        idempotent_hint: true,
        open_world_hint: false,
    }
}

fn position_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "minLength": 1,
                "description": "Path to the source file (relative to workspace or absolute)."
            },
            "line": {
                "type": "integer",
                "minimum": 1,
                "description": "1-based line number."
            },
            "character": {
                "type": "integer",
                "minimum": 1,
                "description": "1-based UTF-16 character column."
            }
        },
        "required": ["path", "line", "character"],
        "additionalProperties": false
    })
}

fn file_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "minLength": 1,
                "description": "Path to the source file (relative to workspace or absolute)."
            }
        },
        "required": ["path"],
        "additionalProperties": false
    })
}

fn locations_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "locations": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "start_line": { "type": "integer", "minimum": 1 },
                        "start_character": { "type": "integer", "minimum": 1 },
                        "end_line": { "type": "integer", "minimum": 1 },
                        "end_character": { "type": "integer", "minimum": 1 }
                    },
                    "required": ["path", "start_line", "start_character"],
                    "additionalProperties": false
                }
            },
            "status": { "type": "string", "description": "LSP readiness status (e.g. ready, indexing, not_found, unavailable)." },
            "has_more": { "type": "boolean" },
            "content_modified": { "type": "boolean", "description": "Present when true if the file changed while querying." },
            "notice": { "type": "string" }
        },
        "required": ["locations", "status", "has_more"],
        "additionalProperties": false
    })
}

fn hover_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "markdown": { "type": "string" },
            "status": { "type": "string", "description": "LSP readiness status (e.g. ready, indexing, not_found, unavailable)." },
            "content_modified": { "type": "boolean", "description": "Present when true if the file changed while querying." },
            "notice": { "type": "string" }
        },
        "required": ["markdown", "status"],
        "additionalProperties": false
    })
}

fn diagnostics_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "diagnostics": {
                "type": "array",
                "items": diagnostic_item_schema()
            },
            "status": { "type": "string", "description": "LSP readiness status (e.g. ready, indexing, not_found, unavailable)." },
            "has_more": { "type": "boolean" },
            "content_modified": { "type": "boolean", "description": "Present when true if the file changed while querying." },
            "notice": { "type": "string" }
        },
        "required": ["diagnostics", "status", "has_more"],
        "additionalProperties": false
    })
}

fn symbols_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "symbols": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" },
                        "kind": { "type": "string" },
                        "start_line": { "type": "integer", "minimum": 1 },
                        "start_character": { "type": "integer", "minimum": 1 },
                        "end_line": { "type": "integer", "minimum": 1 },
                        "end_character": { "type": "integer", "minimum": 1 },
                        "path": { "type": "string" }
                    },
                    "required": ["name", "kind", "start_line", "start_character"],
                    "additionalProperties": false
                }
            },
            "status": { "type": "string", "description": "LSP readiness status (e.g. ready, indexing, not_found, unavailable)." },
            "has_more": { "type": "boolean" },
            "content_modified": { "type": "boolean", "description": "Present when true if the file changed while querying." },
            "notice": { "type": "string" }
        },
        "required": ["symbols", "status", "has_more"],
        "additionalProperties": false
    })
}

pub fn definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "go_to_definition".into(),
            title: "Go to Definition".into(),
            description: "Jump to the definition(s) of a symbol at a 1-based file line and UTF-16 character via LSP.".into(),
            input_schema: position_input_schema(),
            output_schema: Some(locations_output_schema()),
            annotations: readonly_annotations(),
        },
        ToolDefinition {
            name: "find_references".into(),
            title: "Find References".into(),
            description: "Find all references to a symbol at a 1-based file line and UTF-16 character via LSP.".into(),
            input_schema: position_input_schema(),
            output_schema: Some(locations_output_schema()),
            annotations: readonly_annotations(),
        },
        ToolDefinition {
            name: "hover".into(),
            title: "Hover Documentation".into(),
            description: "Retrieve type signature and documentation markdown for a symbol at a 1-based position via LSP.".into(),
            input_schema: position_input_schema(),
            output_schema: Some(hover_output_schema()),
            annotations: readonly_annotations(),
        },
        ToolDefinition {
            name: "diagnostics".into(),
            title: "File Diagnostics".into(),
            description: "Retrieve current LSP diagnostics (errors/warnings) for a source file.".into(),
            input_schema: file_input_schema(),
            output_schema: Some(diagnostics_output_schema()),
            annotations: readonly_annotations(),
        },
        ToolDefinition {
            name: "document_symbol".into(),
            title: "Document Symbols".into(),
            description: "List the symbol outline (functions, structs, classes, methods) of a source file via LSP.".into(),
            input_schema: file_input_schema(),
            output_schema: Some(symbols_output_schema()),
            annotations: readonly_annotations(),
        },
        ToolDefinition {
            name: "workspace_symbol".into(),
            title: "Workspace Symbols".into(),
            description: "Search symbols across the workspace by name query via LSP.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Symbol name query."
                    },
                    "path": {
                        "type": "string",
                        "description": "Optional file path hint to select a specific language server."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            output_schema: Some(symbols_output_schema()),
            annotations: readonly_annotations(),
        },
        ToolDefinition {
            name: "go_to_implementation".into(),
            title: "Go to Implementation".into(),
            description: "Find implementations of a trait, interface, or abstract method at a 1-based position via LSP.".into(),
            input_schema: position_input_schema(),
            output_schema: Some(locations_output_schema()),
            annotations: readonly_annotations(),
        },
    ]
}

#[derive(Serialize)]
struct LocationsOutput {
    locations: Vec<LspLocation>,
    status: String,
    has_more: bool,
    #[serde(skip_serializing_if = "is_false")]
    content_modified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
}

#[derive(Serialize)]
struct HoverOutput {
    markdown: String,
    status: String,
    #[serde(skip_serializing_if = "is_false")]
    content_modified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
}

#[derive(Serialize)]
struct DiagnosticsOutput {
    diagnostics: Vec<LspDiagnosticItem>,
    status: String,
    has_more: bool,
    #[serde(skip_serializing_if = "is_false")]
    content_modified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
}

#[derive(Serialize)]
struct SymbolsOutput {
    symbols: Vec<LspSymbolItem>,
    status: String,
    has_more: bool,
    #[serde(skip_serializing_if = "is_false")]
    content_modified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
}

pub async fn execute(name: &str, args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let req = match parse_request(name, &args) {
        Ok(r) => r,
        Err(msg) => return ToolCallOutcome::err(msg),
    };

    if let Some(target_path) = request_file_path(&req) {
        let raw = target_path.to_string_lossy();
        let resolved =
            match resolve_path_sandboxed(&ctx.workspace_root, &raw, ctx.config.sandbox) {
                Ok(p) => p,
                Err(e) => return ToolCallOutcome::err(e),
            };
        if !resolved.is_file() {
            let shown = display_path(&ctx.workspace_root, &resolved);
            return soft_unavailable_outcome(
                &req,
                "not_found",
                format!("file not found: {shown}"),
            );
        }
    }

    match ctx.bridges.lsp.query(req.clone(), &ctx.cancel).await {
        Ok(resp) => present_response(resp),
        Err(BridgeError::Unavailable(msg)) => {
            let status = classify_unavailable_status(&msg);
            soft_unavailable_outcome(&req, status, msg)
        }
        Err(err) => ToolCallOutcome::err(err.to_string()),
    }
}

fn request_file_path(req: &LspQueryRequest) -> Option<&std::path::Path> {
    match req {
        LspQueryRequest::GoToDefinition { path, .. }
        | LspQueryRequest::FindReferences { path, .. }
        | LspQueryRequest::GoToImplementation { path, .. }
        | LspQueryRequest::Hover { path, .. }
        | LspQueryRequest::Diagnostics { path }
        | LspQueryRequest::DocumentSymbol { path } => Some(path.as_path()),
        LspQueryRequest::WorkspaceSymbol { .. } => None,
    }
}

fn classify_unavailable_status(msg: &str) -> &'static str {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("disabled") {
        "disabled"
    } else if lower.contains("no language server") || lower.contains("unsupported") {
        "unsupported_language"
    } else if lower.contains("not found") || lower.contains("install") || lower.contains("missing")
    {
        "server_missing"
    } else {
        "unavailable"
    }
}

fn soft_unavailable_outcome(
    req: &LspQueryRequest,
    status: &'static str,
    notice: String,
) -> ToolCallOutcome {
    let data = match req {
        LspQueryRequest::GoToDefinition { .. }
        | LspQueryRequest::FindReferences { .. }
        | LspQueryRequest::GoToImplementation { .. } => serde_json::to_value(LocationsOutput {
            locations: Vec::new(),
            status: status.into(),
            has_more: false,
            content_modified: false,
            notice: Some(notice.clone()),
        })
        .unwrap(),
        LspQueryRequest::Hover { .. } => serde_json::to_value(HoverOutput {
            markdown: String::new(),
            status: status.into(),
            content_modified: false,
            notice: Some(notice.clone()),
        })
        .unwrap(),
        LspQueryRequest::Diagnostics { .. } => serde_json::to_value(DiagnosticsOutput {
            diagnostics: Vec::new(),
            status: status.into(),
            has_more: false,
            content_modified: false,
            notice: Some(notice.clone()),
        })
        .unwrap(),
        LspQueryRequest::DocumentSymbol { .. } | LspQueryRequest::WorkspaceSymbol { .. } => {
            serde_json::to_value(SymbolsOutput {
                symbols: Vec::new(),
                status: status.into(),
                has_more: false,
                content_modified: false,
                notice: Some(notice.clone()),
            })
            .unwrap()
        }
    };
    ToolCallOutcome::ok(notice, data)
}

fn parse_request(name: &str, args: &Value) -> Result<LspQueryRequest, String> {
    let Some(obj) = args.as_object() else {
        return Err("arguments must be a JSON object".into());
    };
    match name {
        "go_to_definition" | "find_references" | "go_to_implementation" | "hover" => {
            reject_unknown(obj, &["path", "line", "character"])?;
            let path = require_nonempty_path(obj, "path")?;
            let line = require_pos_u32(obj, "line")?;
            let character = require_pos_u32(obj, "character")?;
            Ok(match name {
                "go_to_definition" => LspQueryRequest::GoToDefinition {
                    path,
                    line,
                    character,
                },
                "find_references" => LspQueryRequest::FindReferences {
                    path,
                    line,
                    character,
                },
                "go_to_implementation" => LspQueryRequest::GoToImplementation {
                    path,
                    line,
                    character,
                },
                _ => LspQueryRequest::Hover {
                    path,
                    line,
                    character,
                },
            })
        }
        "diagnostics" | "document_symbol" => {
            reject_unknown(obj, &["path"])?;
            let path = require_nonempty_path(obj, "path")?;
            Ok(if name == "diagnostics" {
                LspQueryRequest::Diagnostics { path }
            } else {
                LspQueryRequest::DocumentSymbol { path }
            })
        }
        "workspace_symbol" => {
            reject_unknown(obj, &["query", "path"])?;
            let query = match obj.get("query").and_then(Value::as_str) {
                Some(s) if !s.trim().is_empty() => s.trim().to_string(),
                _ => return Err("parameter 'query' must be a non-empty string".into()),
            };
            let path = match obj.get("path") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.trim().is_empty() => None,
                Some(Value::String(s)) => Some(PathBuf::from(s.trim())),
                _ => return Err("parameter 'path' must be a string".into()),
            };
            Ok(LspQueryRequest::WorkspaceSymbol { query, path })
        }
        _ => Err(format!("unknown LSP tool: {name}")),
    }
}

fn reject_unknown(obj: &serde_json::Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown parameter '{key}'"));
        }
    }
    Ok(())
}

fn require_nonempty_path(
    obj: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<PathBuf, String> {
    match obj.get(field).and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => Ok(PathBuf::from(s.trim())),
        _ => Err(format!("parameter '{field}' must be a non-empty string")),
    }
}

fn require_pos_u32(obj: &serde_json::Map<String, Value>, field: &str) -> Result<u32, String> {
    let Some(val) = obj.get(field).and_then(Value::as_i64) else {
        return Err(format!("parameter '{field}' must be a positive integer"));
    };
    if val < 1 || val > u32::MAX as i64 {
        return Err(format!("parameter '{field}' must be >= 1"));
    }
    Ok(val as u32)
}

fn present_response(resp: LspQueryResponse) -> ToolCallOutcome {
    match resp {
        LspQueryResponse::Locations {
            locations,
            state,
            truncated,
            content_modified,
        } => {
            let summary = if locations.is_empty() {
                "No locations found.".to_string()
            } else {
                locations
                    .iter()
                    .map(|l| format!("{}:{}:{}", l.path, l.start_line, l.start_character))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let out = LocationsOutput {
                locations,
                status: state,
                has_more: truncated,
                content_modified,
                notice: None,
            };
            ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
        }
        LspQueryResponse::Hover {
            markdown,
            state,
            content_modified,
        } => {
            let summary = if markdown.is_empty() {
                "No hover information available.".to_string()
            } else {
                markdown.clone()
            };
            let out = HoverOutput {
                markdown,
                status: state,
                content_modified,
                notice: None,
            };
            ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
        }
        LspQueryResponse::Diagnostics {
            items,
            state,
            truncated,
            content_modified,
        } => {
            let summary = if items.is_empty() {
                "No diagnostics.".to_string()
            } else {
                items
                    .iter()
                    .map(|d| format!("{}:{}:{} [{}] {}", d.path, d.line, d.character, d.severity, d.message))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let out = DiagnosticsOutput {
                diagnostics: items,
                status: state,
                has_more: truncated,
                content_modified,
                notice: None,
            };
            ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
        }
        LspQueryResponse::Symbols {
            symbols,
            state,
            truncated,
            content_modified,
        } => {
            let summary = if symbols.is_empty() {
                "No symbols found.".to_string()
            } else {
                symbols
                    .iter()
                    .map(|s| match &s.path {
                        Some(p) => format!("{} {} ({}:{})", s.kind, s.name, p, s.start_line),
                        None => format!("{} {} (L{})", s.kind, s.name, s.start_line),
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let out = SymbolsOutput {
                symbols,
                status: state,
                has_more: truncated,
                content_modified,
                notice: None,
            };
            ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
        }
    }
}

