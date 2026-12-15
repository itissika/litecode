//! Full-duplex loopback NDJSON-RPC 2.0 IPC for Attach-or-Embed LSP sharing.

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
use crate::hub::LspHub;
use crate::lap::canon_abs_lossy;
use crate::format::DiagnosticItem;
use crate::ops::{
    LspQueryRequest, LspQueryResponse, execute_query_on_hub, post_write_diagnostics_on_hub,
};

pub const ENV_LSP_IPC_ADDR: &str = "LITECODE_LSP_IPC_ADDR";
pub const ENV_ENGINE_IPC_TOKEN: &str = "LITECODE_ENGINE_IPC_TOKEN";

pub const METHOD_AUTH: &str = "engine/auth";
pub const METHOD_POST_WRITE: &str = "lsp/post_write";
pub const METHOD_QUERY: &str = "lsp/query";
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
struct PostWriteParams {
    path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct CancelParams {
    id: u64,
}

/// Optional discovery file written by the Daemon so standalone external harnesses can attach.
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

/// Host-side dispatch contract for `LspIpcServer`.
pub trait LspWorkspaceHandler: Send + Sync + 'static {
    fn post_write<'a>(
        &'a self,
        workspace_root: &'a Path,
        path: &'a Path,
        content: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Vec<DiagnosticItem>>;

    fn query<'a>(
        &'a self,
        workspace_root: &'a Path,
        req: LspQueryRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LspQueryResponse>>;
}

/// Default handler resolving a workspace root to its shared `(Arc<LspHub>, is_warm)` pair.
pub struct HubResolverHandler<F>
where
    F: Fn(&Path) -> Option<(Arc<LspHub>, bool)> + Send + Sync + 'static,
{
    resolve: F,
}

impl<F> HubResolverHandler<F>
where
    F: Fn(&Path) -> Option<(Arc<LspHub>, bool)> + Send + Sync + 'static,
{
    pub fn new(resolve: F) -> Self {
        Self { resolve }
    }
}

impl<F> LspWorkspaceHandler for HubResolverHandler<F>
where
    F: Fn(&Path) -> Option<(Arc<LspHub>, bool)> + Send + Sync + 'static,
{
    fn post_write<'a>(
        &'a self,
        workspace_root: &'a Path,
        path: &'a Path,
        content: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Vec<DiagnosticItem>> {
        let resolved = (self.resolve)(workspace_root);
        Box::pin(async move {
            let Some((hub, is_warm)) = resolved else {
                return Vec::new();
            };
            post_write_diagnostics_on_hub(&hub, is_warm, path, content, cancel).await
        })
    }

    fn query<'a>(
        &'a self,
        workspace_root: &'a Path,
        req: LspQueryRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LspQueryResponse>> {
        let resolved = (self.resolve)(workspace_root);
        Box::pin(async move {
            let Some((hub, is_warm)) = resolved else {
                return Err(Error::Unavailable(format!(
                    "workspace '{}' is not mounted in daemon",
                    workspace_root.display()
                )));
            };
            if !is_warm {
                return Err(Error::Unavailable(
                    "LSP engine is not warm for this workspace".into(),
                ));
            }
            execute_query_on_hub(&hub, workspace_root, req, cancel).await
        })
    }
}

fn generate_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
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
        format!(r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{ERR_INTERNAL},"message":"serialize failed"}}}}"#)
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
        format!(r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{ERR_INTERNAL},"message":"serialize failed"}}}}"#)
    });
    line.push('\n');
    line
}

