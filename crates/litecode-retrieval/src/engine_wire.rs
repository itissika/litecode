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
    pub fn cold(enabled: bool, global_enabled: bool) -> Self {
        let idle = CorpusProgress::ready(0, 0);
        Self {
            enabled,
            global_enabled,
            model_ready: false,
            available: false,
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

/// Full `tools://engine/status` resource snapshot emitted by `litecode-tools engine-daemon`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EngineStatusSnapshot {
    pub protocol_version: u32,
    pub daemon_pid: u32,
    #[serde(default)]
    pub embedding_model: Option<EmbeddingModelStatus>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clamped: Vec<CodeSearchToolClamp>,
}
