//! Full-duplex multiplexed MCP 2025-06-18+ stdio client.
//!
//! Splits stdin/stdout into dedicated writer and reader tasks so concurrent
//! requests multiplex by JSON-RPC `id`, server->client requests (`roots/list`,
//! `elicitation/create`) and notifications (`notifications/resources/updated`)
//! are handled without blocking in-flight tool calls, and per-call cancel or
//! timeout emits `notifications/cancelled` without poisoning or killing the server.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use super::{
    MCP_PROTOCOL_VERSION, McpElicitationRequest, McpHostBridge, McpResource, McpResourceContent,
    McpServerNotification, McpToolSchema, parse_resource_contents, parse_resources,
    parse_tool_schemas,
};
use crate::config::schema::DEFAULT_MCP_TOOL_TIMEOUT_SECS;
use crate::types::{LitecodeError, Result};

/// Default per-request read timeout; aligns with [`DEFAULT_MCP_TOOL_TIMEOUT_SECS`].
pub const DEFAULT_MCP_REQUEST_TIMEOUT: Duration =
    Duration::from_secs(DEFAULT_MCP_TOOL_TIMEOUT_SECS);

/// Max consecutive non-JSON stdout lines before declaring the transport broken.
const MAX_BAD_LINES: u32 = 32;

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>;

/// Removes the pending entry and sends `notifications/cancelled` if the request
/// future is dropped before settling (e.g. external `tokio::time::timeout`).
struct CancelOnDrop {
    id: u64,
    pending: Arc<PendingMap>,
    tx: mpsc::UnboundedSender<String>,
    armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
        send_cancel_notification(&self.tx, self.id, "cancelled by client");
    }
}

pub struct McpStdioClient {
    child: Option<Arc<Mutex<Child>>>,
    pid: Option<u32>,
    tx: mpsc::UnboundedSender<String>,
    pending: Arc<PendingMap>,
    next_id: AtomicU64,
    initialized: AtomicBool,
    init_lock: tokio::sync::Mutex<()>,
    alive: Arc<AtomicBool>,
    request_timeout_ms: AtomicU64,
    notifications_tx: broadcast::Sender<McpServerNotification>,
    has_host_bridge: bool,
    tasks: Mutex<Vec<AbortHandle>>,
}

impl McpStdioClient {
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn new(
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
        cwd: Option<&Path>,
    ) -> Result<Self> {
        Self::spawn_with_bridge(command, command, args, env, cwd, None, None)
    }

