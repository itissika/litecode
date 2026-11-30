use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::client_protocol::connection::{self, SessionRequest, emit, ok_response};
use crate::client_protocol::controller::SessionController;
use crate::client_protocol::permission_bridge::PendingPermission;
use crate::client_protocol::project;
use crate::client_protocol::protocol::{
    JsonRpcErrorBody, JsonRpcRequestEnvelope, JsonRpcResponse, TransportRequest, methods,
};
use crate::client_protocol::workspace;
use crate::serve::state::ServeState;
use crate::serve::{DaemonState, DaemonWorkspaceEvent};

const WS_PROTOCOL_PING_INTERVAL: Duration = Duration::from_secs(15);
const SLOW_WS_SEND_WARN: Duration = Duration::from_secs(2);

enum WsControlFrame {
    Json(serde_json::Value),
}

struct OutboundFrame {
    workspace_id: Option<String>,
    payload: serde_json::Value,
}

fn is_ordered_terminal_method(method: &str) -> bool {
    matches!(
        method,
        methods::TERMINAL_CREATE
            | methods::TERMINAL_WRITE
            | methods::TERMINAL_RESIZE
            | methods::TERMINAL_CLOSE
    )
}

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    token: Option<String>,
    /// Optional initial routed workspace hint (never locks the socket's lifetime).
    pub workspace_id: Option<String>,
    /// Optional `?session=<id>` initial subscribe hint on the initial workspace.
    #[serde(default)]
    session: Option<String>,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(daemon): State<DaemonState>,
    Query(query): Query<WsQuery>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    if let Some(origin) = headers.get(axum::http::header::ORIGIN)
        && let Ok(origin_str) = origin.to_str()
    {
        let host = crate::serve::auth::origin_host(origin_str);
        if host != "localhost" && host != "127.0.0.1" && host != "::1" {
            return axum::http::StatusCode::FORBIDDEN.into_response();
        }
    }

    let session_hint = query.session.clone();
    if let Some(expected) = &daemon.auth_token
        && query.token.as_deref() != Some(expected.as_str())
    {
        return axum::http::StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(initial_instance) = daemon.resolve_instance(query.workspace_id.as_deref()) else {
        return (
            axum::http::StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "ok": false, "error": "unknown_workspace" })),
        )
            .into_response();
    };
    ws.on_upgrade(move |socket| handle_socket(socket, daemon, initial_instance, session_hint))
}

fn with_workspace(mut frame: serde_json::Value, workspace_id: &str) -> serde_json::Value {
    if let Some(obj) = frame.as_object_mut() {
        obj.insert(
            "workspace_id".to_string(),
            serde_json::Value::String(workspace_id.to_string()),
        );
    }
    frame
}

/// Stamp a lane frame with its owning workspace unless already explicitly tagged.
fn tag_frame(frame: serde_json::Value, workspace_id: &str) -> serde_json::Value {
    if frame.get("workspace_id").is_some() {
        return frame;
    }
    with_workspace(frame, workspace_id)
}

fn emit_outbound(
    tx: &mpsc::UnboundedSender<OutboundFrame>,
    workspace_id: Option<String>,
    payload: serde_json::Value,
) {
    let _ = tx.send(OutboundFrame {
        workspace_id,
        payload,
    });
}

fn workspace_not_mounted_error(id: serde_json::Value, workspace_id: &str) -> serde_json::Value {
    serde_json::to_value(JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(JsonRpcErrorBody {
            code: -32000,
            message: format!("workspace {workspace_id} is not mounted"),
            data: Some(serde_json::json!({
                "code": "workspace_not_mounted",
                "workspace_id": workspace_id,
            })),
        }),
    })
    .unwrap()
}

fn registered_root(daemon: &DaemonState, workspace_id: &str) -> Option<PathBuf> {
    crate::config::global_db::load_workspace_registry(&daemon.db_path)
        .ok()?
        .into_iter()
        .find(|row| row.workspace_id == workspace_id)
        .map(|row| PathBuf::from(row.root))
}

