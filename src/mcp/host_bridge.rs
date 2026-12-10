//! Runtime-owned bidirectional MCP Host Bridge.
//!
//! Connects MCP 2025-06-18 server->client requests (`roots/list`,
//! `elicitation/create`) and resource update notifications directly to the
//! workspace root and active turn's `PermissionSink` / `AskRegistry`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    BoxFuture, McpElicitationRequest, McpElicitationResponse, McpHostBridge, McpRoot,
};
use crate::permission::{AskOption, AskOutcome, AskPrompt, AskQuestion, PermissionSink};

type ActiveSinkSlot = Mutex<Option<(Arc<dyn PermissionSink>, CancellationToken)>>;

/// Restores/clears the active turn's `PermissionSink` on drop.
pub struct ActiveTurnSinkGuard {
    slot: Arc<ActiveSinkSlot>,
}

impl Drop for ActiveTurnSinkGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.slot.lock() {
            *guard = None;
        }
    }
}

pub struct RuntimeMcpHostBridge {
    workspace_root: Mutex<PathBuf>,
    active_sink: Arc<ActiveSinkSlot>,
}

impl RuntimeMcpHostBridge {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: Mutex::new(workspace_root.into()),
            active_sink: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_workspace_root(&self, root: PathBuf) {
        *self.workspace_root.lock().unwrap_or_else(|e| e.into_inner()) = root;
    }

    /// Bind the active turn's `PermissionSink` so MCP `elicitation/create`
    /// prompts route through the live WS `AskRegistry` UI.
    pub fn bind_turn_sink(
        &self,
        sink: Arc<dyn PermissionSink>,
        cancel: CancellationToken,
    ) -> ActiveTurnSinkGuard {
        *self.active_sink.lock().unwrap_or_else(|e| e.into_inner()) = Some((sink, cancel));
        ActiveTurnSinkGuard {
            slot: Arc::clone(&self.active_sink),
        }
    }
}

impl McpHostBridge for RuntimeMcpHostBridge {
    fn list_roots<'a>(&'a self, _server_id: &'a str) -> BoxFuture<'a, Vec<McpRoot>> {
        let root = self
            .workspace_root
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let uri = crate::lsp::uri::file_to_uri(&root);
        let name = root
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string);
        Box::pin(std::future::ready(vec![McpRoot { uri, name }]))
    }

    fn handle_elicitation<'a>(
        &'a self,
        req: McpElicitationRequest,
    ) -> BoxFuture<'a, McpElicitationResponse> {
        let bound = self
            .active_sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Box::pin(async move {
            let Some((sink, cancel)) = bound else {
                return McpElicitationResponse::decline();
            };
            tokio::task::spawn_blocking(move || run_elicitation_on_sink(&req, sink.as_ref(), &cancel))
                .await
                .unwrap_or_else(|_| McpElicitationResponse::cancel())
        })
    }
}

