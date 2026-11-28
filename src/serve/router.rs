use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Json;
use serde_json::json;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;

use crate::config::TurnGuardRegistry;
use crate::serve::auth;
use crate::serve::daemon::{DaemonState, MountedWorkspace};
use crate::serve::settings;
use crate::serve::shutdown::{self, ShutdownWatch};
use crate::serve::state::ServeState;
use crate::serve::workspaces_api;
use crate::session::manager::EMPTY_SESSION_TTL;
use crate::workspace::{restart_watcher, workspace_router};

/// How often the idle tick checks the session corpus for drift.
const SESSION_INDEX_TICK: std::time::Duration = std::time::Duration::from_secs(30);
/// Silent incremental code-index pass (WP-079 `code_index_tick`).
const CODE_INDEX_TICK: std::time::Duration = std::time::Duration::from_secs(30);

/// Response header naming the workspace an API reply came from.
const WORKSPACE_HEADER: HeaderName = HeaderName::from_static("x-litecode-workspace-id");

/// Every workspace-scoped API surface: the daemon router forwards into this one
/// tree instead of duplicating handlers.
fn instance_api_router() -> Router<ServeState> {
    Router::new()
        .nest("/api/workspace", workspace_router())
        .nest("/api/workspace/apps", crate::apps::routes::router())
        .nest("/api/apps", crate::apps::routes::router())
        .nest("/api/settings", settings::workspace_router())
        .nest("/api/media", crate::serve::media::router())
}

/// Single-workspace compatibility entry: same routes, one implicit instance.
pub fn router(state: ServeState, web_dist: PathBuf) -> Router {
    let turn_guard = Arc::clone(&state.turn_guard);
    daemon_router(
        DaemonState::from_single_workspace(state, Arc::new(TurnGuardRegistry::single(turn_guard))),
        web_dist,
    )
}

pub fn daemon_router(daemon: DaemonState, web_dist: PathBuf) -> Router {
    let cors = if daemon.auth_token.is_some() {
        CorsLayer::new()
    } else {
        // G1: without a token only localhost origins may call the API.
        CorsLayer::new()
            .allow_origin(AllowOrigin::predicate(
                |origin: &HeaderValue, _parts: &axum::http::request::Parts| {
                    origin
                        .to_str()
                        .ok()
                        .map(crate::serve::auth::origin_host)
                        .map(|host| host == "localhost" || host == "127.0.0.1" || host == "::1")
                        .unwrap_or(false)
                },
            ))
            .allow_methods(Any)
            .allow_headers(Any)
    };

    let auth_layer = middleware::from_fn_with_state(daemon.clone(), auth::middleware);
    let dispatch_layer = middleware::from_fn_with_state(daemon.clone(), workspace_dispatch);
    // G3: access logs carry method + path only, never the /ws token query.
    let trace_layer = TraceLayer::new_for_http().make_span_with(
        |request: &axum::http::Request<axum::body::Body>| {
            let path = request.uri().path().to_string();
            tracing::info_span!("http", method = %request.method(), path)
        },
    );

    Router::new()
        .route("/health", get(health))
        .route("/ws", get(crate::client_protocol::ws::ws_handler))
        .merge(workspaces_api::router())
        // Install-wide surfaces live on the daemon router; the workspace tree
        // below only answers paths the dispatch layer forwards into it.
        .nest("/api/settings", settings::daemon_router())
        .nest("/api/daemon", crate::serve::engines_api::router())
        .fallback_service(ServeDir::new(web_dist))
        .layer(dispatch_layer)
        .layer(auth_layer)
        .layer(cors)
        .layer(trace_layer)
        .with_state(daemon)
}

