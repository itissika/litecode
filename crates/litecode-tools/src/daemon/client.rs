use std::collections::HashMap;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fs2::FileExt;
use litecode_lsp::{LspQueryRequest as EngineLspReq, LspQueryResponse as EngineLspResp};
use litecode_retrieval::lap::canon_abs_lossy;
use litecode_retrieval::{CodeSearchRequest, CodeSearchResponse};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::bridges::{
    BoxFuture, BridgeError, LspBridge, LspDiagnosticItem, LspLocation, LspQueryRequest,
    LspQueryResponse, LspSymbolItem,
};
use crate::config::{
    CliOverrides, engine_discovery_path, engine_lock_path, resolve_tools_config,
};
use crate::daemon::protocol::{
    ERR_CANCELLED, ERR_INVALID_INPUT, ERR_UNAVAILABLE, EngineDiscovery, METHOD_AUTH, METHOD_CANCEL,
    METHOD_DAEMON_RECONCILE, METHOD_DAEMON_SHUTDOWN, METHOD_DAEMON_STATUS, METHOD_LSP_INSTALL,
    METHOD_LSP_POST_WRITE, METHOD_LSP_QUERY, METHOD_RECONCILE, METHOD_RETRIEVAL_NOTIFY_FS,
    METHOD_RETRIEVAL_REFRESH, METHOD_RETRIEVAL_SEARCH, METHOD_STATUS, RpcRequest, RpcResponse,
};

const SPAWN_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_POOLED_CONNS: usize = 16;

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<Result<Value, BridgeError>>>>;

struct LiveConn {
    out_tx: mpsc::UnboundedSender<String>,
    pending: Arc<PendingMap>,
    connected: Arc<AtomicBool>,
    next_id: AtomicU64,
}

impl LiveConn {
    async fn connect(
        addr: &str,
        token: &str,
        workspace_root: Option<&Path>,
        lsp_auto_install: bool,
    ) -> Result<Arc<Self>, BridgeError> {
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| BridgeError::Unavailable(format!("engine daemon connect timeout: {addr}")))?
            .map_err(|e| BridgeError::Unavailable(format!("engine daemon connect failed: {e}")))?;
        let _ = stream.set_nodelay(true);
        let (read_half, mut write_half) = stream.into_split();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(HashMap::new()));
        let connected = Arc::new(AtomicBool::new(true));

        let conn_w = Arc::clone(&connected);
        let pend_w = Arc::clone(&pending);
        tokio::spawn(async move {
            while let Some(frame) = out_rx.recv().await {
                if write_half.write_all(frame.as_bytes()).await.is_err()
                    || write_half.flush().await.is_err()
                {
                    break;
                }
            }
            conn_w.store(false, Ordering::Release);
            fail_all_pending(&pend_w, "engine daemon writer closed");
        });

        let conn_r = Arc::clone(&connected);
        let pend_r = Arc::clone(&pending);
        tokio::spawn(async move {
            let mut lines = BufReader::new(read_half).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(resp) = serde_json::from_str::<RpcResponse>(trimmed) else {
                    continue;
                };
                let waiter = pend_r
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&resp.id);
                if let Some(tx) = waiter {
                    let outcome = if let Some(err) = resp.error {
                        Err(rpc_err_to_bridge(err.code, err.message))
                    } else {
                        Ok(resp.result.unwrap_or(Value::Null))
                    };
                    let _ = tx.send(outcome);
                }
            }
            conn_r.store(false, Ordering::Release);
            fail_all_pending(&pend_r, "engine daemon disconnected");
        });

        let client = Arc::new(Self {
            out_tx,
            pending,
            connected,
            next_id: AtomicU64::new(1),
        });

        let cancel = CancellationToken::new();
        client
            .request(
                METHOD_AUTH,
                json!({
                    "token": token,
                    "workspace_root": workspace_root,
                    "lsp_auto_install": lsp_auto_install,
                }),
                &cancel,
            )
            .await?;
        Ok(client)
    }

    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    fn send_notification(&self, method: &str, params: Value) {
        if !self.is_connected() {
            return;
        }
        let req = RpcRequest {
            jsonrpc: "2.0".into(),
            id: None,
            method: method.to_string(),
            params,
        };
        if let Ok(mut line) = serde_json::to_string(&req) {
            line.push('\n');
            let _ = self.out_tx.send(line);
        }
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        cancel: &CancellationToken,
    ) -> Result<Value, BridgeError> {
        if cancel.is_cancelled() {
            return Err(BridgeError::Cancelled("request cancelled".into()));
        }
        if !self.is_connected() {
            return Err(BridgeError::Unavailable("engine daemon disconnected".into()));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = RpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(id),
            method: method.to_string(),
            params,
        };
        let mut line = serde_json::to_string(&req)
            .map_err(|e| BridgeError::Internal(format!("serialize failed: {e}")))?;
        line.push('\n');

        let (tx, rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if !self.is_connected() {
                return Err(BridgeError::Unavailable("engine daemon disconnected".into()));
            }
            map.insert(id, tx);
        }
        if self.out_tx.send(line).is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err(BridgeError::Unavailable("engine daemon writer closed".into()));
        }

        tokio::select! {
            _ = cancel.cancelled() => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                self.send_notification(METHOD_CANCEL, json!({ "id": id }));
                Err(BridgeError::Cancelled("request cancelled".into()))
            }
            reply = rx => match reply {
                Ok(res) => res,
                Err(_) => Err(BridgeError::Unavailable("engine daemon connection closed".into())),
            }
        }
    }
}