fn spawn_terminal_forwarder(
    lane_tx: mpsc::UnboundedSender<serde_json::Value>,
    mut rx: mpsc::UnboundedReceiver<crate::terminal::TerminalEvent>,
    workspace_id: String,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            let msg = match ev.kind {
                crate::terminal::TerminalEventKind::Data(data) => {
                    with_workspace(project::terminal_data(&ev.id, &data), &workspace_id)
                }
                crate::terminal::TerminalEventKind::Exit { code } => {
                    with_workspace(project::terminal_exit(&ev.id, code), &workspace_id)
                }
            };
            if lane_tx.send(msg).is_err() {
                break;
            }
        }
    })
}

/// Per-workspace multiplexed lane inside one Daemon WebSocket connection.
struct WorkspaceLane {
    instance: ServeState,
    workspace_runtime: crate::runtime::RuntimeHandle,
    conn_id: crate::terminal::ConnectionId,
    request_tx: mpsc::UnboundedSender<SessionRequest>,
    terminal_cmd_tx: mpsc::UnboundedSender<JsonRpcRequestEnvelope>,
    lane_tx: mpsc::UnboundedSender<serde_json::Value>,
    bg_tasks: Vec<JoinHandle<()>>,
    loop_handle: JoinHandle<()>,
    bridge_handle: JoinHandle<()>,
}

