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
use crate::client_protocol::protocol::{JsonRpcRequestEnvelope, TransportRequest, methods};
use crate::client_protocol::workspace;
use crate::serve::state::ServeState;
use crate::telemetry;

/// Transport-layer RFC 6455 Ping cadence for server-side half-open TCP detection.
const WS_PROTOCOL_PING_INTERVAL: Duration = Duration::from_secs(15);
/// Threshold above which a slow WebSocket sink write emits a diagnostic warning.
const SLOW_WS_SEND_WARN: Duration = Duration::from_secs(2);

enum WsControlFrame {
    Json(serde_json::Value),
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
    /// Optional `?session=<id>` query param used as an initial subscribe hint.
    /// When present, the connection auto-subscribes to that session after
    /// handshake. Not a single-binding parameter.
    #[serde(default)]
    session: Option<String>,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<ServeState>,
    Query(query): Query<WsQuery>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    // G1: reject cross-origin / fabricated Origin on the WS handshake. Native
    // clients omit the header (allowed); browsers always send Origin.
    if let Some(origin) = headers.get(axum::http::header::ORIGIN)
        && let Ok(origin_str) = origin.to_str()
    {
        // G1: only localhost origins may open the WS handshake (bracketed IPv6
        // like `http://[::1]:3000` is normalized before the port split).
        let host = crate::serve::auth::origin_host(origin_str);
        if host != "localhost" && host != "127.0.0.1" && host != "::1" {
            return axum::http::StatusCode::FORBIDDEN.into_response();
        }
    }

    let session_hint = query.session.clone();
    if let Some(expected) = &state.auth_token
        && query.token.as_deref() != Some(expected.as_str())
    {
        return axum::http::StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| handle_socket(socket, state, session_hint))
}