    pub fn spawn_with_bridge(
        server_id: &str,
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
        cwd: Option<&Path>,
        bridge: Option<Arc<dyn McpHostBridge>>,
        pool_notify_tx: Option<broadcast::Sender<McpServerNotification>>,
    ) -> Result<Self> {
        let has_host_bridge = bridge.is_some();
        let mut cmd = Command::new(command);
        cmd.args(args)
            .envs(env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut child = cmd.spawn().map_err(|e| {
            LitecodeError::ToolExecution(format!("failed to spawn MCP server '{}': {}", command, e))
        })?;
        let pid = child.id();
        crate::proc_lifetime::bind_child_to_parent(pid.unwrap_or(0));

        let mut stdin = child.stdin.take().expect("stdin piped but missing");
        let stdout = child.stdout.take().expect("stdout piped but missing");
        let stderr = child.stderr.take();

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let (notifications_tx, _) = broadcast::channel(64);

        let mut tasks = Vec::with_capacity(3);

        // Writer task: drains outbound NDJSON lines to child stdin.
        {
            let alive_w = Arc::clone(&alive);
            let pending_w = Arc::clone(&pending);
            let h = tokio::spawn(async move {
                while let Some(line) = rx.recv().await {
                    if stdin.write_all(line.as_bytes()).await.is_err()
                        || stdin.flush().await.is_err()
                    {
                        alive_w.store(false, Ordering::Release);
                        fail_all_pending(&pending_w, "MCP stdin write failed");
                        return;
                    }
                }
            });
            tasks.push(h.abort_handle());
        }

        // Drain stderr so verbose MCP servers never deadlock on a full pipe buffer.
        if let Some(stderr) = stderr {
            let sid = server_id.to_string();
            let h = tokio::spawn(async move {
                let mut r = BufReader::new(stderr);
                let mut line = String::new();
                loop {
                    line.clear();
                    match r.read_line(&mut line).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                tracing::debug!(server = %sid, stderr = %trimmed, "MCP stderr");
                            }
                        }
                    }
                }
            });
            tasks.push(h.abort_handle());
        }

        // Reader demux task: routes responses by `id`, handles server->client requests
        // (`roots/list`, `elicitation/create`), and forwards notifications.
        {
            let alive_r = Arc::clone(&alive);
            let pending_r = Arc::clone(&pending);
            let tx_r = tx.clone();
            let sid = server_id.to_string();
            let local_notify = notifications_tx.clone();
            let h = tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                let mut bad_lines = 0u32;
                loop {
                    line.clear();
                    match reader.read_line(&mut line).await {
                        Ok(0) => {
                            alive_r.store(false, Ordering::Release);
                            fail_all_pending(&pending_r, "MCP server closed stdout unexpectedly");
                            return;
                        }
                        Err(e) => {
                            alive_r.store(false, Ordering::Release);
                            fail_all_pending(&pending_r, &format!("MCP stdout read error: {e}"));
                            return;
                        }
                        Ok(_) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let msg: Value = match serde_json::from_str(trimmed) {
                                Ok(v) => {
                                    bad_lines = 0;
                                    v
                                }
                                Err(_) => {
                                    bad_lines += 1;
                                    if bad_lines >= MAX_BAD_LINES {
                                        alive_r.store(false, Ordering::Release);
                                        fail_all_pending(
                                            &pending_r,
                                            "MCP server sent too many non-JSON lines",
                                        );
                                        return;
                                    }
                                    continue;
                                }
                            };

                            let method = msg.get("method").and_then(Value::as_str);
                            let id = msg.get("id").filter(|v| !v.is_null());

                            match (method, id) {
                                // Server -> Client Request (has method and non-null id).
                                (Some(m), Some(req_id)) => {
                                    let req_id_owned = req_id.clone();
                                    let method_owned = m.to_string();
                                    let params = msg.get("params").cloned().unwrap_or(Value::Null);
                                    let tx_reply = tx_r.clone();
                                    let bridge_clone = bridge.clone();
                                    let sid_clone = sid.clone();
                                    tokio::spawn(async move {
                                        dispatch_server_request(
                                            &sid_clone,
                                            req_id_owned,
                                            &method_owned,
                                            params,
                                            bridge_clone,
                                            &tx_reply,
                                        )
                                        .await;
                                    });
                                }
                                // Server -> Client Notification (has method, no id).
                                (Some(m), None) => {
                                    let params = msg.get("params").cloned().unwrap_or(Value::Null);
                                    let notif = classify_notification(&sid, m, params);
                                    if let Some(b) = &bridge {
                                        b.on_notification(notif.clone());
                                    }
                                    let _ = local_notify.send(notif.clone());
                                    if let Some(pool_tx) = &pool_notify_tx {
                                        let _ = pool_tx.send(notif);
                                    }
                                }
                                // Response to Client Request (no method, has id).
                                (None, Some(resp_id)) => {
                                    let Some(numeric_id) = parse_json_rpc_id(resp_id) else {
                                        continue;
                                    };
                                    let waiter = pending_r
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .remove(&numeric_id);
                                    if let Some(waiter) = waiter {
                                        let outcome = if let Some(error) = msg.get("error") {
                                            let emsg = error["message"]
                                                .as_str()
                                                .unwrap_or("unknown error");
                                            let code = error["code"].as_i64().unwrap_or(-1);
                                            Err(LitecodeError::ToolExecution(format!(
                                                "MCP error (code {code}): {emsg}"
                                            )))
                                        } else {
                                            Ok(msg.get("result").cloned().unwrap_or(Value::Null))
                                        };
                                        let _ = waiter.send(outcome);
                                    }
                                }
                                (None, None) => {}
                            }
                        }
                    }
                }
            });
            tasks.push(h.abort_handle());
        }

        Ok(Self {
            child: Some(Arc::new(Mutex::new(child))),
            pid,
            tx,
            pending,
            next_id: AtomicU64::new(1),
            initialized: AtomicBool::new(false),
            init_lock: tokio::sync::Mutex::new(()),
            alive,
            request_timeout_ms: AtomicU64::new(DEFAULT_MCP_REQUEST_TIMEOUT.as_millis() as u64),
            notifications_tx,
            has_host_bridge,
            tasks: Mutex::new(tasks),
        })
    }

    /// Connect to an in-process MCP server over an arbitrary async reader/writer pair (e.g. `tokio::io::duplex`).
    pub fn from_streams<R, W>(
        server_id: &str,
        reader_io: R,
        mut writer_io: W,
        bridge: Option<Arc<dyn McpHostBridge>>,
        pool_notify_tx: Option<broadcast::Sender<McpServerNotification>>,
        extra_tasks: Vec<AbortHandle>,
    ) -> Self
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let has_host_bridge = bridge.is_some();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let (notifications_tx, _) = broadcast::channel(64);
        let mut tasks = extra_tasks;

        {
            let alive_w = Arc::clone(&alive);
            let pending_w = Arc::clone(&pending);
            let h = tokio::spawn(async move {
                while let Some(line) = rx.recv().await {
                    if writer_io.write_all(line.as_bytes()).await.is_err()
                        || writer_io.flush().await.is_err()
                    {
                        alive_w.store(false, Ordering::Release);
                        fail_all_pending(&pending_w, "in-process MCP write failed");
                        return;
                    }
                }
                let _ = writer_io.shutdown().await;
            });
            tasks.push(h.abort_handle());
        }

        {
            let alive_r = Arc::clone(&alive);
            let pending_r = Arc::clone(&pending);
            let tx_r = tx.clone();
            let sid = server_id.to_string();
            let local_notify = notifications_tx.clone();
            let h = tokio::spawn(async move {
                let mut reader = BufReader::new(reader_io);
                let mut line = String::new();
                let mut bad_lines = 0u32;
                loop {
                    line.clear();
                    match reader.read_line(&mut line).await {
                        Ok(0) => {
                            alive_r.store(false, Ordering::Release);
                            fail_all_pending(&pending_r, "in-process MCP server closed stdout");
                            return;
                        }
                        Err(e) => {
                            alive_r.store(false, Ordering::Release);
                            fail_all_pending(&pending_r, &format!("in-process MCP read failed: {e}"));
                            return;
                        }
                        Ok(_) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let msg: Value = match serde_json::from_str(trimmed) {
                                Ok(v) => {
                                    bad_lines = 0;
                                    v
                                }
                                Err(_) => {
                                    bad_lines += 1;
                                    if bad_lines >= MAX_BAD_LINES {
                                        alive_r.store(false, Ordering::Release);
                                        fail_all_pending(
                                            &pending_r,
                                            "in-process MCP emitted too many non-JSON lines",
                                        );
                                        return;
                                    }
                                    continue;
                                }
                            };
                            let method = msg.get("method").and_then(|v| v.as_str());
                            let id = msg.get("id");
                            match (method, id) {
                                (Some(m), Some(req_id)) => {
                                    let req_id_owned = req_id.clone();
                                    let method_owned = m.to_string();
                                    let params = msg.get("params").cloned().unwrap_or(Value::Null);
                                    let tx_resp = tx_r.clone();
                                    let bridge_opt = bridge.clone();
                                    let sid_req = sid.clone();
                                    tokio::spawn(async move {
                                        dispatch_server_request(
                                            &sid_req,
                                            req_id_owned,
                                            &method_owned,
                                            params,
                                            bridge_opt,
                                            &tx_resp,
                                        )
                                        .await;
                                    });
                                }
                                (Some(m), None) => {
                                    let params = msg.get("params").cloned().unwrap_or(Value::Null);
                                    let notif = classify_notification(&sid, m, params);
                                    if let Some(b) = &bridge {
                                        b.on_notification(notif.clone());
                                    }
                                    let _ = local_notify.send(notif.clone());
                                    if let Some(pool_tx) = &pool_notify_tx {
                                        let _ = pool_tx.send(notif);
                                    }
                                }
                                (None, Some(resp_id)) => {
                                    let Some(numeric_id) = parse_json_rpc_id(resp_id) else {
                                        continue;
                                    };
                                    let waiter = pending_r
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .remove(&numeric_id);
                                    if let Some(waiter) = waiter {
                                        let outcome = if let Some(error) = msg.get("error") {
                                            let emsg = error["message"]
                                                .as_str()
                                                .unwrap_or("unknown error");
                                            let code = error["code"].as_i64().unwrap_or(-1);
                                            Err(LitecodeError::ToolExecution(format!(
                                                "MCP error (code {code}): {emsg}"
                                            )))
                                        } else {
                                            Ok(msg.get("result").cloned().unwrap_or(Value::Null))
                                        };
                                        let _ = waiter.send(outcome);
                                    }
                                }
                                (None, None) => {}
                            }
                        }
                    }
                }
            });
            tasks.push(h.abort_handle());
        }

        Self {
            child: None,
            pid: None,
            tx,
            pending,
            next_id: AtomicU64::new(1),
            initialized: AtomicBool::new(false),
            init_lock: tokio::sync::Mutex::new(()),
            alive,
            request_timeout_ms: AtomicU64::new(DEFAULT_MCP_REQUEST_TIMEOUT.as_millis() as u64),
            notifications_tx,
            has_host_bridge,
            tasks: Mutex::new(tasks),
        }
    }

    pub fn subscribe_notifications(&self) -> broadcast::Receiver<McpServerNotification> {
        self.notifications_tx.subscribe()
    }

    pub fn set_request_timeout(&self, timeout: Duration) {
        let eff = if timeout.is_zero() {
            DEFAULT_MCP_REQUEST_TIMEOUT
        } else {
            timeout
        };
        self.request_timeout_ms
            .store(eff.as_millis().max(1) as u64, Ordering::Relaxed);
    }

    pub fn request_timeout(&self) -> Duration {
        Duration::from_millis(self.request_timeout_ms.load(Ordering::Relaxed))
    }

    /// True only when the underlying stdio transport has closed/failed.
    /// Single-request timeouts or cancellations never mark the client dirty.
    pub fn is_dirty(&self) -> bool {
        !self.alive.load(Ordering::Acquire)
    }

    fn next_request_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn send_notification(&self, method: &str, params: Option<Value>) -> Result<()> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(LitecodeError::ToolExecution(
                "MCP stdio connection closed".into(),
            ));
        }
        let mut msg = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        if let Some(p) = params {
            msg["params"] = p;
        }
        let mut line = serde_json::to_string(&msg)?;
        line.push('\n');
        self.tx
            .send(line)
            .map_err(|_| LitecodeError::ToolExecution("MCP stdin writer closed".into()))
    }

    async fn send_request(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Option<Duration>,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(LitecodeError::ToolExecution(
                "MCP server connection is closed; server must be restarted".into(),
            ));
        }
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(LitecodeError::ToolExecution(format!(
                "MCP request cancelled ({method})"
            )));
        }

        let id = self.next_request_id();
        let (reply_tx, reply_rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, reply_tx);

        let mut request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
        });
        if let Some(p) = params {
            request["params"] = p;
        }

        let mut line = serde_json::to_string(&request)?;
        line.push('\n');
        if self.tx.send(line).is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            self.alive.store(false, Ordering::Release);
            return Err(LitecodeError::ToolExecution(
                "MCP stdin write failed".into(),
            ));
        }

        let mut guard = CancelOnDrop {
            id,
            pending: Arc::clone(&self.pending),
            tx: self.tx.clone(),
            armed: true,
        };

        let eff_timeout = timeout.unwrap_or_else(|| self.request_timeout());
        let method_owned = method.to_string();

        let outcome = match cancel {
            Some(tok) => {
                tokio::select! {
                    biased;
                    res = reply_rx => {
                        guard.armed = false;
                        match res {
                            Ok(val) => val,
                            Err(_) => Err(LitecodeError::ToolExecution("MCP server closed stdout unexpectedly".into())),
                        }
                    }
                    _ = tok.cancelled() => {
                        guard.armed = false;
                        self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                        send_cancel_notification(&self.tx, id, "cancelled by client");
                        Err(LitecodeError::ToolExecution(format!(
                            "MCP request cancelled ({method_owned})"
                        )))
                    }
                    _ = tokio::time::sleep(eff_timeout) => {
                        guard.armed = false;
                        self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                        send_cancel_notification(&self.tx, id, "request timed out");
                        Err(LitecodeError::ToolExecution(format!(
                            "MCP request timed out after {}s ({method_owned})",
                            eff_timeout.as_secs()
                        )))
                    }
                }
            }
            None => {
                tokio::select! {
                    biased;
                    res = reply_rx => {
                        guard.armed = false;
                        match res {
                            Ok(val) => val,
                            Err(_) => Err(LitecodeError::ToolExecution("MCP server closed stdout unexpectedly".into())),
                        }
                    }
                    _ = tokio::time::sleep(eff_timeout) => {
                        guard.armed = false;
                        self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                        send_cancel_notification(&self.tx, id, "request timed out");
                        Err(LitecodeError::ToolExecution(format!(
                            "MCP request timed out after {}s ({method_owned})",
                            eff_timeout.as_secs()
                        )))
                    }
                }
            }
        };

        outcome
    }

    pub async fn initialize(&self) -> Result<Value> {
        let _guard = self.init_lock.lock().await;
        if self.initialized.load(Ordering::Acquire) {
            return Ok(json!({ "alreadyInitialized": true }));
        }
        let mut capabilities = serde_json::Map::new();
        capabilities.insert("roots".into(), json!({ "listChanged": true }));
        if self.has_host_bridge {
            capabilities.insert("elicitation".into(), json!({}));
        }
        let params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": Value::Object(capabilities),
            "clientInfo": {
                "name": "litecode",
                "version": env!("CARGO_PKG_VERSION")
            }
        });
        let result = self.send_request("initialize", Some(params), None, None).await?;
        let _ = self.send_notification("notifications/initialized", Some(json!({})));
        self.initialized.store(true, Ordering::Release);
        Ok(result)
    }

    pub fn needs_initialize(&self) -> bool {
        !self.initialized.load(Ordering::Acquire)
    }

    pub async fn list_tools(&self) -> Result<Value> {
        self.send_request("tools/list", Some(json!({})), None, None)
            .await
    }

    pub async fn tool_schemas(&self) -> Result<Vec<McpToolSchema>> {
        self.initialize().await?;
        let result = self.list_tools().await?;
        Ok(parse_tool_schemas(&result))
    }

    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<Value> {
        self.call_tool_with_options(name, arguments, None, None, None)
            .await
    }

    pub async fn call_tool_with_options(
        &self,
        name: &str,
        arguments: Value,
        meta: Option<Value>,
        timeout: Option<Duration>,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value> {
        let mut params = json!({
            "name": name,
            "arguments": arguments
        });
        if let Some(m) = meta
            && let Some(obj) = params.as_object_mut()
        {
            obj.insert("_meta".into(), m);
        }
        self.send_request("tools/call", Some(params), timeout, cancel)
            .await
    }

    pub async fn list_resources(&self) -> Result<Vec<McpResource>> {
        let result = self
            .send_request("resources/list", Some(json!({})), None, None)
            .await?;
        Ok(parse_resources(&result))
    }

    pub async fn read_resource(&self, uri: &str) -> Result<Vec<McpResourceContent>> {
        let result = self
            .send_request("resources/read", Some(json!({ "uri": uri })), None, None)
            .await?;
        Ok(parse_resource_contents(&result))
    }

    pub async fn subscribe_resource(&self, uri: &str) -> Result<()> {
        let _ = self
            .send_request(
                "resources/subscribe",
                Some(json!({ "uri": uri })),
                None,
                None,
            )
            .await?;
        Ok(())
    }

    pub async fn unsubscribe_resource(&self, uri: &str) -> Result<()> {
        let _ = self
            .send_request(
                "resources/unsubscribe",
                Some(json!({ "uri": uri })),
                None,
                None,
            )
            .await?;
        Ok(())
    }

    pub fn notify_roots_list_changed(&self) {
        let _ = self.send_notification("notifications/roots/list_changed", Some(json!({})));
    }

    pub async fn is_alive(&self) -> bool {
        if !self.alive.load(Ordering::Acquire) {
            return false;
        }
        match &self.child {
            Some(child_mtx) => {
                let mut child = child_mtx.lock().unwrap_or_else(|e| e.into_inner());
                matches!(child.try_wait(), Ok(None))
            }
            None => true,
        }
    }

    pub async fn kill(&self) {
        self.alive.store(false, Ordering::Release);
        fail_all_pending(&self.pending, "MCP server stopped");
        if let Ok(mut tasks) = self.tasks.lock() {
            for handle in tasks.drain(..) {
                handle.abort();
            }
        }
        if let Some(pid) = self.pid {
            kill_process_tree_pid(pid);
        }
        if let Some(child_mtx) = &self.child
            && let Ok(mut child) = child_mtx.lock()
        {
            let _ = child.start_kill();
        }
    }

    pub fn start_kill(&self) {
        self.alive.store(false, Ordering::Release);
        fail_all_pending(&self.pending, "MCP server stopped");
        if let Ok(mut tasks) = self.tasks.lock() {
            for handle in tasks.drain(..) {
                handle.abort();
            }
        }
        if let Some(pid) = self.pid {
            kill_process_tree_pid(pid);
        }
        if let Some(child_mtx) = &self.child
            && let Ok(mut child) = child_mtx.lock()
        {
            let _ = child.start_kill();
        }
    }
}

