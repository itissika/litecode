//! Full-duplex loopback NDJSON-RPC 2.0 IPC for Attach-or-Embed code retrieval sharing.

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::error::{Error, Result};
use crate::lap::canon_abs_lossy;
use crate::types::{CodeSearchRequest, CodeSearchResponse};

pub const ENV_RETRIEVAL_IPC_ADDR: &str = "LITECODE_RETRIEVAL_IPC_ADDR";
pub const ENV_ENGINE_IPC_TOKEN: &str = "LITECODE_ENGINE_IPC_TOKEN";

pub const METHOD_AUTH: &str = "engine/auth";
pub const METHOD_SEARCH: &str = "retrieval/search";
pub const METHOD_NOTIFY_FS_CHANGES: &str = "retrieval/notify_fs_changes";
pub const METHOD_CANCEL: &str = "$/cancelRequest";

const ERR_INVALID_INPUT: i32 = -32602;
const ERR_METHOD_NOT_FOUND: i32 = -32601;
const ERR_UNAVAILABLE: i32 = -32001;
const ERR_UNAUTHORIZED: i32 = -32003;
const ERR_CANCELLED: i32 = -32800;
const ERR_INTERNAL: i32 = -32000;

const AUTH_TIMEOUT: Duration = Duration::from_secs(5);

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Serialize, Deserialize)]
struct RpcRequest {
    jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<u64>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize, Deserialize)]
struct RpcResponse {
    jsonrpc: String,
    id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}

#[derive(Debug, Serialize, Deserialize)]
struct RpcError {
    code: i32,
    message: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct AuthParams {
    token: String,
    workspace_root: PathBuf,
}

#[derive(Debug, Deserialize, Serialize)]
struct NotifyFsChangesParams {
    paths: Vec<PathBuf>,
    deleted: bool,
}

#[derive(Debug, Deserialize, Serialize)]
struct CancelParams {
    id: u64,
}

/// Optional discovery file written by the Daemon so standalone harnesses can auto-attach.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryRecord {
    pub pid: u32,
    pub addr: String,
    pub token: String,
    pub workspaces: HashMap<String, String>,
}

impl DiscoveryRecord {
    pub fn matches_workspace(&self, workspace_root: &Path) -> bool {
        if !crate::process::is_process_alive(self.pid) {
            return false;
        }
        let canon = canon_abs_lossy(workspace_root);
        self.workspaces
            .keys()
            .any(|k| canon_abs_lossy(Path::new(k)) == canon)
    }

    pub fn read_if_live(path: &Path, workspace_root: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        let record: Self = serde_json::from_str(&raw).ok()?;
        record.matches_workspace(workspace_root).then_some(record)
    }

    pub fn write_atomic(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let payload = serde_json::to_vec_pretty(self)?;
        std::fs::write(&tmp, payload)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// Host-side dispatch contract for [`RetrievalIpcServer`] and in-process Embed mode.
pub trait RetrievalWorkspaceHandler: Send + Sync + 'static {
    fn search<'a>(
        &'a self,
        workspace_root: &'a Path,
        req: CodeSearchRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CodeSearchResponse>>;

    fn notify_fs_changes<'a>(
        &'a self,
        workspace_root: &'a Path,
        paths: Vec<PathBuf>,
        deleted: bool,
    ) -> BoxFuture<'a, ()>;
}

/// Default semantic handler resolving a workspace root to `(Arc<CodeSearchEngine>, is_warm)`.
#[cfg(feature = "semantic")]
pub struct EngineResolverHandler<F>
where
    F: Fn(&Path) -> Option<(Arc<crate::code_search_engine::CodeSearchEngine>, bool)>
        + Send
        + Sync
        + 'static,
{
    resolve: F,
}

#[cfg(feature = "semantic")]
impl<F> EngineResolverHandler<F>
where
    F: Fn(&Path) -> Option<(Arc<crate::code_search_engine::CodeSearchEngine>, bool)>
        + Send
        + Sync
        + 'static,
{
    pub fn new(resolve: F) -> Self {
        Self { resolve }
    }
}

