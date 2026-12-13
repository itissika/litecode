//! HTTP API for workspace apps.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use super::service::AppError;
use crate::config::schema::{McpServerDefinition, McpTransport};
use crate::serve::state::ServeState;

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
struct AppIdData {
    id: String,
}

#[derive(Serialize)]
struct AppLogsData {
    id: String,
    logs: String,
}

#[derive(Serialize)]
struct AppMcpSavedData {
    id: String,
    server_id: String,
}

#[derive(Debug, Deserialize)]
struct TrustBody {
    definition_hash: String,
}

#[derive(Debug, Deserialize)]
struct SaveMcpBody {
    path: String,
    #[serde(default)]
    token: Option<String>,
}

pub fn router() -> Router<ServeState> {
    Router::new()
        .route("/", get(list_apps))
        .route("/{id}/install", post(post_install))
        .route("/{id}/start", post(post_start))
        .route("/{id}/stop", post(post_stop))
        .route("/{id}/uninstall", post(post_uninstall))
        .route("/{id}/trust", post(post_trust))
        .route("/{id}/logs", get(get_logs))
        .route("/{id}/mcp", put(put_mcp))
}

async fn list_apps(State(state): State<ServeState>) -> Response {
    let apps = Arc::clone(&state.apps);
    match tokio::task::spawn_blocking(move || apps.list()).await {
        Ok(list) => ok(list),
        Err(err) => api_err(StatusCode::INTERNAL_SERVER_ERROR, format!("list apps: {err}")),
    }
}

async fn post_install(State(state): State<ServeState>, Path(id): Path<String>) -> Response {
    match state.apps.install(&id).await {
        Ok(()) => ok(AppIdData { id }),
        Err(err) => app_err(err),
    }
}

async fn post_start(State(state): State<ServeState>, Path(id): Path<String>) -> Response {
    match state.apps.start(&id).await {
        Ok(()) => {
            let pool = state.runtime.read().expect("runtime lock").mcp_pool.clone();
            pool.clear_errors_for_app(&id).await;
            ok(AppIdData { id })
        }
        Err(err) => app_err(err),
    }
}

async fn post_stop(State(state): State<ServeState>, Path(id): Path<String>) -> Response {
    match state.apps.stop(&id).await {
        Ok(()) => ok(AppIdData { id }),
        Err(err) => app_err(err),
    }
}

async fn post_uninstall(State(state): State<ServeState>, Path(id): Path<String>) -> Response {
    match state.apps.uninstall(&id).await {
        Ok(()) => ok(AppIdData { id }),
        Err(err) => app_err(err),
    }
}

async fn post_trust(
    State(state): State<ServeState>,
    Path(id): Path<String>,
    Json(body): Json<TrustBody>,
) -> Response {
    match state.apps.trust(&id, &body.definition_hash) {
        Ok(()) => ok(AppIdData { id }),
        Err(err) => app_err(err),
    }
}

async fn get_logs(State(state): State<ServeState>, Path(id): Path<String>) -> Response {
    match state.apps.logs(&id) {
        Ok(logs) => ok(AppLogsData { id, logs }),
        Err(err) => app_err(err),
    }
}

async fn put_mcp(
    State(state): State<ServeState>,
    Path(id): Path<String>,
    Json(body): Json<SaveMcpBody>,
) -> Response {
    let spec = match state.apps.app_mcp_spec(&id) {
        Ok(s) => s,
        Err(err) => return app_err(err),
    };
    let path = body.path.trim();
    if !path.starts_with('/') {
        return api_err(StatusCode::BAD_REQUEST, "MCP path must start with '/'");
    }
    let server_id = spec
        .server_id
        .unwrap_or_else(|| id.replace('-', "_"));
    let root = state.workspace_root.clone();

    let mut headers = HashMap::new();
    if let Some(header_name) = spec.token_header {
        let token = body
            .token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                state
                    .settings_writer
                    .get_workspace_mcp_server(&root, &server_id)
                    .ok()
                    .flatten()
                    .and_then(|existing| match existing.transport {
                        McpTransport::App { headers, .. } => headers.get(&header_name).cloned(),
                        _ => None,
                    })
            });
        let Some(token) = token else {
            return api_err(StatusCode::BAD_REQUEST, format!("missing token for header '{header_name}'"));
        };
        headers.insert(header_name, token);
    }

    let def = McpServerDefinition {
        enabled: true,
        command: String::new(),
        args: Vec::new(),
        env: HashMap::new(),
        transport: McpTransport::App {
            app_id: id.clone(),
            path: path.to_string(),
            headers,
        },
        timeout: 60,
    };
    match state.settings_writer.write_workspace_mcp_server(&root, &server_id, def) {
        Ok(ack) => {
            let mut runtime = state.runtime.write().expect("runtime lock");
            let _ = runtime.apply_workspace(&ack.docs);
            runtime.sync_workspace_tool_readiness();
            ok(AppMcpSavedData { id, server_id })
        }
        Err(e) => api_err(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

fn ok<T: Serialize>(data: T) -> Response {
    Json(ApiOk { ok: true, data }).into_response()
}

fn api_err(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(ApiErr { ok: false, error: message.into() })).into_response()
}

fn app_err(err: AppError) -> Response {
    let status = match &err {
        AppError::NotFound => StatusCode::NOT_FOUND,
        AppError::BadRequest(_) => StatusCode::BAD_REQUEST,
        AppError::Forbidden(_) => StatusCode::FORBIDDEN,
        AppError::Conflict(_) => StatusCode::CONFLICT,
        AppError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    api_err(status, err.message())
}
