use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use litecode_lsp::{
    AttachConfig, AttachOrEmbedLsp, Error as LspError, LspQueryRequest as EngineReq,
    LspQueryResponse as EngineResp,
};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::bridges::{
    BoxFuture, BridgeError, FileDiagnostic, LspBridge, LspDiagnosticItem, LspLocation,
    LspQueryRequest, LspQueryResponse, LspSymbolItem,
};

struct BridgeState {
    workspace_root: PathBuf,
    backend: Option<Arc<AttachOrEmbedLsp>>,
}

/// `LspBridge` backed by `litecode_lsp::AttachOrEmbedLsp`.
///
/// Zero cold-start overhead: connects/embeds lazily on first write/query,
/// prefers Daemon IPC (explicit `--lsp-ipc` / `LITECODE_LSP_IPC_ADDR` +
/// `LITECODE_ENGINE_IPC_TOKEN` or live `engine-ipc.json` discovery), and
/// otherwise falls back to lazy in-process `EmbeddedLsp`.
pub struct LitecodeLspBridge {
    config: AttachConfig,
    workspace_root: RwLock<PathBuf>,
    state: AsyncMutex<BridgeState>,
}

impl LitecodeLspBridge {
    pub fn new(workspace_root: PathBuf, mut config: AttachConfig) -> Self {
        if config.discovery_file.is_none() {
            config.discovery_file = default_discovery_file();
        }
        Self {
            config,
            workspace_root: RwLock::new(workspace_root.clone()),
            state: AsyncMutex::new(BridgeState {
                workspace_root,
                backend: None,
            }),
        }
    }

    pub fn from_backend(workspace_root: PathBuf, backend: AttachOrEmbedLsp) -> Self {
        Self {
            config: AttachConfig::default(),
            workspace_root: RwLock::new(workspace_root.clone()),
            state: AsyncMutex::new(BridgeState {
                workspace_root,
                backend: Some(Arc::new(backend)),
            }),
        }
    }

    async fn get_backend(&self) -> Arc<AttachOrEmbedLsp> {
        let desired_root = self.workspace_root.read().unwrap().clone();
        let mut guard = self.state.lock().await;
        if let Some(existing) = &guard.backend
            && guard.workspace_root == desired_root
        {
            return Arc::clone(existing);
        }
        if let Some(old) = guard.backend.take()
            && let AttachOrEmbedLsp::Embedded(emb) = old.as_ref()
        {
            emb.stop().await;
        }
        let backend = Arc::new(
            AttachOrEmbedLsp::connect_or_embed(desired_root.clone(), self.config.clone()).await,
        );
        guard.workspace_root = desired_root;
        guard.backend = Some(Arc::clone(&backend));
        backend
    }
}

impl LspBridge for LitecodeLspBridge {
    fn is_enabled(&self) -> bool {
        true
    }

    fn on_file_written<'a>(
        &'a self,
        path: &'a Path,
        content: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Vec<FileDiagnostic>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Vec::new();
            }
            // Fast path: if standalone embedded backend has not been initialized yet and no IPC is configured,
            // do not even construct an EmbeddedLsp on write (Warm+Error-only silence).
            let has_ipc_hint = (self.config.ipc_addr.is_some() && self.config.ipc_token.is_some())
                || self
                    .config
                    .discovery_file
                    .as_deref()
                    .is_some_and(Path::is_file);
            {
                let guard = self.state.lock().await;
                if guard.backend.is_none() && !has_ipc_hint {
                    return Vec::new();
                }
            }
            let backend = self.get_backend().await;
            backend
                .post_write(path, content, cancel)
                .await
                .into_iter()
                .map(|d| FileDiagnostic {
                    code: d.code,
                    severity: d.severity,
                    message: d.message,
                    text: d.text,
                })
                .collect()
        })
    }

    fn query<'a>(
        &'a self,
        req: LspQueryRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LspQueryResponse, BridgeError>> {
        Box::pin(async move {
            let backend = self.get_backend().await;
            let engine_req = to_engine_request(req);
            backend
                .query(engine_req, cancel)
                .await
                .map(from_engine_response)
                .map_err(from_engine_error)
        })
    }

    fn set_workspace_root(&self, root: PathBuf) {
        *self.workspace_root.write().unwrap() = root;
    }

    fn shutdown<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let mut guard = self.state.lock().await;
            if let Some(backend) = guard.backend.take()
                && let AttachOrEmbedLsp::Embedded(emb) = backend.as_ref()
            {
                emb.stop().await;
            }
        })
    }
}

