//! Autonomous live-state context providers.
//!
//! Each provider reads the kernel's read-only [`ContextSpineView`], computes its own
//! content version, and decides independently whether to publish an update. The session
//! and agent kernels never inspect provider keys or business types.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use chrono::Local;
use sha2::{Digest, Sha256};

use crate::session::context_box::{ContextSpineView, ContextStateUpdate};
use crate::session::manager::SessionManager;
use crate::session::task_state::TodoStatus;

pub type StateCollectFuture<'a> = Pin<Box<dyn Future<Output = Option<ContextStateUpdate>> + Send + 'a>>;

/// Business-agnostic interface implemented by external live-state providers.
pub trait ContextStateProvider: Send + Sync {
    fn collect<'a>(
        &'a self,
        session_id: &'a str,
        cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a>;
}

/// Default live-state providers installed for turns: `env`, `todo`, `plan`, `memory`.
pub fn default_state_providers(sessions: Arc<SessionManager>) -> Vec<Arc<dyn ContextStateProvider>> {
    vec![
        Arc::new(EnvStateProvider),
        Arc::new(TodoStateProvider {
            sessions: Arc::clone(&sessions),
        }),
        Arc::new(PlanStateProvider {
            sessions: Arc::clone(&sessions),
        }),
        Arc::new(MemoryStateProvider { sessions }),
    ]
}

fn sha256_hex(input: &str) -> String {
    format!("{:x}", Sha256::digest(input.as_bytes()))
}

pub struct EnvStateProvider;

impl ContextStateProvider for EnvStateProvider {
    fn collect<'a>(
        &'a self,
        _session_id: &'a str,
        cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a> {
        let cwd = cwd.display().to_string().replace('\\', "/");
        let os = std::env::consts::OS.to_string();
        let date = Local::now().format("%Y-%m-%d").to_string();
        let version = format!("{cwd}|{os}|{date}");
        let result = if view.has_state("env", &version) {
            None
        } else {
            Some(ContextStateUpdate {
                key: "env".into(),
                version,
                text: format!("Environment: cwd {cwd}; os {os}; date {date}."),
                visible: false,
                display: None,
            })
        };
        Box::pin(std::future::ready(result))
    }
}

pub struct TodoStateProvider {
    sessions: Arc<SessionManager>,
}

impl ContextStateProvider for TodoStateProvider {
    fn collect<'a>(
        &'a self,
        session_id: &'a str,
        _cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a> {
        if !view.has_checkpoint() || view.state_version("todo").is_some() {
            return Box::pin(std::future::ready(None));
        }
        let state = self
            .sessions
            .with_entry_task_state(session_id, |s| Ok(s.clone()))
            .unwrap_or_default();
        if state.todos.is_empty() {
            return Box::pin(std::future::ready(None));
        }
        let mut canonical = String::new();
        let mut lines = vec!["Todos:".to_string()];
        for todo in &state.todos {
            let (status, mark) = match todo.status {
                TodoStatus::Pending => ("pending", "[ ]"),
                TodoStatus::InProgress => ("in_progress", "[~]"),
                TodoStatus::Completed => ("completed", "[x]"),
            };
            canonical.push_str(status);
            canonical.push('\0');
            canonical.push_str(&todo.content);
            canonical.push('\n');
            lines.push(format!("{mark} {}", todo.content));
        }
        let update = ContextStateUpdate {
            key: "todo".into(),
            version: sha256_hex(&canonical),
            text: lines.join("\n"),
            visible: false,
            display: None,
        };
        Box::pin(std::future::ready(Some(update)))
    }
}

pub struct PlanStateProvider {
    sessions: Arc<SessionManager>,
}

impl ContextStateProvider for PlanStateProvider {
    fn collect<'a>(
        &'a self,
        session_id: &'a str,
        _cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a> {
        let sessions = Arc::clone(&self.sessions);
        let should_restore = view.has_checkpoint() && view.state_version("plan").is_none();
        Box::pin(async move {
            // Always prune deleted plan files fail-open so UI and session state stay accurate.
            if let Err(error) = sessions.settle_stale_plan(session_id).await {
                tracing::warn!(
                    session_id,
                    error = %error,
                    "settle_stale_plan failed; continuing with cached task state"
                );
            }
            if !should_restore {
                return None;
            }
            let plan = sessions
                .with_entry_task_state(session_id, |s| Ok(s.active_plan.clone()))
                .ok()
                .flatten()?;
            let canonical = format!("plan:{}\0{}", plan.slug, plan.relative_path);
            Some(ContextStateUpdate {
                key: "plan".into(),
                version: sha256_hex(&canonical),
                text: format!(
                    "[Active plan] {}\nAn active plan exists. If it is not finished, re-read the plan and continue the work. If the work is done, call tools.plan.finish() to clear the active plan state.",
                    plan.relative_path
                ),
                visible: false,
                display: None,
            })
        })
    }
}

pub struct MemoryStateProvider {
    sessions: Arc<SessionManager>,
}

impl ContextStateProvider for MemoryStateProvider {
    fn collect<'a>(
        &'a self,
        session_id: &'a str,
        _cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a> {
        if !view.has_checkpoint() || view.state_version("memory").is_some() {
            return Box::pin(std::future::ready(None));
        }
        let memory = match self.sessions.load_memory(session_id) {
            Ok(memory) => memory,
            Err(error) => {
                tracing::warn!(
                    session_id,
                    error = %error,
                    "failed to load session memory for context state"
                );
                return Box::pin(std::future::ready(None));
            }
        };
        if memory.entries.is_empty() {
            return Box::pin(std::future::ready(None));
        }
        let mut canonical = String::new();
        let mut text = String::from(
            "Session memory (update with tools.memory.upsert, remove stale with tools.memory.delete):",
        );
        for entry in &memory.entries {
            canonical.push_str(&entry.id);
            canonical.push('\0');
            canonical.push_str(&entry.text);
            canonical.push('\n');
            text.push_str(&format!("\n- {} ({})", entry.text, entry.id));
        }
        let update = ContextStateUpdate {
            key: "memory".into(),
            version: sha256_hex(&canonical),
            text,
            visible: false,
            display: None,
        };
        Box::pin(std::future::ready(Some(update)))
    }
}