impl Drop for McpStdioClient {
    fn drop(&mut self) {
        self.start_kill();
    }
}

fn send_cancel_notification(tx: &mpsc::UnboundedSender<String>, request_id: u64, reason: &str) {
    let msg = json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {
            "requestId": request_id,
            "reason": reason
        }
    });
    if let Ok(mut line) = serde_json::to_string(&msg) {
        line.push('\n');
        let _ = tx.send(line);
    }
}

fn fail_all_pending(pending: &PendingMap, msg: &str) {
    let waiters: Vec<oneshot::Sender<Result<Value>>> = pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, tx)| tx)
        .collect();
    for tx in waiters {
        let _ = tx.send(Err(LitecodeError::ToolExecution(msg.into())));
    }
}

fn parse_json_rpc_id(resp_id: &Value) -> Option<u64> {
    match resp_id {
        Value::Number(n) => n.as_u64().or_else(|| n.as_i64().and_then(|i| u64::try_from(i).ok())),
        Value::String(s) => s.parse::<u64>().ok(),
        _ => None,
    }
}

fn classify_notification(server_id: &str, method: &str, params: Value) -> McpServerNotification {
    match method {
        "notifications/resources/updated" => {
            let uri = params
                .get("uri")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            McpServerNotification::ResourceUpdated {
                server_id: server_id.to_string(),
                uri,
            }
        }
        "notifications/resources/list_changed" => McpServerNotification::ResourcesListChanged {
            server_id: server_id.to_string(),
        },
        "notifications/tools/list_changed" => McpServerNotification::ToolsListChanged {
            server_id: server_id.to_string(),
        },
        _ => McpServerNotification::Other {
            server_id: server_id.to_string(),
            method: method.to_string(),
            params,
        },
    }
}

