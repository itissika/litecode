//! Config gate: document identity, commit ack, and generationed notify.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Persistable settings document. Not catalog, not runtime status.
pub type PersistDoc = DocId;

/// Evaluation / projection. Never a `commit` target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalView {
    AvailableTools,
    McpRuntime,
    EngineUsable,
    InstallProgress,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
pub enum DocId {
    #[serde(rename = "llm")]
    Llm,
    #[serde(rename = "agents")]
    Agents,
    #[serde(rename = "log")]
    Log,
    #[serde(rename = "retrieval")]
    Retrieval,
    #[serde(rename = "mcp.global")]
    McpGlobal,
    #[serde(rename = "mcp.workspace")]
    McpWorkspace,
    #[serde(rename = "engines")]
    Engines,
    #[serde(rename = "excludes")]
    Excludes,
}

impl DocId {
    pub const ALL: &'static [DocId] = &[
        DocId::Llm,
        DocId::Agents,
        DocId::Log,
        DocId::Retrieval,
        DocId::McpGlobal,
        DocId::McpWorkspace,
        DocId::Engines,
        DocId::Excludes,
    ];

    pub fn reloads_global(self) -> bool {
        matches!(
            self,
            DocId::Llm | DocId::Agents | DocId::Log | DocId::Retrieval | DocId::McpGlobal
        )
    }

    pub fn reloads_workspace(self) -> bool {
        matches!(self, DocId::McpWorkspace | DocId::Engines | DocId::Excludes)
    }

    pub fn needs_engine_reconcile(docs: &[DocId]) -> bool {
        docs.contains(&DocId::Engines)
    }

    pub fn apply_plan(docs: &[DocId]) -> ApplyPlan {
        ApplyPlan {
            reload_global: docs.iter().copied().any(DocId::reloads_global),
            reload_workspace: docs.iter().copied().any(DocId::reloads_workspace),
            reconcile_engines: Self::needs_engine_reconcile(docs),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyPlan {
    pub reload_global: bool,
    pub reload_workspace: bool,
    pub reconcile_engines: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitAck {
    pub generation: u64,
    pub docs: Vec<DocId>,
    pub restart_required: bool,
}

impl CommitAck {
    pub fn revision(&self) -> u64 {
        self.generation
    }
}
