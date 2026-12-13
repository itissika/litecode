use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use litecode_retrieval::RetrievalClient;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

use crate::mcp::protocol::{jsonrpc_err, jsonrpc_ok, negotiate_protocol};
use crate::tools::{self, ToolContext};

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub workspace_root: PathBuf,
    pub session_id: Option<String>,
    pub sessions_db: Option<PathBuf>,
    pub embed_ipc: Option<String>,
    pub embed_token: Option<String>,
}

pub struct McpServer {
    config: ServerConfig,
    retrieval: Arc<RetrievalClient>,
}

impl McpServer {
    pub fn new(config: ServerConfig, retrieval: Arc<RetrievalClient>) -> Self {
        Self { config, retrieval }
    }

    pub async fn serve<R, W>(self, mut reader: R, mut writer: W) -> std::io::Result<()>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let writer_task = tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if writer.write_all(b"\n").await.is_err() {
                    break;
                }
                if writer.flush().await.is_err() {
                    break;
                }
            }
        });

        let workspace_root = Arc::new(RwLock::new(self.config.workspace_root.clone()));
        let inflight: Arc<Mutex<HashMap<String, CancellationToken>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let mut line = String::new();

        loop {
            line.clear();
            let n = reader.read_line(&mut line).await?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    let _ = tx.send(jsonrpc_err(Value::Null, -32700, format!("parse error: {e}")).to_string());
                    continue;
                }
            };
            let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
            let id = msg.get("id").cloned();

            match method {
                "initialize" => {
                    let client_ver = msg
                        .pointer("/params/protocolVersion")
                        .and_then(Value::as_str);
                    let negotiated = negotiate_protocol(client_ver);
                    let resp = jsonrpc_ok(
                        id.unwrap_or(Value::Null),
                        json!({
                            "protocolVersion": negotiated,
                            "capabilities": {
                                "tools": { "listChanged": false }
                            },
                            "serverInfo": {
                                "name": "retrieval-mcp",
                                "version": env!("CARGO_PKG_VERSION")
                            }
                        }),
                    );
                    let _ = tx.send(resp.to_string());
                }
                "notifications/initialized" => {}
                "ping" => {
                    if let Some(req_id) = id {
                        let _ = tx.send(jsonrpc_ok(req_id, json!({})).to_string());
                    }
                }
                "notifications/cancelled" => {
                    if let Some(req_id) = msg.pointer("/params/requestId") {
                        let key = req_id.to_string();
                        if let Some(tok) = inflight.lock().await.remove(&key) {
                            tok.cancel();
                        }
                    }
                }
                "tools/list" => {
                    if let Some(req_id) = id {
                        let defs = tools::all_definitions(self.retrieval.is_enabled());
                        let _ = tx.send(jsonrpc_ok(req_id, json!({ "tools": defs })).to_string());
                    }
                }
                "tools/call" => {
                    let Some(req_id) = id else { continue };
                    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
                    let tool_name = params
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let args = params
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    let meta_session_id = params
                        .pointer("/_meta/session_id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let active_session_id = meta_session_id.or_else(|| self.config.session_id.clone());

                    let ws = workspace_root
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let sessions_db = self
                        .config
                        .sessions_db
                        .clone()
                        .unwrap_or_else(|| ws.join(".litecode").join("sessions.db"));

                    let cancel = CancellationToken::new();
                    let req_key = req_id.to_string();
                    inflight.lock().await.insert(req_key.clone(), cancel.clone());

                    let ctx = ToolContext {
                        workspace_root: ws,
                        sessions_db,
                        active_session_id,
                        embed_ipc: self.config.embed_ipc.clone(),
                        embed_token: self.config.embed_token.clone(),
                        retrieval: Arc::clone(&self.retrieval),
                        cancel,
                    };
                    let tx_call = tx.clone();
                    let inflight_call = Arc::clone(&inflight);
                    tokio::spawn(async move {
                        let resp = match tools::dispatch(&tool_name, args, ctx).await {
                            Ok(outcome) => jsonrpc_ok(req_id, outcome.into_mcp_result()),
                            Err(err) => jsonrpc_err(req_id, -32602, err),
                        };
                        inflight_call.lock().await.remove(&req_key);
                        let _ = tx_call.send(resp.to_string());
                    });
                }
                _ => {
                    if let Some(req_id) = id {
                        let _ = tx.send(
                            jsonrpc_err(req_id, -32601, format!("method not found: {method}"))
                                .to_string(),
                        );
                    }
                }
            }
        }

        drop(tx);
        let _ = writer_task.await;
        Ok(())
    }
}
