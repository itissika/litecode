use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::mcp::protocol::{
    ClientCapabilities, ERR_INTERNAL, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST,
    ERR_METHOD_NOT_FOUND, ERR_PARSE, ElicitationResponse, JsonRpcError, PROTOCOL_VERSION,
    RequestId, jsonrpc_error, jsonrpc_request, jsonrpc_result,
};
use crate::mcp::resources::{ResourceNotifier, list_resource_templates, list_resources, read_resource};
use crate::state::MindStore;
use crate::tools::{ToolContext, ToolRegistry};

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub workspace_root: PathBuf,
    /// Active session id passed via `--session-id` (or `None` when standalone).
    pub session_id: Option<String>,
    /// Optional explicit SQLite sessions DB path (`--sessions-db`).
    pub sessions_db: Option<PathBuf>,
    /// Optional explicit state directory (`--state-dir`); defaults to `<ws>/.litecode/mind`.
    pub state_dir: Option<PathBuf>,
    /// Optional EmbedBroker TCP address (`--embed-ipc` / `LITECODE_EMBED_ADDR`).
    pub embed_ipc: Option<String>,
    /// Optional EmbedBroker auth token (`LITECODE_EMBED_TOKEN`).
    pub embed_token: Option<String>,
}

impl ServerConfig {
    pub fn effective_state_session(&self) -> String {
        self.session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string()
    }

    pub fn resolved_sessions_db(&self, workspace_root: &std::path::Path) -> PathBuf {
        self.sessions_db
            .clone()
            .unwrap_or_else(|| workspace_root.join(".litecode").join("sessions.db"))
    }
}

struct PendingRoots {
    in_flight: Mutex<bool>,
    done: Notify,
}

impl PendingRoots {
    fn new() -> Self {
        Self {
            in_flight: Mutex::new(false),
            done: Notify::new(),
        }
    }

    fn begin(&self) {
        *self.in_flight.lock().unwrap() = true;
    }

    fn finish(&self) {
        *self.in_flight.lock().unwrap() = false;
        self.done.notify_waiters();
    }

    async fn wait_if_in_flight(&self, timeout: Duration) {
        let notified = self.done.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !*self.in_flight.lock().unwrap() {
            return;
        }
        let _ = tokio::time::timeout(timeout, notified).await;
    }
}

#[derive(Clone)]
pub struct ClientRequester {
    tx: mpsc::UnboundedSender<Value>,
    pending: Arc<Mutex<HashMap<RequestId, oneshot::Sender<Result<Value, JsonRpcError>>>>>,
    next_id: Arc<AtomicU64>,
    client_caps: Arc<RwLock<ClientCapabilities>>,
}

impl ClientRequester {
    fn new(
        tx: mpsc::UnboundedSender<Value>,
        pending: Arc<Mutex<HashMap<RequestId, oneshot::Sender<Result<Value, JsonRpcError>>>>>,
        client_caps: Arc<RwLock<ClientCapabilities>>,
    ) -> Self {
        Self {
            tx,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            client_caps,
        }
    }

    pub fn client_capabilities(&self) -> ClientCapabilities {
        self.client_caps.read().unwrap().clone()
    }

    pub async fn request(
        &self,
        method: &str,
        params: Value,
        cancel: &CancellationToken,
        timeout: Option<Duration>,
    ) -> Result<Value, RequestFailure> {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let id = RequestId::String(format!("mind-{seq}"));
        let (resp_tx, resp_rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), resp_tx);

