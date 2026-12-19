use serde::Serialize;
use serde_json::{Value, json};

use crate::tools::internal_mind::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::internal_mind::memory::{
    MEMORY_MAX_BATCH, MEMORY_MAX_ENTRIES, MemoryDeleteResult, MemoryEntry, MemoryReject,
    MemoryUpsertRequest, MemoryUpsertResult, SessionMemory,
};
use crate::tools::internal_mind::tools::ToolContext;

pub fn definitions() -> Vec<ToolDefinition> {
    let rejected_item_schema = json!({
        "type": "object",
        "properties": {
            "index": { "type": "integer", "minimum": 0 },
            "reason": { "type": "string" },
            "id": { "type": "string" },
            "detail": { "type": "string" }
        },
        "required": ["index", "reason"]
    });

    vec![
        ToolDefinition {
            name: "memory_list".into(),
            title: "List Session Memory".into(),
            description: "List all durable working memory entries for the current session.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "entries": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "text": { "type": "string" },
                                "updated_at": { "type": "string", "description": "RFC3339 UTC timestamp." }
                            },
                            "required": ["id", "text", "updated_at"],
                            "additionalProperties": false
                        }
                    },
                    "total_chars": { "type": "integer", "minimum": 0 }
                },
                "required": ["entries", "total_chars"],
                "additionalProperties": false
            }),
            annotations: ToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        ToolDefinition {
            name: "memory_upsert".into(),
            title: "Upsert Session Memory".into(),
            description: "Add or update up to 32 durable working memory entries (max 32 entries, 200 chars each, 4000 chars total).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "entries": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MEMORY_MAX_BATCH,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "text": { "type": "string" }
                            },
                            "required": ["text"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["entries"],
                "additionalProperties": false
            }),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "added": { "type": "array", "items": { "type": "string" } },
                    "updated": { "type": "array", "items": { "type": "string" } },
                    "rejected": { "type": "array", "items": rejected_item_schema.clone() },
                    "count": { "type": "integer", "minimum": 0 },
                    "total_chars": { "type": "integer", "minimum": 0 }
                },
                "required": ["added", "updated", "rejected", "count", "total_chars"]
            }),
            annotations: ToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
        },
        ToolDefinition {
            name: "memory_delete".into(),
            title: "Delete Session Memory".into(),
            description: "Delete durable working memory entries by id.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MEMORY_MAX_BATCH,
                        "items": { "type": "string" }
                    }
                },
                "required": ["ids"],
                "additionalProperties": false
            }),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "deleted": { "type": "array", "items": { "type": "string" } },
                    "rejected": { "type": "array", "items": rejected_item_schema },
                    "count": { "type": "integer", "minimum": 0 }
                },
                "required": ["deleted", "rejected", "count"]
            }),
            annotations: ToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
    ]
}

#[derive(Debug, Serialize)]
struct MemoryListData {
    entries: Vec<MemoryEntryData>,
    total_chars: usize,
}

#[derive(Debug, Serialize)]
struct MemoryUpsertData {
    added: Vec<String>,
    updated: Vec<String>,
    rejected: Vec<RejectedData>,
    count: usize,
    total_chars: usize,
}

#[derive(Debug, Serialize)]
struct MemoryDeleteData {
    deleted: Vec<String>,
    rejected: Vec<RejectedData>,
    count: usize,
}

#[derive(Debug, Serialize)]
struct MemoryEntryData {
    id: String,
    text: String,
    updated_at: String,
}

#[derive(Debug, Serialize)]
struct RejectedData {
    index: usize,
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

fn format_rfc3339_ms(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).expect("unix epoch"))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn entry_data(entry: &MemoryEntry) -> MemoryEntryData {
    MemoryEntryData {
        id: entry.id.clone(),
        text: entry.text.clone(),
        updated_at: format_rfc3339_ms(entry.updated_at),
    }
}

fn rejected_data(items: &[MemoryReject]) -> Vec<RejectedData> {
    items
        .iter()
        .map(|item| RejectedData {
            index: item.index,
            reason: item.reason,
            id: item.id.clone(),
            detail: item.detail.clone(),
        })
        .collect()
}

fn list_data(memory: &SessionMemory) -> MemoryListData {
    let entries: Vec<MemoryEntryData> = memory.entries.iter().map(entry_data).collect();
    MemoryListData {
        total_chars: memory.total_chars(),
        entries,
    }
}

fn upsert_data(memory: &SessionMemory, result: MemoryUpsertResult) -> MemoryUpsertData {
    MemoryUpsertData {
        added: result.added,
        updated: result.updated,
        rejected: rejected_data(&result.rejected),
        count: memory.entries.len(),
        total_chars: memory.total_chars(),
    }
}

