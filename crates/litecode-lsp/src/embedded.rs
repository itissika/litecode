//! Standalone lazy-start `EmbeddedLsp` and unified `AttachOrEmbedLsp` facade.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;

use crate::deps;
use crate::error::{Error, Result};
use crate::hub::LspHub;
use crate::ipc::{DiscoveryRecord, ENV_ENGINE_IPC_TOKEN, ENV_LSP_IPC_ADDR, LspIpcClient};
use crate::lap::canon_abs_lossy;
use crate::format::DiagnosticItem;
use crate::ops::{
    LspQueryRequest, LspQueryResponse, execute_query_on_hub, post_write_diagnostics_on_hub,
};
use crate::server_map::{
    detect_needed_server_commands, program_from_command, server_command_for_ext,
};

/// In-process standalone LSP backend with zero cold-start overhead.
///
/// No language servers are probed or spawned on construction. Servers are lazily
/// discovered and activated per file extension on the first LSP query.
pub struct EmbeddedLsp {
    workspace_root: PathBuf,
    hub: Arc<LspHub>,
    /// Cached probe results per LS command so missing binaries are not re-probed.
    probed_commands: Mutex<HashMap<String, std::result::Result<(), String>>>,
    workspace_detected: Mutex<bool>,
}

impl EmbeddedLsp {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        let root = canon_abs_lossy(workspace_root.into());
        let hub = Arc::new(LspHub::new());
        hub.set_workspace(root.clone());
        Self {
            workspace_root: root,
            hub,
            probed_commands: Mutex::new(HashMap::new()),
            workspace_detected: Mutex::new(false),
        }
    }

    pub fn hub(&self) -> Arc<LspHub> {
        Arc::clone(&self.hub)
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn invalidate_command(&self, command: &str) {
        self.probed_commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(command);
        *self
            .workspace_detected
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = false;
    }

    pub fn clear_probe_cache(&self) {
        self.probed_commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *self
            .workspace_detected
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = false;
    }

    /// Return `(command, server_id)` when `req` targets a file whose language server is auto-installable.
    pub fn auto_installable_for_query(&self, req: &LspQueryRequest) -> Option<(String, String)> {
        let path = req.file_path()?;
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        let command = server_command_for_ext(&ext)?;
        let program = program_from_command(&command);
        let server_id = deps::auto_installable_server_id(&program)?;
        Some((command, server_id.to_string()))
    }

    pub fn installing_response(req: &LspQueryRequest) -> LspQueryResponse {
        match req {
            LspQueryRequest::GoToDefinition { .. }
            | LspQueryRequest::FindReferences { .. }
            | LspQueryRequest::GoToImplementation { .. } => LspQueryResponse::Locations {
                locations: Vec::new(),
                state: "installing".into(),
                truncated: false,
                content_modified: false,
            },
            LspQueryRequest::Hover { .. } => LspQueryResponse::Hover {
                markdown: String::new(),
                state: "installing".into(),
                content_modified: false,
            },
            LspQueryRequest::Diagnostics { .. } => LspQueryResponse::Diagnostics {
                items: Vec::new(),
                state: "installing".into(),
                truncated: false,
                content_modified: false,
            },
            LspQueryRequest::DocumentSymbol { .. } | LspQueryRequest::WorkspaceSymbol { .. } => {
                LspQueryResponse::Symbols {
                    symbols: Vec::new(),
                    state: "installing".into(),
                    truncated: false,
                    content_modified: false,
                }
            }
        }
    }

    /// Lazily verify and register the language server command for `file_path`'s extension.
    async fn ensure_command_for_path(&self, file_path: &Path) -> Result<()> {
        let ext = file_path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| {
                Error::Unavailable(format!(
                    "no file extension for LSP lookup: {}",
                    file_path.display()
                ))
            })?;
        let command = server_command_for_ext(&ext).ok_or_else(|| {
            Error::Unavailable(format!("no language server configured for .{ext} files"))
        })?;
        self.ensure_command_runnable(&command).await
    }

    async fn ensure_workspace_commands(&self) -> Result<()> {
        {
            let done = self
                .workspace_detected
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if *done {
                if self.hub.is_active() {
                    return Ok(());
                }
                return Err(Error::Unavailable(
                    "no runnable language servers detected in workspace".into(),
                ));
            }
        }
        let root = self.workspace_root.clone();
        let detected = tokio::task::spawn_blocking(move || detect_needed_server_commands(&root))
            .await
            .unwrap_or_default();
        let mut any_ok = false;
        for cmd in detected {
            if self.ensure_command_runnable(&cmd).await.is_ok() {
                any_ok = true;
            }
        }
        *self
            .workspace_detected
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = true;
        if any_ok || self.hub.is_active() {
            Ok(())
        } else {
            Err(Error::Unavailable(
                "no runnable language servers detected in workspace".into(),
            ))
        }
    }

    async fn ensure_command_runnable(&self, command: &str) -> Result<()> {
        let program = program_from_command(command);
        let server_id = deps::auto_installable_server_id(&program)
            .unwrap_or(&program)
            .to_string();
        if let Some(cached) = self
            .probed_commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(command)
            .cloned()
        {
            return cached.map_err(|reason| Error::ServerMissing {
                command: command.to_string(),
                server_id,
                reason,
            });
        }

        let cmd_owned = command.to_string();
        let root = self.workspace_root.clone();
        let probe_res = tokio::task::spawn_blocking(move || {
            let program = program_from_command(&cmd_owned);
            deps::command_runnable_command_in(&cmd_owned, Some(&root))
                .map_err(|e| format!("language server '{program}' not runnable: {e}"))
        })
        .await
        .unwrap_or_else(|e| Err(format!("lsp probe task failed: {e}")));

        self.probed_commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(command.to_string(), probe_res.clone());

        match probe_res {
            Ok(()) => {
                self.hub.add_configured_command(command.to_string())?;
                Ok(())
            }
            Err(reason) => Err(Error::ServerMissing {
                command: command.to_string(),
                server_id,
                reason,
            }),
        }
    }

    /// Warm+Error-only write feedback: never cold-spawns an inactive hub.
    pub async fn post_write(
        &self,
        path: &Path,
        content: Option<&str>,
        cancel: &CancellationToken,
    ) -> Vec<DiagnosticItem> {
        let is_warm = self.hub.is_active();
        post_write_diagnostics_on_hub(&self.hub, is_warm, path, content, cancel).await
    }

    pub async fn query(
        &self,
        req: LspQueryRequest,
        cancel: &CancellationToken,
    ) -> Result<LspQueryResponse> {
        if let Some(path) = req.file_path() {
            let abs = if path.is_absolute() {
                path.to_path_buf()
            } else {
                self.workspace_root.join(path)
            };
            self.ensure_command_for_path(&abs).await?;
        } else {
            self.ensure_workspace_commands().await?;
        }
        execute_query_on_hub(&self.hub, &self.workspace_root, req, cancel).await
    }

    pub async fn stop(&self) {
        self.hub.stop().await;
    }
}

