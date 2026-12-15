use serde::Serialize;
use serde_json::{Value, json};

use crate::tools::internal_mind::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::internal_mind::session_search::{
    DEFAULT_LIMIT, MAX_LIMIT, SearchParams, SessionTableHit, execute_search,
};
use crate::tools::internal_mind::tools::ToolContext;

#[derive(Debug, Clone, Serialize)]
struct Clamp {
    parameter: String,
    requested: Value,
    applied: Value,
}

#[derive(Debug, Clone, Serialize)]
struct SessionSearchData {
    hits: Vec<SessionTableHit>,
    total: usize,
    has_more: bool,
    semantic: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    clamped: Vec<Clamp>,
}

pub fn definitions() -> Vec<ToolDefinition> {
    vec![ToolDefinition {
        name: "session_search".into(),
        title: "Search Past Session Transcripts".into(),
        description: "Read-only search over past session transcripts using lexical ranking and optional semantic search.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Search query (supports '|' OR branches, quoted phrases, and fuzzy matching)."
                },
                "session_id": {
                    "type": "string",
                    "description": "Optional session filter (full id, unique prefix, or unique suffix)."
                },
                "own_session": {
                    "type": "boolean",
                    "description": "Search only the calling session's archived history (mutually exclusive with session_id)."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum hits returned (default 20, clamped to 1..=50)."
                },
                "offset": {
                    "type": "integer",
                    "description": "Pagination offset into ranked hits (default 0, clamped >= 0)."
                },
                "include_semantic": {
                    "type": "boolean",
                    "description": "Include semantic search hits when available (default true)."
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
                            "session_id": { "type": "string" },
                            "trashed": { "type": "boolean" },
                            "created_at": { "type": "string", "description": "RFC3339 UTC timestamp." },
                            "updated_at": { "type": "string", "description": "RFC3339 UTC timestamp." },
                            "age": { "type": "string" },
                            "line": { "type": "integer", "minimum": 1 },
                            "seq": { "type": "integer" },
                            "role": { "type": "string" },
                            "via": { "type": "string" },
                            "summary": { "type": "string" }
                        },
                        "required": ["session_id", "trashed", "created_at", "updated_at", "age", "line", "seq", "role", "via", "summary"],
                        "additionalProperties": false
                    }
                },
                "total": { "type": "integer", "minimum": 0 },
                "has_more": { "type": "boolean" },
                "semantic": { "type": "boolean" },
                "clamped": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "parameter": { "type": "string" },
                            "requested": {},
                            "applied": {}
                        },
                        "required": ["parameter", "requested", "applied"]
                    }
                }
            },
            "required": ["hits", "total", "has_more", "semantic"]
        }),
        annotations: ToolAnnotations {
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
    }]
}

pub async fn run_search(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let Some(query) = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return ToolCallOutcome::err("'query' must be a non-empty string");
    };

    let session_id = args
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let own_session = match args.get("own_session") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return ToolCallOutcome::err("'own_session' must be a boolean"),
    };

    let (limit, limit_clamp) = match args.get("limit") {
        None | Some(Value::Null) => (DEFAULT_LIMIT, None),
        Some(v) => {
            let Some(n) = v.as_i64() else {
                return ToolCallOutcome::err("'limit' must be an integer");
            };
            if n < 1 {
                (
                    1,
                    Some(Clamp {
                        parameter: "limit".into(),
                        requested: json!(n),
                        applied: json!(1),
                    }),
                )
            } else if n as usize > MAX_LIMIT {
                (
                    MAX_LIMIT,
                    Some(Clamp {
                        parameter: "limit".into(),
                        requested: json!(n),
                        applied: json!(MAX_LIMIT),
                    }),
                )
            } else {
                (n as usize, None)
            }
        }
    };

    let (offset, offset_clamp) = match args.get("offset") {
        None | Some(Value::Null) => (0usize, None),
        Some(v) => match v.as_i64() {
            Some(n) if n < 0 => (
                0usize,
                Some(Clamp {
                    parameter: "offset".into(),
                    requested: json!(n),
                    applied: json!(0),
                }),
            ),
            Some(n) => (n as usize, None),
            None => return ToolCallOutcome::err("'offset' must be an integer"),
        },
    };

    let include_semantic = match args.get("include_semantic") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return ToolCallOutcome::err("'include_semantic' must be a boolean"),
    };

    let active = ctx
        .active_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let session_scope = if own_session {
        if session_id.is_some() {
            return ToolCallOutcome::err(
                "own_session searches the calling session; drop session_id",
            );
        }
        let Some(active_sid) = active.clone() else {
            return ToolCallOutcome::err("own_session requires an active session");
        };
        Some(active_sid)
    } else {
        session_id
    };

    let db_path = ctx.workspace_root.join(".litecode").join("sessions.db");
    let shared_embed = if include_semantic {
        crate::tools::internal_mind::discover_shared_embed_endpoint()
    } else {
        None
    };
    let embed_ipc = shared_embed.as_ref().map(|(a, _)| a.clone());
    let embed_token = shared_embed.as_ref().map(|(_, t)| t.clone());

    let res = tokio::task::spawn_blocking(move || {
        execute_search(SearchParams {
            db_path: &db_path,
            query: &query,
            session_ref: session_scope.as_deref(),
            active_session_id: active.as_deref(),
            limit,
            offset,
            include_semantic,
            embed_ipc: embed_ipc.as_deref(),
            embed_token: embed_token.as_deref(),
        })
    })
    .await;

    match res {
        Ok(Ok(outcome)) => {
            let clamped: Vec<Clamp> = limit_clamp.into_iter().chain(offset_clamp).collect();
            let text = if outcome.hits.is_empty() {
                "No matching session transcript hits.".into()
            } else {
                format!(
                    "Found {} hit(s) (showing {}, semantic: {}).",
                    outcome.total,
                    outcome.hits.len(),
                    outcome.semantic
                )
            };
            let data = SessionSearchData {
                hits: outcome.hits,
                total: outcome.total,
                has_more: outcome.has_more,
                semantic: outcome.semantic,
                clamped,
            };
            ToolCallOutcome::ok(text, serde_json::to_value(data).unwrap_or_else(|_| json!({})))
        }
        Ok(Err(err)) => ToolCallOutcome::err(err),
        Err(e) => ToolCallOutcome::err(format!("session_search task failed: {e}")),
    }
}
