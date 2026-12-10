use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::knowledge::index as knowledge_index;
use crate::mcp::protocol::{
    ERR_RESOURCE_NOT_FOUND, JsonRpcError, ResourceDefinition, jsonrpc_notification,
};
use crate::memory::{MEMORY_MAX_ENTRIES, MEMORY_MAX_TOTAL_CHARS};
use crate::state::{MindStore, TodoStatus, plan_file_revision};

pub const URI_TODO_CURRENT: &str = "mind://todo/current";
pub const URI_PLAN_ACTIVE: &str = "mind://plan/active";
pub const URI_MEMORY_CURRENT: &str = "mind://memory/current";
pub const URI_KNOWLEDGE_INDEX: &str = "mind://knowledge/index";

pub const ALL_RESOURCE_URIS: &[&str] = &[
    URI_TODO_CURRENT,
    URI_PLAN_ACTIVE,
    URI_MEMORY_CURRENT,
    URI_KNOWLEDGE_INDEX,
];

pub fn list_resources() -> Vec<ResourceDefinition> {
    vec![
        ResourceDefinition {
            uri: URI_TODO_CURRENT.into(),
            name: "todo-current".into(),
            title: "Current Session Todo List".into(),
            description: "Active task checklist for the current session; clears automatically once all items complete.".into(),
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

pub fn is_known_uri(uri: &str) -> bool {
    ALL_RESOURCE_URIS.contains(&uri)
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
        if !is_known_uri(uri) {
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
}

pub fn read_resource(
    uri: &str,
    workspace_root: &Path,
    store: &MindStore,
    session_id: &str,
) -> Result<Value, JsonRpcError> {
    let payload = match uri {
        URI_TODO_CURRENT => {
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
        URI_PLAN_ACTIVE => {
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
        URI_MEMORY_CURRENT => {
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
        URI_KNOWLEDGE_INDEX => {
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
        _ => {
            return Err(JsonRpcError::new(
                ERR_RESOURCE_NOT_FOUND,
                format!("unknown resource URI: {uri}"),
            ));
        }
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