/// Translate an MCP `elicitation/create` `requestedSchema` into LiteCode's
/// `AskPrompt` (`AskUser` for enum/choice questions, `Approval` for confirmations).
fn run_elicitation_on_sink(
    req: &McpElicitationRequest,
    sink: &dyn PermissionSink,
    cancel: &CancellationToken,
) -> McpElicitationResponse {
    let questions = extract_questions_from_schema(&req.requested_schema);
    if !questions.is_empty() {
        let prompt = AskPrompt::ask_user(&req.server_id, "elicitation", &req.message, &questions);
        let reply = sink.ask(&prompt, cancel);
        return match reply.outcome {
            AskOutcome::Aborted => McpElicitationResponse::cancel(),
            AskOutcome::Deny => McpElicitationResponse::decline(),
            AskOutcome::Allow { .. } => {
                let mut content = Map::new();
                for q in &questions {
                    if let Some(ans) = reply.answers.get(&q.id) {
                        if q.multi_select {
                            content.insert(q.id.clone(), json!(ans.selected));
                        } else if let Some(first) = ans.selected.first() {
                            content.insert(q.id.clone(), json!(first));
                        }
                        if let Some(ft) = &ans.free_text {
                            content.insert(format!("{}_other", q.id), json!(ft));
                            if !content.contains_key(&q.id) {
                                content.insert(q.id.clone(), json!(ft));
                            }
                        }
                    }
                }
                if content.is_empty()
                    && let Some(ft) = reply.free_text
                {
                    content.insert("response".into(), json!(ft));
                }
                McpElicitationResponse::accept(Value::Object(content))
            }
        };
    }

    // Simple approval / boolean confirmation (e.g., `plan_create` or `coding-mcp --policy safe` `exec`).
    let prompt = AskPrompt::approval(&req.server_id, "elicitation", &req.message);
    let reply = sink.ask(&prompt, cancel);
    match reply.outcome {
        AskOutcome::Aborted => McpElicitationResponse::cancel(),
        AskOutcome::Deny => McpElicitationResponse::decline(),
        AskOutcome::Allow { .. } => {
            let mut content = Map::new();
            if let Some(props) = req
                .requested_schema
                .get("properties")
                .and_then(Value::as_object)
            {
                for (key, prop) in props {
                    match prop.get("type").and_then(Value::as_str) {
                        Some("boolean") => {
                            content.insert(key.clone(), Value::Bool(true));
                        }
                        Some("string") => {
                            if let Some(ft) = &reply.free_text {
                                content.insert(key.clone(), Value::String(ft.clone()));
                            }
                        }
                        _ => {}
                    }
                }
            }
            if content.is_empty() {
                content.insert("approved".into(), Value::Bool(true));
                if let Some(ft) = reply.free_text {
                    content.insert("opinion".into(), Value::String(ft));
                }
            }
            McpElicitationResponse::accept(Value::Object(content))
        }
    }
}

fn extract_questions_from_schema(schema: &Value) -> Vec<AskQuestion> {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, prop) in props {
        let Some(obj) = prop.as_object() else { continue };
        let title = obj
            .get("title")
            .or_else(|| obj.get("description"))
            .and_then(Value::as_str)
            .unwrap_or(key.as_str())
            .to_string();

        // Single-select enum property
        if let Some(vals) = obj.get("enum").and_then(Value::as_array)
            && vals.len() >= 2
        {
            let names = obj.get("enumNames").and_then(Value::as_array);
            let options = vals
                .iter()
                .enumerate()
                .filter_map(|(i, v)| {
                    let id = v.as_str()?.to_string();
                    let label = names
                        .and_then(|n| n.get(i))
                        .and_then(Value::as_str)
                        .unwrap_or(&id)
                        .to_string();
                    Some(AskOption { id, label })
                })
                .collect::<Vec<_>>();
            if options.len() >= 2 {
                out.push(AskQuestion {
                    id: key.clone(),
                    prompt: title,
                    options,
                    multi_select: false,
                    free_text: true,
                });
                continue;
            }
        }

        // Multi-select array-of-enum property
        if obj.get("type").and_then(Value::as_str) == Some("array")
            && let Some(items) = obj.get("items").and_then(Value::as_object)
            && let Some(vals) = items.get("enum").and_then(Value::as_array)
            && vals.len() >= 2
        {
            let names = items.get("enumNames").and_then(Value::as_array);
            let options = vals
                .iter()
                .enumerate()
                .filter_map(|(i, v)| {
                    let id = v.as_str()?.to_string();
                    let label = names
                        .and_then(|n| n.get(i))
                        .and_then(Value::as_str)
                        .unwrap_or(&id)
                        .to_string();
                    Some(AskOption { id, label })
                })
                .collect::<Vec<_>>();
            if options.len() >= 2 {
                out.push(AskQuestion {
                    id: key.clone(),
                    prompt: title,
                    options,
                    multi_select: true,
                    free_text: true,
                });
            }
        }
    }
    out
}
