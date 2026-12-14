//! Daemon-level engine status and global retrieval toggle (`/api/daemon/engines`),
//! backed by standard MCP `tools://engine/status` + `~/.litecode/tools.json`.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use litecode_retrieval::{EmbedWorkerView, EmbeddingModelStatus, EngineStatusSnapshot};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DaemonEnginesBody {
    pub embedding_model: Option<EmbeddingModelStatus>,
    pub embed_worker: EmbedWorkerView,
    pub retrieval_enabled: bool,
    pub retrieval_accepted: bool,
}

#[derive(Deserialize)]
struct PutGlobalRetrievalBody {
    enabled: bool,
}

async fn read_core_engine_status(daemon: &DaemonState) -> Option<EngineStatusSnapshot> {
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
    serde_json::from_str::<EngineStatusSnapshot>(&text).ok()
}

async fn build_daemon_engines(daemon: &DaemonState) -> DaemonEnginesBody {
    let status = read_core_engine_status(daemon).await;
    let retrieval_enabled = status
        .as_ref()
        .map(|s| s.retrieval.enabled)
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
    let embedding_model = status.as_ref().and_then(|s| s.embedding_model.clone());
    let model_ready = embedding_model.as_ref().is_some_and(|m| m.ready);
    let embed_worker = status
        .as_ref()
        .map(|s| s.embed_worker.clone())
        .unwrap_or(EmbedWorkerView {
            alive: false,
            pid: None,
        });
    DaemonEnginesBody {
        embedding_model,
        embed_worker,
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
