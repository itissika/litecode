use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::global_db;
use crate::serve::daemon::DaemonState;
use crate::session::SessionDataReader;
use crate::session::data::command::{ReadValue, SessionRead};
use crate::session::store::{WorkspaceUsage, WorkspaceUsageDay, WorkspaceUsageHour};

/// Registry CRUD, lifecycle (mount/unmount) and read-only usage/session fanout.
pub fn router() -> Router<DaemonState> {
    Router::new()
        .route("/api/workspaces", get(list_workspaces).post(mount_workspace))
        .route("/api/workspaces/order", patch(reorder_workspaces))
        .route("/api/workspaces/sessions", get(workspace_sessions_all))
        .route("/api/workspaces/usage", get(workspace_usage_all))
        .route("/api/workspaces/{workspace_id}", delete(unmount_workspace))
        .route(
            "/api/workspaces/{workspace_id}/sessions",
            get(workspace_sessions),
        )
        .route("/api/workspaces/{workspace_id}/usage", get(workspace_usage_one))
}

#[derive(Deserialize)]
struct MountBody {
    root: String,
    #[serde(default)]
    session_id: Option<String>,
}

#[derive(Deserialize)]
struct OrderBody {
    #[serde(default)]
    workspace_ids: Vec<String>,
}

#[derive(Deserialize)]
struct UnmountQuery {
    #[serde(default)]
    remove: bool,
}

async fn list_workspaces(State(daemon): State<DaemonState>) -> Response {
    match daemon.list_workspaces() {
        Ok(workspaces) => Json(json!({ "ok": true, "workspaces": workspaces })).into_response(),
        Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, "registry_failed", error),
    }
}

async fn mount_workspace(State(daemon): State<DaemonState>, Json(body): Json<MountBody>) -> Response {
    let root = PathBuf::from(body.root.trim());
    if root.as_os_str().is_empty() || !root.is_dir() {
        return fail(
            StatusCode::BAD_REQUEST,
            "invalid_root",
            format!("not a directory: {}", root.display()),
        );
    }
    let target = root.clone();
    let upkeep_daemon = daemon.clone();
    let outcome = tokio::task::spawn_blocking(move || daemon.mount_workspace(target, body.session_id))
        .await;
    match outcome {
        Ok(Ok(mounted)) => {
            if mounted.mark_upkeep_started() {
                match crate::serve::router::spawn_workspace_upkeep(&mounted.state).await {
                    Ok(handles) => mounted.push_tasks(handles),
                    Err(error) => {
                        // A mount without upkeep is unusable: roll it back.
                        let _ = upkeep_daemon
                            .unmount_workspace_force(&mounted.state.workspace_id, false)
                            .await;
                        return fail(StatusCode::INTERNAL_SERVER_ERROR, "upkeep_failed", error);
                    }
                }
            }
            let root = mounted.state.workspace_root.to_string_lossy().to_string();
            let display_name = global_db::default_display_name(&root);
            Json(json!({
                "ok": true,
                "workspace_id": mounted.state.workspace_id,
                "root": root,
                "display_name": display_name,
                "mounted": true,
            }))
            .into_response()
        }
        Ok(Err(error)) => {
            let text = format!("{error:#}");
            // A live write lease means someone else already owns this folder.
            let status = if text.contains("cannot lock workspace") {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            };
            fail(status, "mount_failed", text)
        }
        Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, "mount_failed", error),
    }
}

async fn reorder_workspaces(
    State(daemon): State<DaemonState>,
    Json(body): Json<OrderBody>,
) -> Response {
    if let Err(error) = global_db::reorder_registered_workspaces(&daemon.db_path, &body.workspace_ids)
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "reorder_failed", error);
    }
    list_workspaces(State(daemon)).await
}

async fn unmount_workspace(
    State(daemon): State<DaemonState>,
    UrlPath(workspace_id): UrlPath<String>,
    Query(query): Query<UnmountQuery>,
) -> Response {
    // The default workspace is the daemon's floor: it never leaves the registry.
    if query.remove && daemon.default_workspace_id.as_deref() == Some(workspace_id.as_str()) {
        return fail(
            StatusCode::BAD_REQUEST,
            "cannot_unmount_default_workspace",
            "the default workspace can never be removed from the registry",
        );
    }
    match daemon.unmount_workspace(&workspace_id, query.remove).await {
        Ok(true) => Json(json!({
            "ok": true,
            "workspace_id": workspace_id,
            "removed_from_registry": query.remove,
            "disk_untouched": true,
        }))
        .into_response(),
        Ok(false) => fail(
            StatusCode::NOT_FOUND,
            "unknown_workspace",
            format!("workspace {workspace_id} is not mounted"),
        ),
        Err(error) if error.to_string().contains("cannot_unmount_default_workspace") => {
            fail(StatusCode::BAD_REQUEST, "cannot_unmount_default_workspace", error)
        }
        Err(error) if error.to_string().contains("turn_in_progress") => {
            fail(StatusCode::CONFLICT, "turn_in_progress", error)
        }
        Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, "unmount_failed", error),
    }
}

