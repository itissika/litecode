use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::knowledge::index as knowledge_index;
use crate::mcp::protocol::{
    ERR_RESOURCE_NOT_FOUND, JsonRpcError, ResourceDefinition, ResourceTemplateDefinition,
    jsonrpc_notification,
};
use crate::memory::{MEMORY_MAX_ENTRIES, MEMORY_MAX_TOTAL_CHARS};
use crate::state::{MindStore, TodoStatus, plan_file_revision};

pub const URI_TODO_CURRENT: &str = "mind://todo/current";
pub const URI_PLAN_ACTIVE: &str = "mind://plan/active";
pub const URI_MEMORY_CURRENT: &str = "mind://memory/current";
pub const URI_KNOWLEDGE_INDEX: &str = "mind://knowledge/index";

pub const URI_SESSIONS_TODO_WILDCARD: &str = "mind://sessions/*/todo";
pub const URI_SESSIONS_PLAN_WILDCARD: &str = "mind://sessions/*/plan";
pub const URI_SESSIONS_MEMORY_WILDCARD: &str = "mind://sessions/*/memory";

pub const ALL_RESOURCE_URIS: &[&str] = &[
    URI_TODO_CURRENT,
    URI_PLAN_ACTIVE,
    URI_MEMORY_CURRENT,
    URI_KNOWLEDGE_INDEX,
];

pub fn session_resource_uri(session_id: &str, kind: &str) -> String {
    format!("mind://sessions/{session_id}/{kind}")
}

pub fn parse_session_resource_uri(uri: &str) -> Option<(&str, &str)> {
    let rest = uri.strip_prefix("mind://sessions/")?;
    let (sid, kind) = rest.split_once('/')?;
    if sid.is_empty() || !matches!(kind, "todo" | "plan" | "memory") {
        return None;
    }
    Some((sid, kind))
}

pub fn list_resources() -> Vec<ResourceDefinition> {
    vec![
        ResourceDefinition {
            uri: URI_TODO_CURRENT.into(),
            name: "todo-current".into(),
            title: "Current Session Todo List".into(),
            description: "Active task checklist for the default session; clears automatically once all items complete.".into(),
            mime_type: "application/json".into(),
        },
        ResourceDefinition {
            uri: URI_PLAN_ACTIVE.into(),
            name: "plan-active".into(),
            title: "Active Workspace Plan".into(),
            description: "Current approved plan pointer and markdown content under .litecode/plan/.".into(),
            mime_type: "application/json".into(),
        },
        ResourceDefinition {
            uri: URI_MEMORY_CURRENT.into(),
            name: "memory-current".into(),
            title: "Current Session Memory".into(),
            description: "Bounded session-scoped working memory entries that survive compaction.".into(),
            mime_type: "application/json".into(),
        },
        ResourceDefinition {
            uri: URI_KNOWLEDGE_INDEX.into(),
            name: "knowledge-index".into(),
            title: "Workspace Knowledge Index".into(),
            description: "Summary and health status of workspace knowledge nodes.".into(),
            mime_type: "application/json".into(),
        },
    ]
}

pub fn list_resource_templates() -> Vec<ResourceTemplateDefinition> {
    vec![
        ResourceTemplateDefinition {
            uri_template: "mind://sessions/{session_id}/todo".into(),
            name: "session-todo".into(),
            title: "Session Todo List".into(),
            description: "Active task checklist for a specific session.".into(),
            mime_type: "application/json".into(),
        },
        ResourceTemplateDefinition {
            uri_template: "mind://sessions/{session_id}/plan".into(),
            name: "session-plan".into(),
            title: "Session Active Plan".into(),
            description: "Current approved plan pointer and content for a specific session.".into(),
            mime_type: "application/json".into(),
        },
        ResourceTemplateDefinition {
            uri_template: "mind://sessions/{session_id}/memory".into(),
            name: "session-memory".into(),
            title: "Session Working Memory".into(),
            description: "Bounded session-scoped working memory for a specific session.".into(),
            mime_type: "application/json".into(),
        },
    ]
}

pub fn is_subscribable_uri(uri: &str) -> bool {
    ALL_RESOURCE_URIS.contains(&uri) || parse_session_resource_uri(uri).is_some()
}

#[derive(Clone)]
pub struct ResourceNotifier {
    tx: mpsc::UnboundedSender<Value>,
    subscriptions: Arc<Mutex<HashSet<String>>>,
}