fn spawn_log_forwarder(response_tx: mpsc::UnboundedSender<serde_json::Value>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut rx = telemetry::subscribe_logs();
        loop {
            match rx.recv().await {
                Ok(line) => {
                    if response_tx.send(project::log_line(line)).is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

fn spawn_terminal_forwarder(
    response_tx: mpsc::UnboundedSender<serde_json::Value>,
    mut rx: mpsc::UnboundedReceiver<crate::terminal::TerminalEvent>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            let msg = match ev.kind {
                crate::terminal::TerminalEventKind::Data(data) => {
                    project::terminal_data(&ev.id, &data)
                }
                crate::terminal::TerminalEventKind::Exit { code } => {
                    project::terminal_exit(&ev.id, code)
                }
            };
            if response_tx.send(msg).is_err() {
                break;
            }
        }
    })
}

async fn handle_socket(socket: WebSocket, state: ServeState, session_hint: Option<String>) {
    let conn_id = crate::terminal::ConnectionId::new();
    let terminal_hub = state.terminal_hub.clone();
    let mut runtime = state.runtime_snapshot();
    if let Err(e) = runtime.apply(crate::config::DocId::ALL) {
        tracing::error!("runtime settings reload failed: {}", e);
        return;
    }
    let workspace_runtime = runtime.clone();
    let mut session = match SessionController::with_service(runtime, state.service.clone()) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("session init failed: {}", e);
            return;
        }
    };
    // If a session hint is provided, auto-subscribe to that session.
    if let Some(ref sid) = session_hint {
        session.subscribe(sid).await;
    }

    tracing::info!(
        hint = ?session_hint,
        projections = session.projections.len(),
        "websocket connected"
    );

    let (perm_tx, perm_rx) = mpsc::unbounded_channel::<PendingPermission>();
    let (request_tx, request_rx) = mpsc::unbounded_channel::<SessionRequest>();
    let (control_tx, mut control_rx) = mpsc::unbounded_channel::<WsControlFrame>();
    let (response_tx, mut response_rx) = mpsc::unbounded_channel::<serde_json::Value>();
    let (terminal_cmd_tx, mut terminal_cmd_rx) = mpsc::unbounded_channel::<JsonRpcRequestEnvelope>();
    let mut settings_rx = state.subscribe_settings();
    let mut stats_rx = state.subscribe_stats();

    let mut bg_tasks: Vec<JoinHandle<()>> = Vec::with_capacity(8);
    let terminal_rx = terminal_hub.attach_connection(conn_id.clone());
    bg_tasks.push(spawn_terminal_forwarder(response_tx.clone(), terminal_rx));
    let mut log_forwarder: Option<JoinHandle<()>> = None;

    // Dedicated ordered terminal command lane: preserves keystroke/resize FIFO
    // without ever blocking the WS reader loop.
    {
        let term_runtime = workspace_runtime.clone();
        let term_tx = response_tx.clone();
        let term_hub = terminal_hub.clone();
        let term_conn = conn_id.clone();
        bg_tasks.push(tokio::spawn(async move {
            while let Some(rpc) = terminal_cmd_rx.recv().await {
                workspace::handle_jsonrpc(&term_runtime, &term_tx, &term_hub, &term_conn, rpc)
                    .await;
            }
        }));
    }

    let workspace = state.workspace.clone();
    let workspace_root = workspace.sandbox().root().to_path_buf();
    let workspace_tx = response_tx.clone();
    bg_tasks.push(tokio::spawn(async move {
        let mut broadcast_rx = workspace.subscribe_changes();
        loop {
            match broadcast_rx.recv().await {
                Ok(change) => {
                    // `.git` never reaches `workspace/changed`. `history` is a
                    // branch-tip move (commit log). Index,
                    // upstream refs, and a bare `.git` event only need status.
                    if let Some(refresh) = crate::workspace::git_meta_refresh(&change) {
                        let history = matches!(refresh, crate::workspace::GitMetaRefresh::History);
                        if workspace_tx
                            .send(project::notification(
                                "git/head",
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
                        .send(project::notification(
                            "workspace/changed",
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

    // `knowledge/changed`: the resident index published a new version.
    {
        let root = state.workspace.sandbox().root().to_path_buf();
        let index = crate::knowledge::index::registered(&root)
            .unwrap_or_else(|| crate::knowledge::index::start(&root));
        let knowledge_tx = response_tx.clone();
        let mut knowledge_rx = index.subscribe();
        bg_tasks.push(tokio::spawn(async move {
            loop {
                match knowledge_rx.recv().await {
                    Ok(changed) => {
                        if knowledge_tx
                            .send(project::notification(
                                "knowledge/changed",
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
                    // Missed versions: the latest one still tells the client to refetch.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let snapshot = index.snapshot();
                        if knowledge_tx
                            .send(project::notification(
                                "knowledge/changed",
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

    let settings_tx = response_tx.clone();
    let settings_runtime = state.runtime.clone();
    bg_tasks.push(tokio::spawn(async move {
        loop {
            match settings_rx.recv().await {
                Ok(event) => {
                    let msg = project::settings_changed(event.revision, &event.docs, event.summary);
                    if settings_tx.send(msg).is_err() {
                        break;
                    }
                    // Two documents feed pickers: a credential change moves the
                    // selectable models, an agent edit moves the primary agents.
                    let llm_changed = event.docs.contains(&crate::config::DocId::Llm);
                    let agents_changed = event.docs.contains(&crate::config::DocId::Agents);
                    if !llm_changed && !agents_changed {
                        continue;
                    }
                    let (models, agents) = {
                        let mut runtime = settings_runtime.write().expect("runtime lock");
                        // The commit broadcasts before the REST handler reloads the
                        // runtime, so apply this event's docs here. Without it these
                        // pushes can project a pre-commit runtime and ship a stale
                        // list that no later frame ever corrects. `apply` is
                        // revision-guarded, so it is a no-op once reloaded.
                        if let Err(error) = runtime.apply(&event.docs) {
                            tracing::warn!(%error, "settings/changed: runtime apply failed");
                        }
                        (
                            llm_changed.then(|| project::model_infos(&runtime.resolved)),
                            agents_changed.then(|| project::primary_agent_infos(&runtime.resolved)),
                        )
                    };
                    // Push the fresh projection so an open picker updates without a
                    // reconnect; a document absent from this commit pushes nothing.
                    if let Some(models) = models
                        && settings_tx.send(project::models_changed(models)).is_err()
                    {
                        break;
                    }
                    if let Some(agents) = agents
                        && settings_tx
                            .send(project::primary_agents_changed(agents))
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

    let lsp_hub = state.workspace_engines.lsp_hub();
    let mut lsp_diag_rx = lsp_hub.subscribe_diagnostics();
    let lsp_diag_tx = response_tx.clone();
    bg_tasks.push(tokio::spawn(async move {
        loop {
            match lsp_diag_rx.recv().await {
                Ok(ev) => {
                    if lsp_diag_tx
                        .send(project::notification(
                            methods::LSP_DIAGNOSTICS,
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

    // Bot directory changes are product-layer events, separate from the
    // session lifecycle bus. Tool-created bots must appear without a refresh.
    let bot_tx = response_tx.clone();
    let mut bot_rx = state.bots.subscribe();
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

    // G0: forward session lifecycle events to this connection.
    let lifecycle_tx = response_tx.clone();
    let mut lifecycle_rx = state.service.subscribe_lifecycle();
    let lifecycle_sessions = state.service.clone();
    bg_tasks.push(tokio::spawn(async move {
        // WP-091 R8: raw status on turn events; status_changed comes from
        // the serve-level TurnStatusHook as SessionStatusChanged.
        loop {
            match lifecycle_rx.recv().await {
                Ok(msg) => {
                    let frame = crate::client_protocol::status_track::project_lifecycle(
                        &lifecycle_sessions,
                        &msg,
                    );
                    if lifecycle_tx.send(frame).is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(
                        skipped,
                        "session lifecycle receiver lagged; turn_started/finished may be missing"
                    );
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    }));

    for msg in session.handshake_frames() {
        emit(&response_tx, msg);
    }

    let loop_session = session;
    let loop_tx = response_tx.clone();
    let loop_perm_tx = perm_tx.clone();
    let loop_hub = terminal_hub.clone();
    let loop_handle = tokio::spawn(async move {
        let mut session = loop_session;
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

    let (mut ws_tx, mut ws_rx) = socket.split();

    // Two-lane prioritized WS writer: control (`server/ping` replies), cached
    // process-level `server/stats` (coalesced via `watch`), and RFC 6455 Ping
    // strictly preempt the business data queue (`response_rx`).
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

                maybe_resp = response_rx.recv() => {
                    let Some(resp) = maybe_resp else { break; };
                    if !send_json(&mut ws_tx, &resp, "data").await {
                        break;
                    }
                }
            }
        }
    });

    while let Some(msg) = ws_rx.next().await {
        let text = match msg {
            Ok(Message::Text(t)) => t.to_string(),
            Ok(Message::Close(_)) | Err(_) => break,
            _ => continue,
        };
        if text.trim().is_empty() {
            continue;
        }

        // Try JSON-RPC 2.0 first
        if let Ok(rpc) = serde_json::from_str::<JsonRpcRequestEnvelope>(&text)
            && rpc.jsonrpc == "2.0"
        {
            // Zero-lock liveness probe: answered immediately on the priority control lane.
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
            if workspace::is_workspace_method(&rpc.method) {
                if is_ordered_terminal_method(&rpc.method) {
                    if terminal_cmd_tx.send(rpc).is_err() {
                        break;
                    }
                } else {
                    // Run LSP / bash requests concurrently off the read loop so
                    // a slow LSP call never stalls `server/ping`, `agent/cancel`,
                    // or WS Pong/Close processing.
                    let rt = workspace_runtime.clone();
                    let tx = response_tx.clone();
                    let hub = terminal_hub.clone();
                    let cid = conn_id.clone();
                    tokio::spawn(async move {
                        workspace::handle_jsonrpc(&rt, &tx, &hub, &cid, rpc).await;
                    });
                }
                continue;
            }
            // Intercept agent/permission and convert to PermissionGrant.
            // Enqueue acceptance is the JSON-RPC receipt (same pattern as
            // subscribe_logs); grant application still happens asynchronously.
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
                        if request_tx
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
                            break;
                        }
                        emit(
                            &response_tx,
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
                            &response_tx,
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
            // Intercept log subscription and convert to the log forwarder
            // task, mirroring the AGENT_PERMISSION intercept above. This
            // converges the log stream onto the unified JSON-RPC protocol
            // (the frontend sends `subscribe_logs` as a JSON-RPC method).
            if rpc.method == methods::SUBSCRIBE_LOGS {
                if log_forwarder.is_none() {
                    log_forwarder = Some(spawn_log_forwarder(response_tx.clone()));
                }
                emit(
                    &response_tx,
                    serde_json::to_value(ok_response(rpc.id.clone(), serde_json::json!({})))
                        .unwrap(),
                );
                continue;
            }
            if rpc.method == methods::UNSUBSCRIBE_LOGS {
                if let Some(handle) = log_forwarder.take() {
                    handle.abort();
                }
                emit(
                    &response_tx,
                    serde_json::to_value(ok_response(rpc.id.clone(), serde_json::json!({})))
                        .unwrap(),
                );
                continue;
            }
            // WP-166: answer session/list here, off the serial session loop, so
            // the reply is never queued behind a subscribe/replay. The loop
            // still owns subscribe/unsubscribe/send and every session frame;
            // this path only reads. On failure the request falls back to the
            // loop's SESSION_LIST branch so the error frames stay identical.
            if rpc.method == methods::SESSION_LIST {
                let service = state.service.clone();
                let resolved = state.runtime.read().expect("runtime lock").resolved.clone();
                let list_tx = response_tx.clone();
                let fallback_tx = request_tx.clone();
                tokio::spawn(async move {
                    match crate::client_protocol::controller::build_session_list(
                        &service, &resolved,
                    )
                    .await
                    {
                        Ok(list) => {
                            emit(
                                &list_tx,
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
                            tracing::debug!(%error, "session/list fast path failed; using session loop");
                            let _ = fallback_tx.send(SessionRequest::JsonRpc(rpc));
                        }
                    }
                });
                continue;
            }
            if request_tx.send(SessionRequest::JsonRpc(rpc)).is_err() {
                break;
            }
            continue;
        }

        // Fallback: try TransportRequest (only Quit remains a transport-level
        // control with no JSON-RPC method equivalent).
        match serde_json::from_str::<TransportRequest>(&text) {
            Ok(TransportRequest::Quit) => {
                let _ = request_tx.send(SessionRequest::Quit);
                break;
            }
            Err(e) => {
                tracing::warn!("invalid request: {} — line: {}", e, text);
            }
        }
    }

    if let Some(handle) = log_forwarder.take() {
        handle.abort();
    }
    for handle in bg_tasks {
        handle.abort();
    }
    drop(terminal_cmd_tx);
    let cleanup_hub = state.terminal_hub.clone();
    let cleanup_conn = conn_id.clone();
    let _ = tokio::task::spawn_blocking(move || cleanup_hub.disconnect(&cleanup_conn)).await;
    // Disconnecting a WebSocket no longer cancels the turn: turn lifecycle is
    // owned by the process-level `SessionManager`. The connection's broadcast
    // subscription is dropped when `session` is dropped (task exit), which
    // detaches it from the session's event fan-out.
    drop(request_tx);
    let _ = loop_handle.await;
    writer.abort();
}

#[cfg(test)]
#[path = "ws_wp166_tests.rs"]
mod wp166_tests;