async fn dispatch_server_request(
    server_id: &str,
    id: Value,
    method: &str,
    params: Value,
    bridge: Option<Arc<dyn McpHostBridge>>,
    tx: &mpsc::UnboundedSender<String>,
) {
    let response = match method {
        "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "roots/list" => {
            let roots = match bridge {
                Some(b) => b.list_roots(server_id).await,
                None => Vec::new(),
            };
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "roots": roots }
            })
        }
        "elicitation/create" => {
            let message = params
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let requested_schema = params
                .get("requestedSchema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            let session_id = params
                .get("_meta")
                .and_then(|m| m.get("session_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let reply = match bridge {
                Some(b) => {
                    b.handle_elicitation(McpElicitationRequest {
                        server_id: server_id.to_string(),
                        session_id,
                        message,
                        requested_schema,
                    })
                    .await
                }
                None => super::McpElicitationResponse::decline(),
            };
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": reply
            })
        }
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("client method not supported: {other}")
            }
        }),
    };
    if let Ok(mut line) = serde_json::to_string(&response) {
        line.push('\n');
        let _ = tx.send(line);
    }
}

fn kill_process_tree_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{BoxFuture, McpElicitationResponse, McpRoot};
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    fn mock_cmd() -> (String, Vec<String>, HashMap<String, String>) {
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mock_mcp_server.py");
        let python = if cfg!(windows) { "python" } else { "python3" };
        (
            python.into(),
            vec![script.display().to_string()],
            HashMap::new(),
        )
    }

    fn mock_cmd_env(mode: &str) -> (String, Vec<String>, HashMap<String, String>) {
        let (cmd, args, mut env) = mock_cmd();
        env.insert("MCP_MOCK_MODE".into(), mode.into());
        (cmd, args, env)
    }

    fn python_bin() -> &'static str {
        if cfg!(windows) { "python" } else { "python3" }
    }

    /// Full-duplex Python MCP 2025-06-18 mock supporting concurrency, cancellation,
    /// `roots/list`, `elicitation/create`, `resources/read`, and `notifications/resources/updated`.
    const FULL_DUPLEX_MOCK_PY: &str = r#"
