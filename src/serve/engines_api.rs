//! Daemon-level engine status and global config (`/api/daemon/engines`),
//! backed directly by `~/.litecode/tools.json`, local model probe, and live `engine-daemon` RPC.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use litecode_retrieval::tools_config::{read_global_tools_config, write_global_tools_patch};
use litecode_retrieval::{EmbedWorkerView, EmbeddingModelStatus, probe_embedding_model};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::serve::daemon::DaemonState;
use crate::serve::engine_rpc;

pub fn router() -> Router<DaemonState> {
    Router::new()
        .route("/engines", get(get_engines))
        .route("/engines/retrieval", put(put_global_retrieval))
        .route("/engines/lsp", put(put_global_lsp))
        .route("/engines/reconcile", post(post_global_reconcile))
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
    pub embedding_model: EmbeddingModelStatus,
    pub embed_worker: EmbedWorkerView,
    pub daemon_running: bool,
    pub retrieval_enabled: bool,
    pub lsp_default_enabled: bool,
    pub retrieval_accepted: bool,
}

#[derive(Deserialize)]
struct PutGlobalToggleBody {
    enabled: bool,
}

async fn build_daemon_engines() -> DaemonEnginesBody {
    let global = read_global_tools_config();
    let live = engine_rpc::query_daemon_status().await;
    let embedding_model = live
        .as_ref()
        .map(|s| s.embedding_model.clone())
        .unwrap_or_else(probe_embedding_model);
    let embed_worker = live
        .as_ref()
        .map(|s| s.embed_worker.clone())
        .unwrap_or(EmbedWorkerView {
            alive: false,
            pid: None,
        });
    let retrieval_enabled = global.retrieval.enabled;
    let lsp_default_enabled = global.lsp.enabled;
    DaemonEnginesBody {
        retrieval_accepted: retrieval_enabled && embedding_model.ready,
        embedding_model,
        embed_worker,
        daemon_running: live.is_some(),
        retrieval_enabled,
        lsp_default_enabled,
    }
}

async fn notify_running_cores_reconcile(daemon: &DaemonState) {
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
        mw.state
            .runtime
            .write()
            .expect("runtime lock")
            .sync_workspace_tool_readiness();
    }
}

async fn get_engines(State(_daemon): State<DaemonState>) -> Response {
    Json(ApiOk {
        ok: true,
        data: build_daemon_engines().await,
    })
    .into_response()
}

async fn put_global_retrieval(
    State(daemon): State<DaemonState>,
    Json(body): Json<PutGlobalToggleBody>,
) -> Response {
    if let Err(err) = write_global_tools_patch(Some(body.enabled), None) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiErr {
                ok: false,
                error: err.to_string(),
            }),
        )
            .into_response();
    }
    let _ = engine_rpc::reconcile_daemon_global().await;
    notify_running_cores_reconcile(&daemon).await;
    Json(ApiOk {
        ok: true,
        data: build_daemon_engines().await,
    })
    .into_response()
}

async fn put_global_lsp(
    State(daemon): State<DaemonState>,
    Json(body): Json<PutGlobalToggleBody>,
) -> Response {
    if let Err(err) = write_global_tools_patch(None, Some(body.enabled)) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiErr {
                ok: false,
                error: err.to_string(),
            }),
        )
            .into_response();
    }
    notify_running_cores_reconcile(&daemon).await;
    Json(ApiOk {
        ok: true,
        data: build_daemon_engines().await,
    })
    .into_response()
}

async fn post_global_reconcile(State(daemon): State<DaemonState>) -> Response {
    let _ = engine_rpc::reconcile_daemon_global().await;
    notify_running_cores_reconcile(&daemon).await;
    Json(ApiOk {
        ok: true,
        data: build_daemon_engines().await,
    })
    .into_response()
}
