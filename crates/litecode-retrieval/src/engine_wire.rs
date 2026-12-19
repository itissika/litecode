//! Shared wire DTOs between `litecode-tools`, `litecode` HTTP routes, and `web/`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::progress::CorpusProgress;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EmbeddingModelStatus {
    pub model_dir: String,
    pub model_path: String,
    pub tokenizer_path: String,
    pub model_found: bool,
    pub tokenizer_found: bool,
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EmbedWorkerView {
    pub alive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LspInstallProgressView {
    #[ts(type = "number")]
    pub downloaded_bytes: u64,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LspInstallTaskView {
    pub task_id: String,
    pub server_id: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<LspInstallProgressView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RetrievalEngineDetailView {
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub global_enabled: bool,
    pub model_ready: bool,
    pub available: bool,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub worker_alive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed_device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_pct: Option<u8>,
    pub total: CorpusProgress,
    pub code: CorpusProgress,
}

fn default_true() -> bool {
    true
}

impl RetrievalEngineDetailView {
    pub fn cold(enabled: bool, global_enabled: bool, model_ready: bool) -> Self {
        let idle = CorpusProgress::ready(0, 0);
        Self {
            enabled,
            global_enabled,
            model_ready,
            available: enabled && global_enabled && model_ready,
            state: "cold".to_string(),
            error: None,
            worker_alive: false,
            worker_pid: None,
            embed_device: None,
            sync_pct: None,
            total: idle.clone(),
            code: idle,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LspEngineDetailView {
    pub enabled: bool,
    #[serde(default)]
    pub auto_install: bool,
    pub active: bool,
    #[serde(default)]
    pub pids: Vec<u32>,
    #[serde(default)]
    pub installs: BTreeMap<String, LspInstallTaskView>,
}

impl LspEngineDetailView {
    pub fn cold(enabled: bool) -> Self {
        Self {
            enabled,
            auto_install: false,
            active: false,
            pids: Vec::new(),
            installs: BTreeMap::new(),
        }
    }
}

/// Workspace-less global status emitted by `litecode-tools engine-daemon` (`daemon/status`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DaemonGlobalStatus {
    pub protocol_version: u32,
    pub daemon_pid: u32,
    pub embedding_model: EmbeddingModelStatus,
    pub embed_worker: EmbedWorkerView,
    pub retrieval_global_enabled: bool,
    pub lsp_global_enabled: bool,
    #[serde(default)]
    pub lsp_installs: BTreeMap<String, LspInstallTaskView>,
    #[serde(default)]
    pub lsp_pids: Vec<u32>,
}

/// Full `tools://engine/status` resource snapshot emitted by `litecode-tools engine-daemon`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EngineStatusSnapshot {
    pub protocol_version: u32,
    pub daemon_pid: u32,
    pub embedding_model: EmbeddingModelStatus,
    pub embed_worker: EmbedWorkerView,
    pub retrieval: RetrievalEngineDetailView,
    pub lsp: LspEngineDetailView,
}

/// HTTP response payload for `GET /api/workspace/engines/detail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WorkspaceEnginesDetail {
    pub retrieval: RetrievalEngineDetailView,
    pub lsp: LspEngineDetailView,
}

/// Sparse workspace override + effective engine flags (`GET /api/workspaces/{id}/settings/engines`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WorkspaceEnginesConfig {
    pub retrieval_override: Option<bool>,
    pub lsp_override: Option<bool>,
    pub retrieval_enabled: bool,
    pub lsp_enabled: bool,
    pub global_retrieval_enabled: bool,
    pub global_lsp_enabled: bool,
}

/// Patch payload for `PUT /api/workspaces/{id}/settings/engines`.
/// Outer `None` leaves untouched; `Some(None)` clears override back to global inherit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default, TS)]
pub struct WorkspaceEnginesPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "boolean | null")]
    pub retrieval_override: Option<Option<bool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "boolean | null")]
    pub lsp_override: Option<Option<bool>>,
}

impl<'de> Deserialize<'de> for WorkspaceEnginesPatch {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let parse_field = |key: &str| -> Result<Option<Option<bool>>, D::Error> {
            match raw.get(key) {
                None => Ok(None),
                Some(serde_json::Value::Null) => Ok(Some(None)),
                Some(serde_json::Value::Bool(v)) => Ok(Some(Some(*v))),
                Some(other) => Err(serde::de::Error::custom(format!(
                    "expected boolean or null for {key}, got {other}"
                ))),
            }
        };
        Ok(Self {
            retrieval_override: parse_field("retrieval_override")?,
            lsp_override: parse_field("lsp_override")?,
        })
    }
}

/// Shared MCP `code_search` tool input payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeSearchToolArgs {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_score: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeSearchToolClamp {
    pub parameter: String,
    pub requested: i64,
    pub applied: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeSearchToolHit {
    pub path: String,
    pub anchor_line: u32,
    pub start_line: u32,
    pub end_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    pub via: String,
    pub dense_similarity: f64,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeSearchToolOutput {
    pub hits: Vec<CodeSearchToolHit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clamped: Vec<CodeSearchToolClamp>,
}
