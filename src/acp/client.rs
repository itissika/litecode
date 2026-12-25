use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use super::protocol::{
    ACP_PROTOCOL_VERSION, AcpCapabilities, AcpConfigOption, AcpPermissionRequest,
    AcpSessionSetup, AcpSessionUpdate, parse_config_options, parse_initialize_result,
    parse_permission_request, parse_session_update,
};
use crate::types::{LitecodeError, Result};

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>;

pub type PermissionHandler = Arc<
    dyn Fn(AcpPermissionRequest) -> Pin<Box<dyn Future<Output = Value> + Send>> + Send + Sync,
>;

struct SessionHooks {
    updates_tx: mpsc::UnboundedSender<AcpSessionUpdate>,
    permission_handler: PermissionHandler,
}

type SessionHooksMap = Mutex<HashMap<String, SessionHooks>>;

pub struct AcpStdioClient {
    preset_id: String,
    child: Mutex<Option<Child>>,
    pid: Option<u32>,
    tx: mpsc::UnboundedSender<String>,
    pending: Arc<PendingMap>,
    hooks: Arc<SessionHooksMap>,
    next_id: AtomicU64,
    alive: Arc<AtomicBool>,
    capabilities: Mutex<Option<AcpCapabilities>>,
    open_sessions: Mutex<HashMap<String, AcpSessionSetup>>,
    init_lock: tokio::sync::Mutex<()>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    tasks: Mutex<Vec<AbortHandle>>,
}

