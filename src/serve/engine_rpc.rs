//! Lightweight loopback JSON-RPC client to the machine-wide `litecode-tools engine-daemon`.
//! Never spawns a cold daemon for read-only status queries.

use std::path::Path;
use std::time::Duration;

use litecode_retrieval::tools_config::{EngineDiscovery, engine_discovery_path};
use litecode_retrieval::{DaemonGlobalStatus, EngineStatusSnapshot, LspInstallTaskView};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
const RPC_TIMEOUT: Duration = Duration::from_secs(5);

async fn call_live_daemon<T: DeserializeOwned>(
    workspace_root: Option<&Path>,
    method: &str,
    params: Value,
) -> Result<T, String> {
    let disc = EngineDiscovery::read_live(&engine_discovery_path())
        .ok_or_else(|| "engine-daemon is not running".to_string())?;

    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&disc.addr))
        .await
        .map_err(|_| format!("connect engine-daemon timeout: {}", disc.addr))?
        .map_err(|e| format!("connect engine-daemon failed: {e}"))?;
    let _ = stream.set_nodelay(true);
    let (read_half, mut write_half) = stream.into_split();
    let mut lines = BufReader::new(read_half).lines();

    let auth_frame = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "engine/auth",
        "params": {
            "token": disc.token,
            "workspace_root": workspace_root,
            "lsp_auto_install": true,
        }
    }))
    .map_err(|e| format!("serialize auth: {e}"))?;
    write_half
        .write_all(format!("{auth_frame}\n").as_bytes())
        .await
        .map_err(|e| format!("write auth: {e}"))?;
    write_half
        .flush()
        .await
        .map_err(|e| format!("flush auth: {e}"))?;

    let auth_line = tokio::time::timeout(RPC_TIMEOUT, lines.next_line())
        .await
        .map_err(|_| "engine/auth timeout".to_string())?
        .map_err(|e| format!("read auth: {e}"))?
        .ok_or_else(|| "engine-daemon closed during auth".to_string())?;
    let auth_resp: Value =
        serde_json::from_str(auth_line.trim()).map_err(|e| format!("parse auth: {e}"))?;
    if let Some(err) = auth_resp.get("error") {
        return Err(format!("engine/auth rejected: {err}"));
    }

    let req_frame = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": method,
        "params": params,
    }))
    .map_err(|e| format!("serialize {method}: {e}"))?;
    write_half
        .write_all(format!("{req_frame}\n").as_bytes())
        .await
        .map_err(|e| format!("write {method}: {e}"))?;
    write_half
        .flush()
        .await
        .map_err(|e| format!("flush {method}: {e}"))?;

    let reply_line = tokio::time::timeout(RPC_TIMEOUT, lines.next_line())
        .await
        .map_err(|_| format!("{method} timeout"))?
        .map_err(|e| format!("read {method}: {e}"))?
        .ok_or_else(|| format!("engine-daemon closed during {method}"))?;
    let reply: Value =
        serde_json::from_str(reply_line.trim()).map_err(|e| format!("parse {method}: {e}"))?;
    if let Some(err) = reply.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("engine-daemon error");
        return Err(msg.to_string());
    }
    let result = reply.get("result").cloned().unwrap_or(Value::Null);
    serde_json::from_value(result).map_err(|e| format!("decode {method}: {e}"))
}

pub async fn query_daemon_status() -> Option<DaemonGlobalStatus> {
    call_live_daemon(None, "daemon/status", json!({})).await.ok()
}

pub async fn reconcile_daemon_global() -> Option<DaemonGlobalStatus> {
    call_live_daemon(None, "daemon/reconcile", json!({}))
        .await
        .ok()
}

pub async fn query_workspace_status(workspace_root: &Path) -> Option<EngineStatusSnapshot> {
    call_live_daemon(Some(workspace_root), "engine/status", json!({}))
        .await
        .ok()
}

pub async fn reconcile_workspace(workspace_root: &Path) -> Option<EngineStatusSnapshot> {
    call_live_daemon(Some(workspace_root), "engine/reconcile", json!({}))
        .await
        .ok()
}

pub async fn start_lsp_install(server_id: &str) -> Result<LspInstallTaskView, String> {
    call_live_daemon(None, "lsp/install", json!({ "server_id": server_id })).await
}

pub async fn query_lsp_install_status(task_id: &str) -> Option<LspInstallTaskView> {
    call_live_daemon(None, "lsp/install_status", json!({ "task_id": task_id }))
        .await
        .ok()
}
