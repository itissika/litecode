use serde_json::{Value, json};

use crate::bridges::CodeSearchRequest;
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::{ToolContext, clamp_i64};

pub const DEFAULT_TOP_K: usize = 10;
pub const MAX_TOP_K: usize = 30;

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "code_search".into(),
        title: "Semantic Code Search".into(),
        description: "Hybrid semantic + lexical code search across the workspace via the shared LiteCode retrieval engine.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Natural language or symbol query."
                },
                "include_pattern": {
                    "type": "string",
                    "description": "Optional glob pattern restricting searched files (e.g. 'src/**/*.rs')."
                },
                "top_k": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_TOP_K,
                    "description": "Maximum number of hits to return (default: 10, max: 30)."
                },
                "min_score": {
                    "type": "number",
                    "minimum": 0.0,
                    "maximum": 1.0,
                    "description": "Optional minimum dense similarity threshold (0.0..=1.0)."
                }
            },
            "required": ["query"],
            "additionalProperties": false
        }),
        output_schema: json!({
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
                            "text": { "type": "string" },
                            "snippet": { "type": "string" }
                        },
                        "required": [
                            "path",
                            "anchor_line",
                            "start_line",
                            "end_line",
                            "via",
                            "dense_similarity",
                            "text",
                            "snippet"
                        ],
                        "additionalProperties": false
                    }
                },
                "sync_pct": { "type": "integer", "minimum": 0, "maximum": 100 }
            },
            "required": ["hits"],
            "additionalProperties": false
        }),
        annotations: ToolAnnotations {
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
    }
}

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let Some(obj) = args.as_object() else {
        return ToolCallOutcome::err("arguments must be a JSON object");
    };
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "query" | "include_pattern" | "top_k" | "min_score"
        ) {
            return ToolCallOutcome::err(format!("unknown parameter '{key}'"));
        }
    }
    let query = match obj.get("query").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return ToolCallOutcome::err("parameter 'query' must be a non-empty string"),
    };
    let include_pattern = match obj.get("include_pattern") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => Some(s.trim().to_string()),
        _ => return ToolCallOutcome::err("parameter 'include_pattern' must be a string"),
    };
    let mut clamped = Vec::new();
    let top_k = match clamp_i64(&args, "top_k", 1, MAX_TOP_K as i64, &mut clamped) {
        Ok(Some(v)) => v as usize,
        Ok(None) => DEFAULT_TOP_K,
        Err(e) => return ToolCallOutcome::err(e),
    };
    let min_score = match obj.get("min_score") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64() {
            Some(f) if (0.0..=1.0).contains(&f) => Some(f),
            _ => return ToolCallOutcome::err("parameter 'min_score' must be a number in 0.0..=1.0"),
        },
    };

    let req = CodeSearchRequest {
        query,
        include_pattern,
        top_k,
        min_score,
    };
    match ctx.bridges.retrieval.search(req, &ctx.cancel).await {
        Ok(resp) => {
            let summary = if resp.hits.is_empty() {
                "No matching code hits found.".to_string()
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
            ToolCallOutcome::ok(summary, serde_json::to_value(resp).unwrap())
        }
        Err(err) => ToolCallOutcome::err(err.to_string()),
    }
}