/// Roster of any registered workspace (mounted live or cold read-only).
async fn workspace_sessions(
    State(daemon): State<DaemonState>,
    UrlPath(workspace_id): UrlPath<String>,
) -> Response {
    if let Some(mounted) = daemon.get_mounted(&workspace_id) {
        let resolved = mounted.state.runtime.read().unwrap().resolved.clone();
        return match crate::client_protocol::controller::build_session_list(
            &mounted.state.service,
            &resolved,
        )
        .await
        {
            Ok(list) => Json(json!({
                "ok": true,
                "workspace_id": workspace_id,
                "mounted": true,
                "sessions": list.sessions,
                "folders": list.folders,
            }))
            .into_response(),
            Err(error) => fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "session_list_failed",
                format!("{error:#}"),
            ),
        };
    }
    let Some(root) = registered_root(&daemon, &workspace_id) else {
        return fail(
            StatusCode::NOT_FOUND,
            "unknown_workspace",
            format!("workspace {workspace_id} is neither mounted nor registered"),
        );
    };
    let catalog = crate::provider_catalog::shared_for_db(&daemon.db_path).ok();
    match crate::client_protocol::controller::build_session_list_cold(&root, catalog.as_deref())
        .await
    {
        Ok(list) => Json(json!({
            "ok": true,
            "workspace_id": workspace_id,
            "mounted": false,
            "sessions": list.sessions,
            "folders": list.folders,
        }))
        .into_response(),
        Err(error) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "session_list_failed",
            format!("{error:#}"),
        ),
    }
}

/// Bulk session roster across all registered workspaces (mounted + cold).
async fn workspace_sessions_all(State(daemon): State<DaemonState>) -> Response {
    let targets = match workspace_targets(&daemon) {
        Ok(targets) => targets,
        Err(error) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "registry_failed", error),
    };
    let catalog = crate::provider_catalog::shared_for_db(&daemon.db_path).ok();
    let mut pending = Vec::with_capacity(targets.len());
    for (workspace_id, root, mounted_hint) in targets {
        let daemon = daemon.clone();
        let catalog = catalog.clone();
        pending.push(tokio::spawn(async move {
            if mounted_hint
                && let Some(mounted) = daemon.get_mounted(&workspace_id)
            {
                let resolved = mounted.state.runtime.read().unwrap().resolved.clone();
                let res = crate::client_protocol::controller::build_session_list(
                    &mounted.state.service,
                    &resolved,
                )
                .await
                .map_err(|e| format!("{e:#}"));
                return (workspace_id, true, res);
            }
            let res = crate::client_protocol::controller::build_session_list_cold(
                &root,
                catalog.as_deref(),
            )
            .await
            .map_err(|e| format!("{e:#}"));
            (workspace_id, false, res)
        }));
    }
    let mut per_workspace = Vec::new();
    let mut errors = Vec::new();
    for handle in pending {
        match handle.await {
            Ok((workspace_id, mounted, Ok(list))) => {
                per_workspace.push(json!({
                    "workspace_id": workspace_id,
                    "mounted": mounted,
                    "sessions": list.sessions,
                    "folders": list.folders,
                }));
            }
            Ok((workspace_id, _, Err(error))) => {
                errors.push(json!({ "workspace_id": workspace_id, "error": error }));
            }
            Err(error) => {
                errors.push(json!({ "workspace_id": "", "error": error.to_string() }));
            }
        }
    }
    Json(json!({
        "ok": true,
        "per_workspace": per_workspace,
        "errors": errors,
    }))
    .into_response()
}

async fn workspace_usage_one(
    State(daemon): State<DaemonState>,
    UrlPath(workspace_id): UrlPath<String>,
) -> Response {
    if let Some(mounted) = daemon.get_mounted(&workspace_id) {
        let service = mounted.state.service.clone();
        let report = tokio::task::spawn_blocking(move || service.workspace_usage()).await;
        return match report {
            Ok(Ok(usage)) => Json(json!({
                "ok": true,
                "workspace_id": workspace_id,
                "mounted": true,
                "usage": usage_json(&usage),
            }))
            .into_response(),
            Ok(Err(error)) => fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "usage_failed",
                error,
            ),
            Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, "usage_failed", error),
        };
    }
    let Some(root) = registered_root(&daemon, &workspace_id) else {
        return fail(
            StatusCode::NOT_FOUND,
            "unknown_workspace",
            format!("workspace {workspace_id} is neither mounted nor registered"),
        );
    };
    match tokio::task::spawn_blocking(move || usage_for_root(&root)).await {
        Ok(Ok(usage)) => Json(json!({
            "ok": true,
            "workspace_id": workspace_id,
            "mounted": false,
            "usage": usage_json(&usage),
        }))
        .into_response(),
        Ok(Err(error)) => fail(StatusCode::INTERNAL_SERVER_ERROR, "usage_failed", error),
        Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, "usage_failed", error),
    }
}