async fn health(State(daemon): State<DaemonState>) -> Response {
    let entries = daemon.list_workspaces().unwrap_or_default();
    let mounted: Vec<serde_json::Value> = entries
        .iter()
        .filter(|entry| entry.mounted)
        .map(|entry| {
            json!({
                "workspace_id": entry.workspace_id,
                "root": entry.root,
                "display_name": entry.display_name,
                "pinned": entry.pinned,
                "active_turns": entry.active_turns,
            })
        })
        .collect();
    // Legacy single-workspace health checks read these two keys: they name the
    // default mount, which every daemon and single-workspace serve has.
    let preferred = daemon
        .default_workspace_id
        .as_deref()
        .and_then(|id| daemon.get_mounted(id))
        .map(|mounted| {
            let state = &mounted.state;
            (
                state.workspace_id.clone(),
                state.workspace_root.to_string_lossy().to_string(),
            )
        })
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "daemon": daemon.daemon_mode,
        "workspace_id": preferred.0,
        "workspace_root": preferred.1,
        "workspaces": mounted,
        // Registry rows (mounted or cold); the default row always exists.
        "registered_count": entries.len(),
    }))
    .into_response()
}

/// Surfaces the instance tree answers under `/api/workspaces/{id}/{surface}`.
///
/// Bare `/api/settings/*` is deliberately absent: it is daemon-owned and must
/// fall through to `settings::daemon_router()` on [`DaemonState`].
fn is_instance_surface(segment: &str) -> bool {
    matches!(segment, "workspace" | "apps" | "media")
}

/// Same predicate plus workspace-scoped settings, reachable only through an
/// explicit `/api/workspaces/{id}/settings/*` prefix.
fn is_workspace_surface(segment: &str) -> bool {
    segment == "settings" || is_instance_surface(segment)
}

/// Dispatch workspace-scoped API paths before Axum path matching so inner
/// `Path<...>` extractors and WS `OnUpgrade` extensions stay untouched.
async fn workspace_dispatch(
    State(daemon): State<DaemonState>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if let Some(rest) = path.strip_prefix("/api/workspaces/")
        && let Some((workspace_id, tail)) = rest.split_once('/')
    {
        let surface = tail.split('/').next().unwrap_or("");
        if !workspace_id.is_empty() && is_workspace_surface(surface) {
            let workspace_id = workspace_id.to_string();
            let Some(mounted) = daemon.get_mounted(&workspace_id) else {
                return unknown_workspace(&workspace_id);
            };
            let prefix = format!("/api/workspaces/{workspace_id}");
            let Some(uri) = rewrite_uri(request.uri(), &prefix) else {
                return unknown_workspace(&workspace_id);
            };
            *request.uri_mut() = uri;
            return tag(forward(mounted.state.clone(), request).await, &workspace_id);
        }
    }

    if let Some(rest) = path.strip_prefix("/api/") {
        let surface = rest.split('/').next().unwrap_or("");
        if is_instance_surface(surface) {
            let requested = request
                .headers()
                .get("x-workspace-id")
                .and_then(|value: &HeaderValue| value.to_str().ok())
                .map(str::to_string)
                .filter(|value| !value.is_empty());
            // Unnamed requests land on the permanent default workspace; only an
            // explicit unknown id is a hard rejection.
            let Some(state) = daemon.resolve_instance(requested.as_deref()) else {
                // Unreachable in production: every serve has a default mount.
                return unknown_workspace(requested.as_deref().unwrap_or_default());
            };
            let workspace_id = state.workspace_id.clone();
            return tag(forward(state, request).await, &workspace_id);
        }
    }

    next.run(request).await
}

async fn forward(state: ServeState, request: Request) -> Response {
    static TEMPLATE: OnceLock<Router<ServeState>> = OnceLock::new();
    let router = TEMPLATE.get_or_init(instance_api_router).clone().with_state(state);
    call_router(router, request).await
}

async fn call_router<S>(mut service: S, request: Request) -> Response
where
    S: axum::ServiceExt<Request, Response = Response, Error = std::convert::Infallible>,
{
    let Ok(()) = std::future::poll_fn(|cx| service.poll_ready(cx)).await;
    let Ok(response) = service.call(request).await;
    response
}

/// Strip `/api/workspaces/{id}` and re-root the remainder under `/api`.
fn rewrite_uri(original: &Uri, prefix: &str) -> Option<Uri> {
    let rest = original.path().strip_prefix(prefix)?;
    let rest = if rest.is_empty() { "/" } else { rest };
    let path = format!("/api{rest}");
    let path_and_query = match original.query() {
        Some(query) => format!("{path}?{query}"),
        None => path,
    };
    let mut parts = original.clone().into_parts();
    parts.path_and_query = Some(path_and_query.parse().ok()?);
    Uri::from_parts(parts).ok()
}