#[cfg(feature = "semantic")]
impl<F> RetrievalWorkspaceHandler for EngineResolverHandler<F>
where
    F: Fn(&Path) -> Option<(Arc<crate::code_search_engine::CodeSearchEngine>, bool)>
        + Send
        + Sync
        + 'static,
{
    fn search<'a>(
        &'a self,
        workspace_root: &'a Path,
        req: CodeSearchRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CodeSearchResponse>> {
        let resolved = (self.resolve)(workspace_root);
        let root = workspace_root.to_path_buf();
        let cancel = cancel.clone();
        Box::pin(async move {
            let query = req.query.trim().to_string();
            if query.is_empty() {
                return Err(Error::InvalidInput("query must not be empty".into()));
            }
            let Some((engine, is_warm)) = resolved else {
                return Err(Error::Unavailable(format!(
                    "workspace '{}' is not mounted in daemon",
                    root.display()
                )));
            };
            if !is_warm {
                return Err(Error::Unavailable(
                    "code_search engine is warming; no results yet".into(),
                ));
            }
            let top_k = req.top_k.clamp(1, crate::types::MAX_TOP_K);
            let min_score = req.min_score;
            let include_pattern = req.include_pattern;
            let sync_pct = crate::code_search::code_corpus_progress(
                &root,
                crate::code_search::CodeEngineFacts {
                    desired: true,
                    state: Some(crate::progress::RetrievalEngineState::Warm),
                    model_ready: true,
                },
            )
            .percent();
            let join = tokio::task::spawn_blocking(move || {
                let raw = engine.search_cancellable(
                    &query,
                    include_pattern.as_deref(),
                    top_k,
                    &cancel,
                )?;
                let filtered: Vec<_> = match min_score.filter(|s| *s > 0.0) {
                    Some(floor) => raw
                        .into_iter()
                        .filter(|h| h.lexical_match || h.dense_similarity >= floor)
                        .collect(),
                    None => raw,
                };
                let (verified, stale_dropped) =
                    crate::shaping::verify_hits_against_disk(&root, filtered);
                if stale_dropped > 0 {
                    engine.request_reconcile();
                    let _ = engine.refresh();
                }
                let hits = crate::shaping::shape_search_hits(Some(&root), &query, &verified);
                let status = if stale_dropped > 0 || sync_pct.is_some_and(|p| p < 100) {
                    Some("refreshing".to_string())
                } else {
                    None
                };
                Ok::<CodeSearchResponse, Error>(CodeSearchResponse {
                    hits,
                    sync_pct,
                    status,
                })
            });
            match join.await {
                Ok(res) => res,
                Err(e) => Err(Error::ToolExecution(format!("code_search task failed: {e}"))),
            }
        })
    }

    fn notify_fs_changes<'a>(
        &'a self,
        workspace_root: &'a Path,
        paths: Vec<PathBuf>,
        deleted: bool,
    ) -> BoxFuture<'a, ()> {
        let resolved = (self.resolve)(workspace_root);
        let root = workspace_root.to_path_buf();
        Box::pin(async move {
            let Some((engine, _)) = resolved else {
                return;
            };
            let rels: Vec<String> = paths
                .iter()
                .filter_map(|p| {
                    if p.is_absolute() {
                        crate::filter::cheap_rel_under(&root, p)
                    } else {
                        Some(p.to_string_lossy().replace('\\', "/"))
                    }
                })
                .collect();
            engine.notify_fs_changes(&rels, deleted);
        })
    }
}

fn generate_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn const_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

fn encode_ok(id: u64, result: Value) -> String {
    let resp = RpcResponse {
        jsonrpc: "2.0".into(),
        id,
        result: Some(result),
        error: None,
    };
    let mut line = serde_json::to_string(&resp).unwrap_or_else(|_| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{ERR_INTERNAL},"message":"serialize failed"}}}}"#
        )
    });
    line.push('\n');
    line
}

fn encode_err(id: u64, code: i32, message: impl Into<String>) -> String {
    let resp = RpcResponse {
        jsonrpc: "2.0".into(),
        id,
        result: None,
        error: Some(RpcError {
            code,
            message: message.into(),
        }),
    };
    let mut line = serde_json::to_string(&resp).unwrap_or_else(|_| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{ERR_INTERNAL},"message":"serialize failed"}}}}"#
        )
    });
    line.push('\n');
    line
}