async fn workspace_usage_all(State(daemon): State<DaemonState>) -> Response {
    let targets = match workspace_targets(&daemon) {
        Ok(targets) => targets,
        Err(error) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "registry_failed", error),
    };
    let mut pending = Vec::new();
    for (workspace_id, root, mounted) in targets {
        let daemon = daemon.clone();
        pending.push(tokio::task::spawn_blocking(move || {
            let live = mounted
                .then(|| daemon.get_mounted(&workspace_id))
                .flatten()
                .map(|mounted| mounted.state.service.workspace_usage());
            let result = match live {
                Some(Ok(usage)) => Ok(usage),
                Some(Err(error)) => Err(error.to_string()),
                None => usage_for_root(&root),
            };
            (workspace_id, result)
        }));
    }
    let mut per_workspace = Vec::new();
    let mut errors = Vec::new();
    let mut days: BTreeMap<String, Bucket> = BTreeMap::new();
    let mut hours: BTreeMap<u32, Bucket> = BTreeMap::new();
    let mut requests = 0u64;
    let mut session_count = 0u64;
    for handle in pending {
        match handle.await {
            Ok((workspace_id, Ok(usage))) => {
                requests += usage.requests;
                session_count += usage.session_count;
                for day in &usage.days {
                    add_day(days.entry(day.day.clone()).or_default(), day);
                }
                for hour in &usage.hours {
                    add_hour(hours.entry(hour.hour).or_default(), hour);
                }
                per_workspace.push(json!({ "workspace_id": workspace_id, "usage": usage_json(&usage) }));
            }
            Ok((workspace_id, Err(error))) => {
                errors.push(json!({ "workspace_id": workspace_id, "error": error }))
            }
            Err(error) => errors.push(json!({ "workspace_id": "", "error": error.to_string() })),
        }
    }
    Json(json!({
        "ok": true,
        "per_workspace": per_workspace,
        "totals": {
            "requests": requests,
            "session_count": session_count,
            "workspaces": per_workspace.len(),
            "days": days_json(&days),
            "hours": hours_json(&hours),
        },
        "errors": errors,
    }))
    .into_response()
}

/// Read-only: a registered but unmounted workspace is read straight from disk.
fn usage_for_root(root: &Path) -> Result<WorkspaceUsage, String> {
    let db_path = root.join(".litecode").join("sessions.db");
    if !db_path.is_file() {
        return Ok(WorkspaceUsage::default());
    }
    let reader = SessionDataReader::open(&db_path);
    match reader.read_blocking(SessionRead::WorkspaceUsage) {
        Ok(ReadValue::WorkspaceUsage(usage)) => Ok(usage),
        Ok(_) => Err("unexpected workspace usage read".to_string()),
        Err(error) => Err(error.to_string()),
    }
}

fn usage_json(usage: &WorkspaceUsage) -> Value {
    json!({
        "days": usage.days,
        "hours": usage.hours,
        "today": usage.today,
        "totals": usage.totals,
        "requests": usage.requests,
        "providers": usage.providers,
        "session_count": usage.session_count,
    })
}

type Bucket = [u64; 5];

fn add_day(bucket: &mut Bucket, day: &WorkspaceUsageDay) {
    bucket[0] += day.requests;
    bucket[1] += day.prompt;
    bucket[2] += day.completion;
    bucket[3] += day.hit;
    bucket[4] += day.miss;
}

fn add_hour(bucket: &mut Bucket, hour: &WorkspaceUsageHour) {
    bucket[0] += hour.requests;
    bucket[1] += hour.prompt;
    bucket[2] += hour.completion;
    bucket[3] += hour.hit;
    bucket[4] += hour.miss;
}

fn days_json(days: &BTreeMap<String, Bucket>) -> Vec<Value> {
    days.iter()
        .map(|(day, bucket)| {
            json!({
                "day": day,
                "requests": bucket[0],
                "prompt": bucket[1],
                "completion": bucket[2],
                "hit": bucket[3],
                "miss": bucket[4],
            })
        })
        .collect()
}

fn hours_json(hours: &BTreeMap<u32, Bucket>) -> Vec<Value> {
    hours
        .iter()
        .map(|(hour, bucket)| {
            json!({
                "hour": hour,
                "requests": bucket[0],
                "prompt": bucket[1],
                "completion": bucket[2],
                "hit": bucket[3],
                "miss": bucket[4],
            })
        })
        .collect()
}

fn workspace_targets(daemon: &DaemonState) -> Result<Vec<(String, PathBuf, bool)>, String> {
    let entries = daemon.list_workspaces().map_err(|error| error.to_string())?;
    Ok(entries
        .into_iter()
        .map(|entry| (entry.workspace_id, PathBuf::from(entry.root), entry.mounted))
        .collect())
}

fn registered_root(daemon: &DaemonState, workspace_id: &str) -> Option<PathBuf> {
    global_db::load_workspace_registry(&daemon.db_path)
        .ok()?
        .into_iter()
        .find(|row| row.workspace_id == workspace_id)
        .map(|row| PathBuf::from(row.root))
}

fn fail(status: StatusCode, error: &str, cause: impl std::fmt::Display) -> Response {
    (status, Json(json!({ "ok": false, "error": error, "message": cause.to_string() })))
        .into_response()
}