fn default_discovery_file() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("LITECODE_ENGINE_IPC_DISCOVERY") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
    Some(home.join(".litecode").join("engine-ipc.json"))
}

fn to_engine_request(req: LspQueryRequest) -> EngineReq {
    match req {
        LspQueryRequest::GoToDefinition {
            path,
            line,
            character,
        } => EngineReq::GoToDefinition {
            path,
            line,
            character,
        },
        LspQueryRequest::FindReferences {
            path,
            line,
            character,
        } => EngineReq::FindReferences {
            path,
            line,
            character,
        },
        LspQueryRequest::GoToImplementation {
            path,
            line,
            character,
        } => EngineReq::GoToImplementation {
            path,
            line,
            character,
        },
        LspQueryRequest::Hover {
            path,
            line,
            character,
        } => EngineReq::Hover {
            path,
            line,
            character,
        },
        LspQueryRequest::Diagnostics { path } => EngineReq::Diagnostics { path },
        LspQueryRequest::DocumentSymbol { path } => EngineReq::DocumentSymbol { path },
        LspQueryRequest::WorkspaceSymbol { query, path } => {
            EngineReq::WorkspaceSymbol { query, path }
        }
    }
}

fn from_engine_response(resp: EngineResp) -> LspQueryResponse {
    match resp {
        EngineResp::Locations {
            locations,
            state,
            truncated,
            content_modified,
        } => LspQueryResponse::Locations {
            locations: locations
                .into_iter()
                .map(|l| LspLocation {
                    path: l.path,
                    line: l.line as u32,
                    character: l.character as u32,
                    end_line: l.end_line.map(|v| v as u32),
                    end_character: l.end_character.map(|v| v as u32),
                })
                .collect(),
            state,
            truncated,
            content_modified,
        },
        EngineResp::Hover {
            markdown,
            state,
            content_modified,
        } => LspQueryResponse::Hover {
            markdown,
            state,
            content_modified,
        },
        EngineResp::Diagnostics {
            items,
            state,
            truncated,
            content_modified,
        } => LspQueryResponse::Diagnostics {
            items: items
                .into_iter()
                .map(|d| LspDiagnosticItem {
                    path: d.path,
                    line: d.line as u32,
                    character: d.character as u32,
                    severity: d.severity,
                    message: d.message,
                    source: None,
                    code: None,
                })
                .collect(),
            state,
            truncated,
            content_modified,
        },
        EngineResp::Symbols {
            symbols,
            state,
            truncated,
            content_modified,
        } => LspQueryResponse::Symbols {
            symbols: symbols
                .into_iter()
                .map(|s| LspSymbolItem {
                    name: s.name,
                    kind: s.kind,
                    line: s.line as u32,
                    character: s.character as u32,
                    end_line: s.end_line.map(|v| v as u32),
                    end_character: s.end_character.map(|v| v as u32),
                    path: s.path,
                })
                .collect(),
            state,
            truncated,
            content_modified,
        },
    }
}

fn from_engine_error(err: LspError) -> BridgeError {
    match err {
        LspError::InvalidInput(m) => BridgeError::InvalidInput(m),
        LspError::Unavailable(m) => BridgeError::Unavailable(m),
        LspError::Cancelled(m) => BridgeError::Cancelled(m),
        other => BridgeError::Internal(other.to_string()),
    }
}