fn error_to_rpc(err: Error) -> (i32, String) {
    match err {
        Error::InvalidInput(m) => (ERR_INVALID_INPUT, m),
        Error::Unavailable(m) => (ERR_UNAVAILABLE, m),
        Error::ServerMissing { reason, .. } => (ERR_UNAVAILABLE, reason),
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

/// Loopback NDJSON-RPC 2.0 server exposing shared `LspHub` instances.
pub struct LspIpcServer {
    addr: SocketAddr,
    token: String,
    shutdown: CancellationToken,
    accept_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl LspIpcServer {
    pub async fn bind(handler: Arc<dyn LspWorkspaceHandler>) -> Result<Self> {
        Self::bind_with_token(handler, generate_token()).await
    }

    pub async fn bind_with_token(
        handler: Arc<dyn LspWorkspaceHandler>,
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
                    biased;
                    _ = loop_shutdown.cancelled() => break,
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _peer)) => {
                                let _ = stream.set_nodelay(true);
                                let h = Arc::clone(&handler);
                                let tok = Arc::clone(&expected_token);
                                let conn_shutdown = loop_shutdown.child_token();
                                tokio::spawn(async move {
                                    handle_connection(stream, h, tok, conn_shutdown).await;
                                });
                            }
                            Err(e) => {
                                tracing::debug!(error = %e, "lsp ipc accept error");
                            }
                        }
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

    pub fn addr_string(&self) -> String {
        self.addr.to_string()
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
        if let Ok(mut guard) = self.accept_task.lock()
            && let Some(handle) = guard.take()
        {
            handle.abort();
        }
    }
}

impl Drop for LspIpcServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn handle_connection(
    stream: TcpStream,
    handler: Arc<dyn LspWorkspaceHandler>,
    expected_token: Arc<String>,
    shutdown: CancellationToken,
) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();

    let writer_task = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if write_half.write_all(line.as_bytes()).await.is_err()
                || write_half.flush().await.is_err()
            {
                break;
            }
        }
    });

    // Mandatory first frame: `engine/auth` within AUTH_TIMEOUT.
    let mut auth_line = String::new();
    let auth_read = tokio::time::timeout(AUTH_TIMEOUT, reader.read_line(&mut auth_line)).await;
    let workspace_root = match auth_read {
        Ok(Ok(n)) if n > 0 => match serde_json::from_str::<RpcRequest>(auth_line.trim()) {
            Ok(req) if req.method == METHOD_AUTH => {
                let id = req.id.unwrap_or(0);
                match serde_json::from_value::<AuthParams>(req.params) {
                    Ok(params)
                        if const_time_eq(params.token.as_bytes(), expected_token.as_bytes()) =>
                    {
                        let root = canon_abs_lossy(&params.workspace_root);
                        let _ = tx.send(encode_ok(id, json!({ "authenticated": true })));
                        root
                    }
                    Ok(_) => {
                        let _ = tx.send(encode_err(id, ERR_UNAUTHORIZED, "invalid ipc token"));
                        drop(tx);
                        let _ = writer_task.await;
                        return;
                    }
                    Err(e) => {
                        let _ = tx.send(encode_err(
                            id,
                            ERR_INVALID_INPUT,
                            format!("invalid auth params: {e}"),
                        ));
                        drop(tx);
                        let _ = writer_task.await;
                        return;
                    }
                }
            }
            Ok(req) => {
                if let Some(id) = req.id {
                    let _ = tx.send(encode_err(id, ERR_UNAUTHORIZED, "engine/auth required first"));
                }
                drop(tx);
                let _ = writer_task.await;
                return;
            }
            Err(_) => {
                drop(tx);
                let _ = writer_task.await;
                return;
            }
        },
        _ => {
            drop(tx);
            let _ = writer_task.await;
            return;
        }
    };

    let workspace_root = Arc::new(workspace_root);
    let in_flight: Arc<Mutex<HashMap<u64, CancellationToken>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let mut line = String::new();

    loop {
        line.clear();
        let read_res = tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            res = reader.read_line(&mut line) => res,
        };
        let Ok(n) = read_res else { break };
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<RpcRequest>(trimmed) else {
            continue;
        };

        if req.method == METHOD_CANCEL {
            if let Ok(params) = serde_json::from_value::<CancelParams>(req.params)
                && let Ok(map) = in_flight.lock()
                && let Some(tok) = map.get(&params.id)
            {
                tok.cancel();
            }
            continue;
        }

        let Some(id) = req.id else { continue };
        let req_cancel = shutdown.child_token();
        if let Ok(mut map) = in_flight.lock() {
            map.insert(id, req_cancel.clone());
        }

        let tx_clone = tx.clone();
        let handler_clone = Arc::clone(&handler);
        let ws_clone = Arc::clone(&workspace_root);
        let in_flight_clone = Arc::clone(&in_flight);

        tokio::spawn(async move {
            let reply = match req.method.as_str() {
                METHOD_POST_WRITE => match serde_json::from_value::<PostWriteParams>(req.params) {
                    Ok(params) => {
                        let diags = handler_clone
                            .post_write(
                                &ws_clone,
                                &params.path,
                                params.content.as_deref(),
                                &req_cancel,
                            )
                            .await;
                        encode_ok(id, serde_json::to_value(diags).unwrap_or_else(|_| json!([])))
                    }
                    Err(e) => encode_err(id, ERR_INVALID_INPUT, format!("invalid post_write: {e}")),
                },
                METHOD_QUERY => match serde_json::from_value::<LspQueryRequest>(req.params) {
                    Ok(query_req) => {
                        match handler_clone.query(&ws_clone, query_req, &req_cancel).await {
                            Ok(resp) => encode_ok(
                                id,
                                serde_json::to_value(resp).unwrap_or(Value::Null),
                            ),
                            Err(e) => {
                                let (code, msg) = error_to_rpc(e);
                                encode_err(id, code, msg)
                            }
                        }
                    }
                    Err(e) => encode_err(id, ERR_INVALID_INPUT, format!("invalid lsp/query: {e}")),
                },
                other => encode_err(id, ERR_METHOD_NOT_FOUND, format!("unknown method: {other}")),
            };
            if let Ok(mut map) = in_flight_clone.lock() {
                map.remove(&id);
            }
            let _ = tx_clone.send(reply);
        });
    }

    if let Ok(mut map) = in_flight.lock() {
        for (_, tok) in map.drain() {
            tok.cancel();
        }
    }
    drop(tx);
    let _ = writer_task.await;
}

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>;

