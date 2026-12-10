use std::path::{Path, PathBuf};

use litecode_retrieval::{
    AttachConfig as RetrievalAttachConfig, CodeSearchRequest as EngineReq,
    CodeSearchResponse as EngineResp, Error as RetrievalError, RetrievalClient,
};
use tokio_util::sync::CancellationToken;

use crate::bridges::{
    BoxFuture, BridgeError, CodeSearchHit, CodeSearchRequest, CodeSearchResponse, RetrievalBridge,
};

/// `RetrievalBridge` backed by `litecode_retrieval::RetrievalClient`.
pub struct LitecodeRetrievalBridge {
    client: RetrievalClient,
}

impl LitecodeRetrievalBridge {
    pub fn from_client(client: RetrievalClient) -> Self {
        Self { client }
    }

    pub async fn connect_or_noop(
        workspace_root: &Path,
        mut config: RetrievalAttachConfig,
    ) -> Self {
        if config.discovery_path.is_none() {
            config.discovery_path = default_retrieval_discovery_file();
        }
        let client = RetrievalClient::connect_or_noop(workspace_root, config).await;
        Self { client }
    }
}

impl RetrievalBridge for LitecodeRetrievalBridge {
    fn is_enabled(&self) -> bool {
        self.client.is_enabled()
    }

    fn search<'a>(
        &'a self,
        req: CodeSearchRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CodeSearchResponse, BridgeError>> {
        Box::pin(async move {
            let engine_req = EngineReq {
                query: req.query,
                include_pattern: req.include_pattern,
                top_k: req.top_k,
                min_score: req.min_score,
            };
            self.client
                .search(engine_req, cancel)
                .await
                .map(from_engine_response)
                .map_err(from_engine_error)
        })
    }

    fn notify_files_changed<'a>(
        &'a self,
        paths: &'a [PathBuf],
        deleted: bool,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.client.notify_files_changed(paths, deleted).await;
        })
    }
}

fn default_retrieval_discovery_file() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("LITECODE_RETRIEVAL_IPC_DISCOVERY") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
    Some(home.join(".litecode").join("retrieval-ipc.json"))
}

fn from_engine_response(resp: EngineResp) -> CodeSearchResponse {
    CodeSearchResponse {
        hits: resp
            .hits
            .into_iter()
            .map(|h| CodeSearchHit {
                path: h.path,
                anchor_line: h.anchor_line,
                start_line: h.start_line,
                end_line: h.end_line,
                symbol: h.symbol,
                via: h.via,
                dense_similarity: h.dense_similarity,
                text: h.text,
                snippet: h.snippet,
            })
            .collect(),
        sync_pct: resp.sync_pct,
    }
}

fn from_engine_error(err: RetrievalError) -> BridgeError {
    match err {
        RetrievalError::InvalidInput(m) => BridgeError::InvalidInput(m),
        RetrievalError::Unavailable(m) => BridgeError::Unavailable(m),
        RetrievalError::Cancelled(m) => BridgeError::Cancelled(m),
        other => BridgeError::Internal(other.to_string()),
    }
}