import json, sys, threading, time

lock = threading.Lock()
cancelled = set()
pending_client = {}
next_srv_id = 100

def send(obj):
    with lock:
        sys.stdout.write(json.dumps(obj, separators=(",", ":")) + "\n")
        sys.stdout.flush()

def call_client(method, params):
    global next_srv_id
    with lock:
        cid = next_srv_id
        next_srv_id += 1
        ev = threading.Event()
        box = {}
        pending_client[cid] = (ev, box)
    send({"jsonrpc": "2.0", "id": cid, "method": method, "params": params})
    ev.wait(timeout=5)
    return box.get("result")

def handle_request(msg):
    rid = msg["id"]
    method = msg.get("method", "")
    params = msg.get("params") or {}
    if method == "initialize":
        send({
            "jsonrpc": "2.0", "id": rid,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}, "resources": {"subscribe": True}},
                "serverInfo": {"name": "duplex-mock", "version": "1.0"}
            }
        })
        return
    if method == "tools/list":
        send({
            "jsonrpc": "2.0", "id": rid,
            "result": {
                "tools": [
                    {
                        "name": "sleep_echo",
                        "description": "sleep then echo",
                        "inputSchema": {"type": "object", "properties": {"ms": {"type": "integer"}, "tag": {"type": "string"}}},
                        "outputSchema": {"type": "object", "properties": {"tag": {"type": "string"}}},
                        "annotations": {"readOnlyHint": True, "destructiveHint": False}
                    },
                    {
                        "name": "ask_roots",
                        "description": "call roots/list on client",
                        "inputSchema": {"type": "object"},
                        "annotations": {"readOnlyHint": True}
                    },
                    {
                        "name": "ask_elicit",
                        "description": "call elicitation/create on client",
                        "inputSchema": {"type": "object"},
                        "annotations": {"readOnlyHint": False, "destructiveHint": True}
                    },
                    {
                        "name": "mutate_res",
                        "description": "emit resource updated notification",
                        "inputSchema": {"type": "object"}
                    }
                ]
            }
        })
        return
    if method == "resources/list":
        send({"jsonrpc": "2.0", "id": rid, "result": {"resources": [{"uri": "mind://todo/current", "name": "todo", "mimeType": "application/json"}]}})
        return
    if method == "resources/read":
        send({"jsonrpc": "2.0", "id": rid, "result": {"contents": [{"uri": params.get("uri", ""), "mimeType": "application/json", "text": "{\"items\":[\"a\"]}"}]}})
        return
    if method in ("resources/subscribe", "resources/unsubscribe"):
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
        return
    if method == "tools/call":
        name = params.get("name")
        args = params.get("arguments") or {}
        if name == "sleep_echo":
            ms = int(args.get("ms", 0))
            deadline = time.monotonic() + ms / 1000.0
            while time.monotonic() < deadline:
                if rid in cancelled:
                    return
                time.sleep(0.01)
            if rid in cancelled:
                return
            tag = args.get("tag", "")
            send({
                "jsonrpc": "2.0", "id": rid,
                "result": {
                    "content": [{"type": "text", "text": tag}],
                    "structuredContent": {"tag": tag},
                    "isError": False
                }
            })
            return
        if name == "ask_roots":
            res = call_client("roots/list", {})
            send({"jsonrpc": "2.0", "id": rid, "result": {"structuredContent": res or {}, "content": [{"type": "text", "text": json.dumps(res)}]}})
            return
        if name == "ask_elicit":
            res = call_client("elicitation/create", {"message": "confirm?", "requestedSchema": {"type": "object", "properties": {"ok": {"type": "boolean"}}}})
            send({"jsonrpc": "2.0", "id": rid, "result": {"structuredContent": res or {}, "content": [{"type": "text", "text": json.dumps(res)}]}})
            return
        if name == "mutate_res":
            send({"jsonrpc": "2.0", "method": "notifications/resources/updated", "params": {"uri": "mind://todo/current"}})
            send({"jsonrpc": "2.0", "id": rid, "result": {"structuredContent": {"updated": True}, "content": [{"type": "text", "text": "ok"}]}})
            return
    send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "unknown"}})

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if "method" in msg and "id" not in msg:
        if msg["method"] == "notifications/cancelled":
            cancelled.add((msg.get("params") or {}).get("requestId"))
        continue
    if "method" not in msg and "id" in msg:
        entry = pending_client.pop(msg["id"], None)
        if entry:
            ev, box = entry
            box["result"] = msg.get("result")
            ev.set()
        continue
    threading.Thread(target=handle_request, args=(msg,), daemon=True).start()