fn error_to_rpc(err: Error) -> (i32, String) {
    match err {
        Error::InvalidInput(m) => (ERR_INVALID_INPUT, m),
        Error::Unavailable(m) => (ERR_UNAVAILABLE, m),
        Error::Cancelled(m) => (ERR_CANCELLED, m),
        other => (ERR_INTERNAL, other.to_string()),
    }
}

fn rpc_to_error(err: RpcError) -> Error {
    match err.code {
        ERR_INVALID_INPUT => Error::InvalidInput(err.message),
        ERR_UNAVAILABLE => Error::Unavailable(err.message),
        ERR_CANCELLED => Error::Cancelled(err.message),
        ERR_UNAUTHORIZED => Error::Config(err.message),
        _ => Error::ToolExecution(err.message),
    }
}

/// Loopback NDJSON-RPC 2.0 server exposing shared retrieval engines.
pub struct RetrievalIpcServer {
    addr: SocketAddr,
    token: String,
    shutdown: CancellationToken,
    accept_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl RetrievalIpcServer {
    pub async fn bind(handler: Arc<dyn RetrievalWorkspaceHandler>) -> Result<Self> {
        Self::bind_with_token(handler, generate_token()).await
    }

    pub async fn bind_with_token(
        handler: Arc<dyn RetrievalWorkspaceHandler>,
        token: String,
    ) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let shutdown = CancellationToken::new();
        let loop_shutdown = shutdown.clone();
        let expected_token = Arc::new(token.clone());

        let accept_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = loop_shutdown.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            continue;
                        };
                        let _ = stream.set_nodelay(true);
                        let handler = Arc::clone(&handler);
                        let expected_token = Arc::clone(&expected_token);
                        let conn_shutdown = loop_shutdown.child_token();
                        tokio::spawn(async move {
                            serve_connection(stream, handler, expected_token, conn_shutdown).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            addr,
            token,
            shutdown,
            accept_task: Mutex::new(Some(accept_task)),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
        if let Ok(mut slot) = self.accept_task.lock()
            && let Some(handle) = slot.take()
        {
            handle.abort();
        }
    }
}

impl Drop for RetrievalIpcServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn serve_connection(
    stream: TcpStream,
    handler: Arc<dyn RetrievalWorkspaceHandler>,
    expected_token: Arc<String>,
    shutdown: CancellationToken,
) {
    let (reader_half, mut writer_half) = stream.into_split();
    let mut lines = BufReader::new(reader_half).lines();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();

    let writer_task = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            if writer_half.write_all(frame.as_bytes()).await.is_err()
                || writer_half.flush().await.is_err()
            {
                break;
            }
        }
    });

    // Step 1: enforce `engine/auth` within AUTH_TIMEOUT.
    let auth_line = match tokio::time::timeout(AUTH_TIMEOUT, async {
        tokio::select! {
            _ = shutdown.cancelled() => None,
            line = lines.next_line() => line.ok().flatten(),
        }
    })
    .await
    {
        Ok(Some(line)) => line,
        _ => {
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
    };

    let auth_req: RpcRequest = match serde_json::from_str(auth_line.trim()) {
        Ok(req) => req,
        Err(e) => {
            let _ = out_tx.send(encode_err(0, ERR_INVALID_INPUT, format!("invalid json: {e}")));
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
    };
    let Some(auth_id) = auth_req.id else {
        let _ = out_tx.send(encode_err(0, ERR_UNAUTHORIZED, "engine/auth requires id"));
        drop(out_tx);
        let _ = writer_task.await;
        return;
    };
    if auth_req.method != METHOD_AUTH {
        let _ = out_tx.send(encode_err(
            auth_id,
            ERR_UNAUTHORIZED,
            "first request must be engine/auth",
        ));
        drop(out_tx);
        let _ = writer_task.await;
        return;
    }
    let auth_params: AuthParams = match serde_json::from_value(auth_req.params) {
        Ok(p) => p,
        Err(e) => {
            let _ = out_tx.send(encode_err(
                auth_id,
                ERR_INVALID_INPUT,
                format!("invalid auth params: {e}"),
            ));
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
    };
    if !const_time_eq(auth_params.token.as_bytes(), expected_token.as_bytes()) {
        let _ = out_tx.send(encode_err(
            auth_id,
            ERR_UNAUTHORIZED,
            "invalid engine ipc token",
        ));
        drop(out_tx);
        let _ = writer_task.await;
        return;
    }

    let workspace_root = Arc::new(canon_abs_lossy(&auth_params.workspace_root));
    let _ = out_tx.send(encode_ok(
        auth_id,
        json!({ "ok": true, "workspace_root": workspace_root.as_ref() }),
    ));

    // Step 2: full-duplex multiplexed request loop.
    let in_flight: Arc<Mutex<HashMap<u64, CancellationToken>>> =
        Arc::new(Mutex::new(HashMap::new()));

    loop {
        let next = tokio::select! {
            _ = shutdown.cancelled() => break,
            line = lines.next_line() => match line {
                Ok(Some(l)) => l,
                _ => break,
            }
        };
        let trimmed = next.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: RpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let _ = out_tx.send(encode_err(0, ERR_INVALID_INPUT, format!("invalid json: {e}")));
                continue;
            }
        };

        match req.method.as_str() {
            METHOD_CANCEL => {
                if let Ok(params) = serde_json::from_value::<CancelParams>(req.params)
                    && let Ok(guard) = in_flight.lock()
                    && let Some(tok) = guard.get(&params.id)
                {
                    tok.cancel();
                }
            }
            METHOD_SEARCH => {
                let Some(id) = req.id else {
                    continue;
                };
                let search_req: CodeSearchRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = out_tx.send(encode_err(
                            id,
                            ERR_INVALID_INPUT,
                            format!("invalid search params: {e}"),
                        ));
                        continue;
                    }
                };
                let req_cancel = shutdown.child_token();
                if let Ok(mut guard) = in_flight.lock() {
                    guard.insert(id, req_cancel.clone());
                }
                let handler = Arc::clone(&handler);
                let workspace_root = Arc::clone(&workspace_root);
                let out_tx = out_tx.clone();
                let in_flight = Arc::clone(&in_flight);
                tokio::spawn(async move {
                    let result = handler.search(&workspace_root, search_req, &req_cancel).await;
                    if let Ok(mut guard) = in_flight.lock() {
                        guard.remove(&id);
                    }
                    let frame = match result {
                        Ok(resp) => match serde_json::to_value(resp) {
                            Ok(v) => encode_ok(id, v),
                            Err(e) => encode_err(id, ERR_INTERNAL, e.to_string()),
                        },
                        Err(err) => {
                            let (code, msg) = error_to_rpc(err);
                            encode_err(id, code, msg)
                        }
                    };
                    let _ = out_tx.send(frame);
                });
            }
            METHOD_NOTIFY_FS_CHANGES => {
                let id = req.id;
                let params: NotifyFsChangesParams = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => {
                        if let Some(id) = id {
                            let _ = out_tx.send(encode_err(
                                id,
                                ERR_INVALID_INPUT,
                                format!("invalid notify params: {e}"),
                            ));
                        }
                        continue;
                    }
                };
                let handler = Arc::clone(&handler);
                let workspace_root = Arc::clone(&workspace_root);
                let out_tx = out_tx.clone();
                tokio::spawn(async move {
                    handler
                        .notify_fs_changes(&workspace_root, params.paths, params.deleted)
                        .await;
                    if let Some(id) = id {
                        let _ = out_tx.send(encode_ok(id, json!({ "ok": true })));
                    }
                });
            }
            other => {
                if let Some(id) = req.id {
                    let _ = out_tx.send(encode_err(
                        id,
                        ERR_METHOD_NOT_FOUND,
                        format!("unknown method: {other}"),
                    ));
                }
            }
        }
    }

    if let Ok(mut guard) = in_flight.lock() {
        for (_, tok) in guard.drain() {
            tok.cancel();
        }
    }
    drop(out_tx);
    let _ = writer_task.await;
}

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>;

