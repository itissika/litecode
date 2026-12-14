use std::path::PathBuf;

use serde::Serialize;
use serde_json::{Value, json};

use crate::bridges::{
    LspDiagnosticItem, LspLocation, LspQueryRequest, LspQueryResponse, LspSymbolItem,
};
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::ToolContext;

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
                        "line": { "type": "integer", "minimum": 1 },
                        "character": { "type": "integer", "minimum": 1 },
                        "end_line": { "type": "integer", "minimum": 1 },
                        "end_character": { "type": "integer", "minimum": 1 }
                    },
                    "required": ["path", "line", "character"],
                    "additionalProperties": false
                }
            },
            "state": { "type": "string", "description": "LSP readiness state (e.g. ready, indexing, unavailable)." },
            "truncated": { "type": "boolean", "description": "True if results were capped." },
            "content_modified": { "type": "boolean", "description": "True if the file changed while querying." }
        },
        "required": ["locations", "state", "truncated", "content_modified"],
        "additionalProperties": false
    })
}

fn hover_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "markdown": { "type": "string" },
            "state": { "type": "string", "description": "LSP readiness state (e.g. ready, indexing, unavailable)." },
            "content_modified": { "type": "boolean", "description": "True if the file changed while querying." }
        },
        "required": ["markdown", "state", "content_modified"],
        "additionalProperties": false
    })
}

fn diagnostics_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "items": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "line": { "type": "integer", "minimum": 1 },
                        "character": { "type": "integer", "minimum": 1 },
                        "severity": { "type": "string" },
                        "message": { "type": "string" },
                        "source": { "type": "string" },
                        "code": { "type": "string" }
                    },
                    "required": ["path", "line", "character", "severity", "message"],
                    "additionalProperties": false
                }
            },
            "state": { "type": "string", "description": "LSP readiness state (e.g. ready, indexing, unavailable)." },
            "truncated": { "type": "boolean", "description": "True if results were capped." },
            "content_modified": { "type": "boolean", "description": "True if the file changed while querying." }
        },
        "required": ["items", "state", "truncated", "content_modified"],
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
                        "line": { "type": "integer", "minimum": 1 },
                        "character": { "type": "integer", "minimum": 1 },
                        "end_line": { "type": "integer", "minimum": 1 },
                        "end_character": { "type": "integer", "minimum": 1 },
                        "path": { "type": "string" }
                    },
                    "required": ["name", "kind", "line", "character"],
                    "additionalProperties": false
                }
            },
            "state": { "type": "string", "description": "LSP readiness state (e.g. ready, indexing, unavailable)." },
            "truncated": { "type": "boolean", "description": "True if results were capped." },
            "content_modified": { "type": "boolean", "description": "True if the file changed while querying." }
        },
        "required": ["symbols", "state", "truncated", "content_modified"],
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
    state: String,
    truncated: bool,
    content_modified: bool,
}

#[derive(Serialize)]
struct HoverOutput {
    markdown: String,
    state: String,
    content_modified: bool,
}

#[derive(Serialize)]
struct DiagnosticsOutput {
    items: Vec<LspDiagnosticItem>,
    state: String,
    truncated: bool,
    content_modified: bool,
}

#[derive(Serialize)]
struct SymbolsOutput {
    symbols: Vec<LspSymbolItem>,
    state: String,
    truncated: bool,
    content_modified: bool,
}

pub async fn execute(name: &str, args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let req = match parse_request(name, &args) {
        Ok(r) => r,
        Err(msg) => return ToolCallOutcome::err(msg),
    };

    match ctx.bridges.lsp.query(req, &ctx.cancel).await {
        Ok(resp) => present_response(resp),
        Err(err) => ToolCallOutcome::err(err.to_string()),
    }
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
                    .map(|l| format!("{}:{}:{}", l.path, l.line, l.character))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let out = LocationsOutput {
                locations,
                state,
                truncated,
                content_modified,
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
                state,
                content_modified,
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
                items,
                state,
                truncated,
                content_modified,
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
                        Some(p) => format!("{} {} ({}:{})", s.kind, s.name, p, s.line),
                        None => format!("{} {} (L{})", s.kind, s.name, s.line),
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let out = SymbolsOutput {
                symbols,
                state,
                truncated,
                content_modified,
            };
            ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
        }
    }
}