async fn spawn_lane(
    daemon: &DaemonState,
    instance: ServeState,
    session_hint: Option<&str>,
    out_tx: mpsc::UnboundedSender<OutboundFrame>,
    emit_handshake: bool,
) -> Option<(WorkspaceLane, Vec<serde_json::Value>)> {
    let conn_id = crate::terminal::ConnectionId::new();
    let workspace_id = instance.workspace_id.clone();
    let terminal_hub = instance.terminal_hub.clone();
    let mut runtime = instance.runtime_snapshot();
    if let Err(e) = runtime.apply(crate::config::DocId::ALL) {
        tracing::error!(workspace_id = %workspace_id, "runtime settings reload failed: {}", e);
        return None;
    }
    let workspace_runtime = runtime.clone();
    let mut session = match SessionController::with_service(runtime, instance.service.clone()) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(workspace_id = %workspace_id, "session init failed: {}", e);
            return None;
        }
    };
    if emit_handshake {
        match daemon.list_workspaces() {
            Ok(workspaces) => session.set_workspaces(workspaces),
            Err(error) => tracing::warn!(%error, "handshake workspace list unavailable"),
        }
    }
    if let Some(sid) = session_hint {
        session.subscribe(sid).await;
    }
    let handshake_frames = if emit_handshake {
        session.handshake_frames()
    } else {
        Vec::new()
    };

    let (perm_tx, perm_rx) = mpsc::unbounded_channel::<PendingPermission>();
    let (request_tx, request_rx) = mpsc::unbounded_channel::<SessionRequest>();
    let (lane_tx, mut lane_rx) = mpsc::unbounded_channel::<serde_json::Value>();
    let (terminal_cmd_tx, mut terminal_cmd_rx) = mpsc::unbounded_channel::<JsonRpcRequestEnvelope>();

    let bridge_ws = workspace_id.clone();
    let bridge_out = out_tx.clone();
    let bridge_handle = tokio::spawn(async move {
        while let Some(payload) = lane_rx.recv().await {
            if bridge_out
                .send(OutboundFrame {
                    workspace_id: Some(bridge_ws.clone()),
                    payload,
                })
                .is_err()
            {
                break;
            }
        }
    });

    let mut bg_tasks: Vec<JoinHandle<()>> = Vec::with_capacity(6);
    let terminal_rx = terminal_hub.attach_connection(conn_id.clone());
    bg_tasks.push(spawn_terminal_forwarder(
        lane_tx.clone(),
        terminal_rx,
        workspace_id.clone(),
    ));

    {
        let term_runtime = workspace_runtime.clone();
        let term_tx = lane_tx.clone();
        let term_hub = terminal_hub.clone();
        let term_conn = conn_id.clone();
        bg_tasks.push(tokio::spawn(async move {
            while let Some(rpc) = terminal_cmd_rx.recv().await {
                workspace::handle_jsonrpc(&term_runtime, &term_tx, &term_hub, &term_conn, rpc)
                    .await;
            }
        }));
    }

    {
        let workspace = instance.workspace.clone();
        let workspace_root = workspace.sandbox().root().to_path_buf();
        let workspace_tx = lane_tx.clone();
        let change_ws = workspace_id.clone();
        bg_tasks.push(tokio::spawn(async move {
            let mut broadcast_rx = workspace.subscribe_changes();
            loop {
                match broadcast_rx.recv().await {
                    Ok(change) => {
                        if let Some(refresh) = crate::workspace::git_meta_refresh(&change) {
                            let history =
                                matches!(refresh, crate::workspace::GitMetaRefresh::History);
                            if workspace_tx
                                .send(project::notification_ws(
                                    "git/head",
                                    &change_ws,
                                    serde_json::json!({ "history": history }),
                                ))
                                .is_err()
                            {
                                break;
                            }
                        }
                        let Some(change) =
                            crate::workspace::filter_change_for_ui(&workspace_root, change)
                        else {
                            continue;
                        };
                        if workspace_tx
                            .send(project::notification_ws(
                                "workspace/changed",
                                &change_ws,
                                serde_json::json!({
                                    "paths": change.paths,
                                    "kind": change.kind,
                                }),
                            ))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
    }

    {
        let root = instance.workspace.sandbox().root().to_path_buf();
        let index = crate::knowledge::index::registered(&root)
            .unwrap_or_else(|| crate::knowledge::index::start(&root));
        let knowledge_tx = lane_tx.clone();
        let knowledge_ws = workspace_id.clone();
        let mut knowledge_rx = index.subscribe();
        bg_tasks.push(tokio::spawn(async move {
            loop {
                match knowledge_rx.recv().await {
                    Ok(changed) => {
                        if knowledge_tx
                            .send(project::notification_ws(
                                "knowledge/changed",
                                &knowledge_ws,
                                serde_json::json!({
                                    "version": changed.version,
                                    "epoch": &*changed.epoch,
                                    "paths": changed.paths,
                                }),
                            ))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let snapshot = index.snapshot();
                        if knowledge_tx
                            .send(project::notification_ws(
                                "knowledge/changed",
                                &knowledge_ws,
                                serde_json::json!({
                                    "version": snapshot.version,
                                    "epoch": &*snapshot.epoch,
                                    "paths": [],
                                }),
                            ))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
    }

    {
        let lsp_hub = instance.workspace_engines.lsp_hub();
        let mut lsp_diag_rx = lsp_hub.subscribe_diagnostics();
        let lsp_diag_tx = lane_tx.clone();
        let lsp_ws = workspace_id.clone();
        bg_tasks.push(tokio::spawn(async move {
            loop {
                match lsp_diag_rx.recv().await {
                    Ok(ev) => {
                        if lsp_diag_tx
                            .send(project::notification_ws(
                                methods::LSP_DIAGNOSTICS,
                                &lsp_ws,
                                serde_json::json!({
                                    "uri": ev.uri,
                                    "version": ev.version,
                                    "diagnostics": ev.diagnostics,
                                }),
                            ))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
    }

    {
        let bot_tx = lane_tx.clone();
        let mut bot_rx = instance.bots.subscribe();
        bg_tasks.push(tokio::spawn(async move {
            loop {
                match bot_rx.recv().await {
                    Ok(event) => {
                        if bot_tx.send(project::bot_changed(&event)).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
    }

    let loop_tx = lane_tx.clone();
    let loop_perm_tx = perm_tx.clone();
    let loop_hub = terminal_hub.clone();
    let loop_handle = tokio::spawn(async move {
        let mut session = session;
        connection::run_session_loop(
            &mut session,
            request_rx,
            loop_tx,
            loop_perm_tx,
            perm_rx,
            loop_hub,
        )
        .await;
    });

    Some((
        WorkspaceLane {
            instance,
            workspace_runtime,
            conn_id,
            request_tx,
            terminal_cmd_tx,
            lane_tx,
            bg_tasks,
            loop_handle,
            bridge_handle,
        },
        handshake_frames,
    ))
}

async fn teardown_lane(lane: WorkspaceLane) {
    for handle in lane.bg_tasks {
        handle.abort();
    }
    drop(lane.terminal_cmd_tx);
    let cleanup_hub = lane.instance.terminal_hub.clone();
    let cleanup_conn = lane.conn_id;
    let _ = tokio::task::spawn_blocking(move || cleanup_hub.disconnect(&cleanup_conn)).await;
    drop(lane.request_tx);
    drop(lane.lane_tx);
    let _ = lane.loop_handle.await;
    lane.bridge_handle.abort();
    drop(lane.instance);
}

async fn ensure_lane<'a>(
    lanes: &'a mut HashMap<String, WorkspaceLane>,
    daemon: &DaemonState,
    workspace_id: &str,
    out_tx: &mpsc::UnboundedSender<OutboundFrame>,
) -> Option<&'a mut WorkspaceLane> {
    if !lanes.contains_key(workspace_id) {
        let mounted = daemon.get_mounted(workspace_id)?;
        let (lane, _) = spawn_lane(daemon, mounted.state.clone(), None, out_tx.clone(), false).await?;
        lanes.insert(workspace_id.to_string(), lane);
    }
    lanes.get_mut(workspace_id)
}

async fn handle_socket(
    socket: WebSocket,
    daemon: DaemonState,
    initial_instance: ServeState,
    session_hint: Option<String>,
) {
    let initial_ws = initial_instance.workspace_id.clone();
    let (control_tx, mut control_rx) = mpsc::unbounded_channel::<WsControlFrame>();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<OutboundFrame>();
    let (lane_unmount_tx, mut lane_unmount_rx) = mpsc::unbounded_channel::<String>();

    let Some((initial_lane, handshake_frames)) = spawn_lane(
        &daemon,
        initial_instance,
        session_hint.as_deref(),
        out_tx.clone(),
        true,
    )
    .await
    else {
        return;
    };

    tracing::info!(
        initial_workspace = %initial_ws,
        hint = ?session_hint,
        "multiplexed daemon websocket connected"
    );

    let mut lanes: HashMap<String, WorkspaceLane> = HashMap::new();
    lanes.insert(initial_ws.clone(), initial_lane);
    let mut default_ws_id: Option<String> = Some(initial_ws.clone());

    daemon.ensure_stats_sampler();
    let mut stats_rx = daemon.subscribe_stats();
    let mut daemon_tasks: Vec<JoinHandle<()>> = Vec::with_capacity(2);

    // Daemon-wide control plane: mount/unmount and all mounted workspaces' session lifecycle.
    {
        let ev_tx = out_tx.clone();
        let unmount_tx = lane_unmount_tx.clone();
        let mut daemon_events = daemon.subscribe_workspace_events();
        daemon_tasks.push(tokio::spawn(async move {
            loop {
                match daemon_events.recv().await {
                    Ok(DaemonWorkspaceEvent::Mounted { workspace_id, root }) => {
                        let frame = project::notification_ws(
                            "workspace/mounted",
                            &workspace_id,
                            serde_json::json!({ "root": root }),
                        );
                        if ev_tx
                            .send(OutboundFrame {
                                workspace_id: None,
                                payload: frame,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(DaemonWorkspaceEvent::Unmounted { workspace_id }) => {
                        let frame = project::notification_ws(
                            "workspace/unmounted",
                            &workspace_id,
                            serde_json::json!({}),
                        );
                        if ev_tx
                            .send(OutboundFrame {
                                workspace_id: None,
                                payload: frame,
                            })
                            .is_err()
                        {
                            break;
                        }
                        let _ = unmount_tx.send(workspace_id);
                    }
                    Ok(DaemonWorkspaceEvent::SessionLifecycle {
                        workspace_id,
                        payload,
                    }) => {
                        let method = payload
                            .get("method")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("session/lifecycle");
                        let params = payload
                            .get("params")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        if ev_tx
                            .send(OutboundFrame {
                                workspace_id: None,
                                payload: project::notification_ws(method, &workspace_id, params),
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
    }

    // Daemon-wide settings fanout: global commits emit once; workspace commits tag their owner.
    {
        let settings_tx = out_tx.clone();
        let settings_daemon = daemon.clone();
        let mut settings_rx = daemon.settings_writer.subscribe();
        daemon_tasks.push(tokio::spawn(async move {
            loop {
                match settings_rx.recv().await {
                    Ok(event) => {
                        if let Some(root) = &event.workspace_root {
                            let Some(mounted) = settings_daemon.find_by_root(root) else {
                                continue;
                            };
                            let msg = with_workspace(
                                project::settings_changed(
                                    event.revision,
                                    &event.docs,
                                    event.summary,
                                ),
                                mounted.workspace_id(),
                            );
                            if settings_tx
                                .send(OutboundFrame {
                                    workspace_id: None,
                                    payload: msg,
                                })
                                .is_err()
                            {
                                break;
                            }
                            continue;
                        }

                        let msg =
                            project::settings_changed(event.revision, &event.docs, event.summary);
                        if settings_tx
                            .send(OutboundFrame {
                                workspace_id: None,
                                payload: msg,
                            })
                            .is_err()
                        {
                            break;
                        }

                        let llm_changed = event.docs.contains(&crate::config::DocId::Llm);
                        let agents_changed = event.docs.contains(&crate::config::DocId::Agents);
                        if !llm_changed && !agents_changed {
                            continue;
                        }
                        let Some(sample_instance) = settings_daemon.resolve_instance(None) else {
                            continue;
                        };
                        let (models, agents) = {
                            let mut runtime = sample_instance.runtime.write().expect("runtime lock");
                            if let Err(error) = runtime.apply(&event.docs) {
                                tracing::warn!(%error, "settings/changed: runtime apply failed");
                            }
                            (
                                llm_changed.then(|| project::model_infos(&runtime.resolved)),
                                agents_changed
                                    .then(|| project::primary_agent_infos(&runtime.resolved)),
                            )
                        };
                        if let Some(models) = models
                            && settings_tx
                                .send(OutboundFrame {
                                    workspace_id: None,
                                    payload: project::models_changed(models),
                                })
                                .is_err()
                        {
                            break;
                        }
                        if let Some(agents) = agents
                            && settings_tx
                                .send(OutboundFrame {
                                    workspace_id: None,
                                    payload: project::primary_agents_changed(agents),
                                })
                                .is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
    }

    for msg in handshake_frames {
        emit_outbound(&out_tx, Some(initial_ws.clone()), msg);
    }

    let (mut ws_tx, mut ws_rx) = socket.split();

    let writer = tokio::spawn(async move {
        async fn send_ws_msg(
            ws_tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
            msg: Message,
            kind: &'static str,
        ) -> bool {
            let started = Instant::now();
            let ok = ws_tx.send(msg).await.is_ok();
            let elapsed = started.elapsed();
            if elapsed > SLOW_WS_SEND_WARN {
                tracing::warn!(
                    kind,
                    elapsed_ms = elapsed.as_millis() as u64,
                    "websocket sink send stalled"
                );
            }
            ok
        }

        async fn send_json(
            ws_tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
            val: &serde_json::Value,
            kind: &'static str,
        ) -> bool {
            let line = match serde_json::to_string(val) {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!("response serialize failed: {}", e);
                    return true;
                }
            };
            send_ws_msg(ws_tx, Message::Text(line.into()), kind).await
        }

        let initial = *stats_rx.borrow_and_update();
        if let Some(initial) = initial
            && !send_json(&mut ws_tx, &project::server_stats(initial), "stats").await
        {
            return;
        }

        let mut ws_ping = tokio::time::interval_at(
            tokio::time::Instant::now() + WS_PROTOCOL_PING_INTERVAL,
            WS_PROTOCOL_PING_INTERVAL,
        );
        ws_ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                biased;

                Some(ctrl) = control_rx.recv() => {
                    match ctrl {
                        WsControlFrame::Json(val) => {
                            if !send_json(&mut ws_tx, &val, "control").await {
                                break;
                            }
                        }
                    }
                }

                Ok(()) = stats_rx.changed() => {
                    let sample = *stats_rx.borrow_and_update();
                    if let Some(sample) = sample
                        && !send_json(&mut ws_tx, &project::server_stats(sample), "stats").await
                    {
                        break;
                    }
                }

                _ = ws_ping.tick() => {
                    if !send_ws_msg(&mut ws_tx, Message::Ping(Default::default()), "ping").await {
                        break;
                    }
                }

                maybe_frame = out_rx.recv() => {
                    let Some(frame) = maybe_frame else { break; };
                    let payload = match frame.workspace_id {
                        Some(ref ws) => tag_frame(frame.payload, ws),
                        None => frame.payload,
                    };
                    if !send_json(&mut ws_tx, &payload, "data").await {
                        break;
                    }
                }
            }
        }
    });

    loop {
        let msg = tokio::select! {
            Some(unmounted_ws) = lane_unmount_rx.recv() => {
                if let Some(lane) = lanes.remove(&unmounted_ws) {
                    teardown_lane(lane).await;
                }
                if default_ws_id.as_deref() == Some(unmounted_ws.as_str()) {
                    default_ws_id = daemon.resolve_instance(None).map(|s| s.workspace_id);
                }
                continue;
            }
            msg = ws_rx.next() => msg,
        };
        let Some(msg) = msg else { break };
        let text = match msg {
            Ok(Message::Text(t)) => t.to_string(),
            Ok(Message::Close(_)) | Err(_) => break,
            _ => continue,
        };
        if text.trim().is_empty() {
            continue;
        }

        if let Ok(rpc) = serde_json::from_str::<JsonRpcRequestEnvelope>(&text)
            && rpc.jsonrpc == "2.0"
        {
            if rpc.method == methods::SERVER_PING {
                let _ = control_tx.send(WsControlFrame::Json(
                    serde_json::to_value(ok_response(
                        rpc.id.clone(),
                        serde_json::json!({ "ts_ms": chrono::Utc::now().timestamp_millis() }),
                    ))
                    .unwrap(),
                ));
                continue;
            }

            let target_ws = rpc
                .target_workspace_id()
                .map(str::to_string)
                .or_else(|| default_ws_id.clone())
                .or_else(|| daemon.resolve_instance(None).map(|s| s.workspace_id));

            let Some(target_ws) = target_ws else {
                emit_outbound(
                    &out_tx,
                    None,
                    workspace_not_mounted_error(rpc.id.clone(), ""),
                );
                continue;
            };

            if rpc.method == methods::SESSION_LIST {
                if let Some(mounted) = daemon.get_mounted(&target_ws) {
                    let service = mounted.state.service.clone();
                    let resolved = mounted
                        .state
                        .runtime
                        .read()
                        .expect("runtime lock")
                        .resolved
                        .clone();
                    let list_out = out_tx.clone();
                    let list_ws = target_ws.clone();
                    let fallback_tx = lanes.get(&target_ws).map(|lane| lane.request_tx.clone());
                    tokio::spawn(async move {
                        match crate::client_protocol::controller::build_session_list(
                            &service, &resolved,
                        )
                        .await
                        {
                            Ok(list) => {
                                emit_outbound(
                                    &list_out,
                                    Some(list_ws),
                                    serde_json::to_value(ok_response(
                                        rpc.id.clone(),
                                        serde_json::json!({
                                            "sessions": list.sessions,
                                            "folders": list.folders,
                                        }),
                                    ))
                                    .unwrap(),
                                );
                                service.mark_startup_settled();
                            }
                            Err(error) => {
                                tracing::debug!(%error, "session/list fast path failed");
                                if let Some(tx) = fallback_tx {
                                    let _ = tx.send(SessionRequest::JsonRpc(rpc));
                                } else {
                                    emit_outbound(
                                        &list_out,
                                        Some(list_ws),
                                        serde_json::to_value(connection::err_response(
                                            rpc.id.clone(),
                                            -32000,
                                            format!("{error:#}"),
                                        ))
                                        .unwrap(),
                                    );
                                }
                            }
                        }
                    });
                } else if let Some(root) = registered_root(&daemon, &target_ws) {
                    let catalog = crate::provider_catalog::shared_for_db(&daemon.db_path).ok();
                    let list_out = out_tx.clone();
                    let list_ws = target_ws.clone();
                    tokio::spawn(async move {
                        match crate::client_protocol::controller::build_session_list_cold(
                            &root,
                            catalog.as_deref(),
                        )
                        .await
                        {
                            Ok(list) => emit_outbound(
                                &list_out,
                                Some(list_ws),
                                serde_json::to_value(ok_response(
                                    rpc.id.clone(),
                                    serde_json::json!({
                                        "sessions": list.sessions,
                                        "folders": list.folders,
                                    }),
                                ))
                                .unwrap(),
                            ),
                            Err(error) => emit_outbound(
                                &list_out,
                                Some(list_ws),
                                serde_json::to_value(connection::err_response(
                                    rpc.id.clone(),
                                    -32000,
                                    format!("{error:#}"),
                                ))
                                .unwrap(),
                            ),
                        }
                    });
                } else {
                    emit_outbound(
                        &out_tx,
                        Some(target_ws.clone()),
                        workspace_not_mounted_error(rpc.id.clone(), &target_ws),
                    );
                }
                continue;
            }

            let Some(lane) = ensure_lane(&mut lanes, &daemon, &target_ws, &out_tx).await else {
                emit_outbound(
                    &out_tx,
                    Some(target_ws.clone()),
                    workspace_not_mounted_error(rpc.id.clone(), &target_ws),
                );
                continue;
            };

            if workspace::is_workspace_method(&rpc.method) {
                if is_ordered_terminal_method(&rpc.method) {
                    let rpc_id = rpc.id.clone();
                    if lane.terminal_cmd_tx.send(rpc).is_err() {
                        if let Some(dead) = lanes.remove(&target_ws) {
                            teardown_lane(dead).await;
                        }
                        emit_outbound(
                            &out_tx,
                            Some(target_ws.clone()),
                            serde_json::to_value(connection::err_response(
                                rpc_id,
                                -32000,
                                format!("workspace lane closed: {target_ws}"),
                            ))
                            .unwrap(),
                        );
                    }
                } else {
                    let rt = lane.workspace_runtime.clone();
                    let tx = lane.lane_tx.clone();
                    let hub = lane.instance.terminal_hub.clone();
                    let cid = lane.conn_id.clone();
                    tokio::spawn(async move {
                        workspace::handle_jsonrpc(&rt, &tx, &hub, &cid, rpc).await;
                    });
                }
                continue;
            }

            if rpc.method == methods::AGENT_PERMISSION {
                #[derive(serde::Deserialize)]
                struct PermissionParams {
                    request_id: String,
                    tool: String,
                    approved: bool,
                    #[serde(default)]
                    always: bool,
                    #[serde(default)]
                    free_text: Option<String>,
                    #[serde(default)]
                    selected: Vec<String>,
                    #[serde(default)]
                    answers: std::collections::HashMap<String, crate::permission::AskAnswer>,
                }
                match serde_json::from_value::<PermissionParams>(rpc.params.clone()) {
                    Ok(params) => {
                        let request_id = params.request_id.clone();
                        if lane
                            .request_tx
                            .send(SessionRequest::PermissionGrant {
                                request_id: params.request_id,
                                tool: params.tool,
                                approved: params.approved,
                                always: params.always,
                                free_text: params.free_text,
                                selected: params.selected,
                                answers: params.answers,
                            })
                            .is_err()
                        {
                        if let Some(dead) = lanes.remove(&target_ws) {
                            teardown_lane(dead).await;
                        }
                        emit_outbound(
                            &out_tx,
                            Some(target_ws.clone()),
                            serde_json::to_value(connection::err_response(
                                rpc.id.clone(),
                                -32000,
                                format!("workspace lane closed: {target_ws}"),
                            ))
                            .unwrap(),
                        );
                            continue;
                        }
                        emit(
                            &lane.lane_tx,
                            serde_json::to_value(ok_response(
                                rpc.id.clone(),
                                serde_json::json!({
                                    "accepted": true,
                                    "request_id": request_id,
                                }),
                            ))
                            .unwrap(),
                        );
                        continue;
                    }
                    Err(error) => {
                        emit(
                            &lane.lane_tx,
                            serde_json::to_value(connection::err_response(
                                rpc.id.clone(),
                                -32602,
                                format!("Invalid params: {error}"),
                            ))
                            .unwrap(),
                        );
                        continue;
                    }
                }
            }

            let rpc_id = rpc.id.clone();
            if lane.request_tx.send(SessionRequest::JsonRpc(rpc)).is_err() {
                        if let Some(dead) = lanes.remove(&target_ws) {
                            teardown_lane(dead).await;
                        }
                        emit_outbound(
                            &out_tx,
                            Some(target_ws.clone()),
                            serde_json::to_value(connection::err_response(
                                rpc_id,
                                -32000,
                                format!("workspace lane closed: {target_ws}"),
                            ))
                            .unwrap(),
                        );
            }
            continue;
        }

        match serde_json::from_str::<TransportRequest>(&text) {
            Ok(TransportRequest::Quit) => {
                for lane in lanes.values() {
                    let _ = lane.request_tx.send(SessionRequest::Quit);
                }
                break;
            }
            Err(e) => {
                tracing::warn!("invalid request: {} — line: {}", e, text);
            }
        }
    }

    for handle in daemon_tasks {
        handle.abort();
    }
    for (_, lane) in lanes.drain() {
        teardown_lane(lane).await;
    }
    writer.abort();
}

#[cfg(test)]
mod envelope_tests {
    use super::*;

    #[test]
    fn tag_frame_stamps_the_lane_workspace() {
        let reply = serde_json::json!({"jsonrpc": "2.0", "id": 7, "result": {"ok": true}});
        let tagged = tag_frame(reply, "ws_a");
        assert_eq!(tagged["workspace_id"], "ws_a");
        assert_eq!(tagged["result"]["ok"], true, "payload untouched");
    }

    #[test]
    fn tag_frame_keeps_an_explicit_owner() {
        let frame = project::notification_ws("workspace/mounted", "ws_b", serde_json::json!({}));
        assert_eq!(tag_frame(frame, "ws_a")["workspace_id"], "ws_b");
    }
}

#[cfg(test)]
#[path = "ws_wp166_tests.rs"]
mod wp166_tests;