fn fail_all_pending(pending: &PendingMap, msg: &str) {
    let waiters: Vec<_> = pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, tx)| tx)
        .collect();
    for tx in waiters {
        let _ = tx.send(Err(BridgeError::Unavailable(msg.to_string())));
    }
}

fn rpc_err_to_bridge(code: i32, msg: String) -> BridgeError {
    match code {
        ERR_INVALID_INPUT => BridgeError::InvalidInput(msg),
        ERR_UNAVAILABLE => BridgeError::Unavailable(msg),
        ERR_CANCELLED => BridgeError::Cancelled(msg),
        _ => BridgeError::Internal(msg),
    }
}

struct PooledConn {
    conn: Arc<LiveConn>,
    last_used: Instant,
}

/// Multi-workspace connection pool to the machine-wide shared `engine-daemon`.
pub struct EnginePool {
    overrides: CliOverrides,
    conns: AsyncMutex<HashMap<PathBuf, PooledConn>>,
}

impl EnginePool {
    pub fn new(overrides: CliOverrides) -> Self {
        Self {
            overrides,
            conns: AsyncMutex::new(HashMap::new()),
        }
    }

    pub fn for_workspace(self: &Arc<Self>, workspace_root: PathBuf) -> Arc<SharedEngineClient> {
        Arc::new(SharedEngineClient {
            workspace_root,
            overrides: self.overrides.clone(),
            pool: Arc::clone(self),
        })
    }

    async fn get_conn(&self, workspace_root: &Path) -> Result<Arc<LiveConn>, BridgeError> {
        let key = canon_abs_lossy(workspace_root);
        let mut guard = self.conns.lock().await;
        if let Some(entry) = guard.get_mut(&key)
            && entry.conn.is_connected()
        {
            entry.last_used = Instant::now();
            return Ok(Arc::clone(&entry.conn));
        }

        guard.retain(|_, v| v.conn.is_connected());

        let disc = ensure_daemon_running().await?;
        let live = LiveConn::connect(
            &disc.addr,
            &disc.token,
            Some(&key),
            self.overrides.enable_lsp_auto_install,
        )
        .await?;

        if guard.len() >= MAX_POOLED_CONNS
            && let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }

