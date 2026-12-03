//! Unified user media policy, upload (normalized + 100 MB bounded disk cap), and read (`/api/media`).

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Serialize;

use crate::context_pipeline::media::ref_uri::{mime_for_name, percent_decode, valid_user_media_name};
use crate::context_pipeline::media::{MediaPolicy, NormalizeHint, normalize_media};
use crate::serve::state::ServeState;
use crate::session::media::{read_user_media, store_user_media};

#[derive(Serialize)]
struct UploadBody {
    ok: bool,
    #[serde(rename = "ref")]
    media_ref: String,
    kind: &'static str,
    mime: &'static str,
    byte_len: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_secs: Option<f64>,
    estimated_tokens: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    filename: Option<String>,
}

#[derive(Serialize)]
struct ErrorBody {
    ok: bool,
    error: String,
}

pub fn router() -> Router<ServeState> {
    let policy = MediaPolicy::default();
    Router::new()
        .route("/", post(post_media))
        .route("/policy", get(get_policy))
        .route("/{name}", get(get_media))
        .layer(DefaultBodyLimit::max(policy.max_upload_bytes() as usize))
}

async fn get_policy() -> impl IntoResponse {
    Json(MediaPolicy::default())
}

async fn post_media(
    State(state): State<ServeState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let policy = MediaPolicy::default();
    let mime_hint = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or("").trim());
    let decoded_filename = headers
        .get("x-litecode-filename")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|raw| percent_decode(raw).or_else(|| Some(raw.to_string())));
    let filename = decoded_filename.as_deref();

    let normalized = match normalize_media(
        &body,
        NormalizeHint {
            filename,
            mime_hint,
            origin_path: filename,
            fps: None,
        },
        &policy,
    ) {
        Ok(norm) => norm,
        Err(error) => {
            let msg = error.to_string();
            let status = if msg.contains("exceeds max") {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::BAD_REQUEST
            };
            return error_response(status, &msg);
        }
    };

    let data_root = state.service.data_root_path();
    match store_user_media(&data_root, &normalized, &policy) {
        Ok((_name, media_ref)) => (
            StatusCode::CREATED,
            Json(UploadBody {
                ok: true,
                media_ref,
                kind: normalized.kind.as_str(),
                mime: normalized.mime,
                byte_len: normalized.meta.byte_len,
                width: normalized.meta.width,
                height: normalized.meta.height,
                page_count: normalized.meta.page_count,
                duration_secs: normalized.meta.duration_secs,
                estimated_tokens: normalized.meta.estimated_tokens,
                filename: normalized.meta.origin_path,
            }),
        )
            .into_response(),
        Err(error) => error_response(StatusCode::BAD_REQUEST, &error.to_string()),
    }
}

async fn get_media(State(state): State<ServeState>, Path(name): Path<String>) -> Response {
    if !valid_user_media_name(&name) {
        return error_response(StatusCode::BAD_REQUEST, "invalid media name");
    }
    let data_root = state.service.data_root_path();
    match read_user_media(&data_root, &name) {
        Ok(bytes) => {
            let mime = mime_for_name(&name).unwrap_or("application/octet-stream");
            (
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, "private, no-store"),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                ],
                bytes,
            )
                .into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

fn error_response(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(ErrorBody {
            ok: false,
            error: message.to_string(),
        }),
    )
        .into_response()
}
