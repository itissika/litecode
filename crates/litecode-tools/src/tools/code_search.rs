use serde_json::{Value, json};

use litecode_retrieval::{
    CodeSearchRequest, CodeSearchToolClamp as ClampNote, CodeSearchToolHit as OutputHit,
    CodeSearchToolOutput as CodeSearchOutput,
};

use crate::bridges::BridgeError;
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::ToolContext;

pub const DEFAULT_LIMIT: usize = 10;
pub const MAX_LIMIT: usize = 30;

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "code_search".into(),
        title: "Semantic Code Search".into(),
        description: "Hybrid semantic + lexical code search across the workspace.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Natural language or symbol query."
                },
                "glob": {
                    "type": "string",
                    "description": "Optional glob pattern restricting searched files (e.g. 'src/**/*.rs')."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of hits to return (default: 10, max: 30)."
                },
                "min_score": {
                    "type": "number",
                    "description": "Optional minimum similarity threshold (0.0..=1.0)."
                }
            },
            "required": ["query"],
            "additionalProperties": false
        }),
        output_schema: Some(json!({
            "type": "object",
            "properties": {
                "hits": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "anchor_line": { "type": "integer", "minimum": 1 },
                            "start_line": { "type": "integer", "minimum": 1 },
                            "end_line": { "type": "integer", "minimum": 1 },
                            "symbol": { "type": "string" },
                            "via": { "type": "string" },
                            "dense_similarity": { "type": "number" },
                            "snippet": { "type": "string" }
                        },
                        "required": [
                            "path",
                            "anchor_line",
                            "start_line",
                            "end_line",
                            "via",
                            "dense_similarity",
                            "snippet"
                        ],
                        "additionalProperties": false
                    }
                },
                "status": { "type": "string" },
                "sync_pct": { "type": "integer", "minimum": 0, "maximum": 100 },
                "notice": { "type": "string" },
                "clamped": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "parameter": { "type": "string" },
                            "requested": { "type": "integer" },
                            "applied": { "type": "integer" }
                        },
                        "required": ["parameter", "requested", "applied"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["hits"],
            "additionalProperties": false
        })),
        annotations: ToolAnnotations {
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
    }
}

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    if crate::config::is_unsafe_index_root(&ctx.workspace_root) {
        return ToolCallOutcome::err(
            "code_search refuses to index home or filesystem root directory; pass a project workspace path",
        );
    }
    let Some(obj) = args.as_object() else {
        return ToolCallOutcome::err("arguments must be a JSON object");
    };
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "query" | "glob" | "limit" | "min_score"
        ) {
            return ToolCallOutcome::err(format!("unknown parameter '{key}'"));
        }
    }
    let query = match obj.get("query").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return ToolCallOutcome::err("parameter 'query' must be a non-empty string"),
    };
    let include_pattern = match obj.get("glob") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => Some(s.trim().to_string()),
        _ => return ToolCallOutcome::err("parameter 'glob' must be a string"),
    };
    let mut clamped = Vec::new();
    let top_k = match obj.get("limit") {
        None | Some(Value::Null) => DEFAULT_LIMIT,
        Some(v) => match v.as_i64() {
            Some(n) => {
                let c = n.clamp(1, MAX_LIMIT as i64);
                if c != n {
                    clamped.push(ClampNote {
                        parameter: "limit".into(),
                        requested: n,
                        applied: c,
                    });
                }
                c as usize
            }
            None => return ToolCallOutcome::err("parameter 'limit' must be an integer"),
        },
    };
    let min_score = match obj.get("min_score") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64() {
            Some(f) if f.is_finite() => Some(f.clamp(0.0, 1.0)),
            _ => return ToolCallOutcome::err("parameter 'min_score' must be a finite number"),
        },
    };

    let req = CodeSearchRequest {
        query,
        include_pattern,
        top_k,
        min_score,
    };
    match ctx.engine.search(req, &ctx.cancel).await {
        Ok(resp) => {
            let status = resp.status.or_else(|| {
                resp.sync_pct
                    .filter(|p| *p < 100)
                    .map(|_| "refreshing".to_string())
            });
            let summary = if resp.hits.is_empty() {
                match (status.as_deref(), resp.sync_pct) {
                    (Some("refreshing"), Some(pct)) => {
                        format!("No matching code hits found (index refreshing, {pct}%).")
                    }
                    (Some("refreshing"), None) => {
                        "No matching code hits found (index refreshing).".to_string()
                    }
                    _ => "No matching code hits found.".to_string(),
                }
            } else {
                resp.hits
                    .iter()
                    .map(|h| match &h.symbol {
                        Some(sym) => format!(
                            "{}:{}-{} [{}] {}",
                            h.path, h.start_line, h.end_line, sym, h.text
                        ),
                        None => format!("{}:{}-{} {}", h.path, h.start_line, h.end_line, h.text),
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let out = CodeSearchOutput {
                hits: resp
                    .hits
                    .into_iter()
                    .map(|h| OutputHit {
                        path: h.path,
                        anchor_line: h.anchor_line,
                        start_line: h.start_line,
                        end_line: h.end_line,
                        symbol: h.symbol,
                        via: h.via,
                        dense_similarity: h.dense_similarity,
                        snippet: h.snippet,
                    })
                    .collect(),
                status,
                sync_pct: resp.sync_pct,
                notice: None,
                clamped,
            };
            ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
        }
        Err(BridgeError::Unavailable(msg)) => {
            let out = CodeSearchOutput {
                hits: Vec::new(),
                status: Some("unavailable".to_string()),
                sync_pct: None,
                notice: Some(msg.clone()),
                clamped,
            };
            ToolCallOutcome::ok(msg, serde_json::to_value(out).unwrap())
        }
        Err(BridgeError::InvalidInput(msg)) => {
            let out = CodeSearchOutput {
                hits: Vec::new(),
                status: Some("invalid_input".to_string()),
                sync_pct: None,
                notice: Some(msg.clone()),
                clamped,
            };
            ToolCallOutcome::ok(msg, serde_json::to_value(out).unwrap())
        }
        Err(BridgeError::Internal(msg)) => {
            let out = CodeSearchOutput {
                hits: Vec::new(),
                status: Some("error".to_string()),
                sync_pct: None,
                notice: Some(msg.clone()),
                clamped,
            };
            ToolCallOutcome::ok(msg, serde_json::to_value(out).unwrap())
        }
        Err(BridgeError::Cancelled(msg)) => ToolCallOutcome::err(msg),
    }
}

