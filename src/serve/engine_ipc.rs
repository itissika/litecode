//! Daemon-owned loopback IPC servers sharing `LspHub` and `CodeSearchEngine`
//! with `coding-mcp` child processes across all mounted workspaces.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use litecode_lsp::ipc::{HubResolverHandler, LspIpcServer};
use litecode_lsp::lap::canon_abs_lossy;
use litecode_retrieval::{EngineResolverHandler, RetrievalIpcServer};

use crate::serve::daemon::MountedWorkspace;

#[derive(Clone, Debug)]
pub struct EngineIpcEndpoints {
    pub lsp_addr: String,
    pub retrieval_addr: String,
    pub token: String,
}

pub struct DaemonEngineIpc {
    lsp: LspIpcServer,
    retrieval: RetrievalIpcServer,
    token: String,
}

impl DaemonEngineIpc {
    pub async fn start_for_instances(
        instances: Arc<RwLock<HashMap<String, Arc<MountedWorkspace>>>>,
    ) -> anyhow::Result<Self> {
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );

        let lsp_instances = Arc::clone(&instances);
        let lsp_handler = Arc::new(HubResolverHandler::new(move |root: &Path| {
            let mounted = resolve_mounted(&lsp_instances, root)?;
            let engines = &mounted.state.workspace_engines;
            Some((engines.lsp_hub(), engines.is_warmed("lsp")))
        }));
        let lsp = LspIpcServer::bind_with_token(lsp_handler, token.clone())
            .await
            .map_err(|e| anyhow::anyhow!("bind LSP IPC server failed: {e}"))?;

        let ret_instances = instances;
        let ret_handler = Arc::new(EngineResolverHandler::new(move |root: &Path| {
            let mounted = resolve_mounted(&ret_instances, root)?;
            let engines = &mounted.state.workspace_engines;
            Some((engines.code_search(), engines.is_warmed("code_search")))
        }));
        let retrieval = RetrievalIpcServer::bind_with_token(ret_handler, token.clone())
            .await
            .map_err(|e| anyhow::anyhow!("bind retrieval IPC server failed: {e}"))?;

        tracing::info!(
            lsp_addr = %lsp.addr(),
            retrieval_addr = %retrieval.addr(),
            "daemon engine IPC servers listening"
        );
        Ok(Self {
            lsp,
            retrieval,
            token,
        })
    }

    pub fn endpoints(&self) -> EngineIpcEndpoints {
        EngineIpcEndpoints {
            lsp_addr: self.lsp.addr_string(),
            retrieval_addr: self.retrieval.addr().to_string(),
            token: self.token.clone(),
        }
    }

    pub fn shutdown(&self) {
        self.lsp.shutdown();
        self.retrieval.shutdown();
    }
}

fn resolve_mounted(
    instances: &Arc<RwLock<HashMap<String, Arc<MountedWorkspace>>>>,
    workspace_root: &Path,
) -> Option<Arc<MountedWorkspace>> {
    let target = canon_abs_lossy(workspace_root);
    let guard = instances.read().unwrap_or_else(|e| e.into_inner());
    guard
        .values()
        .find(|m| canon_abs_lossy(&m.state.workspace_root) == target)
        .cloned()
}

pub fn normalize_workspace_path(path: &Path) -> PathBuf {
    canon_abs_lossy(path)
}