        guard.insert(
            key,
            PooledConn {
                conn: Arc::clone(&live),
                last_used: Instant::now(),
            },
        );
        Ok(live)
    }

    async fn get_existing_conn(&self, workspace_root: &Path) -> Option<Arc<LiveConn>> {
        let key = canon_abs_lossy(workspace_root);
        let mut guard = self.conns.lock().await;
        if let Some(entry) = guard.get_mut(&key)
            && entry.conn.is_connected()
        {
            entry.last_used = Instant::now();
            return Some(Arc::clone(&entry.conn));
        }
        None
    }
}

/// Workspace-scoped handle backed by `EnginePool`.
pub struct SharedEngineClient {
    workspace_root: PathBuf,
    overrides: CliOverrides,
    pool: Arc<EnginePool>,
}

impl SharedEngineClient {
    pub fn new(workspace_root: PathBuf, overrides: CliOverrides) -> Self {
        let pool = Arc::new(EnginePool::new(overrides.clone()));
        Self {
            workspace_root,
            overrides,
            pool,
        }
    }

    fn current_lsp_enabled(&self) -> bool {
        if self.overrides.disable_lsp {
            return false;
        }
        resolve_tools_config(&self.workspace_root, &self.overrides)
            .lsp
            .enabled
    }

    async fn get_conn(&self) -> Result<Arc<LiveConn>, BridgeError> {
        self.pool.get_conn(&self.workspace_root).await
    }

    pub async fn search(
        &self,
        req: CodeSearchRequest,
        cancel: &CancellationToken,
    ) -> Result<CodeSearchResponse, BridgeError> {
        let conn = self.get_conn().await?;
        let params = serde_json::to_value(req)
            .map_err(|e| BridgeError::Internal(format!("serialize search: {e}")))?;
        let val = conn.request(METHOD_RETRIEVAL_SEARCH, params, cancel).await?;
        serde_json::from_value(val)
            .map_err(|e| BridgeError::Internal(format!("decode search response: {e}")))
    }

    pub async fn notify_fs_changes(&self, paths: Vec<PathBuf>, deleted: bool) {
        if paths.is_empty() {
            return;
        }
        if let Some(conn) = self.pool.get_existing_conn(&self.workspace_root).await {
            conn.send_notification(
                METHOD_RETRIEVAL_NOTIFY_FS,
                json!({ "paths": paths, "deleted": deleted }),
            );
        }
    }

    pub async fn status(&self, cancel: &CancellationToken) -> Result<Value, BridgeError> {
        let conn = self.get_conn().await?;
        conn.request(METHOD_STATUS, json!({}), cancel).await
    }

    pub async fn reconcile(&self, cancel: &CancellationToken) -> Result<Value, BridgeError> {
        let conn = self.get_conn().await?;
        conn.request(METHOD_RECONCILE, json!({}), cancel).await
    }

    pub async fn refresh_retrieval(&self, cancel: &CancellationToken) -> Result<Value, BridgeError> {
        let conn = self.get_conn().await?;
        conn.request(METHOD_RETRIEVAL_REFRESH, json!({}), cancel).await
    }