/// Persistent full-duplex multiplexed loopback client for [`RetrievalIpcServer`].
pub struct RetrievalIpcClient {
    out_tx: mpsc::UnboundedSender<String>,
    pending: Arc<PendingMap>,
    connected: Arc<AtomicBool>,
    next_id: AtomicU64,
}

impl RetrievalIpcClient {
    pub async fn connect(
        addr: &str,
        token: &str,
        workspace_root: &Path,
    ) -> Result<Self> {
        let stream = TcpStream::connect(addr)
            .await
            .map_err(|e| Error::Unavailable(format!("retrieval ipc connect {addr}: {e}")))?;
        let _ = stream.set_nodelay(true);
        let (reader_half, mut writer_half) = stream.into_split();

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(HashMap::new()));
        let connected = Arc::new(AtomicBool::new(true));

        // Writer task
        {
            let pending = Arc::clone(&pending);
            let connected = Arc::clone(&connected);
            tokio::spawn(async move {
                while let Some(frame) = out_rx.recv().await {
                    if writer_half.write_all(frame.as_bytes()).await.is_err()
                        || writer_half.flush().await.is_err()
                    {
                        connected.store(false, Ordering::Release);
                        fail_all_pending(&pending, "retrieval ipc write closed");
                        break;
                    }
                }
            });
        }