        let frame = jsonrpc_request(id.clone(), method, params);
        if self.tx.send(frame).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(RequestFailure::Transport("transport closed".into()));
        }

        let fut = async move {
            match timeout {
                Some(dur) => match tokio::time::timeout(dur, resp_rx).await {
                    Ok(Ok(Ok(value))) => Ok(value),
                    Ok(Ok(Err(rpc_err))) => Err(RequestFailure::Rpc(rpc_err)),
                    Ok(Err(_)) => Err(RequestFailure::Transport(
                        "client response channel dropped".into(),
                    )),
                    Err(_) => Err(RequestFailure::Timeout),
                },
                None => match resp_rx.await {
                    Ok(Ok(value)) => Ok(value),
                    Ok(Err(rpc_err)) => Err(RequestFailure::Rpc(rpc_err)),
                    Err(_) => Err(RequestFailure::Transport(
                        "client response channel dropped".into(),
                    )),
                },
            }
        };

        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                self.pending.lock().unwrap().remove(&id);
                Err(RequestFailure::Cancelled)
            }
            outcome = fut => {
                if matches!(outcome, Err(RequestFailure::Timeout)) {
                    self.pending.lock().unwrap().remove(&id);
                }
                outcome
            }
        };
        result
    }

    pub async fn fetch_workspace_root(&self) -> Option<PathBuf> {
        if !self.client_capabilities().roots {
            return None;
        }
        let cancel = CancellationToken::new();
        let val = self
            .request(
                "roots/list",
                json!({}),
                &cancel,
                Some(Duration::from_secs(3)),
            )
            .await
            .ok()?;
        let roots = val.get("roots")?.as_array()?;
        for root in roots {
            let Some(uri) = root.get("uri").and_then(Value::as_str) else {
                continue;
            };
            if let Some(path) = file_uri_to_path(uri) {
                return Some(path);
            }
        }
        None
    }

    pub async fn elicit(
        &self,
        message: String,
        requested_schema: Value,
        session_id: Option<&str>,
        cancel: &CancellationToken,
        timeout: Option<Duration>,
    ) -> ElicitationResponse {
        if !self.client_capabilities().elicitation {
            return ElicitationResponse::Unsupported;
        }
        let mut params = json!({
            "message": message,
            "requestedSchema": requested_schema,
        });
        if let Some(sid) = session_id.filter(|s| !s.is_empty())
            && let Some(obj) = params.as_object_mut()
        {
            obj.insert("_meta".into(), json!({ "session_id": sid }));
        }
        match self.request("elicitation/create", params, cancel, timeout).await {
            Ok(val) => {
                let action = val
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("decline");
                match action {
                    "accept" => {
                        let content = val
                            .get("content")
                            .cloned()
                            .unwrap_or_else(|| json!({}));
                        ElicitationResponse::Accepted(content)
                    }
                    "cancel" => ElicitationResponse::Cancelled,
                    _ => ElicitationResponse::Declined,
                }
            }
            Err(RequestFailure::Cancelled) => ElicitationResponse::Aborted,
            Err(RequestFailure::Rpc(e)) if e.code == ERR_METHOD_NOT_FOUND => {
                ElicitationResponse::Unsupported
            }
            Err(RequestFailure::Rpc(e)) => {
                ElicitationResponse::Error(format!("client RPC error {}: {}", e.code, e.message))
            }
            Err(RequestFailure::Timeout) => {
                ElicitationResponse::Error("elicitation request timed out".into())
            }
            Err(RequestFailure::Transport(msg)) => ElicitationResponse::Error(msg),
        }
    }
}

#[derive(Debug)]
pub enum RequestFailure {
    Cancelled,
    Timeout,
    Rpc(JsonRpcError),
    Transport(String),
}

pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let parsed = url::Url::parse(uri).ok()?;
    if parsed.scheme() != "file" {
        return None;
    }
    parsed.to_file_path().ok()
}

pub struct McpServer {
    config: ServerConfig,
    tools: Arc<ToolRegistry>,
    store: Arc<MindStore>,
}

impl McpServer {
    pub fn new(config: ServerConfig) -> Self {
        let store = Arc::new(MindStore::new(config.state_dir.clone()));
        let tools = Arc::new(ToolRegistry::mind_default());
        Self {
            config,
            tools,
            store,
        }
    }