/// Persistent full-duplex NDJSON-RPC 2.0 client attached to a Daemon `LspIpcServer`.
pub struct LspIpcClient {
    tx: mpsc::UnboundedSender<String>,
    pending: Arc<PendingMap>,
    alive: Arc<AtomicBool>,
    next_id: AtomicU64,
}

impl LspIpcClient {
    pub async fn connect(addr: &str, token: &str, workspace_root: &Path) -> Result<Self> {
        let stream = TcpStream::connect(addr)
            .await
            .map_err(|e| Error::Unavailable(format!("lsp ipc connect {addr}: {e}")))?;
        let _ = stream.set_nodelay(true);
        let (read_half, mut write_half) = stream.into_split();

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));

        let alive_w = Arc::clone(&alive);
        let pending_w = Arc::clone(&pending);
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if write_half.write_all(line.as_bytes()).await.is_err()
                    || write_half.flush().await.is_err()
                {
                    alive_w.store(false, Ordering::Release);
                    fail_all(&pending_w, "lsp ipc write failed");
                    return;
                }
            }
        });

        let alive_r = Arc::clone(&alive);
        let pending_r = Arc::clone(&pending);
        tokio::spawn(async move {
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => {
                        alive_r.store(false, Ordering::Release);
                        fail_all(&pending_r, "lsp ipc connection closed");
                        return;
                    }
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(resp) = serde_json::from_str::<RpcResponse>(trimmed) else {
                            continue;
                        };
                        let waiter = pending_r
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&resp.id);
                        if let Some(waiter) = waiter {
                            let outcome = if let Some(err) = resp.error {
                                Err(rpc_to_error(err))
                            } else {
                                Ok(resp.result.unwrap_or(Value::Null))
                            };
                            let _ = waiter.send(outcome);
                        }
                    }
                }
            }
        });

        let client = Self {
            tx,
            pending,
            alive,
            next_id: AtomicU64::new(1),
        };

        let auth_cancel = CancellationToken::new();
        let auth_params = serde_json::to_value(AuthParams {
            token: token.to_string(),
            workspace_root: canon_abs_lossy(workspace_root),
        })?;
        tokio::time::timeout(
            AUTH_TIMEOUT,
            client.request(METHOD_AUTH, auth_params, &auth_cancel),
        )
        .await
        .map_err(|_| Error::Unavailable("lsp ipc auth timed out".into()))??;

        Ok(client)
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled("lsp ipc request cancelled".into()));
        }
        if !self.is_alive() {
            return Err(Error::Unavailable("lsp ipc disconnected".into()));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, reply_tx);

        let req = RpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(id),
            method: method.into(),
            params,
        };
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');
        if self.tx.send(line).is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err(Error::Unavailable("lsp ipc writer closed".into()));
        }

        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                let cancel_msg = RpcRequest {
                    jsonrpc: "2.0".into(),
                    id: None,
                    method: METHOD_CANCEL.into(),
                    params: json!({ "id": id }),
                };
                if let Ok(mut cancel_line) = serde_json::to_string(&cancel_msg) {
                    cancel_line.push('\n');
                    let _ = self.tx.send(cancel_line);
                }
                Err(Error::Cancelled("lsp ipc request cancelled".into()))
            }
            res = reply_rx => match res {
                Ok(outcome) => outcome,
                Err(_) => Err(Error::Unavailable("lsp ipc waiter dropped".into())),
            }
        }
    }

    /// Warm+Error-only write feedback over IPC; transport/unavailable errors stay silent.
    pub async fn post_write(
        &self,
        path: &Path,
        content: Option<&str>,
        cancel: &CancellationToken,
    ) -> Vec<DiagnosticItem> {
        let Ok(params) = serde_json::to_value(PostWriteParams {
            path: path.to_path_buf(),
            content: content.map(str::to_string),
        }) else {
            return Vec::new();
        };
        match self.request(METHOD_POST_WRITE, params, cancel).await {
            Ok(val) => serde_json::from_value(val).unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    pub async fn query(
        &self,
        req: LspQueryRequest,
        cancel: &CancellationToken,
    ) -> Result<LspQueryResponse> {
        let params = serde_json::to_value(req)?;
        let val = self.request(METHOD_QUERY, params, cancel).await?;
        serde_json::from_value(val).map_err(Error::from)
    }
}

fn fail_all(pending: &PendingMap, msg: &str) {
    let waiters: Vec<oneshot::Sender<Result<Value>>> = pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, tx)| tx)
        .collect();
    for tx in waiters {
        let _ = tx.send(Err(Error::Unavailable(msg.into())));
    }
}
