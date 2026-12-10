use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::bridges::Bridges;
use crate::jobs::JobRegistry;
use crate::mcp::protocol::{
    ClientCapabilities, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE,
    ElicitationDecision, JsonRpcError, PROTOCOL_VERSION, RequestId, jsonrpc_error,
    jsonrpc_request, jsonrpc_result,
};
use crate::tools::{ToolContext, ToolRegistry};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    All,
    Safe,
}

#[derive(Clone)]
pub struct ServerConfig {
    pub workspace_root: PathBuf,
    pub policy: Policy,
    pub bridges: Bridges,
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
        // Register waiter BEFORE checking `in_flight` so `finish()` cannot race past us.
        notified.as_mut().enable();
        if !*self.in_flight.lock().unwrap() {
            return;
        }
        let _ = tokio::time::timeout(timeout, notified).await;
    }
}

/// Full-duplex handle allowing tools and server hooks to send JSON-RPC requests
/// to the client (`roots/list`, `elicitation/create`) concurrently with tool execution.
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
        timeout: Duration,
    ) -> Result<Value, String> {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let id = RequestId::String(format!("srv-{seq}"));
        let (resp_tx, resp_rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), resp_tx);

        let frame = jsonrpc_request(id.clone(), method, params);
        if self.tx.send(frame).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err("transport closed".into());
        }

        let res = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                self.pending.lock().unwrap().remove(&id);
                Err("cancelled".into())
            }
            outcome = tokio::time::timeout(timeout, resp_rx) => {
                match outcome {
                    Ok(Ok(Ok(value))) => Ok(value),
                    Ok(Ok(Err(rpc_err))) => Err(format!("client RPC error {}: {}", rpc_err.code, rpc_err.message)),
                    Ok(Err(_)) => Err("client response channel dropped".into()),
                    Err(_) => {
                        self.pending.lock().unwrap().remove(&id);
                        Err(format!("client request '{method}' timed out"))
                    }
                }
            }
        };
        res
    }

    pub async fn fetch_workspace_root(&self) -> Option<PathBuf> {
        if !self.client_capabilities().roots {
            return None;
        }
        let cancel = CancellationToken::new();
        let val = self
            .request("roots/list", json!({}), &cancel, Duration::from_secs(3))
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

    pub async fn elicit_command_approval(
        &self,
        cmd: &str,
        workdir: &str,
        cancel: &CancellationToken,
    ) -> ElicitationDecision {
        if !self.client_capabilities().elicitation {
            return ElicitationDecision::Unsupported;
        }
        let params = json!({
            "message": format!("Allow executing shell command in {workdir}?\nCommand: {cmd}"),
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "approved": {
                        "type": "boolean",
                        "title": "Approve command execution",
                        "description": "Confirm running this shell command",
                        "default": false
                    }
                },
                "required": ["approved"]
            }
        });
        match self
            .request(
                "elicitation/create",
                params,
                cancel,
                Duration::from_secs(120),
            )
            .await
        {
            Ok(val) => {
                let action = val
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("decline");
                if action != "accept" {
                    return ElicitationDecision::Declined;
                }
                let approved = val
                    .get("content")
                    .and_then(|c| c.get("approved"))
                    .and_then(Value::as_bool);
                match approved {
                    Some(false) => ElicitationDecision::Declined,
                    _ => ElicitationDecision::Accepted,
                }
            }
            Err(_) => ElicitationDecision::Declined,
        }
    }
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
    jobs: Arc<JobRegistry>,
}

impl McpServer {
    pub fn new(config: ServerConfig) -> Self {
        let tools = Arc::new(ToolRegistry::from_bridges(&config.bridges));
        Self {
            config,
            tools,
            jobs: Arc::new(JobRegistry::new()),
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
                                    "tools": { "listChanged": false }
                                },
                                "serverInfo": {
                                    "name": "coding-mcp",
                                    "version": env!("CARGO_PKG_VERSION")
                                },
                                "instructions": "Standalone coding MCP server providing read, write, apply_edits, glob, grep, exec, and stop."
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
                        "tools/call" => {
                            let cancel = CancellationToken::new();
                            in_flight.lock().unwrap().insert(req_id.clone(), cancel.clone());

                            let tools = Arc::clone(&self.tools);
                            let jobs = Arc::clone(&self.jobs);
                            let bridges = self.config.bridges.clone();
                            let policy = self.config.policy;
                            let ws = Arc::clone(&workspace_root);
                            let req_handle = requester.clone();
                            let tx = out_tx.clone();
                            let flight_map = Arc::clone(&in_flight);
                            let roots_gate = Arc::clone(&pending_roots);

                            tokio::spawn(async move {
                                // Wait briefly if initial roots/list is still in flight.
                                roots_gate.wait_if_in_flight(Duration::from_secs(2)).await;

                                let response = match parse_tool_call(&params) {
                                    Ok((name, args)) => {
                                        let root = ws.read().unwrap().clone();
                                        let ctx = ToolContext {
                                            workspace_root: root,
                                            policy,
                                            bridges,
                                            jobs,
                                            cancel: cancel.clone(),
                                            client: req_handle,
                                        };
                                        match tools.call(&name, args, ctx).await {
                                            Ok(outcome) => match serde_json::to_value(outcome) {
                                                Ok(v) => jsonrpc_result(req_id.clone(), v),
                                                Err(e) => jsonrpc_error(
                                                    Some(req_id.clone()),
                                                    JsonRpcError::new(
                                                        crate::mcp::protocol::ERR_INTERNAL,
                                                        format!("failed to serialize tool result: {e}"),
                                                    ),
                                                ),
                                            },
                                            Err(rpc_err) => jsonrpc_error(Some(req_id.clone()), rpc_err),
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
                                let lsp_bridge = Arc::clone(&self.config.bridges.lsp);
                                tokio::spawn(async move {
                                    if let Some(root) = req_handle.fetch_workspace_root().await {
                                        *ws.write().unwrap() = root.clone();
                                        lsp_bridge.set_workspace_root(root);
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
            } else if let Some(resp_id) = obj.get("id").and_then(RequestId::from_value) {
                if let Some(tx) = pending_outgoing.lock().unwrap().remove(&resp_id) {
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
        }

        // Shutdown: cancel all in-flight requests, terminate background jobs, and stop embedded LSP.
        let tokens: Vec<CancellationToken> = in_flight.lock().unwrap().values().cloned().collect();
        for token in tokens {
            token.cancel();
        }
        self.jobs.kill_all();
        self.config.bridges.lsp.shutdown().await;

        drop(requester);
        drop(out_tx);
        let _ = tokio::time::timeout(Duration::from_secs(2), writer_task).await;
        Ok(())
    }
}

fn parse_tool_call(params: &Value) -> Result<(String, Value), String> {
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
    Ok((name.to_string(), args))
}
