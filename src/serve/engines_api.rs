//! Daemon-level engine assets and global retrieval toggle (`/api/daemon/engines`).

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use serde::{Deserialize, Serialize};

use crate::config::schema::GlobalRetrievalSettings;
use crate::engines::code_search::{EmbeddingModelStatus, probe_embedding_model};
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
    embedding_model: Option<EmbeddingModelStatus>,
    embed_worker: EmbedWorkerView,
    retrieval_enabled: bool,
    retrieval_accepted: bool,
}

#[derive(Deserialize)]
struct PutGlobalRetrievalBody {
    enabled: bool,
}

fn build_daemon_engines(daemon: &DaemonState) -> DaemonEnginesBody {
    let embedding_model = probe_embedding_model().ok();
    let model_ready = embedding_model.as_ref().is_some_and(|m| m.ready);
    let retrieval_enabled = daemon.engine_manager.retrieval_enabled();
    let pid = daemon.engine_manager.embed_worker_pid();
    DaemonEnginesBody {
        embedding_model,
        embed_worker: EmbedWorkerView {
            alive: pid.is_some(),
            pid,
        },
        retrieval_enabled,
        retrieval_accepted: retrieval_enabled && model_ready,
    }
}

async fn get_engines(State(daemon): State<DaemonState>) -> Response {
    Json(ApiOk {
        ok: true,
        data: build_daemon_engines(&daemon),
    })
    .into_response()
}

async fn put_global_retrieval(
    State(daemon): State<DaemonState>,
    Json(body): Json<PutGlobalRetrievalBody>,
) -> Response {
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
    daemon.engine_manager.set_retrieval_enabled(body.enabled);
    let broker = daemon.engine_manager.embed_broker();
    for mw in daemon.mounted_workspaces() {
        if let Some(ref b) = broker {
            let (addr, token) = b.endpoint();
            mw.state.ide.engines.set_embed_endpoint(addr, token);
        } else {
            mw.state.ide.engines.clear_embed_endpoint();
        }
        let resolved = mw.state.runtime.read().expect("runtime lock").resolved.clone();
        mw.state.ide.engines.reconcile(&resolved);
    }
    Json(ApiOk {
        ok: true,
        data: build_daemon_engines(&daemon),
    })
    .into_response()
}
