//! Workspace/session-scoped persistent store for todo, active plan, and session memory.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::tools::internal_mind::memory::SessionMemory;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanRef {
    pub relative_path: String,
    pub slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

impl PlanRef {
    pub fn with_revision(slug: &str, revision: Option<String>) -> Self {
        Self {
            relative_path: format!(".litecode/plan/{slug}.md"),
            slug: slug.to_string(),
            revision,
        }
    }
}

pub fn plan_content_revision(content: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content);
    format!("{:x}", hasher.finalize())
}

pub fn plan_file_revision(path: &Path) -> Option<String> {
    std::fs::read(path)
        .ok()
        .map(|bytes| plan_content_revision(&bytes))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub status: TodoStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TodoStatus {
    Pending,
    #[serde(rename = "in_progress")]
    InProgress,
    Completed,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MindSessionState {
    #[serde(default)]
    pub todos: Vec<TodoItem>,
    #[serde(default)]
    pub active_plan: Option<PlanRef>,
    #[serde(default)]
    pub memory: SessionMemory,
}

impl MindSessionState {
    pub fn normalize_todos(&mut self) {
        if !self.todos.is_empty() && self.todos.iter().all(|t| t.status == TodoStatus::Completed) {
            self.todos.clear();
        }
    }

    pub fn prune_stale_plan(&mut self, workspace_root: &Path) -> bool {
        let Some(plan) = self.active_plan.as_ref() else {
            return false;
        };
        let plan_file = workspace_root
            .join(".litecode")
            .join("plan")
            .join(format!("{}.md", plan.slug));
        if plan_file.is_file() {
            return false;
        }
        self.active_plan = None;
        true
    }
}

pub struct MindStore {
    explicit_state_dir: Option<PathBuf>,
    io_lock: Mutex<()>,
}

impl MindStore {
    pub fn new(explicit_state_dir: Option<PathBuf>) -> Self {
        Self {
            explicit_state_dir,
            io_lock: Mutex::new(()),
        }
    }

    fn state_path(&self, workspace_root: &Path, session_id: &str) -> PathBuf {
        let dir = self
            .explicit_state_dir
            .clone()
            .unwrap_or_else(|| workspace_root.join(".litecode").join("mind"));
        dir.join(format!("{}.json", sanitize_session_key(session_id)))
    }

    pub fn load(&self, workspace_root: &Path, session_id: &str) -> MindSessionState {
        let _guard = self.io_lock.lock().unwrap();
        self.load_unlocked(workspace_root, session_id)
    }

    pub fn load_pruned(&self, workspace_root: &Path, session_id: &str) -> MindSessionState {
        let _guard = self.io_lock.lock().unwrap();
        let mut state = self.load_unlocked(workspace_root, session_id);
        if state.prune_stale_plan(workspace_root) {
            let _ = self.save_unlocked(workspace_root, session_id, &state);
        }
        state
    }

    pub fn update<T>(
        &self,
        workspace_root: &Path,
        session_id: &str,
        f: impl FnOnce(&mut MindSessionState) -> T,
    ) -> std::io::Result<(MindSessionState, T)> {
        let _guard = self.io_lock.lock().unwrap();
        let mut state = self.load_unlocked(workspace_root, session_id);
        let out = f(&mut state);
        self.save_unlocked(workspace_root, session_id, &state)?;
        Ok((state, out))
    }

    fn load_unlocked(&self, workspace_root: &Path, session_id: &str) -> MindSessionState {
        let path = self.state_path(workspace_root, session_id);
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return MindSessionState::default();
        };
        let mut state: MindSessionState = serde_json::from_str(&raw).unwrap_or_default();
        state.memory.normalize();
        state
    }

    fn save_unlocked(
        &self,
        workspace_root: &Path,
        session_id: &str,
        state: &MindSessionState,
    ) -> std::io::Result<()> {
        let path = self.state_path(workspace_root, session_id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("json.tmp.{}", ulid::Ulid::new()));
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

fn sanitize_session_key(session_id: &str) -> String {
    let trimmed = session_id.trim();
    if trimmed.is_empty() {
        return "default".into();
    }
    let clean: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(96)
        .collect();
    if clean.is_empty() {
        "default".into()
    } else {
        clean
    }
}