"#;

    struct TestBridge {
        roots: Vec<McpRoot>,
        elicit_reply: McpElicitationResponse,
        notifications: Arc<Mutex<Vec<McpServerNotification>>>,
    }

    impl McpHostBridge for TestBridge {
        fn list_roots<'a>(&'a self, _server_id: &'a str) -> BoxFuture<'a, Vec<McpRoot>> {
            let roots = self.roots.clone();
            Box::pin(std::future::ready(roots))
        }

        fn handle_elicitation<'a>(
            &'a self,
            _req: McpElicitationRequest,
        ) -> BoxFuture<'a, McpElicitationResponse> {
            let reply = self.elicit_reply.clone();
            Box::pin(std::future::ready(reply))
        }

        fn on_notification(&self, notification: McpServerNotification) {
            self.notifications.lock().unwrap().push(notification);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_skips_notification_before_response() {
        let (cmd, args, env) = mock_cmd_env("notify_first");
        let client = McpStdioClient::new(&cmd, &args, &env, None).expect("spawn");
        client.initialize().await.expect("initialize");
        let out = client
            .call_tool("echo", json!({"greeting": "after-notify"}))
            .await
            .expect("echo after notification");
        let text = out["content"][0]["text"].as_str().unwrap_or("");
        assert!(text.contains("after-notify"), "got: {text}");
        assert!(!client.is_dirty());
        let out2 = client
            .call_tool("echo", json!({"greeting": "second"}))
            .await
            .expect("second echo");
        assert!(out2["content"][0]["text"].as_str().unwrap_or("").contains("second"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn full_duplex_concurrency_cancel_and_bidirectional_bridge() {
        let notifications = Arc::new(Mutex::new(Vec::new()));
        let bridge = Arc::new(TestBridge {
            roots: vec![McpRoot {
                uri: "file:///workspace/demo".into(),
                name: Some("demo".into()),
            }],
            elicit_reply: McpElicitationResponse::accept(json!({ "ok": true })),
            notifications: Arc::clone(&notifications),
        });

        let client = Arc::new(
            McpStdioClient::spawn_with_bridge(
                "duplex",
                python_bin(),
                &["-u".into(), "-c".into(), FULL_DUPLEX_MOCK_PY.into()],
                &HashMap::new(),
                None,
                Some(bridge),
                None,
            )
            .expect("spawn duplex mock"),
        );

        let schemas = client.tool_schemas().await.expect("schemas");
        let sleep_schema = schemas.iter().find(|s| s.name == "sleep_echo").unwrap();
        assert!(sleep_schema.output_schema.is_some());
        assert_eq!(sleep_schema.annotations.read_only_hint, Some(true));

        // 1. True out-of-order concurrency over one stdio connection.
        let c_slow = Arc::clone(&client);
        let c_fast = Arc::clone(&client);
        let started = Instant::now();
        let fast_done = Arc::new(Mutex::new(Duration::ZERO));
        let fd = Arc::clone(&fast_done);

        let (slow_res, fast_res) = tokio::join!(
            async move { c_slow.call_tool("sleep_echo", json!({"ms": 300, "tag": "slow"})).await },
            async move {
                let r = c_fast.call_tool("sleep_echo", json!({"ms": 20, "tag": "fast"})).await;
                *fd.lock().unwrap() = started.elapsed();
                r
            }
        );
        assert_eq!(slow_res.unwrap()["structuredContent"]["tag"], "slow");
        assert_eq!(fast_res.unwrap()["structuredContent"]["tag"], "fast");
        assert!(
            *fast_done.lock().unwrap() < Duration::from_millis(220),
            "fast call must finish ahead of slow call; got {:?}",
            *fast_done.lock().unwrap()
        );

        // 2. Per-request cancellation sends notifications/cancelled and keeps server alive!
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            trigger.cancel();
        });
        let err = client
            .call_tool_with_options(
                "sleep_echo",
                json!({"ms": 5000, "tag": "cancel-me"}),
                None,
                Some(Duration::from_secs(10)),
                Some(&cancel),
            )
            .await
            .expect_err("must cancel");
        assert!(err.to_string().contains("cancelled"), "got: {err}");
        assert!(client.is_alive().await, "server must remain alive after cancel");
        assert!(!client.is_dirty(), "cancel must not mark client dirty");

        let after_cancel = client
            .call_tool("sleep_echo", json!({"ms": 10, "tag": "still-alive"}))
            .await
            .expect("call after cancel must succeed");
        assert_eq!(after_cancel["structuredContent"]["tag"], "still-alive");

        // 3. Bidirectional roots/list and elicitation/create.
        let roots_res = client.call_tool("ask_roots", json!({})).await.unwrap();
        assert_eq!(
            roots_res["structuredContent"]["roots"][0]["uri"],
            "file:///workspace/demo"
        );
        let elicit_res = client.call_tool("ask_elicit", json!({})).await.unwrap();
        assert_eq!(elicit_res["structuredContent"]["action"], "accept");
        assert_eq!(elicit_res["structuredContent"]["content"]["ok"], true);

        // 4. Resources list/read/subscribe + notifications/resources/updated.
        let resources = client.list_resources().await.unwrap();
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].uri, "mind://todo/current");
        let contents = client.read_resource("mind://todo/current").await.unwrap();
        assert_eq!(contents[0].text.as_deref(), Some("{\"items\":[\"a\"]}"));
        client.subscribe_resource("mind://todo/current").await.unwrap();
        let mut rx = client.subscribe_notifications();
        let _ = client.call_tool("mutate_res", json!({})).await.unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            ev,
            McpServerNotification::ResourceUpdated {
                server_id: "duplex".into(),
                uri: "mind://todo/current".into(),
            }
        );
        assert!(
            notifications
                .lock()
                .unwrap()
                .contains(&McpServerNotification::ResourceUpdated {
                    server_id: "duplex".into(),
                    uri: "mind://todo/current".into(),
                })
        );
    }
}