        // Reader task
        {
            let pending = Arc::clone(&pending);
            let connected = Arc::clone(&connected);
            tokio::spawn(async move {
                let mut lines = BufReader::new(reader_half).lines();
                loop {
                    match lines.next_line().await {
                        Ok(Some(line)) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let Ok(resp) = serde_json::from_str::<RpcResponse>(trimmed) else {
                                continue;
                            };
                            let waiter = pending
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&resp.id);
                            if let Some(tx) = waiter {
                                let outcome = if let Some(err) = resp.error {
                                    Err(rpc_to_error(err))
                                } else {
                                    Ok(resp.result.unwrap_or(Value::Null))
                                };
                                let _ = tx.send(outcome);
                            }
                        }
                        _ => {
                            connected.store(false, Ordering::Release);
                            fail_all_pending(&pending, "retrieval ipc connection closed");
                            break;
                        }
                    }
                }
            });
        }

        let client = Self {
            out_tx,
            pending,
            connected,
            next_id: AtomicU64::new(1),
        };

        let auth_params = serde_json::to_value(AuthParams {
            token: token.to_string(),
            workspace_root: canon_abs_lossy(workspace_root),
        })?;
        let cancel = CancellationToken::new();
        client.request(METHOD_AUTH, auth_params, &cancel).await?;
        Ok(client)
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    fn send_notification(&self, method: &str, params: Value) -> Result<()> {
        if !self.is_connected() {
            return Err(Error::Unavailable("retrieval ipc disconnected".into()));
        }
        let req = RpcRequest {
            jsonrpc: "2.0".into(),
            id: None,
            method: method.to_string(),
            params,
        };
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');
        self.out_tx
            .send(line)
            .map_err(|_| Error::Unavailable("retrieval ipc writer closed".into()))
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled("retrieval request cancelled".into()));
        }
        if !self.is_connected() {
            return Err(Error::Unavailable("retrieval ipc disconnected".into()));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = RpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(id),
            method: method.to_string(),
            params,
        };
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');

        let (tx, rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if !self.is_connected() {
                return Err(Error::Unavailable("retrieval ipc disconnected".into()));
            }
            map.insert(id, tx);
        }

        if self.out_tx.send(line).is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err(Error::Unavailable("retrieval ipc writer closed".into()));
        }

        tokio::select! {
            _ = cancel.cancelled() => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                let _ = self.send_notification(METHOD_CANCEL, json!({ "id": id }));
                Err(Error::Cancelled("retrieval request cancelled".into()))
            }
            reply = rx => {
                match reply {
                    Ok(res) => res,
                    Err(_) => Err(Error::Unavailable("retrieval ipc connection closed".into())),
                }
            }
        }
    }

    pub async fn search(
        &self,
        req: CodeSearchRequest,
        cancel: &CancellationToken,
    ) -> Result<CodeSearchResponse> {
        let params = serde_json::to_value(req)?;
        let value = self.request(METHOD_SEARCH, params, cancel).await?;
        Ok(serde_json::from_value(value)?)
    }

    pub async fn notify_fs_changes(&self, paths: &[PathBuf], deleted: bool) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let params = serde_json::to_value(NotifyFsChangesParams {
            paths: paths.to_vec(),
            deleted,
        })?;
        self.send_notification(METHOD_NOTIFY_FS_CHANGES, params)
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
        let _ = tx.send(Err(Error::Unavailable(msg.to_string())));
    }
}