    pub async fn install_lsp(
        &self,
        server_id: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, BridgeError> {
        let conn = self.get_conn().await?;
        conn.request(METHOD_LSP_INSTALL, json!({ "server_id": server_id }), cancel)
            .await
    }

    pub async fn status_if_running(
        workspace_root: &Path,
        cancel: &CancellationToken,
    ) -> Result<Option<Value>, BridgeError> {
        let Some(rec) = EngineDiscovery::read_live(&engine_discovery_path()) else {
            return Ok(None);
        };
        let conn = LiveConn::connect(&rec.addr, &rec.token, Some(workspace_root), false).await?;
        let val = conn.request(METHOD_STATUS, json!({}), cancel).await?;
        Ok(Some(val))
    }

    pub async fn global_status_if_running(
        cancel: &CancellationToken,
    ) -> Result<Option<Value>, BridgeError> {
        let Some(rec) = EngineDiscovery::read_live(&engine_discovery_path()) else {
            return Ok(None);
        };
        let conn = LiveConn::connect(&rec.addr, &rec.token, None, false).await?;
        let val = conn.request(METHOD_DAEMON_STATUS, json!({}), cancel).await?;
        Ok(Some(val))
    }

    pub async fn reconcile_global_if_running(
        cancel: &CancellationToken,
    ) -> Result<Option<Value>, BridgeError> {
        let Some(rec) = EngineDiscovery::read_live(&engine_discovery_path()) else {
            return Ok(None);
        };
        let conn = LiveConn::connect(&rec.addr, &rec.token, None, false).await?;
        let val = conn
            .request(METHOD_DAEMON_RECONCILE, json!({}), cancel)
            .await?;
        Ok(Some(val))
    }

    pub async fn stop_running_daemon(
        _workspace_root: &Path,
        cancel: &CancellationToken,
    ) -> Result<Option<Value>, BridgeError> {
        let Some(rec) = EngineDiscovery::read_live(&engine_discovery_path()) else {
            return Ok(None);
        };
        let conn = LiveConn::connect(&rec.addr, &rec.token, None, false).await?;
        let val = conn
            .request(METHOD_DAEMON_SHUTDOWN, json!({}), cancel)
            .await?;
        Ok(Some(val))
    }
}

impl LspBridge for SharedEngineClient {
    fn is_enabled(&self) -> bool {
        self.current_lsp_enabled()
    }

    fn on_file_written<'a>(
        &'a self,
        path: &'a Path,
        content: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Vec<LspDiagnosticItem>> {
        Box::pin(async move {
            if !self.current_lsp_enabled() || cancel.is_cancelled() {
                return Vec::new();
            }
            // Fast path: do not cold-spawn daemon solely for post-write diagnostics.
            let disc_path = engine_discovery_path();
            if EngineDiscovery::read_live(&disc_path).is_none() {
                return Vec::new();
            }
            let Ok(conn) = self.get_conn().await else {
                return Vec::new();
            };
            let params = json!({ "path": path, "content": content });
            match conn.request(METHOD_LSP_POST_WRITE, params, cancel).await {
                Ok(val) => serde_json::from_value::<Vec<litecode_lsp::DiagnosticItem>>(val)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|d| LspDiagnosticItem {
                        path: d.path,
                        line: d.line as u32,
                        character: d.character as u32,
                        severity: d.severity,
                        message: d.message,
                        source: d.source,
                        code: d.code,
                    })
                    .collect(),
                Err(_) => Vec::new(),
            }
        })
    }

    fn query<'a>(
        &'a self,
        req: LspQueryRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LspQueryResponse, BridgeError>> {
        Box::pin(async move {
            if !self.current_lsp_enabled() {
                return Err(BridgeError::Unavailable("LSP is disabled".into()));
            }
            let conn = self.get_conn().await?;
            let engine_req = to_engine_request(req);
            let params = serde_json::to_value(engine_req)
                .map_err(|e| BridgeError::Internal(format!("serialize lsp query: {e}")))?;
            let val = conn.request(METHOD_LSP_QUERY, params, cancel).await?;
            let resp: EngineLspResp = serde_json::from_value(val)
                .map_err(|e| BridgeError::Internal(format!("decode lsp response: {e}")))?;
            Ok(from_engine_response(resp))
        })
    }
}

async fn ensure_daemon_running() -> Result<EngineDiscovery, BridgeError> {
    let disc_path = engine_discovery_path();
    if let Some(rec) = EngineDiscovery::read_live(&disc_path) {
        return Ok(rec);
    }

    tokio::task::spawn_blocking(move || spawn_daemon_if_needed(&disc_path))
        .await
        .map_err(|e| BridgeError::Internal(format!("daemon spawn task failed: {e}")))?
}

