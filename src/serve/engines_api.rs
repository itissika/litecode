//! Daemon-level engine status and global retrieval toggle (`/api/daemon/engines`),
//! backed by standard MCP `tools://engine/status` + `~/.litecode/tools.json`.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::schema::GlobalRetrievalSettings;
use crate::serve::daemon::DaemonState;

pub fn router() -> Router<DaemonState> {
    Router::new()
        .route("/engines", get(get_engines))
        .route("/engines/retrieval", put(put_global_retrieval))
}

#[derive(Serialize)]
struct ApiOk<T: Serialize> {
    ok: bool,
    data: T,
}

#[derive(Serialize)]
struct ApiErr {
    ok: bool,
    error: String,
}

#[derive(Serialize)]
struct EmbedWorkerView {
    alive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pid: Option<u32>,
}

#[derive(Serialize)]
struct DaemonEnginesBody {
    embedding_model: Option<Value>,
    embed_worker: EmbedWorkerView,
    retrieval_enabled: bool,
    retrieval_accepted: bool,
}

#[derive(Deserialize)]
struct PutGlobalRetrievalBody {
    enabled: bool,
}

async fn read_core_engine_status(daemon: &DaemonState) -> Option<Value> {
    let mw = daemon.mounted_workspaces().into_iter().next()?;
    let rt = mw.state.runtime.read().expect("runtime lock").clone();
    if rt
        .mcp_pool
        .snapshot(crate::mcp::BUILTIN_CORE_POOL_KEY)
        .await
        .status
        != crate::mcp::McpRunState::Running
    {
        return None;
    }
    let contents = rt
        .mcp_pool
        .read_resource(crate::mcp::BUILTIN_CORE_POOL_KEY, "tools://engine/status")
        .await
        .ok()?;
    let text = contents.into_iter().find_map(|c| c.text)?;
    serde_json::from_str::<Value>(&text).ok()
}

async fn build_daemon_engines(daemon: &DaemonState) -> DaemonEnginesBody {
    let status = read_core_engine_status(daemon).await;
    let retrieval_enabled = status
        .as_ref()
        .and_then(|v| v.pointer("/retrieval/enabled").and_then(Value::as_bool))
        .unwrap_or_else(|| {
            daemon
                .mounted_workspaces()
                .first()
                .map(|mw| {
                    mw.state
                        .runtime
                        .read()
                        .expect("runtime lock")
                        .resolved
                        .global_retrieval_enabled()
                })
                .unwrap_or(true)
        });
    let embedding_model = status
        .as_ref()
        .and_then(|v| v.get("embedding_model").cloned())
        .filter(|v| !v.is_null());
    let model_ready = embedding_model
        .as_ref()
        .and_then(|m| m.get("ready").and_then(Value::as_bool))
        .unwrap_or(false);
    let embed_alive = status
        .as_ref()
        .and_then(|v| v.pointer("/embed_worker/alive").and_then(Value::as_bool))
        .unwrap_or(false);
    let embed_pid = status
        .as_ref()
        .and_then(|v| v.pointer("/embed_worker/pid").and_then(Value::as_u64))
        .map(|p| p as u32);
    DaemonEnginesBody {
        embedding_model,
        embed_worker: EmbedWorkerView {
            alive: embed_alive,
            pid: embed_pid,
        },
        retrieval_enabled,
        retrieval_accepted: retrieval_enabled && model_ready,
    }
}

async fn get_engines(State(daemon): State<DaemonState>) -> Response {
    Json(ApiOk {
        ok: true,
        data: build_daemon_engines(&daemon).await,
    })
    .into_response()
}

async fn put_global_retrieval(
    State(daemon): State<DaemonState>,
    Json(body): Json<PutGlobalRetrievalBody>,
) -> Response {
    if let Err(err) = crate::config::workspace::sync_global_tools_json(body.enabled) {
        tracing::warn!(%err, "failed to sync global ~/.litecode/tools.json");
    }
    match daemon
        .settings_writer
        .write_global_retrieval(GlobalRetrievalSettings {
            enabled: body.enabled,
        }) {
        Ok(ack) => {
            daemon.settings_writer.reload_all_global(&ack.docs);
        }
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiErr {
                    ok: false,
                    error: err.to_string(),
                }),
            )
                .into_response();
        }
    }
    for mw in daemon.mounted_workspaces() {
        let rt = mw.state.runtime.read().expect("runtime lock").clone();
        if rt
            .mcp_pool
            .snapshot(crate::mcp::BUILTIN_CORE_POOL_KEY)
            .await
            .status
            == crate::mcp::McpRunState::Running
        {
            let _ = rt
                .mcp_pool
                .call_running_tool(
                    crate::mcp::BUILTIN_CORE_POOL_KEY,
                    "engine_reconcile",
                    serde_json::json!({}),
                    15,
                )
                .await;
        }
    }
    Json(ApiOk {
        ok: true,
        data: build_daemon_engines(&daemon).await,
    })
    .into_response()
}