fn tag(mut response: Response, workspace_id: &str) -> Response {
    if let Ok(value) = HeaderValue::from_str(workspace_id) {
        response.headers_mut().insert(WORKSPACE_HEADER, value);
    }
    response
}

fn unknown_workspace(workspace_id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "ok": false, "error": "unknown_workspace", "workspace_id": workspace_id })),
    )
        .into_response()
}

/// Mounted instances, in registry order.
fn mounted_instances(daemon: &DaemonState) -> Vec<Arc<MountedWorkspace>> {
    let entries = match daemon.list_workspaces() {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(%error, "workspace registry unreadable; no instance upkeep started");
            return Vec::new();
        }
    };
    entries
        .into_iter()
        .filter(|entry| entry.mounted)
        .filter_map(|entry| daemon.get_mounted(&entry.workspace_id))
        .collect()
}

/// Per-workspace background work, started once per mount and aborted on unmount.
pub(crate) async fn spawn_workspace_upkeep(
    state: &ServeState,
) -> anyhow::Result<Vec<tokio::task::JoinHandle<()>>> {
    restart_watcher(&state.watcher, state.workspace.clone()).await?;
    let mut handles: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    // Resident knowledge index: builds in the background, follows the change bus.
    let knowledge = crate::knowledge::index::start(state.workspace.sandbox().root());
    {
        let workspace = state.workspace.clone();
        let engines = state.workspace_engines.clone();
        let runtime = state.runtime.clone();
        let turn_guard = state.turn_guard.clone();
        handles.push(tokio::spawn(async move {
            let mut rx = workspace.subscribe_changes();
            loop {
                match rx.recv().await {
                    Ok(change) => {
                        knowledge.notify_paths(&change.paths);
                        // Sole per-workspace reload of mcp.json / custom_tools.json.
                        if !turn_guard.is_turn_in_progress()
                            && change
                                .paths
                                .iter()
                                .any(|p| crate::config::workspace::is_workspace_tool_defs_rel(p))
                        {
                            let rt = runtime.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                rt.write()
                                    .expect("runtime lock")
                                    .sync_workspace_tool_readiness();
                            })
                            .await;
                        }
                        let deleted = change.kind == "deleted";
                        engines.code_search().notify_fs_changes(&change.paths, deleted);
                        engines.path_index().notify_fs_changes(&change.paths, deleted);
                        if change
                            .paths
                            .iter()
                            .any(|p| crate::workspace::filter::path_triggers_code_index_sync(p))
                        {
                            engines.request_index_sync(workspace.sandbox().root());
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(
                            skipped,
                            "workspace change subscriber lagged; requesting index reconcile"
                        );
                        engines.code_search().request_reconcile();
                        engines.path_index().request_rescan();
                        knowledge.notify_lagged();
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
    }
    handles.push(spawn_empty_session_gc(state.service.clone()));
    // Idle maintenance of both session indexes; never on the search path.
    {
        let engines = state.workspace_engines.clone();
        let turn_guard = state.turn_guard.clone();
        let settled = state.service.clone();
        handles.push(tokio::spawn(async move {
            settled.wait_startup_settled().await;
            let mut tick = tokio::time::interval(SESSION_INDEX_TICK);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                if let Some(reader) = engines.session_reader() {
                    crate::engines::session_search::spawn_sparse_maintenance(&reader);
                }
                if turn_guard.is_turn_in_progress() {
                    continue;
                }
                let engines = engines.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = engines.consume_session_index_work();
                })
                .await;
            }
        }));
    }
    // Periodic incremental code-index pass; never rebuilds, safe during turns.
    {
        let engines = state.workspace_engines.clone();
        handles.push(tokio::spawn(async move {
            let mut tick = tokio::time::interval(CODE_INDEX_TICK);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let engines = engines.clone();
                let _ = tokio::task::spawn_blocking(move || engines.code_index_tick()).await;
            }
        }));
    }
    // WP-141: watcher error / Rescan / overflow → full disk reconcile.
    {
        let workspace = state.workspace.clone();
        let engines = state.workspace_engines.clone();
        handles.push(tokio::spawn(async move {
            let mut rx = workspace.subscribe_rescan();
            loop {
                match rx.recv().await {
                    Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        tracing::warn!("workspace watcher lost events; requesting index reconcile");
                        let engines = engines.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            engines.code_search().request_reconcile();
                            engines.path_index().request_rescan();
                        })
                        .await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
    }
    // WP-166 (P1): snapshot warm then maintenance, tracked with the mount.
    handles.push(spawn_snapshot_upkeep(state));
    Ok(handles)
}

/// Single-workspace convenience: one implicit instance, then the daemon listener.
pub async fn listen(
    state: ServeState,
    addr: SocketAddr,
    web_dist: PathBuf,
    shutdown_watch: ShutdownWatch,
) -> anyhow::Result<()> {
    let turn_guard = Arc::clone(&state.turn_guard);
    let daemon =
        DaemonState::from_single_workspace(state, Arc::new(TurnGuardRegistry::single(turn_guard)));
    listen_daemon(daemon, addr, web_dist, shutdown_watch).await
}

pub async fn listen_daemon(
    daemon: DaemonState,
    addr: SocketAddr,
    web_dist: PathBuf,
    shutdown_watch: ShutdownWatch,
) -> anyhow::Result<()> {
    let mounted = mounted_instances(&daemon);
    for instance in &mounted {
        if instance.mark_upkeep_started() {
            let handles = spawn_workspace_upkeep(&instance.state).await?;
            instance.push_tasks(handles);
        }
    }
    let states: Vec<ServeState> = mounted.iter().map(|m| m.state.clone()).collect();
    let writer_sessions = states.first().map(|state| state.sessions.clone());
    let app = daemon_router(daemon.clone(), web_dist);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let (monitor_stop_tx, monitor_stop_rx) = tokio::sync::watch::channel(false);
    let monitor = writer_sessions
        .map(|sessions| super::writer_monitor::spawn(sessions, monitor_stop_rx));
    let shutdown_monitor = monitor_stop_tx.clone();
    let local_addr = listener.local_addr()?;
    let ready_line = format!("LITECODE_READY http://{local_addr}/");
    writeln!(std::io::stdout(), "{ready_line}")?;
    std::io::stdout().flush()?;
    tracing::info!("{ready_line}");
    let serve_result = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown::wait_for_shutdown(shutdown_watch).await;
            daemon.shutdown_all().await;
            let _ = shutdown_monitor.send(true);
        })
        .await;
    let _ = monitor_stop_tx.send(true);
    if let Some(monitor) = monitor {
        let _ = monitor.await;
    }
    serve_result?;
    Ok(())
}

/// WP-166 (P1): warm the shadow snapshot repo then prune orphan/stale refs.
pub(crate) fn spawn_snapshot_upkeep(state: &ServeState) -> tokio::task::JoinHandle<()> {
    let (workspace_root, snapshots_dir) = {
        let runtime = state.runtime.read().expect("runtime lock");
        (
            runtime.workspace.workspace_root.clone(),
            runtime.workspace.paths.snapshots_dir.clone(),
        )
    };
    let service = state.service.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = crate::session::snapshot::warm_snapshot_repo(&workspace_root, &snapshots_dir)
        {
            tracing::warn!(error = %e, "snapshot warm failed");
        }
        match crate::session::snapshot::maintain_snapshots(&workspace_root, &snapshots_dir, || {
            service.list_session_ids().unwrap_or_default()
        }) {
            Ok(report) if report.orphans_removed > 0 || report.stale_removed > 0 => {
                tracing::info!(
                    orphans = report.orphans_removed,
                    stale = report.stale_removed,
                    "snapshot maintenance"
                );
            }
            Err(e) => tracing::warn!(error = %e, "snapshot maintenance failed"),
            _ => {}
        }
    })
}

/// Empty-session GC: hourly, TTL `EMPTY_SESSION_TTL`, after startup settles.
pub(crate) fn spawn_empty_session_gc(
    session_gc: std::sync::Arc<crate::session::SessionService>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        session_gc.wait_startup_settled().await;
        session_gc.gc_stale_empty_sessions(EMPTY_SESSION_TTL).await;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60 * 60)).await;
            session_gc.gc_stale_empty_sessions(EMPTY_SESSION_TTL).await;
        }
    })
}