/// Configuration for connecting [`RetrievalClient`] via Attach-or-Embed resolution.
#[derive(Debug, Clone, Default)]
pub struct AttachConfig {
    pub addr: Option<String>,
    pub token: Option<String>,
    pub discovery_path: Option<PathBuf>,
}

impl AttachConfig {
    pub fn from_env(discovery_path: Option<PathBuf>) -> Self {
        let addr = std::env::var(ENV_RETRIEVAL_IPC_ADDR)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let token = std::env::var(ENV_ENGINE_IPC_TOKEN)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Self {
            addr,
            token,
            discovery_path,
        }
    }
}

enum RetrievalBackend {
    Remote(Arc<RetrievalIpcClient>),
    Local {
        workspace_root: PathBuf,
        handler: Arc<dyn RetrievalWorkspaceHandler>,
    },
    Noop,
}

/// Unified Attach-or-Embed retrieval client ready to plug into `coding-mcp`'s `RetrievalBridge`.
#[derive(Clone)]
pub struct RetrievalClient {
    backend: Arc<RetrievalBackend>,
}

impl RetrievalClient {
    pub fn noop() -> Self {
        Self {
            backend: Arc::new(RetrievalBackend::Noop),
        }
    }

    pub fn from_ipc(client: RetrievalIpcClient) -> Self {
        Self {
            backend: Arc::new(RetrievalBackend::Remote(Arc::new(client))),
        }
    }

    pub fn from_handler(
        workspace_root: impl Into<PathBuf>,
        handler: Arc<dyn RetrievalWorkspaceHandler>,
    ) -> Self {
        Self {
            backend: Arc::new(RetrievalBackend::Local {
                workspace_root: canon_abs_lossy(workspace_root.into()),
                handler,
            }),
        }
    }

    pub async fn attach(addr: &str, token: &str, workspace_root: &Path) -> Result<Self> {
        let client = RetrievalIpcClient::connect(addr, token, workspace_root).await?;
        Ok(Self::from_ipc(client))
    }

    /// Resolve in order: explicit/env addr+token → live discovery file → Noop (`is_enabled() == false`).
    pub async fn connect_or_noop(workspace_root: &Path, config: AttachConfig) -> Self {
        if let (Some(addr), Some(token)) = (config.addr.as_deref(), config.token.as_deref()) {
            match Self::attach(addr, token, workspace_root).await {
                Ok(client) => return client,
                Err(e) => {
                    tracing::warn!(addr, error = %e, "retrieval ipc explicit attach failed");
                }
            }
        }
        if let Some(discovery) = config.discovery_path.as_deref()
            && let Some(record) = DiscoveryRecord::read_if_live(discovery, workspace_root)
        {
            match Self::attach(&record.addr, &record.token, workspace_root).await {
                Ok(client) => return client,
                Err(e) => {
                    tracing::debug!(
                        addr = %record.addr,
                        error = %e,
                        "retrieval ipc auto-discovery attach failed"
                    );
                }
            }
        }
        Self::noop()
    }

    /// Controls whether `code_search` is advertised in MCP `tools/list`.
    pub fn is_enabled(&self) -> bool {
        match self.backend.as_ref() {
            RetrievalBackend::Remote(client) => client.is_connected(),
            RetrievalBackend::Local { .. } => true,
            RetrievalBackend::Noop => false,
        }
    }

    pub async fn search(
        &self,
        req: CodeSearchRequest,
        cancel: &CancellationToken,
    ) -> Result<CodeSearchResponse> {
        match self.backend.as_ref() {
            RetrievalBackend::Remote(client) => client.search(req, cancel).await,
            RetrievalBackend::Local {
                workspace_root,
                handler,
            } => handler.search(workspace_root, req, cancel).await,
            RetrievalBackend::Noop => {
                Err(Error::Unavailable("retrieval backend not configured".into()))
            }
        }
    }

    pub async fn notify_files_changed(&self, paths: &[PathBuf], deleted: bool) {
        if paths.is_empty() {
            return;
        }
        match self.backend.as_ref() {
            RetrievalBackend::Remote(client) => {
                let _ = client.notify_fs_changes(paths, deleted).await;
            }
            RetrievalBackend::Local {
                workspace_root,
                handler,
            } => {
                handler
                    .notify_fs_changes(workspace_root, paths.to_vec(), deleted)
                    .await;
            }
            RetrievalBackend::Noop => {}
        }
    }
}