impl ResourceNotifier {
    pub fn new(tx: mpsc::UnboundedSender<Value>) -> Self {
        Self {
            tx,
            subscriptions: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn subscribe(&self, uri: &str) -> Result<(), JsonRpcError> {
        if !is_subscribable_uri(uri) {
            return Err(JsonRpcError::new(
                ERR_RESOURCE_NOT_FOUND,
                format!("unknown resource URI: {uri}"),
            ));
        }
        self.subscriptions.lock().unwrap().insert(uri.to_string());
        Ok(())
    }

    pub fn unsubscribe(&self, uri: &str) {
        self.subscriptions.lock().unwrap().remove(uri);
    }

    pub fn notify_updated(&self, uri: &str) {
        let subscribed = self.subscriptions.lock().unwrap().contains(uri);
        if subscribed {
            let _ = self.tx.send(jsonrpc_notification(
                "notifications/resources/updated",
                json!({ "uri": uri }),
            ));
        }
    }

    /// Notify subscribers of a session-scoped mind resource change (`todo`, `plan`, or `memory`).
    pub fn notify_session_updated(&self, session_id: &str, kind: &str) {
        let exact = session_resource_uri(session_id, kind);
        let wildcard = session_resource_uri("*", kind);
        let default_uri = match kind {
            "todo" => Some(URI_TODO_CURRENT),
            "plan" => Some(URI_PLAN_ACTIVE),
            "memory" => Some(URI_MEMORY_CURRENT),
            _ => None,
        };
        let (emit_exact, emit_default) = {
            let subs = self.subscriptions.lock().unwrap();
            let exact_sub = subs.contains(&exact) || subs.contains(&wildcard);
            let default_sub = default_uri.is_some_and(|u| subs.contains(u));
            (exact_sub, default_sub)
        };
        if emit_exact {
            let _ = self.tx.send(jsonrpc_notification(
                "notifications/resources/updated",
                json!({ "uri": exact }),
            ));
        }
        if emit_default
            && let Some(u) = default_uri
        {
            let _ = self.tx.send(jsonrpc_notification(
                "notifications/resources/updated",
                json!({ "uri": u }),
            ));
        }
    }
}

pub fn read_resource(
    uri: &str,
    workspace_root: &Path,
    store: &MindStore,
    default_session_id: &str,
) -> Result<Value, JsonRpcError> {
    let (target_kind, session_id) = match uri {
        URI_TODO_CURRENT => ("todo", default_session_id),
        URI_PLAN_ACTIVE => ("plan", default_session_id),
        URI_MEMORY_CURRENT => ("memory", default_session_id),
        URI_KNOWLEDGE_INDEX => ("knowledge", default_session_id),
        other => match parse_session_resource_uri(other) {
            Some((sid, kind)) if sid != "*" => (kind, sid),
            _ => {
                return Err(JsonRpcError::new(
                    ERR_RESOURCE_NOT_FOUND,
                    format!("unknown resource URI: {uri}"),
                ));
            }
        },
    };

    let payload = match target_kind {
        "todo" => {
            let state = store.load(workspace_root, session_id);
            let pending = state
                .todos
                .iter()
                .filter(|t| t.status == TodoStatus::Pending)
                .count();
            let in_progress = state
                .todos
                .iter()
                .filter(|t| t.status == TodoStatus::InProgress)
                .count();
            let completed = state
                .todos
                .iter()
                .filter(|t| t.status == TodoStatus::Completed)
                .count();
            json!({
                "session_id": session_id,
                "todos": state.todos,
                "counts": {
                    "total": state.todos.len(),
                    "pending": pending,
                    "in_progress": in_progress,
                    "completed": completed,
                },
            })
        }
        "plan" => {
            let state = store.load_pruned(workspace_root, session_id);
            let active_plan = state.active_plan.map(|plan| {
                let file_path = workspace_root.join(&plan.relative_path);
                let content = std::fs::read_to_string(&file_path).ok();
                let disk_revision = plan_file_revision(&file_path).or(plan.revision);
                json!({
                    "slug": plan.slug,
                    "path": plan.relative_path,
                    "revision": disk_revision,
                    "content": content,
                })
            });
            json!({
                "session_id": session_id,
                "active_plan": active_plan,
            })
        }
        "memory" => {
            let state = store.load(workspace_root, session_id);
            let mem = &state.memory;
            json!({
                "session_id": session_id,
                "entries": mem.entries,
                "count": mem.entries.len(),
                "limit": MEMORY_MAX_ENTRIES,
                "total_chars": mem.total_chars(),
                "max_total_chars": MEMORY_MAX_TOTAL_CHARS,
            })
        }
        "knowledge" => {
            let snap = knowledge_index::inspect_workspace(workspace_root);
            let root = snap.corpus.root.clone();
            let nodes: Vec<Value> = snap
                .corpus
                .nodes
                .iter()
                .map(|node| {
                    let full_path = root
                        .as_deref()
                        .map(|r| crate::knowledge::root::join(r, &node.path))
                        .unwrap_or_else(|| node.path.clone());
                    let issue_count = snap
                        .issues
                        .iter()
                        .filter(|i| i.node_id == node.id)
                        .count();
                    let status = if node.invalid_status.is_some() {
                        "invalid"
                    } else {
                        node.status.as_str()
                    };
                    json!({
                        "key": node.key,
                        "path": full_path,
                        "status": status,
                        "summary": node.summary,
                        "incoming_count": snap.corpus.incoming(&node.key).len(),
                        "issue_count": issue_count,
                    })
                })
                .collect();
            json!({
                "root": root,
                "total": nodes.len(),
                "issue_count": snap.issues.len(),
                "nodes": nodes,
            })
        }
        _ => unreachable!(),
    };

    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": "application/json",
            "text": text,
        }]
    }))
}