impl AcpStdioClient {
    pub fn spawn(preset_id: &str, command: &str, args: &[String], cwd: &Path) -> Result<Self> {
        let mut cmd = Command::new(command);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut child = cmd.spawn().map_err(|e| {
            LitecodeError::ToolExecution(format!("failed to spawn ACP agent '{command}': {e}"))
        })?;
        let pid = child.id();
        crate::proc_lifetime::bind_child_to_parent(pid.unwrap_or(0));

        let mut stdin = child.stdin.take().expect("ACP stdin piped");
        let stdout = child.stdout.take().expect("ACP stdout piped");
        let stderr = child.stderr.take();

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(HashMap::new()));
        let hooks: Arc<SessionHooksMap> = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let stderr_tail: Arc<Mutex<VecDeque<String>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(32)));
        let mut tasks = Vec::with_capacity(3);

        // Writer task
        {
            let alive_w = Arc::clone(&alive);
            let pending_w = Arc::clone(&pending);
            let h = tokio::spawn(async move {
                while let Some(line) = rx.recv().await {
                    if stdin.write_all(line.as_bytes()).await.is_err()
                        || stdin.flush().await.is_err()
                    {
                        alive_w.store(false, Ordering::Release);
                        fail_all_pending(&pending_w, "ACP stdin write failed");
                        return;
                    }
                }
            });
            tasks.push(h.abort_handle());
        }

        // Stderr drain task
        if let Some(stderr) = stderr {
            let tail = Arc::clone(&stderr_tail);
            let tag = preset_id.to_string();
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
                                tracing::debug!(acp = %tag, stderr = %trimmed, "acp stderr");
                                let mut buf = tail.lock().unwrap_or_else(|e| e.into_inner());
                                if buf.len() >= 32 {
                                    buf.pop_front();
                                }
                                buf.push_back(trimmed.to_string());
                            }
                        }
                    }
                }
            });
            tasks.push(h.abort_handle());
        }

        // Reader task: routes responses, session/update notifications, and permission requests.
        {
            let alive_r = Arc::clone(&alive);
            let pending_r = Arc::clone(&pending);
            let hooks_r = Arc::clone(&hooks);
            let tx_r = tx.clone();
            let tag = preset_id.to_string();
            let h = tokio::spawn(async move {
                let mut r = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match r.read_line(&mut line).await {
                        Ok(0) | Err(_) => {
                            alive_r.store(false, Ordering::Release);
                            fail_all_pending(&pending_r, "ACP stdout closed");
                            return;
                        }
                        Ok(_) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                                tracing::debug!(acp = %tag, line = %trimmed, "ignoring non-json ACP stdout");
                                continue;
                            };
                            dispatch_inbound(msg, &pending_r, &hooks_r, &tx_r);
                        }
                    }
                }
            });
            tasks.push(h.abort_handle());
        }

        Ok(Self {
            preset_id: preset_id.to_string(),
            child: Mutex::new(Some(child)),
            pid,
            tx,
            pending,
            hooks,
            next_id: AtomicU64::new(1),
            alive,
            capabilities: Mutex::new(None),
            open_sessions: Mutex::new(HashMap::new()),
            init_lock: tokio::sync::Mutex::new(()),
            stderr_tail,
            tasks: Mutex::new(tasks),
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub fn recent_stderr(&self) -> String {
        self.stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn has_open_session(&self, session_id: &str) -> bool {
        self.open_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(session_id)
    }

    pub fn capabilities(&self) -> AcpCapabilities {
        self.capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default()
    }

    pub async fn ensure_initialized(&self) -> Result<AcpCapabilities> {
        if let Some(caps) = self
            .capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Ok(caps);
        }
        let _guard = self.init_lock.lock().await;
        if let Some(caps) = self
            .capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Ok(caps);
        }

        let params = json!({
            "protocolVersion": ACP_PROTOCOL_VERSION,
            "clientCapabilities": {},
            "clientInfo": {
                "name": "litecode",
                "title": "LiteCode",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });
        let resp = self
            .request("initialize", params, Duration::from_secs(20), None)
            .await?;
        let caps = parse_initialize_result(&resp);
        if let Some(ver) = caps.protocol_version
            && ver != u64::from(ACP_PROTOCOL_VERSION)
        {
            self.shutdown();
            return Err(LitecodeError::Llm(format!(
                "ACP '{}' negotiated unsupported protocol version {} (expected {})",
                self.preset_id, ver, ACP_PROTOCOL_VERSION
            )));
        }
        *self.capabilities.lock().unwrap_or_else(|e| e.into_inner()) = Some(caps.clone());
        Ok(caps)
    }

    pub async fn session_new(
        &self,
        cwd: &Path,
        mcp_servers: Vec<Value>,
    ) -> Result<AcpSessionSetup> {
        self.ensure_initialized().await?;
        let abs_cwd = if cwd.is_absolute() {
            cwd.to_path_buf()
        } else {
            std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf())
        };
        let params = json!({
            "cwd": abs_cwd.to_string_lossy(),
            "mcpServers": mcp_servers,
        });
        let resp = self
            .request("session/new", params, Duration::from_secs(30), None)
            .await?;
        let session_id = resp
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| LitecodeError::Llm(format!("ACP '{}' session/new missing sessionId", self.preset_id)))?
            .to_string();
        let (config_options, uses_legacy_models) = parse_config_options(&resp);
        let setup = AcpSessionSetup {
            session_id: session_id.clone(),
            config_options,
            uses_legacy_models,
        };
        self.open_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id, setup.clone());
        Ok(setup)
    }

    pub async fn session_resume_or_load(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: Vec<Value>,
    ) -> Result<AcpSessionSetup> {
        if let Some(existing) = self
            .open_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .cloned()
        {
            return Ok(existing);
        }
        let caps = self.ensure_initialized().await?;
        let method = if caps.resume_session {
            "session/resume"
        } else if caps.load_session {
            "session/load"
        } else {
            return Err(LitecodeError::Llm("ACP agent does not support resume/load".into()));
        };
        let abs_cwd = if cwd.is_absolute() {
            cwd.to_path_buf()
        } else {
            std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf())
        };
        let params = json!({
            "sessionId": session_id,
            "cwd": abs_cwd.to_string_lossy(),
            "mcpServers": mcp_servers,
        });
        let resp = self
            .request(method, params, Duration::from_secs(30), None)
            .await?;
        let (config_options, uses_legacy_models) = parse_config_options(&resp);
        let setup = AcpSessionSetup {
            session_id: session_id.to_string(),
            config_options,
            uses_legacy_models,
        };
        self.open_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id.to_string(), setup.clone());
        Ok(setup)
    }

    pub async fn set_config_option(
        &self,
        session_id: &str,
        config_id: &str,
        value: &str,
        legacy_models: bool,
    ) -> Result<Vec<AcpConfigOption>> {
        self.ensure_initialized().await?;
        let updated = if legacy_models && config_id == "model" {
            let resp = self
                .request(
                    "session/set_model",
                    json!({ "sessionId": session_id, "modelId": value }),
                    Duration::from_secs(15),
                    None,
                )
                .await?;
            parse_config_options(&resp).0
        } else if config_id == "mode" {
            let res = self
                .request(
                    "session/set_config_option",
                    json!({ "sessionId": session_id, "configId": config_id, "value": value }),
                    Duration::from_secs(15),
                    None,
                )
                .await;
            if let Ok(resp) = res {
                parse_config_options(&resp).0
            } else {
                let resp = self
                    .request(
                        "session/set_mode",
                        json!({ "sessionId": session_id, "modeId": value }),
                        Duration::from_secs(15),
                        None,
                    )
                    .await?;
                parse_config_options(&resp).0
            }
        } else {
            let resp = self
                .request(
                    "session/set_config_option",
                    json!({ "sessionId": session_id, "configId": config_id, "value": value }),
                    Duration::from_secs(15),
                    None,
                )
                .await?;
            parse_config_options(&resp).0
        };
        if !updated.is_empty() {
            if let Some(entry) = self
                .open_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(session_id)
            {
                entry.config_options = updated.clone();
            }
        }
        Ok(updated)
    }

    pub fn send_cancel(&self, session_id: &str) {
        let frame = json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session_id }
        });
        if let Ok(mut s) = serde_json::to_string(&frame) {
            s.push('\n');
            let _ = self.tx.send(s);
        }
    }

    pub async fn session_prompt(
        &self,
        session_id: &str,
        prompt_blocks: Vec<Value>,
        timeout: Duration,
        cancel: CancellationToken,
        updates_tx: mpsc::UnboundedSender<AcpSessionUpdate>,
        permission_handler: PermissionHandler,
    ) -> Result<String> {
        self.ensure_initialized().await?;
        {
            let mut map = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(
                session_id.to_string(),
                SessionHooks {
                    updates_tx,
                    permission_handler,
                },
            );
        }

        let params = json!({
            "sessionId": session_id,
            "prompt": prompt_blocks,
        });
        let res = self
            .request("session/prompt", params, timeout, Some((session_id, cancel)))
            .await;

        self.hooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id);

        let val = res?;
        Ok(val
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn")
            .to_string())
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: Option<(&str, CancellationToken)>,
    ) -> Result<Value> {
        if !self.is_alive() {
            return Err(LitecodeError::Llm(format!(
                "ACP agent '{}' process is not running",
                self.preset_id
            )));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (resp_tx, resp_rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, resp_tx);

        let frame = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut line = serde_json::to_string(&frame)
            .map_err(|e| LitecodeError::Llm(format!("serialize ACP request: {e}")))?;
        line.push('\n');
        if self.tx.send(line).is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err(LitecodeError::Llm(format!(
                "ACP '{}' transport closed",
                self.preset_id
            )));
        }

        let outcome = if let Some((sid, token)) = cancel {
            tokio::pin!(resp_rx);
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    self.send_cancel(sid);
                    // Grace period for agent to acknowledge cancellation cleanly before releasing hooks.
                    let _ = tokio::time::timeout(Duration::from_secs(2), &mut resp_rx).await;
                    self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    return Err(LitecodeError::Canceled);
                }
                res = tokio::time::timeout(timeout, &mut resp_rx) => res,
            }
        } else {
            tokio::time::timeout(timeout, resp_rx).await
        };

        match outcome {
            Ok(Ok(result)) => result.map_err(|err| self.enrich_error(err)),
            Ok(Err(_)) => Err(LitecodeError::Llm(format!(
                "ACP '{}' closed before responding to {method}",
                self.preset_id
            ))),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                Err(LitecodeError::Llm(format!(
                    "ACP '{}' timed out on {method}",
                    self.preset_id
                )))
            }
        }
    }

    fn enrich_error(&self, err: LitecodeError) -> LitecodeError {
        let LitecodeError::Llm(ref msg) = err else {
            return err;
        };
        if msg.contains("(-32000)")
            && let Some(preset) = super::presets::AcpPresetId::from_str_id(&self.preset_id)
        {
            let spec = preset.spec();
            return LitecodeError::Llm(format!(
                "{msg}. Please sign in first via `{}` in your terminal.",
                spec.login_hint
            ));
        }
        err
    }

    pub fn shutdown(&self) {
        self.alive.store(false, Ordering::Release);
        fail_all_pending(&self.pending, "ACP client shut down");
        for handle in self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            handle.abort();
        }
        if let Some(pid) = self.pid {
            let _ = crate::terminal::kill_process_tree(pid);
        }
        if let Some(mut child) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = child.start_kill();
        }
    }
}