fn delete_data(memory: &SessionMemory, result: MemoryDeleteResult) -> MemoryDeleteData {
    MemoryDeleteData {
        deleted: result.deleted,
        rejected: rejected_data(&result.rejected),
        count: memory.entries.len(),
    }
}

pub async fn run_list(_args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let state = ctx.store.load(&ctx.workspace_root, &ctx.state_session_id);
    let data = list_data(&state.memory);
    let summary = format!(
        "{} memory entry(s) ({}/{} entries, {} chars).",
        data.entries.len(),
        data.entries.len(),
        MEMORY_MAX_ENTRIES,
        data.total_chars
    );
    ToolCallOutcome::ok(summary, serde_json::to_value(data).unwrap_or_else(|_| json!({})))
}

pub async fn run_upsert(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let Some(entries) = args.get("entries").and_then(Value::as_array) else {
        return ToolCallOutcome::err("'entries' is required and must be an array");
    };
    if entries.is_empty() {
        return ToolCallOutcome::err("entries must contain at least 1 item");
    }
    if entries.len() > MEMORY_MAX_BATCH {
        return ToolCallOutcome::err(format!(
            "entries must contain at most {MEMORY_MAX_BATCH} items"
        ));
    }

    let mut requests = Vec::with_capacity(entries.len());
    for (index, item) in entries.iter().enumerate() {
        if !item.is_object() {
            return ToolCallOutcome::err(format!("entries[{index}] must be an object"));
        }
        let Some(text) = item.get("text").and_then(Value::as_str) else {
            return ToolCallOutcome::err(format!("entries[{index}].text must be a string"));
        };
        let id = match item.get("id") {
            None | Some(Value::Null) => None,
            Some(v) => match v.as_str() {
                Some(s) => Some(s.to_string()),
                None => {
                    return ToolCallOutcome::err(format!("entries[{index}].id must be a string"));
                }
            },
        };
        requests.push(MemoryUpsertRequest {
            id,
            text: text.to_string(),
        });
    }

    let now = chrono::Utc::now().timestamp_millis();
    let (state, result) = match ctx
        .store
        .update(&ctx.workspace_root, &ctx.state_session_id, |state| {
            state.memory.apply_upsert(&requests, now)
        }) {
        Ok(pair) => pair,
        Err(e) => return ToolCallOutcome::err(format!("failed to persist session memory: {e}")),
    };

    if !result.added.is_empty() || !result.updated.is_empty() {
        ctx.notifier.notify_session_updated(&ctx.state_session_id, "memory");
    }

    let added_n = result.added.len();
    let updated_n = result.updated.len();
    let rejected_n = result.rejected.len();
    let data = upsert_data(&state.memory, result);
    let summary = format!(
        "Memory upsert: {added_n} added, {updated_n} updated, {rejected_n} rejected (total: {}).",
        data.count
    );
    ToolCallOutcome::ok(summary, serde_json::to_value(data).unwrap_or_else(|_| json!({})))
}

pub async fn run_delete(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let Some(ids_val) = args.get("ids").and_then(Value::as_array) else {
        return ToolCallOutcome::err("'ids' is required and must be an array");
    };
    if ids_val.is_empty() {
        return ToolCallOutcome::err("ids must contain at least 1 item");
    }
    if ids_val.len() > MEMORY_MAX_BATCH {
        return ToolCallOutcome::err(format!("ids must contain at most {MEMORY_MAX_BATCH} items"));
    }

    let mut ids = Vec::with_capacity(ids_val.len());
    for (index, value) in ids_val.iter().enumerate() {
        let Some(s) = value.as_str() else {
            return ToolCallOutcome::err(format!("ids[{index}] must be a string"));
        };
        ids.push(s.to_string());
    }

    let (state, result) = match ctx
        .store
        .update(&ctx.workspace_root, &ctx.state_session_id, |state| {
            state.memory.apply_delete(&ids)
        }) {
        Ok(pair) => pair,
        Err(e) => return ToolCallOutcome::err(format!("failed to persist session memory: {e}")),
    };

    if !result.deleted.is_empty() {
        ctx.notifier.notify_session_updated(&ctx.state_session_id, "memory");
    }

    let deleted_n = result.deleted.len();
    let rejected_n = result.rejected.len();
    let data = delete_data(&state.memory, result);
    let summary = format!(
        "Memory delete: {deleted_n} deleted, {rejected_n} rejected (remaining: {}).",
        data.count
    );
    ToolCallOutcome::ok(summary, serde_json::to_value(data).unwrap_or_else(|_| json!({})))
}