    pub async fn serve<R, W>(self, reader: R, mut writer: W) -> std::io::Result<()>
    where
        R: AsyncBufRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();

        let writer_task = tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                if let Ok(mut line) = serde_json::to_string(&msg) {
                    line.push('\n');
                    if writer.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                    if writer.flush().await.is_err() {
                        break;
                    }
                }
            }
        });

        let workspace_root = Arc::new(RwLock::new(self.config.workspace_root.clone()));
        let client_caps = Arc::new(RwLock::new(ClientCapabilities::default()));
        let in_flight: Arc<Mutex<HashMap<RequestId, CancellationToken>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let pending_outgoing: Arc<
            Mutex<HashMap<RequestId, oneshot::Sender<Result<Value, JsonRpcError>>>>,
        > = Arc::new(Mutex::new(HashMap::new()));
        let pending_roots = Arc::new(PendingRoots::new());
        let notifier = ResourceNotifier::new(out_tx.clone());
        let requester = ClientRequester::new(
            out_tx.clone(),
            Arc::clone(&pending_outgoing),
            Arc::clone(&client_caps),
        );

        let mut lines = reader.lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    let _ = out_tx.send(jsonrpc_error(
                        None,
                        JsonRpcError::new(ERR_PARSE, format!("parse error: {e}")),
                    ));
                    continue;
                }
            };

            let Some(obj) = msg.as_object() else {
                let _ = out_tx.send(jsonrpc_error(
                    None,
                    JsonRpcError::new(ERR_INVALID_REQUEST, "JSON-RPC message must be an object"),
                ));
                continue;
            };

            if let Some(method) = obj.get("method").and_then(Value::as_str) {
                let id = obj.get("id").and_then(RequestId::from_value);
                let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

                if let Some(req_id) = id {
                    match method {
                        "initialize" => {
                            let caps = ClientCapabilities::from_initialize_params(&params);
                            *client_caps.write().unwrap() = caps;
                            let result = json!({
                                "protocolVersion": PROTOCOL_VERSION,
                                "capabilities": {
                                    "tools": { "listChanged": false },
                                    "resources": { "subscribe": true, "listChanged": false }
                                },
                                "serverInfo": {
                                    "name": "mind-mcp",
                                    "version": env!("CARGO_PKG_VERSION")
                                },
                                "instructions": "Standalone cognitive/workflow/knowledge/session-memory MCP server providing knowledge_*, plan_*, todo_write, memory_*, ask_user, and session_search with live mind:// resource subscriptions."
                            });
                            let _ = out_tx.send(jsonrpc_result(req_id, result));
                        }
                        "ping" => {
                            let _ = out_tx.send(jsonrpc_result(req_id, json!({})));
                        }
                        "tools/list" => {
                            let defs = self.tools.definitions();
                            let _ = out_tx.send(jsonrpc_result(req_id, json!({ "tools": defs })));
                        }
                        "resources/list" => {
                            let defs = list_resources();
                            let _ = out_tx.send(jsonrpc_result(
                                req_id,
                                json!({ "resources": defs }),
                            ));
                        }
                        "resources/templates/list" => {
                            let templates = list_resource_templates();
                            let _ = out_tx.send(jsonrpc_result(
                                req_id,
                                json!({ "resourceTemplates": templates }),
                            ));
                        }
                        "resources/read" => {
                            let cancel = CancellationToken::new();
                            in_flight
                                .lock()
                                .unwrap()
                                .insert(req_id.clone(), cancel.clone());
                            let ws = Arc::clone(&workspace_root);
                            let store = Arc::clone(&self.store);
                            let session_id = self.config.effective_state_session();
                            let tx = out_tx.clone();
                            let flight_map = Arc::clone(&in_flight);
                            let roots_gate = Arc::clone(&pending_roots);

                            tokio::spawn(async move {
                                roots_gate.wait_if_in_flight(Duration::from_secs(2)).await;
                                let response = match params.get("uri").and_then(Value::as_str) {
                                    Some(uri) if !uri.is_empty() => {
                                        let root = ws.read().unwrap().clone();
                                        let uri_owned = uri.to_string();
                                        let res = tokio::task::spawn_blocking(move || {
                                            read_resource(&uri_owned, &root, &store, &session_id)
                                        })
                                        .await;
                                        match res {
                                            Ok(Ok(val)) => jsonrpc_result(req_id.clone(), val),
                                            Ok(Err(rpc_err)) => {
                                                jsonrpc_error(Some(req_id.clone()), rpc_err)
                                            }
                                            Err(e) => jsonrpc_error(
                                                Some(req_id.clone()),
                                                JsonRpcError::new(
                                                    ERR_INTERNAL,
                                                    format!("resource read task failed: {e}"),
                                                ),
                                            ),
                                        }
                                    }
                                    _ => jsonrpc_error(
                                        Some(req_id.clone()),
                                        JsonRpcError::new(
                                            ERR_INVALID_PARAMS,
                                            "missing or empty 'uri' parameter",
                                        ),
                                    ),
                                };
                                flight_map.lock().unwrap().remove(&req_id);
                                if !cancel.is_cancelled() {
                                    let _ = tx.send(response);
                                }
                            });
                        }
                        "resources/subscribe" => {
                            match params.get("uri").and_then(Value::as_str) {
                                Some(uri) if !uri.is_empty() => match notifier.subscribe(uri) {
                                    Ok(()) => {
                                        let _ = out_tx.send(jsonrpc_result(req_id, json!({})));
                                    }
                                    Err(err) => {
                                        let _ = out_tx.send(jsonrpc_error(Some(req_id), err));
                                    }
                                },
                                _ => {
                                    let _ = out_tx.send(jsonrpc_error(
                                        Some(req_id),
                                        JsonRpcError::new(
                                            ERR_INVALID_PARAMS,
                                            "missing or empty 'uri' parameter",
                                        ),
                                    ));
                                }
                            }
                        }
                        "resources/unsubscribe" => {
                            match params.get("uri").and_then(Value::as_str) {
                                Some(uri) if !uri.is_empty() => {
                                    notifier.unsubscribe(uri);
                                    let _ = out_tx.send(jsonrpc_result(req_id, json!({})));
                                }
                                _ => {
                                    let _ = out_tx.send(jsonrpc_error(
                                        Some(req_id),
                                        JsonRpcError::new(
                                            ERR_INVALID_PARAMS,
                                            "missing or empty 'uri' parameter",
                                        ),
                                    ));
                                }
                            }
                        }
                        "tools/call" => {
                            let cancel = CancellationToken::new();
                            in_flight
                                .lock()
                                .unwrap()
                                .insert(req_id.clone(), cancel.clone());

                            let tools = Arc::clone(&self.tools);
                            let store = Arc::clone(&self.store);
                            let cfg = self.config.clone();
                            let ws = Arc::clone(&workspace_root);
                            let req_handle = requester.clone();
                            let res_notifier = notifier.clone();
                            let tx = out_tx.clone();
                            let flight_map = Arc::clone(&in_flight);
                            let roots_gate = Arc::clone(&pending_roots);

                            tokio::spawn(async move {
                                roots_gate.wait_if_in_flight(Duration::from_secs(2)).await;

                                let response = match parse_tool_call(&params) {
                                    Ok((name, args, meta_session_id)) => {
                                        let root = ws.read().unwrap().clone();
                                        let sessions_db = cfg.resolved_sessions_db(&root);
                                        let active_session_id =
                                            meta_session_id.or_else(|| cfg.session_id.clone());
                                        let state_session_id = active_session_id
                                            .clone()
                                            .unwrap_or_else(|| cfg.effective_state_session());
                                        let ctx = ToolContext {
                                            workspace_root: root,
                                            state_session_id,
                                            active_session_id,
                                            sessions_db,
                                            embed_ipc: cfg.embed_ipc.clone(),
                                            embed_token: cfg.embed_token.clone(),
                                            store,
                                            notifier: res_notifier,
                                            cancel: cancel.clone(),
                                            client: req_handle,
                                        };
                                        match tools.call(&name, args, ctx).await {
                                            Ok(outcome) => match serde_json::to_value(outcome) {
                                                Ok(v) => jsonrpc_result(req_id.clone(), v),
                                                Err(e) => jsonrpc_error(
                                                    Some(req_id.clone()),
                                                    JsonRpcError::new(
                                                        ERR_INTERNAL,
                                                        format!(
                                                            "failed to serialize tool result: {e}"
                                                        ),
                                                    ),
                                                ),
                                            },
                                            Err(rpc_err) => {
                                                jsonrpc_error(Some(req_id.clone()), rpc_err)
                                            }
                                        }
                                    }
                                    Err(msg) => jsonrpc_error(
                                        Some(req_id.clone()),
                                        JsonRpcError::new(ERR_INVALID_PARAMS, msg),
                                    ),
                                };

                                flight_map.lock().unwrap().remove(&req_id);
                                if !cancel.is_cancelled() {
                                    let _ = tx.send(response);
                                }
                            });
                        }
                        _ => {
                            let _ = out_tx.send(jsonrpc_error(
                                Some(req_id),
                                JsonRpcError::new(
                                    ERR_METHOD_NOT_FOUND,
                                    format!("method not found: {method}"),
                                ),
                            ));
                        }
                    }
                } else {
                    match method {
                        "notifications/initialized" | "notifications/roots/list_changed" => {
                            if requester.client_capabilities().roots {
                                pending_roots.begin();
                                let req_handle = requester.clone();
                                let ws = Arc::clone(&workspace_root);
                                let gate = Arc::clone(&pending_roots);
                                tokio::spawn(async move {
                                    if let Some(root) = req_handle.fetch_workspace_root().await {
                                        *ws.write().unwrap() = root;
                                    }
                                    gate.finish();
                                });
                            }
                        }
                        "notifications/cancelled" => {
                            if let Some(target) = params
                                .get("requestId")
                                .and_then(RequestId::from_value)
                                && let Some(token) = in_flight.lock().unwrap().get(&target).cloned()
                            {
                                token.cancel();
                            }
                        }
                        _ => {}
                    }
                }
            } else if let Some(resp_id) = obj.get("id").and_then(RequestId::from_value)
                && let Some(tx) = pending_outgoing.lock().unwrap().remove(&resp_id)
            {
                if let Some(err_val) = obj.get("error") {
                    let parsed = serde_json::from_value::<JsonRpcError>(err_val.clone())
                        .unwrap_or_else(|_| JsonRpcError::new(-32000, err_val.to_string()));
                    let _ = tx.send(Err(parsed));
                } else {
                    let res_val = obj.get("result").cloned().unwrap_or(Value::Null);
                    let _ = tx.send(Ok(res_val));
                }
            }
        }

        let tokens: Vec<CancellationToken> = in_flight.lock().unwrap().values().cloned().collect();
        for token in tokens {
            token.cancel();
        }
        drop(requester);
        drop(notifier);
        drop(out_tx);
        let _ = tokio::time::timeout(Duration::from_secs(2), writer_task).await;
        Ok(())
    }
}

fn parse_tool_call(params: &Value) -> Result<(String, Value, Option<String>), String> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing or empty 'name' parameter".to_string())?;
    let args = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(v @ Value::Object(_)) => v.clone(),
        Some(_) => return Err("'arguments' must be a JSON object".into()),
    };
    let meta_session_id = params
        .get("_meta")
        .and_then(|m| m.get("session_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok((name.to_string(), args, meta_session_id))
}