impl Drop for AcpStdioClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn dispatch_inbound(
    msg: Value,
    pending: &Arc<PendingMap>,
    hooks: &Arc<SessionHooksMap>,
    tx: &mpsc::UnboundedSender<String>,
) {
    let has_method = msg.get("method").and_then(Value::as_str).is_some();
    if !has_method {
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            return;
        };
        let Some(waiter) = pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
        else {
            return;
        };
        if let Some(err) = msg.get("error") {
            let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
            let message = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("ACP error");
            let _ = waiter.send(Err(LitecodeError::Llm(format!(
                "ACP error ({code}): {message}"
            ))));
        } else {
            let _ = waiter.send(Ok(msg.get("result").cloned().unwrap_or(Value::Null)));
        }
        return;
    }

    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let req_id = msg.get("id").cloned();

    match method {
        "session/update" => {
            let sid = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(update) = parse_session_update(&params) {
                let map = hooks.lock().unwrap_or_else(|e| e.into_inner());
                let target = if !sid.is_empty() {
                    map.get(sid)
                } else if map.len() == 1 {
                    map.values().next()
                } else {
                    None
                };
                if let Some(h) = target {
                    let _ = h.updates_tx.send(update);
                }
            }
        }
        "session/request_permission" => {
            let Some(req_id) = req_id else {
                return;
            };
            let Some(perm) = parse_permission_request(&params) else {
                send_jsonrpc_result(tx, req_id, json!({ "outcome": { "outcome": "cancelled" } }));
                return;
            };
            let handler = {
                let map = hooks.lock().unwrap_or_else(|e| e.into_inner());
                let target = if !perm.session_id.is_empty() {
                    map.get(&perm.session_id)
                } else if map.len() == 1 {
                    map.values().next()
                } else {
                    None
                };
                target.map(|h| Arc::clone(&h.permission_handler))
            };
            let tx_clone = tx.clone();
            tokio::spawn(async move {
                let result = match handler {
                    Some(h) => h(perm).await,
                    None => json!({ "outcome": { "outcome": "cancelled" } }),
                };
                send_jsonrpc_result(&tx_clone, req_id, result);
            });
        }
        _ => {
            if let Some(req_id) = req_id {
                let frame = json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": { "code": -32601, "message": format!("unsupported client method: {method}") }
                });
                if let Ok(mut s) = serde_json::to_string(&frame) {
                    s.push('\n');
                    let _ = tx.send(s);
                }
            }
        }
    }
}

fn send_jsonrpc_result(tx: &mpsc::UnboundedSender<String>, id: Value, result: Value) {
    let frame = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    });
    if let Ok(mut s) = serde_json::to_string(&frame) {
        s.push('\n');
        let _ = tx.send(s);
    }
}

fn fail_all_pending(pending: &PendingMap, reason: &str) {
    let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
    for (_, tx) in map.drain() {
        let _ = tx.send(Err(LitecodeError::Llm(reason.to_string())));
    }
}
