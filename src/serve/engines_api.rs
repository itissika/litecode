//! Daemon-level engine assets (`GET /api/daemon/engines`).
//!
//! One install owns exactly one embedding model and one shared web-engine pair,
//! so this surface lives on [`DaemonState`]. Workspace work (indexing progress,
//! LSP servers, enable toggles) stays on the workspace engine detail endpoint.

use std::collections::BTreeMap;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Serialize;

use crate::engines::code_search::{EmbeddingModelStatus, probe_embedding_model};
use crate::optional::EngineStatus;
use crate::serve::daemon::DaemonState;

pub fn router() -> Router<DaemonState> {
    Router::new().route("/engines", get(get_engines))
}

#[derive(Serialize)]
struct ApiOk<T: Serialize> {
    ok: bool,
    data: T,
}

#[derive(Serialize)]
struct EmbedWorkerView {
    alive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pid: Option<u32>,
}

#[derive(Serialize)]
struct DaemonEnginesBody {
    /// `null` when the model directory cannot be resolved at all.
    embedding_model: Option<EmbeddingModelStatus>,
    embed_worker: EmbedWorkerView,
    /// Keyed by tool id: `webfetch`, `websearch`.
    shared_engines: BTreeMap<String, EngineStatus>,
}

async fn get_engines(State(daemon): State<DaemonState>) -> Response {
    let pid = daemon
        .engine_manager
        .embed_broker()
        .and_then(|broker| broker.worker_pid());
    let shared_engines: BTreeMap<String, EngineStatus> = ["webfetch", "websearch"]
        .into_iter()
        .map(|id| (id.to_string(), daemon.engine_manager.engine_status(id)))
        .collect();
    Json(ApiOk {
        ok: true,
        data: DaemonEnginesBody {
            embedding_model: probe_embedding_model().ok(),
            embed_worker: EmbedWorkerView {
                alive: pid.is_some(),
                pid,
            },
            shared_engines,
        },
    })
    .into_response()
}