fn spawn_daemon_if_needed(disc_path: &Path) -> Result<EngineDiscovery, BridgeError> {
    if let Some(rec) = EngineDiscovery::read_live(disc_path) {
        return Ok(rec);
    }

    let lock_path = engine_lock_path();
    if let Some(parent) = lock_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let spawn_lock_path = lock_path.with_extension("spawn.lock");
    let spawn_lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&spawn_lock_path)
        .map_err(|e| BridgeError::Internal(format!("open spawn lock failed: {e}")))?;
    spawn_lock
        .lock_exclusive()
        .map_err(|e| BridgeError::Internal(format!("acquire spawn lock failed: {e}")))?;

    if let Some(rec) = EngineDiscovery::read_live(disc_path) {
        let _ = spawn_lock.unlock();
        return Ok(rec);
    }

    let exe = std::env::current_exe()
        .map_err(|e| BridgeError::Internal(format!("resolve current_exe failed: {e}")))?;
    let mut cmd = Command::new(&exe);
    cmd.arg("engine-daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB);
        if cmd.spawn().is_err() {
            let mut fallback = Command::new(&exe);
            fallback
                .arg("engine-daemon")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW);
            fallback.spawn().map_err(|e| {
                BridgeError::Unavailable(format!("failed to spawn engine-daemon: {e}"))
            })?;
        }
    }
    #[cfg(not(windows))]
    {
        cmd.spawn()
            .map_err(|e| BridgeError::Unavailable(format!("failed to spawn engine-daemon: {e}")))?;
    }

    let deadline = Instant::now() + SPAWN_WAIT_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(rec) = EngineDiscovery::read_live(disc_path) {
            let _ = spawn_lock.unlock();
            return Ok(rec);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = spawn_lock.unlock();
    Err(BridgeError::Unavailable(
        "timed out waiting for engine-daemon to start".into(),
    ))
}

fn to_engine_request(req: LspQueryRequest) -> EngineLspReq {
    match req {
        LspQueryRequest::GoToDefinition {
            path,
            line,
            character,
        } => EngineLspReq::GoToDefinition {
            path,
            line,
            character,
        },
        LspQueryRequest::FindReferences {
            path,
            line,
            character,
        } => EngineLspReq::FindReferences {
            path,
            line,
            character,
        },
        LspQueryRequest::GoToImplementation {
            path,
            line,
            character,
        } => EngineLspReq::GoToImplementation {
            path,
            line,
            character,
        },
        LspQueryRequest::Hover {
            path,
            line,
            character,
        } => EngineLspReq::Hover {
            path,
            line,
            character,
        },
        LspQueryRequest::Diagnostics { path } => EngineLspReq::Diagnostics { path },
        LspQueryRequest::DocumentSymbol { path } => EngineLspReq::DocumentSymbol { path },
        LspQueryRequest::WorkspaceSymbol { query, path } => {
            EngineLspReq::WorkspaceSymbol { query, path }
        }
    }
}

fn from_engine_response(resp: EngineLspResp) -> LspQueryResponse {
    match resp {
        EngineLspResp::Locations {
            locations,
            state,
            truncated,
            content_modified,
        } => LspQueryResponse::Locations {
            locations: locations
                .into_iter()
                .map(|l| LspLocation {
                    path: l.path,
                    start_line: l.line as u32,
                    start_character: l.character as u32,
                    end_line: l.end_line.map(|v| v as u32),
                    end_character: l.end_character.map(|v| v as u32),
                })
                .collect(),
            state,
            truncated,
            content_modified,
        },
        EngineLspResp::Hover {
            markdown,
            state,
            content_modified,
        } => LspQueryResponse::Hover {
            markdown,
            state,
            content_modified,
        },
        EngineLspResp::Diagnostics {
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
                    source: d.source,
                    code: d.code,
                })
                .collect(),
            state,
            truncated,
            content_modified,
        },
        EngineLspResp::Symbols {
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
                    start_line: s.line as u32,
                    start_character: s.character as u32,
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