/// Unified Attach-or-Embed LSP backend for `litecode-tools` and standalone tools.
pub enum AttachOrEmbedLsp {
    Attached(Arc<LspIpcClient>),
    Embedded(Arc<EmbeddedLsp>),
}

#[derive(Debug, Clone, Default)]
pub struct AttachConfig {
    pub ipc_addr: Option<String>,
    pub ipc_token: Option<String>,
    pub discovery_file: Option<PathBuf>,
}

impl AttachConfig {
    pub fn from_env() -> Self {
        Self {
            ipc_addr: std::env::var(ENV_LSP_IPC_ADDR)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            ipc_token: std::env::var(ENV_ENGINE_IPC_TOKEN)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            discovery_file: None,
        }
    }
}

impl AttachOrEmbedLsp {
    /// Try attaching to an explicit or discovered Daemon IPC server; fall back to lazy `EmbeddedLsp`.
    pub async fn connect_or_embed(workspace_root: PathBuf, config: AttachConfig) -> Self {
        if let (Some(addr), Some(token)) = (config.ipc_addr.as_deref(), config.ipc_token.as_deref())
            && let Ok(client) = LspIpcClient::connect(addr, token, &workspace_root).await
        {
            return Self::Attached(Arc::new(client));
        }

        if let Some(disc_path) = config.discovery_file.as_deref()
            && let Some(rec) = DiscoveryRecord::read_if_live(disc_path, &workspace_root)
            && let Ok(client) =
                LspIpcClient::connect(&rec.addr, &rec.token, &workspace_root).await
        {
            return Self::Attached(Arc::new(client));
        }

        Self::Embedded(Arc::new(EmbeddedLsp::new(workspace_root)))
    }

    pub fn is_attached(&self) -> bool {
        matches!(self, Self::Attached(_))
    }

    pub async fn post_write(
        &self,
        path: &Path,
        content: Option<&str>,
        cancel: &CancellationToken,
    ) -> Vec<DiagnosticItem> {
        match self {
            Self::Attached(client) => client.post_write(path, content, cancel).await,
            Self::Embedded(embedded) => embedded.post_write(path, content, cancel).await,
        }
    }

    pub async fn query(
        &self,
        req: LspQueryRequest,
        cancel: &CancellationToken,
    ) -> Result<LspQueryResponse> {
        match self {
            Self::Attached(client) => client.query(req, cancel).await,
            Self::Embedded(embedded) => embedded.query(req, cancel).await,
        }
    }
}
