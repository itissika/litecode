use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::task::JoinHandle;

use crate::client_protocol::controller::SessionController;
use crate::client_protocol::permission_bridge::PendingPermission;
use crate::client_protocol::protocol::{
    ErrorCode, JsonRpcErrorBody, JsonRpcRequestEnvelope, JsonRpcResponse, OperationKind,
    StructuredError,
};
use std::collections::HashMap;

use crate::permission::{self, AskAnswer, AskOutcome, AskReply, PermissionAction};

/// Upper bound for a single `agent/run` input payload (defensive cap).
const MAX_AGENT_RUN_INPUT_BYTES: usize = 256 * 1024;

#[derive(serde::Deserialize)]
struct MediaRefParam {
    #[serde(rename = "ref")]
    media_ref: String,
}

fn validated_media_refs(
    images: Vec<MediaRefParam>,
    media: Vec<MediaRefParam>,
    data_root: &std::path::Path,
) -> Result<Vec<String>, String> {
    let policy = crate::context_pipeline::media::MediaPolicy::default();
    crate::session::media::canonicalize_user_media_refs(
        images
            .into_iter()
            .chain(media)
            .map(|entry| entry.media_ref),
        data_root,
        &policy,
    )
}

pub fn emit(sink: &UnboundedSender<serde_json::Value>, msg: serde_json::Value) {
    tracing::debug!("wire notification sent");
    let _ = sink.send(msg);
}

pub fn ok_response(id: serde_json::Value, result: serde_json::Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".into(),
        id,
        result: Some(result),
        error: None,
    }
}

pub fn err_response(id: serde_json::Value, code: i64, message: String) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".into(),
        id,
        result: None,
        error: Some(JsonRpcErrorBody {
            code,
            message,
            data: None,
        }),
    }
}

/// WP-091 K1 / P1 message (frozen with frontend, WP-086 §5).
pub(crate) const SUBAGENT_READONLY_MESSAGE: &str =
    "subagent sessions are read-only: messages can only come from the parent agent";

/// `-32000` + `data: StructuredError` (+ optional extra data keys).
pub(crate) fn structured_error_response(
    id: serde_json::Value,
    code: ErrorCode,
    message: &str,
    retryable: bool,
    extra: Option<serde_json::Value>,
) -> JsonRpcResponse {
    let mut resp = err_response(id, -32000, message.to_string());
    if let Some(body) = resp.error.as_mut() {
        let mut data = serde_json::to_value(crate::client_protocol::protocol::StructuredError {
            code,
            message: message.to_string(),
            retryable,
        })
        .unwrap_or(serde_json::Value::Null);
        if let (Some(obj), Some(serde_json::Value::Object(more))) = (data.as_object_mut(), extra) {
            obj.extend(more);
        }
        body.data = Some(data);
    }
    resp
}

/// WP-091 K1: reject every client-initiated turn start on a child session.
/// Returns true (and emits the error) when `sid` is a subagent child.
fn reject_child_turn_start(
    session: &SessionController,
    sink: &UnboundedSender<serde_json::Value>,
    id: &serde_json::Value,
    sid: &str,
) -> bool {
    if !session.service.is_child_session(sid) {
        return false;
    }
    emit(
        sink,
        serde_json::to_value(structured_error_response(
            id.clone(),
            ErrorCode::SubagentSessionReadonly,
            SUBAGENT_READONLY_MESSAGE,
            false,
            None,
        ))
        .unwrap(),
    );
    true
}

/// `session/compact` sync failure (S2/WP-024). Numeric code stays -32000;
/// `error.data` carries a `StructuredError` so clients branch on
/// `code`/`retryable`: turn running → `agent_already_running` (retryable),
/// real failure → `compaction_failed` (not retryable). `nothing_to_compact`
/// and `cancelled` keep the plain -32000 body (no data), unchanged.
pub(crate) fn compact_error_response(
    id: serde_json::Value,
    error: &crate::types::LitecodeError,
) -> JsonRpcResponse {
    use crate::types::LitecodeError as E;
    let structured = match error {
        E::AgentAlreadyRunning => Some((ErrorCode::AgentAlreadyRunning, true)),
        E::NothingToCompact | E::Canceled => None,
        E::CompactionFailure { kind, .. } => Some((
            crate::client_protocol::project::compaction_failure_code(*kind),
            false,
        )),
        _ => Some((ErrorCode::CompactionFailed, false)),
    };
    let message = error.to_string();
    let mut resp = err_response(id, -32000, message.clone());
    if let (Some((code, retryable)), Some(body)) = (structured, resp.error.as_mut()) {
        body.data = serde_json::to_value(crate::client_protocol::protocol::StructuredError {
            code,
            message,
            retryable,
        })
        .ok();
    }
    resp
}

fn operation_error(
    session: &SessionController,
    session_id: &str,
    ok: bool,
    message: &str,
    op: OperationKind,
    code: ErrorCode,
) -> serde_json::Value {
    use crate::client_protocol::project;
    let snapshot = session.snapshot_for(session_id).unwrap_or_else(|| {
        let binding = session.session_binding(session_id);
        project::buffer_snapshot(
            session_id,
            &session.project,
            &binding,
            -1,
            0,
            0,
            None,
            None,
            None,
            &crate::context_pipeline::ContextMeter::default(),
            &crate::context_pipeline::ContextEnvelope::default(),
            Default::default(),
        )
    });
    project::operation_result(
        op,
        ok,
        Some(StructuredError {
            code,
            message: message.into(),
            retryable: false,
        }),
        snapshot,
    )
}

/// Resolve session_id from params, falling back to the primary projection id.
fn resolve_sid(session: &SessionController, params_sid: &str) -> String {
    if !params_sid.is_empty() {
        params_sid.to_string()
    } else {
        session.first_session_id().unwrap_or_default()
    }
}

fn emit_user_anchors(
    session: &SessionController,
    sink: &UnboundedSender<serde_json::Value>,
    id: serde_json::Value,
    session_id: &str,
    anchor_seq: Option<i64>,
    before: u32,
    after: u32,
) {
    match session.user_anchor_window(session_id, anchor_seq, i64::from(before), i64::from(after)) {
        Ok(window) => {
            let anchors = window
                .seqs
                .into_iter()
                .filter_map(|seq| u64::try_from(seq).ok())
                .map(|seq| crate::client_protocol::protocol::UserAnchorWire { seq })
                .collect();
            let result = crate::client_protocol::protocol::UserAnchorsResult {
                session_id: session_id.to_string(),
                anchors,
                anchor_seq: window.anchor.and_then(|seq| u64::try_from(seq).ok()),
                has_more_before: window.has_more_before,
                has_more_after: window.has_more_after,
            };
            emit(
                sink,
                serde_json::to_value(ok_response(
                    id,
                    serde_json::to_value(result).unwrap_or_default(),
                ))
                .unwrap(),
            );
        }
        Err(e) => {
            emit(
                sink,
                serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
            );
        }
    }
}

pub async fn handle_jsonrpc(
    session: &mut SessionController,
    sink: &UnboundedSender<serde_json::Value>,
    perm_tx: &UnboundedSender<PendingPermission>,
    rpc: &JsonRpcRequestEnvelope,
    _terminal_hub: &std::sync::Arc<crate::terminal::TerminalHub>,
) -> bool {
    use crate::client_protocol::protocol::methods;
    let id = rpc.id.clone();

    match rpc.method.as_str() {
        methods::AGENT_RUN => {
            // WP-166 §9: a client that runs turns without ever sending
            // session/list or session/new (e.g. `?session=` hint) still
            // releases P2 startup work on its first agent/run.
            session.service.mark_startup_settled();
            #[derive(serde::Deserialize)]
            struct Params {
                #[serde(default)]
                input: String,
                #[serde(default)]
                images: Vec<MediaRefParam>,
                #[serde(default)]
                media: Vec<MediaRefParam>,
                #[serde(default)]
                session_id: String,
                #[serde(default)]
                plan_execution: bool,
            }
            let params: Params = match serde_json::from_value::<Params>(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {}", e),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            if params.input.len() > MAX_AGENT_RUN_INPUT_BYTES {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32602,
                        format!(
                            "agent/run input exceeds {} bytes",
                            MAX_AGENT_RUN_INPUT_BYTES
                        ),
                    ))
                    .unwrap(),
                );
                return false;
            }
            let images = match validated_media_refs(params.images, params.media, &session.service.data_root_path()) {
                Ok(images) => images,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32602, error)).unwrap(),
                    );
                    return false;
                }
            };
            let text = params.input.trim().to_string();
            if text.is_empty() && images.is_empty() {
                emit(
                    sink,
                    serde_json::to_value(err_response(id, -32602, "empty message".into())).unwrap(),
                );
                return false;
            }
            let user_input = crate::types::UserInput {
                text,
                images,
                sources: Vec::new(),
            };
            let sid = resolve_sid(session, &params.session_id);
            // WP-091 K1: covers plain run and plan_execution.
            if reject_child_turn_start(session, sink, &id, &sid) {
                return false;
            }
            if session.service.is_turn_running(&sid).await {
                emit(
                    sink,
                    operation_error(
                        session,
                        &sid,
                        false,
                        "agent already running",
                        OperationKind::Start,
                        ErrorCode::AgentAlreadyRunning,
                    ),
                );
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "agent already running".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            }
            if session.service.is_trashed_async(&sid).await {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "session is in trash; restore it first".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            }
            // 2.14: generate the turn_id before creating the permission sink so
            // the wire carries a real turn_id (the sink previously saw "no-turn"
            // because it was created before the turn started).
            let turn_id = uuid::Uuid::new_v4().to_string();
            let permission_sink = session.permission_sink_for(&sid, perm_tx, &turn_id);
            match session
                .start_turn(
                    &sid,
                    user_input,
                    permission_sink,
                    &turn_id,
                    params.plan_execution,
                )
                .await
            {
                Ok(()) => {
                    for msg in session.take_outgoing_for(&sid) {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({"started": true})))
                            .unwrap(),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    emit(
                        sink,
                        operation_error(
                            session,
                            &sid,
                            false,
                            &msg,
                            OperationKind::Start,
                            e.error_code(),
                        ),
                    );
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, msg)).unwrap(),
                    );
                }
            }
        }

        methods::AGENT_RETRY => {
            #[derive(serde::Deserialize)]
            struct Params {
                #[serde(default)]
                session_id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let sid = resolve_sid(session, &params.session_id);
            if reject_child_turn_start(session, sink, &id, &sid) {
                return false;
            }
            if session.service.is_turn_running(&sid).await
                || !session.service.llm_reconnect_retryable(&sid)
            {
                let message = if session.service.is_turn_running(&sid).await {
                    "agent already running"
                } else {
                    "nothing to retry"
                };
                emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, message.into())).unwrap(),
                );
                return false;
            }
            if session.service.is_trashed_async(&sid).await {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "session is in trash; restore it first".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            }
            let turn_id = uuid::Uuid::new_v4().to_string();
            let permission_sink = session.permission_sink_for(&sid, perm_tx, &turn_id);
            match session
                .retry_failed_turn(&sid, permission_sink, &turn_id)
                .await
            {
                Ok(()) => {
                    for msg in session.take_outgoing_for(&sid) {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({"started": true})))
                            .unwrap(),
                    );
                }
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, error.to_string())).unwrap(),
                    );
                }
            }
        }

        methods::AGENT_CANCEL => {
            #[derive(serde::Deserialize)]
            struct Params {
                #[serde(default)]
                session_id: String,
            }
            let params: Params = serde_json::from_value(rpc.params.clone()).unwrap_or(Params {
                session_id: String::new(),
            });
            let sid = resolve_sid(session, &params.session_id);
            // B: Stop invalidates this session's asks immediately; no card may
            // survive a turn that is being cancelled.
            // WP-091 R1 / P2: report truthfully; children are allowed.
            let active_turn_id = session.service.cached_progress(&sid).map(|p| p.turn_id);
            let outcome = session
                .service
                .stop_turn_async(&sid, crate::types::StopOrigin::User)
                .await;
            if outcome.cancelled()
                && let Some(parent) = session.service.parent_session_id_of(&sid)
            {
                session.runtime.subagent_hub.notify_child_stopped(
                    &parent,
                    &sid,
                    active_turn_id.as_deref(),
                    crate::types::StopOrigin::User,
                );
            }
            emit(
                sink,
                serde_json::to_value(ok_response(
                    id,
                    serde_json::json!({"cancelled": outcome.cancelled()}),
                ))
                .unwrap(),
            );
        }

        methods::AGENT_PERMISSION => {
            emit(
                sink,
                serde_json::to_value(err_response(
                    id,
                    -32601,
                    "agent/permission not supported on this transport".into(),
                ))
                .unwrap(),
            );
        }

        methods::SESSION_PENDING_ENQUEUE => {
            #[derive(serde::Deserialize)]
            struct Params {
                #[serde(default)]
                text: String,
                #[serde(default)]
                images: Vec<MediaRefParam>,
                #[serde(default)]
                media: Vec<MediaRefParam>,
                #[serde(default)]
                session_id: String,
            }
            let params: Params = match serde_json::from_value::<Params>(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {e}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            if params.text.len() > MAX_AGENT_RUN_INPUT_BYTES {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32602,
                        format!(
                            "pending message exceeds {} bytes",
                            MAX_AGENT_RUN_INPUT_BYTES
                        ),
                    ))
                    .unwrap(),
                );
                return false;
            }
            let text = params.text.trim().to_string();
            let images = match validated_media_refs(params.images, params.media, &session.service.data_root_path()) {
                Ok(images) => images,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32602, error)).unwrap(),
                    );
                    return false;
                }
            };
            if text.is_empty() && images.is_empty() {
                emit(
                    sink,
                    serde_json::to_value(err_response(id, -32602, "empty message".into())).unwrap(),
                );
                return false;
            }
            let sid = resolve_sid(session, &params.session_id);
            if let Err(e) = session.service.ensure_entry(&sid).await {
                let msg = e.to_string();
                emit(
                    sink,
                    operation_error(
                        session,
                        &sid,
                        false,
                        &msg,
                        OperationKind::Start,
                        ErrorCode::Internal,
                    ),
                );
                emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, msg)).unwrap(),
                );
                return false;
            }
            // WP-091 K1: refuse before queueing (idle and running child alike),
            // so nothing lands in the child's pending queue from the client.
            if reject_child_turn_start(session, sink, &id, &sid) {
                return false;
            }
            if session.service.is_trashed_async(&sid).await {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "session is in trash; restore it first".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            }
            match session.service.enqueue_user_input(
                &sid,
                crate::types::UserInput {
                    text,
                    images,
                    sources: Vec::new(),
                },
            ) {
                Ok(_) => {
                    // Idle race: the turn ended between the composer's last state
                    // and this RPC. Send the queue as a fresh turn instead of
                    // waiting for a TurnFinished that will never come.
                    if let Some(claimed) = session.service.claim_pending_if_idle(&sid)
                        && !claimed.is_empty()
                    {
                        let merged = crate::session::manager::merge_pending(&claimed);
                        let turn_id = uuid::Uuid::new_v4().to_string();
                        let permission_sink = session.permission_sink_for(&sid, perm_tx, &turn_id);
                        if let Err(error) = session
                            .start_turn(&sid, merged, permission_sink, &turn_id, false)
                            .await
                        {
                            session.service.restore_pending_messages(&sid, claimed);
                            let msg = error.to_string();
                            emit(
                                sink,
                                operation_error(
                                    session,
                                    &sid,
                                    false,
                                    &msg,
                                    OperationKind::Start,
                                    error.error_code(),
                                ),
                            );
                            emit(
                                sink,
                                serde_json::to_value(err_response(id, -32000, msg)).unwrap(),
                            );
                            return false;
                        }
                    }
                    for msg in session.take_outgoing_for(&sid) {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(
                            id,
                            serde_json::json!({
                                "queued": true,
                                "pending_messages":
                                    session.service.pending_messages_snapshot(&sid),
                            }),
                        ))
                        .unwrap(),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    emit(
                        sink,
                        operation_error(
                            session,
                            &sid,
                            false,
                            &msg,
                            OperationKind::Start,
                            ErrorCode::Internal,
                        ),
                    );
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, msg)).unwrap(),
                    );
                }
            }
        }

        methods::SESSION_PENDING_REMOVE => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
                #[serde(default)]
                session_id: String,
            }
            let params: Params = match serde_json::from_value::<Params>(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {e}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let sid = resolve_sid(session, &params.session_id);
            let removed = session.service.remove_pending_message(&sid, &params.id);
            emit(
                sink,
                serde_json::to_value(ok_response(
                    id,
                    serde_json::json!({
                        "removed": removed,
                        "pending_messages": session.service.pending_messages_snapshot(&sid),
                    }),
                ))
                .unwrap(),
            );
        }

        methods::SESSION_NEW => {
            let acp_preset = rpc
                .params
                .get("acp_preset")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            match session.new_session_with_acp(acp_preset).await {
                Ok(session_id) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(
                            id,
                            serde_json::json!({"session_id": session_id}),
                        ))
                        .unwrap(),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    let sid = session.first_session_id().unwrap_or_default();
                    emit(
                        sink,
                        operation_error(
                            session,
                            &sid,
                            false,
                            &msg,
                            OperationKind::NewSession,
                            ErrorCode::Internal,
                        ),
                    );
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, msg)).unwrap(),
                    );
                }
            }
            // WP-166: the first list/new reply releases P2 startup work.
            session.service.mark_startup_settled();
        }

        methods::SESSION_SET_ENGINE => {
            #[derive(serde::Deserialize)]
            struct Params {
                session_id: String,
                #[serde(default)]
                acp_preset: Option<String>,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32602, format!("Invalid params: {e}")))
                            .unwrap(),
                    );
                    return false;
                }
            };
            match session
                .set_session_engine(&params.session_id, params.acp_preset)
                .await
            {
                Ok(()) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({ "ok": true })))
                            .unwrap(),
                    );
                }
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
                    );
                }
            }
        }

        methods::SESSION_SET_ACP_OPTION => {
            #[derive(serde::Deserialize)]
            struct Params {
                session_id: String,
                config_id: String,
                value: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32602, format!("Invalid params: {e}")))
                            .unwrap(),
                    );
                    return false;
                }
            };
            match session
                .set_session_acp_option(&params.session_id, &params.config_id, &params.value)
                .await
            {
                Ok(()) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({ "ok": true })))
                            .unwrap(),
                    );
                }
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
                    );
                }
            }
        }

        methods::BOT_CREATE => {
            // Creating a bot creates an ordinary session; release the same
            // startup gate as session/new.
            session.service.mark_startup_settled();
            #[derive(serde::Deserialize)]
            struct Params {
                name: String,
                #[serde(default)]
                description: String,
                body: crate::bot::BotBody,
            }
            let params: Params = match serde_json::from_value::<Params>(rpc.params.clone()) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let Some(bots) = session.runtime.bots().cloned() else {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "bot service is unavailable".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            };
            match bots
                .create_user_bot(&params.name, &params.description, params.body)
                .await
            {
                Ok(bot) => {
                    let bot = crate::client_protocol::protocol::BotInfo::from(bot);
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({ "bot": bot })))
                            .unwrap(),
                    );
                }
                Err(error) => {
                    let message = error.to_string();
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, message)).unwrap(),
                    );
                }
            }
        }

        methods::BOT_UPDATE => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
                #[serde(default)]
                name: Option<String>,
                #[serde(default)]
                description: Option<String>,
                #[serde(default)]
                body: Option<crate::bot::BotBody>,
                #[serde(default)]
                folder_id: Option<String>,
                #[serde(default)]
                clear_folder: bool,
                #[serde(default)]
                parent_bot_id: Option<String>,
                #[serde(default)]
                clear_parent: bool,
                #[serde(default)]
                sort_order: Option<i64>,
            }
            let params: Params = match serde_json::from_value::<Params>(rpc.params.clone()) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let Some(bots) = session.runtime.bots().cloned() else {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "bot service is unavailable".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            };
            let update = crate::bot::BotUpdate {
                name: params.name,
                description: params.description,
                body: params.body,
                folder_id: params.folder_id,
                clear_folder: params.clear_folder,
                parent_bot_id: params.parent_bot_id,
                clear_parent: params.clear_parent,
                sort_order: params.sort_order,
            };
            match bots.update(&params.id, update).await {
                Ok(bot) => {
                    let bot = crate::client_protocol::protocol::BotInfo::from(bot);
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({ "bot": bot })))
                            .unwrap(),
                    );
                }
                Err(error) => {
                    let message = error.to_string();
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, message)).unwrap(),
                    );
                }
            }
        }

        methods::BOT_DELETE => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
            }
            let params: Params = match serde_json::from_value::<Params>(rpc.params.clone()) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let Some(bots) = session.runtime.bots().cloned() else {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "bot service is unavailable".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            };
            match bots.delete(&params.id).await {
                Ok(bot) => {
                    let bot = crate::client_protocol::protocol::BotInfo::from(bot);
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({ "bot": bot })))
                            .unwrap(),
                    );
                }
                Err(error) => {
                    let message = error.to_string();
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, message)).unwrap(),
                    );
                }
            }
        }

        methods::BOT_OPEN => {
            // Open only returns the bot's one session; a missing session errors.
            session.service.mark_startup_settled();
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
            }
            let params: Params = match serde_json::from_value::<Params>(rpc.params.clone()) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let Some(bots) = session.runtime.bots().cloned() else {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "bot service is unavailable".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            };
            match bots.open(&params.id) {
                Ok(bot) => {
                    let session_id = bot.session_id.clone();
                    let bot = crate::client_protocol::protocol::BotInfo::from(bot);
                    emit(
                        sink,
                        serde_json::to_value(ok_response(
                            id,
                            serde_json::json!({ "session_id": session_id, "bot": bot }),
                        ))
                        .unwrap(),
                    );
                }
                Err(error) => {
                    let message = error.to_string();
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, message)).unwrap(),
                    );
                }
            }
        }

        methods::SESSION_SUBSCRIBE => {
            #[derive(serde::Deserialize)]
            struct Params {
                session_id: String,
            }
            let params: Params = match serde_json::from_value::<Params>(rpc.params.clone()) {
                Ok(params) if !params.session_id.is_empty() => params,
                Ok(_) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            "session_id must not be empty".into(),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };

            match session.subscribe_checked(&params.session_id).await {
                Ok(()) => {
                    session.bind_permission_route(&params.session_id, perm_tx);
                    for msg in session.take_outgoing_for(&params.session_id) {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(error) => {
                    let code = if matches!(
                        error.downcast_ref::<crate::types::LitecodeError>(),
                        Some(crate::types::LitecodeError::SessionNotFound(_))
                    ) {
                        ErrorCode::SessionNotFound
                    } else {
                        ErrorCode::Internal
                    };
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, error.to_string())).unwrap(),
                    );
                    tracing::warn!(session_id = %params.session_id, ?code, "session subscribe failed");
                }
            }
        }

        methods::SESSION_UNSUBSCRIBE => {
            #[derive(serde::Deserialize)]
            struct Params {
                session_id: String,
            }
            match serde_json::from_value::<Params>(rpc.params.clone()) {
                Ok(params) if !params.session_id.is_empty() => {
                    session.unsubscribe(&params.session_id);
                    session.unbind_permission_route(&params.session_id);
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Ok(_) => emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32602,
                        "session_id must not be empty".into(),
                    ))
                    .unwrap(),
                ),
                Err(error) => emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32602,
                        format!("Invalid params: {error}"),
                    ))
                    .unwrap(),
                ),
            }
        }

        methods::SESSION_TRASH => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32602, format!("Invalid params: {e}"))).unwrap(),
                    );
                    return false;
                }
            };
            match session.trash_session(&params.id).await {
                Ok(trashed_at) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({ "trashed_at": trashed_at }))).unwrap(),
                    );
                }
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
                    );
                }
            }
            return false;
        }

        methods::SESSION_RESTORE => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32602, format!("Invalid params: {e}"))).unwrap(),
                    );
                    return false;
                }
            };
            match session.restore_session(&params.id).await {
                Ok(()) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
                    );
                }
            }
            return false;
        }

        methods::SESSION_EMPTY_TRASH => {
            match session.empty_trash().await {
                Ok(removed) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({ "removed": removed }))).unwrap(),
                    );
                }
                Err(e) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
                    );
                }
            }
            return false;
        }

        methods::SESSION_DELETE => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {}", e),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            match session.delete_session(&params.id).await {
                Ok(()) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    // WP-091 K4 / P4: structured delete errors.
                    let delete_err = e.downcast_ref::<crate::session::delete::DeleteSessionError>();
                    let (code, retryable, extra) = match delete_err {
                        Some(crate::session::delete::DeleteSessionError::AlreadyRunning) => {
                            (ErrorCode::AgentAlreadyRunning, true, None)
                        }
                        Some(crate::session::delete::DeleteSessionError::DescendantRunning {
                            running_session_ids,
                        }) => (
                            ErrorCode::DescendantRunning,
                            true,
                            Some(serde_json::json!({ "running_session_ids": running_session_ids })),
                        ),
                        Some(crate::session::delete::DeleteSessionError::BotOwned { .. }) => {
                            (ErrorCode::InvalidRequest, false, None)
                        }
                        Some(crate::session::delete::DeleteSessionError::Other(
                            crate::types::LitecodeError::SessionNotFound(_),
                        )) => (ErrorCode::SessionNotFound, false, None),
                        _ if matches!(
                            e.downcast_ref::<crate::types::LitecodeError>(),
                            Some(crate::types::LitecodeError::SessionNotFound(_))
                        ) =>
                        {
                            (ErrorCode::SessionNotFound, false, None)
                        }
                        _ => (ErrorCode::Internal, false, None),
                    };
                    emit(
                        sink,
                        operation_error(
                            session,
                            &params.id,
                            false,
                            &msg,
                            OperationKind::DeleteSession,
                            code,
                        ),
                    );
                    let resp = if matches!(
                        code,
                        ErrorCode::AgentAlreadyRunning | ErrorCode::DescendantRunning
                    ) {
                        structured_error_response(id, code, &msg, retryable, extra)
                    } else {
                        err_response(id, -32000, msg)
                    };
                    emit(sink, serde_json::to_value(resp).unwrap());
                }
            }
        }

        methods::SESSION_RENAME => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
                #[serde(default)]
                title: Option<String>,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(params) => params,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {e}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            match session.rename_session(&params.id, params.title).await {
                Ok(()) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
                    );
                }
            }
        }

        methods::SESSION_MOVE => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
                #[serde(default)]
                folder_id: Option<String>,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(params) => params,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {e}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            match session.move_session(&params.id, params.folder_id).await {
                Ok(()) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
                    );
                }
            }
        }

        methods::SESSION_FOLDER_CREATE => {
            #[derive(serde::Deserialize)]
            struct Params {
                name: String,
                #[serde(default)]
                scope: Option<String>,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(params) => params,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {e}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let bot = match params.scope.as_deref() {
                None | Some("session") => false,
                Some("bot") => true,
                Some(other) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid folder scope: {other}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            match session.create_session_folder(&params.name, bot).await {
                Ok(folder_id) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(
                            id,
                            serde_json::json!({ "folder_id": folder_id }),
                        ))
                        .unwrap(),
                    );
                }
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
                    );
                }
            }
        }

        methods::SESSION_FOLDER_RENAME => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
                name: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(params) => params,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {e}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            match session
                .rename_session_folder(&params.id, &params.name)
                .await
            {
                Ok(()) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
                    );
                }
            }
        }

        methods::SESSION_FOLDER_DELETE => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(params) => params,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {e}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            match session.delete_session_folder(&params.id).await {
                Ok(()) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
                    );
                }
            }
        }

        methods::SESSION_FOLDER_REORDER => {
            #[derive(serde::Deserialize)]
            struct Params {
                ids: Vec<String>,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(params) => params,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {e}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            match session.reorder_session_folders(params.ids).await {
                Ok(()) => {
                    for msg in session.take_all_outgoing() {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, e.to_string())).unwrap(),
                    );
                }
            }
        }

        methods::SESSION_SNAPSHOT => {
            #[derive(serde::Deserialize)]
            struct Params {
                #[serde(default)]
                session_id: String,
            }
            let params: Params = serde_json::from_value(rpc.params.clone()).unwrap_or(Params {
                session_id: String::new(),
            });
            let sid = resolve_sid(session, &params.session_id);
            let snapshot = session.snapshot_for(&sid).or_else(|| session.snapshot());
            let Some(mut snapshot) = snapshot else {
                emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, "no session bound".to_string()))
                        .unwrap(),
                );
                return false;
            };
            let mind_snap = crate::serve::mcp_projection::read_mind_session_snapshot(
                &session.runtime.mcp_pool,
                &sid,
            )
            .await;
            snapshot.todos = mind_snap.todos;
            snapshot.active_plan_path = mind_snap.active_plan_path;
            snapshot.memory = mind_snap.memory;
            snapshot.bash = Some(
                crate::serve::mcp_projection::read_coding_jobs_snapshot(
                    &session.runtime.mcp_pool,
                    &sid,
                )
                .await,
            );
            snapshot.pending_messages = session.service.pending_messages_snapshot(&sid);
            for msg in session.take_all_outgoing() {
                emit(sink, msg);
            }
            let mut snapshot_json = serde_json::to_value(&snapshot).unwrap();
            // WP-091 R7 / P6: additive tombstone-aware binding map.
            let (_, binding_states) = session.subagent_bindings_and_states(&sid);
            if let Some(obj) = snapshot_json.as_object_mut() {
                obj.insert(
                    "subagent_binding_states".into(),
                    serde_json::to_value(binding_states).unwrap_or_default(),
                );
            }
            emit(
                sink,
                serde_json::to_value(ok_response(id, snapshot_json)).unwrap(),
            );
        }

        methods::WORKSPACE_USAGE => match session.service.workspace_usage() {
            Ok(usage) => {
                let payload = crate::client_protocol::protocol::WorkspaceUsageReport {
                    days: usage.days,
                    hours: usage.hours,
                    today: usage.today,
                    totals: usage.totals,
                    requests: usage.requests,
                    providers: usage.providers,
                    session_count: usage.session_count,
                };
                emit(
                    sink,
                    serde_json::to_value(ok_response(
                        id,
                        serde_json::to_value(payload).unwrap_or_default(),
                    ))
                    .unwrap(),
                );
            }
            Err(err) => emit(
                sink,
                serde_json::to_value(err_response(id, -32000, err.to_string())).unwrap(),
            ),
        },

        methods::SESSION_USAGE => {
            #[derive(serde::Deserialize)]
            struct Params {
                #[serde(default)]
                session_id: String,
                #[serde(default)]
                limit: Option<i64>,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(params) => params,
                Err(err) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("bad session/usage params: {err}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let sid = resolve_sid(session, &params.session_id);
            let limit = params.limit.unwrap_or(200);
            match session.service.provider_usage_series(&sid, limit) {
                Ok(series) => {
                    let payload = crate::client_protocol::protocol::SessionUsageSeries {
                        session_id: sid,
                        samples: series.samples,
                        compactions: series.compactions,
                        truncated: series.truncated,
                        totals: series.totals,
                        requests: series.requests,
                    };
                    emit(
                        sink,
                        serde_json::to_value(ok_response(
                            id,
                            serde_json::to_value(payload).unwrap_or_default(),
                        ))
                        .unwrap(),
                    );
                }
                Err(err) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, err.to_string())).unwrap(),
                    );
                }
            }
        }

        methods::SESSION_COMPACT => {
            #[derive(serde::Deserialize)]
            struct Params {
                #[serde(default)]
                session_id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {e}"),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let sid = resolve_sid(session, &params.session_id);
            if session.service.is_trashed_async(&sid).await {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "session is in trash; restore it first".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            }
            match session.start_manual_compact(&sid).await {
                Ok(operation_id) => {
                    emit(
                        sink,
                        serde_json::to_value(ok_response(
                            id,
                            serde_json::json!({
                                "accepted": true,
                                "operation_id": operation_id,
                            }),
                        ))
                        .unwrap(),
                    );
                }
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(compact_error_response(id, &error)).unwrap(),
                    );
                }
            }
        }

        methods::SESSION_REVERT_TO_USER_ANCHOR => {
            #[derive(serde::Deserialize)]
            struct Params {
                seq: u64,
                #[serde(default)]
                session_id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {}", e),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let sid = resolve_sid(session, &params.session_id);
            match session.revert_to_user_anchor(&sid, params.seq).await {
                Ok(()) => {
                    for msg in session.take_outgoing_for(&sid) {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    emit(
                        sink,
                        operation_error(
                            session,
                            &sid,
                            false,
                            &msg,
                            OperationKind::RevertToUserAnchor,
                            ErrorCode::Internal,
                        ),
                    );
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, msg)).unwrap(),
                    );
                }
            }
        }

        methods::AGENT_SET_PRIMARY => {
            #[derive(serde::Deserialize)]
            struct Params {
                agent_id: String,
                #[serde(default)]
                session_id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {}", e),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let sid = resolve_sid(session, &params.session_id);
            if session.service.is_trashed_async(&sid).await {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "session is in trash; restore it first".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            }
            match session.set_active_primary(&sid, &params.agent_id).await {
                Ok(()) => {
                    for msg in session.take_outgoing_for(&sid) {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    emit(
                        sink,
                        operation_error(
                            session,
                            &sid,
                            false,
                            &msg,
                            OperationKind::SetActivePrimary,
                            ErrorCode::InvalidRequest,
                        ),
                    );
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, msg)).unwrap(),
                    );
                }
            }
        }

        methods::AGENT_SET_MODEL => {
            #[derive(serde::Deserialize)]
            struct Params {
                model_id: String,
                #[serde(default)]
                session_id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {}", e),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let sid = resolve_sid(session, &params.session_id);
            if session.service.is_trashed_async(&sid).await {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "session is in trash; restore it first".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            }
            match session.set_session_model(&sid, &params.model_id).await {
                Ok(()) => {
                    for msg in session.take_outgoing_for(&sid) {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    emit(
                        sink,
                        operation_error(
                            session,
                            &sid,
                            false,
                            &msg,
                            OperationKind::SetModel,
                            ErrorCode::InvalidRequest,
                        ),
                    );
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, msg)).unwrap(),
                    );
                }
            }
        }

        methods::AGENT_SET_THINKING_TIER => {
            #[derive(serde::Deserialize)]
            struct Params {
                thinking_tier: String,
                #[serde(default)]
                session_id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {}", e),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let sid = resolve_sid(session, &params.session_id);
            if session.service.is_trashed_async(&sid).await {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "session is in trash; restore it first".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            }
            match session.set_thinking_tier(&sid, &params.thinking_tier).await {
                Ok(()) => {
                    for msg in session.take_outgoing_for(&sid) {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    emit(
                        sink,
                        operation_error(
                            session,
                            &sid,
                            false,
                            &msg,
                            OperationKind::SetThinkingTier,
                            ErrorCode::InvalidRequest,
                        ),
                    );
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, msg)).unwrap(),
                    );
                }
            }
        }

        methods::AGENT_SET_CONTEXT_MODE => {
            #[derive(serde::Deserialize)]
            struct Params {
                context_mode: String,
                #[serde(default)]
                session_id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {}", e),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let sid = resolve_sid(session, &params.session_id);
            if session.service.is_trashed_async(&sid).await {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        "session is in trash; restore it first".to_string(),
                    ))
                    .unwrap(),
                );
                return false;
            }
            match session.set_context_mode(&sid, &params.context_mode).await {
                Ok(()) => {
                    for msg in session.take_outgoing_for(&sid) {
                        emit(sink, msg);
                    }
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({}))).unwrap(),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    emit(
                        sink,
                        operation_error(
                            session,
                            &sid,
                            false,
                            &msg,
                            OperationKind::SetContextMode,
                            ErrorCode::InvalidRequest,
                        ),
                    );
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, msg)).unwrap(),
                    );
                }
            }
        }

        methods::BUFFER_USER_ANCHORS => {
            #[derive(serde::Deserialize)]
            struct Params {
                #[serde(default)]
                session_id: String,
                #[serde(default)]
                anchor_seq: Option<u64>,
                #[serde(default)]
                before: u32,
                #[serde(default)]
                after: u32,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {}", e),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let anchor_seq = match params.anchor_seq {
                None => None,
                Some(seq) => match i64::try_from(seq) {
                    Ok(seq) => Some(seq),
                    Err(_) => {
                        emit(
                            sink,
                            serde_json::to_value(err_response(
                                id,
                                -32602,
                                "Invalid params: anchor_seq".to_string(),
                            ))
                            .unwrap(),
                        );
                        return false;
                    }
                },
            };
            let sid = resolve_sid(session, &params.session_id);
            emit_user_anchors(
                session,
                sink,
                id,
                &sid,
                anchor_seq,
                params.before,
                params.after,
            );
        }

        methods::BUFFER_LOAD => {
            #[derive(serde::Deserialize)]
            struct Params {
                from_seq: crate::session::event::Seq,
                to_seq: crate::session::event::Seq,
                #[serde(default)]
                session_id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params.clone()) {
                Ok(p) => p,
                Err(e) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {}", e),
                        ))
                        .unwrap(),
                    );
                    return false;
                }
            };
            let sid = resolve_sid(session, &params.session_id);
            match session.materialize_range(&sid, params.from_seq, params.to_seq) {
                Ok(range) => {
                    for msg in session.take_outgoing_for(&sid) {
                        emit(sink, msg);
                    }
                    let (subagent_bindings, subagent_binding_states) =
                        session.subagent_bindings_and_states(&sid);
                    let result = crate::client_protocol::protocol::BufferLoadResult {
                        session_id: sid.clone(),
                        from_seq: params.from_seq,
                        to_seq: params.to_seq,
                        events: range.events,
                        subagent_bindings,
                        subagent_binding_states,
                    };
                    emit(
                        sink,
                        serde_json::to_value(ok_response(
                            id,
                            serde_json::to_value(result).unwrap_or_default(),
                        ))
                        .unwrap(),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    emit(
                        sink,
                        serde_json::to_value(err_response(id, -32000, msg)).unwrap(),
                    );
                }
            }
        }

        _ => {
            emit(
                sink,
                serde_json::to_value(err_response(
                    id,
                    -32601,
                    format!("Method not found: {}", rpc.method),
                ))
                .unwrap(),
            );
        }
    }
    // Load-bearing fall-through for arms that do not `return` explicitly
    // (e.g. AGENT_SUBSCRIBE, AGENT_CANCEL): `false` = keep the session loop
    // running. Not dead — removing it breaks those arms.
    false
}

/// Flush any pending outgoing frames from the session controller.
fn finalize_ready_turn(
    session: &mut SessionController,
    response_tx: &UnboundedSender<serde_json::Value>,
) {
    for msg in session.take_all_outgoing() {
        emit(response_tx, msg);
    }
}

/// Outstanding Ask: agent blocks on `reply_tx`; the connection loop must not.
struct PendingAsk {
    session_id: String,
    agent_name: String,
    tool: String,
    rule_id: String,
    /// Workspace that owns this ask: an `always` here never grants elsewhere.
    workspace_root: std::path::PathBuf,
    reply_tx: tokio::sync::oneshot::Sender<AskReply>,
}

/// Result of applying a grant against the pending-ask registry.
enum GrantApply {
    Resolved {
        session_id: String,
        tool: String,
        approved: bool,
        always: bool,
    },
    /// No matching Ask — caller must buffer as stray (do not silently drop).
    Unknown {
        request_id: String,
        tool: String,
        approved: bool,
        always: bool,
        free_text: Option<String>,
        selected: Vec<String>,
        answers: HashMap<String, AskAnswer>,
    },
}

fn apply_permission_grant(
    pending_asks: &mut HashMap<String, PendingAsk>,
    request_id: String,
    tool: String,
    approved: bool,
    always: bool,
    free_text: Option<String>,
    selected: Vec<String>,
    answers: HashMap<String, AskAnswer>,
) -> GrantApply {
    let Some(pending) = pending_asks.remove(&request_id) else {
        return GrantApply::Unknown {
            request_id,
            tool,
            approved,
            always,
            free_text,
            selected,
            answers,
        };
    };
    if approved && always {
        permission::grant_runtime(
            &pending.workspace_root,
            &pending.agent_name,
            &tool,
            &pending.rule_id,
            PermissionAction::Allow,
        );
    }
    let _ = pending.reply_tx.send(AskReply::from_grant(
        approved, always, free_text, selected, answers,
    ));
    GrantApply::Resolved {
        session_id: pending.session_id,
        tool,
        approved,
        always,
    }
}

/// Cancel / Stop: resolve outstanding Asks as Aborted (WP-186; not user Skip).
fn abort_all_pending_asks(pending_asks: &mut HashMap<String, PendingAsk>) -> Vec<(String, String)> {
    abort_pending_asks_matching(pending_asks, |_| true)
}

/// Scoped stop: only this session's ask aborts; sibling sessions keep theirs.
fn abort_pending_asks_for_session(
    pending_asks: &mut HashMap<String, PendingAsk>,
    session_id: &str,
) -> Vec<(String, String)> {
    abort_pending_asks_matching(pending_asks, |sid| sid == session_id)
}

/// Multi-session scope (one connection projecting several workspaces).
fn abort_pending_asks_for_sessions(
    pending_asks: &mut HashMap<String, PendingAsk>,
    session_ids: &[String],
) -> Vec<(String, String)> {
    abort_pending_asks_matching(pending_asks, |sid| {
        session_ids.iter().any(|target| target == sid)
    })
}

fn abort_pending_asks_matching(
    pending_asks: &mut HashMap<String, PendingAsk>,
    in_scope: impl Fn(&str) -> bool,
) -> Vec<(String, String)> {
    let ids: Vec<String> = pending_asks
        .iter()
        .filter(|(_, ask)| in_scope(&ask.session_id))
        .map(|(request_id, _)| request_id.clone())
        .collect();
    ids.into_iter()
        .filter_map(|request_id| pending_asks.remove(&request_id))
        .map(|pending| {
            let _ = pending
                .reply_tx
                .send(AskReply::from_outcome(AskOutcome::Aborted));
            (pending.session_id, pending.tool)
        })
        .collect()
}

/// Disconnect / Quit: drop connection-local oneshots without Deny/Skipped (WP-186).
fn retain_pending_on_disconnect(
    pending_asks: &mut HashMap<String, PendingAsk>,
) -> Vec<(String, String)> {
    pending_asks
        .drain()
        .map(|(_, pending)| {
            // Drop reply_tx without send → agent side treats as cancelled/parked
            // via oneshot closed; bridge maps closed/cancel to Aborted, not Deny.
            drop(pending.reply_tx);
            (pending.session_id, pending.tool)
        })
        .collect()
}

/// B: the reply_tx is connection-local, so after a disconnect nobody can answer
/// these asks. Clear their sidecar rows; otherwise the next snapshot rebuilds a
/// card that has no live turn behind it.
async fn retain_and_clear_pending(
    session: &SessionController,
    pending_asks: &mut HashMap<String, PendingAsk>,
) -> Vec<(String, String)> {
    let listed = retain_pending_on_disconnect(pending_asks);
    let mut cleared: Vec<String> = Vec::new();
    for (session_id, _) in &listed {
        if !cleared.contains(session_id) {
            session.service.clear_pending_permissions(session_id).await;
            cleared.push(session_id.clone());
        }
    }
    listed
}

fn emit_permission_resolved(
    session: &mut SessionController,
    response_tx: &UnboundedSender<serde_json::Value>,
    session_id: &str,
    tool: &str,
    approved: bool,
    always: bool,
) {
    let project = session.project.clone();
    let binding = session.session_binding(session_id);
    if let Some(proj) = session.projection_mut(session_id) {
        proj.on_event(
            crate::client_protocol::observer::InternalEvent::PermissionResolved {
                tool: tool.to_string(),
                approved,
                always,
            },
            &project,
            &binding,
        );
        for msg in proj.take_outgoing() {
            emit(response_tx, msg);
        }
    }
}

fn take_stray_grant_for(
    session: &mut SessionController,
    request_id: &str,
) -> Option<SessionRequest> {
    session
        .stray_grants
        .iter()
        .position(|r| {
            matches!(
                r,
                SessionRequest::PermissionGrant { request_id: rid, .. } if rid == request_id
            )
        })
        .map(|i| session.stray_grants.remove(i).unwrap())
}

/// Represents a request to the session loop - either a JSON-RPC call or a transport action.
#[derive(Debug)]
pub enum SessionRequest {
    JsonRpc(JsonRpcRequestEnvelope),
    PermissionGrant {
        request_id: String,
        tool: String,
        approved: bool,
        always: bool,
        free_text: Option<String>,
        selected: Vec<String>,
        answers: HashMap<String, AskAnswer>,
    },
    SubscribeSession {
        session_id: String,
    },
    UnsubscribeSession {
        session_id: String,
    },
    /// `Some(session_id)` stops only that session's turn and asks;
    /// `None` stops every session this connection projects.
    Cancel {
        session_id: Option<String>,
    },
    Quit,
}

pub async fn run_session_loop(
    session: &mut SessionController,
    mut request_rx: tokio::sync::mpsc::UnboundedReceiver<SessionRequest>,
    response_tx: UnboundedSender<serde_json::Value>,
    perm_tx: UnboundedSender<PendingPermission>,
    mut perm_rx: tokio::sync::mpsc::UnboundedReceiver<PendingPermission>,
    terminal_hub: std::sync::Arc<crate::terminal::TerminalHub>,
) {
    // Ask registry: agent waits on oneshot; outer loop keeps handling JsonRpc
    // for every session (including the asking one). No nested select that
    // parks other sessions' RPCs into deferred.
    let mut pending_asks: HashMap<String, PendingAsk> = HashMap::new();
    // This connection is now the UI owner for sessions it already projects.
    // A turn that survived a previous socket keeps its bridge; rebinding here
    // lets its next Ask reach this connection instead of a dead sender.
    session.bind_all_permission_routes(&perm_tx);

    loop {
        finalize_ready_turn(session, &response_tx);

        // A timed-out/stale Ask closes its oneshot receiver without a reply.
        // Drop the card and durable row before the next select wait; the tool's
        // no-answer result will wake this loop through the turn stream.
        let closed_asks: Vec<(String, String, String)> = pending_asks
            .iter()
            .filter(|(_, ask)| ask.reply_tx.is_closed())
            .map(|(request_id, ask)| (ask.session_id.clone(), request_id.clone(), ask.tool.clone()))
            .collect();
        for (sid, request_id, tool) in closed_asks {
            pending_asks.remove(&request_id);
            session
                .service
                .remove_pending_permission(&sid, &request_id)
                .await;
            emit_permission_resolved(session, &response_tx, &sid, &tool, false, false);
        }

        tokio::select! {
            // Merged broadcast events from all subscribed sessions.
            Some((sid, envelope)) = session.merged_rx.recv() => {
                let project = session.project.clone();
                let binding = session.session_binding(&sid);
                if let Some(proj) = session.projection_mut(&sid) {
                    proj.on_internal(envelope, &project, &binding);
                    for msg in proj.take_outgoing() {
                        emit(&response_tx, msg);
                    }
                }
            }

            Some(perm) = perm_rx.recv() => {
                // Link transcript call_id when the FunctionCall is already logged.
                let linked_call_id = session.service.latest_unanswered_call_id_for_tool(&perm.session_id, &perm.tool);
                // B: register only while the owning turn is live. A process
                // restart or a turn that already ended must not show a card:
                // nobody is waiting on the oneshot any more.
                let registered = session
                    .service
                    .upsert_pending_permission(
                        crate::session::pending::PendingPermissionRecord {
                        session_id: perm.session_id.clone(),
                        turn_id: perm.turn_id.clone(),
                        request_id: perm.request_id.clone(),
                        tool: perm.tool.clone(),
                        rule_id: perm.rule_id.clone(),
                        summary: perm.summary.clone(),
                        kind: perm.kind,
                        free_text: perm.free_text,
                        options: perm.options.clone(),
                        multi_select: perm.multi_select,
                        questions: perm.questions.clone(),
                        call_id: linked_call_id,
                    },
                )
                .await;
                if !registered {
                    tracing::warn!(
                        session_id = %perm.session_id,
                        request_id = %perm.request_id,
                        turn_id = %perm.turn_id,
                        "ask arrived after its turn ended; replying Aborted"
                    );
                    // A grant that raced ahead of a dead ask is dead too.
                    let _ = take_stray_grant_for(session, &perm.request_id);
                    let _ = perm.reply_tx.send(AskReply::from_outcome(AskOutcome::Aborted));
                    continue;
                }

                let sid = perm.session_id.clone();
                let project = session.project.clone();
                let binding = session.session_binding(&sid);
                if let Some(proj) = session.projection_mut(&sid) {
                    proj.on_event(
                        crate::client_protocol::observer::InternalEvent::PermissionAsk {
                            session_id: perm.session_id.clone(),
                            turn_id: perm.turn_id.clone(),
                            request_id: perm.request_id.clone(),
                            tool: perm.tool.clone(),
                            rule_id: perm.rule_id.clone(),
                            summary: perm.summary.clone(),
                            kind: perm.kind,
                            free_text: perm.free_text,
                            options: perm.options.clone(),
                            multi_select: perm.multi_select,
                            questions: perm.questions.clone(),
                        },
                        &project,
                        &binding,
                    );
                    for msg in proj.take_outgoing() {
                        emit(&response_tx, msg);
                    }
                }

                // Race: grant may have arrived before this Ask was registered.
                let buffered_grant = take_stray_grant_for(session, &perm.request_id);
                if let Some(SessionRequest::PermissionGrant {
                    request_id,
                    tool,
                    approved,
                    always,
                    free_text,
                    selected,
                    answers,
                }) = buffered_grant
                {
                    tracing::debug!(
                        request_id = %request_id,
                        tool = %tool,
                        approved,
                        always,
                        "grant_permission consumed from stray buffer"
                    );
                    if approved && always {
                        permission::grant_runtime(
                            session.runtime.workspace_root(),
                            &perm.agent_name,
                            &tool,
                            &perm.rule_id,
                            PermissionAction::Allow,
                        );
                    }
                    let _ = perm.reply_tx.send(AskReply::from_grant(
                        approved,
                        always,
                        free_text,
                        selected,
                        answers,
                    ));
                    session
                        .service
                        .remove_pending_permission(&sid, &request_id)
                        .await;
                    emit_permission_resolved(
                        session,
                        &response_tx,
                        &sid,
                        &tool,
                        approved,
                        always,
                    );
                } else {
                    pending_asks.insert(
                        perm.request_id.clone(),
                        PendingAsk {
                            session_id: sid,
                            agent_name: perm.agent_name,
                            tool: perm.tool,
                            rule_id: perm.rule_id,
                            workspace_root: session.runtime.workspace_root().to_path_buf(),
                            reply_tx: perm.reply_tx,
                        },
                    );
                }
            }

            req = request_rx.recv() => {
                match req {
                    Some(SessionRequest::Quit) => {
                        // B: quit ends this connection's asks; no fake Deny.
                        let _ = retain_and_clear_pending(session, &mut pending_asks).await;
                        let sids: Vec<String> = session.projections.keys().cloned().collect();
                        for sid in &sids {
                            let _ = session.service.cancel_turn_async(sid, crate::types::StopOrigin::User).await;
                        }
                        break;
                    }
                    Some(SessionRequest::Cancel { session_id }) => {
                        let targets: Vec<String> = match &session_id {
                            Some(sid) if session.projections.contains_key(sid) => vec![sid.clone()],
                            Some(sid) => {
                                tracing::warn!(
                                    session_id = %sid,
                                    "cancel for a session this connection does not project; ignored"
                                );
                                Vec::new()
                            }
                            None => session.projections.keys().cloned().collect(),
                        };
                        // Scoped stop: only the target's asks + turn. Unscoped
                        // stop keeps the old whole-connection behaviour.
                        let aborted = match &session_id {
                            Some(_) => abort_pending_asks_for_sessions(&mut pending_asks, &targets),
                            None => abort_all_pending_asks(&mut pending_asks),
                        };
                        // WP-186: user Stop → Aborted + clear durable pending.
                        for (sid, tool) in aborted {
                            session.service.clear_pending_permissions(&sid).await;
                            emit_permission_resolved(
                                session, &response_tx, &sid, &tool, false, false,
                            );
                        }
                        for sid in &targets {
                            let _ = session.service.stop_turn_async(sid, crate::types::StopOrigin::User).await;
                        }
                        for msg in session.take_all_outgoing() {
                            emit(&response_tx, msg);
                        }
                    }
                    Some(SessionRequest::JsonRpc(rpc)) => {
                        // Human interactive RPC stays live during Ask (any session).
                        if handle_jsonrpc(session, &response_tx, &perm_tx, &rpc, &terminal_hub)
                            .await
                        {
                            // B: connection tearing down — its asks are dead.
                            let _ = retain_and_clear_pending(session, &mut pending_asks).await;
                            break;
                        }
                    }
                    Some(SessionRequest::PermissionGrant {
                        request_id,
                        tool,
                        approved,
                        always,
                        free_text,
                        selected,
                        answers,
                    }) => {
                        let request_id_for_sidecar = request_id.clone();
                        match apply_permission_grant(
                            &mut pending_asks,
                            request_id,
                            tool,
                            approved,
                            always,
                            free_text,
                            selected,
                            answers,
                        ) {
                            GrantApply::Resolved {
                                session_id,
                                tool,
                                approved,
                                always,
                            } => {
                                tracing::info!(
                                    session_id = %session_id,
                                    tool = %tool,
                                    approved,
                                    always,
                                    "grant_permission received"
                                );
                                session
                                    .service
                                    .remove_pending_permission(&session_id, &request_id_for_sidecar)
                                    .await;
                                emit_permission_resolved(
                                    session,
                                    &response_tx,
                                    &session_id,
                                    &tool,
                                    approved,
                                    always,
                                );
                            }
                            GrantApply::Unknown {
                                request_id,
                                tool,
                                approved,
                                always,
                                free_text,
                                selected,
                                answers,
                            } => {
                                // B: a request owned by a dead turn can never be
                                // answered. Drop the stale row and resolve the
                                // card; otherwise the next snapshot re-adds it.
                                if let Some(stale_sid) = session.service.clear_pending_permission_if_turn_dead(&request_id).await
                                {
                                    tracing::warn!(
                                        request_id = %request_id,
                                        session_id = %stale_sid,
                                        "grant_permission for a dead turn; cleared stale pending ask"
                                    );
                                    emit_permission_resolved(
                                        session,
                                        &response_tx,
                                        &stale_sid,
                                        &tool,
                                        approved,
                                        always,
                                    );
                                } else {
                                    // Mismatch / early grant / another connection:
                                    // keep in stray, never drop.
                                    tracing::warn!(
                                        request_id = %request_id,
                                        "grant_permission with no matching pending ask; buffering as stray"
                                    );
                                    session.stray_grants.push_back(SessionRequest::PermissionGrant {
                                        request_id,
                                        tool,
                                        approved,
                                        always,
                                        free_text,
                                        selected,
                                        answers,
                                    });
                                }
                            }
                        }
                    }
                    Some(SessionRequest::SubscribeSession { session_id }) => {
                        session.subscribe(&session_id).await;
                        session.bind_permission_route(&session_id, &perm_tx);
                        for msg in session.take_outgoing_for(&session_id) {
                            emit(&response_tx, msg);
                        }
                    }
                    Some(SessionRequest::UnsubscribeSession { session_id }) => {
                        session.unsubscribe(&session_id);
                        session.unbind_permission_route(&session_id);
                    }
                    None => {
                        // B: WS gone — its asks can no longer be answered.
                        let _ = retain_and_clear_pending(session, &mut pending_asks).await;
                        break;
                    }
                }
            }
        }

        // Process deferred requests from all projections (legacy queue; Ask
        // no longer parks RPCs here).
        let sids: Vec<String> = session.projections.keys().cloned().collect();
        for sid in sids {
            let deferred: Vec<SessionRequest> = {
                if let Some(proj) = session.projection_mut(&sid) {
                    proj.deferred.drain(..).collect()
                } else {
                    continue;
                }
            };
            for req in deferred {
                match req {
                    SessionRequest::Quit => {
                        let _ = retain_and_clear_pending(session, &mut pending_asks).await;
                        let _ = session
                            .service
                            .cancel_turn_async(&sid, crate::types::StopOrigin::User)
                            .await;
                        return;
                    }
                    SessionRequest::Cancel { session_id: target } => {
                        // Scoped cancel: a cancel that names a sibling session must
                        // not abort this projection's Ask or stop this turn.
                        if target.as_deref().is_some_and(|t| t != sid) {
                            tracing::warn!(
                                session_id = %sid,
                                target = ?target,
                                "deferred cancel names another session; ignored here"
                            );
                            continue;
                        }
                        for (rej_sid, tool) in abort_pending_asks_for_session(&mut pending_asks, &sid) {
                            session.service.clear_pending_permissions(&rej_sid).await;
                            emit_permission_resolved(
                                session,
                                &response_tx,
                                &rej_sid,
                                &tool,
                                false,
                                false,
                            );
                        }
                        let _ = session
                            .service
                            .stop_turn_async(&sid, crate::types::StopOrigin::User)
                            .await;
                        if let Some(proj) = session.projection_mut(&sid) {
                            for msg in proj.take_outgoing() {
                                emit(&response_tx, msg);
                            }
                        }
                    }
                    SessionRequest::JsonRpc(rpc) => {
                        if handle_jsonrpc(session, &response_tx, &perm_tx, &rpc, &terminal_hub)
                            .await
                        {
                            let _ = retain_and_clear_pending(session, &mut pending_asks).await;
                            return;
                        }
                    }
                    stale @ SessionRequest::PermissionGrant { .. } => {
                        session.stray_grants.push_back(stale);
                    }
                    SessionRequest::SubscribeSession { session_id } => {
                        session.subscribe(&session_id).await;
                        session.bind_permission_route(&session_id, &perm_tx);
                        if let Some(proj) = session.projection_mut(&session_id) {
                            for msg in proj.take_outgoing() {
                                emit(&response_tx, msg);
                            }
                        }
                    }
                    SessionRequest::UnsubscribeSession { session_id } => {
                        session.unsubscribe(&session_id);
                        session.unbind_permission_route(&session_id);
                    }
                }
            }
        }

        // Process controller-level deferred requests (no projection).
        let dummy_deferred: Vec<SessionRequest> = session._dummy_deferred.drain(..).collect();
        for req in dummy_deferred {
            match req {
                SessionRequest::Quit => {
                    let _ = retain_and_clear_pending(session, &mut pending_asks).await;
                    break;
                }
                SessionRequest::Cancel { .. } => {
                    for (sid, tool) in abort_all_pending_asks(&mut pending_asks) {
                        session.service.clear_pending_permissions(&sid).await;
                        emit_permission_resolved(session, &response_tx, &sid, &tool, false, false);
                    }
                }
                SessionRequest::JsonRpc(rpc) => {
                    if handle_jsonrpc(session, &response_tx, &perm_tx, &rpc, &terminal_hub).await {
                        let _ = retain_and_clear_pending(session, &mut pending_asks).await;
                        return;
                    }
                }
                stale @ SessionRequest::PermissionGrant { .. } => {
                    session.stray_grants.push_back(stale);
                }
                SessionRequest::SubscribeSession { session_id } => {
                    session.subscribe(&session_id).await;
                    session.bind_permission_route(&session_id, &perm_tx);
                    for msg in session.take_outgoing_for(&session_id) {
                        emit(&response_tx, msg);
                    }
                }
                SessionRequest::UnsubscribeSession { session_id } => {
                    session.unsubscribe(&session_id);
                    session.unbind_permission_route(&session_id);
                }
            }
        }

        finalize_ready_turn(session, &response_tx);
    }
}

/// In-process connection to `run_session_loop` (CLI / tests).
pub struct ConnectionHandle {
    pub request_tx: mpsc::UnboundedSender<SessionRequest>,
    response_rx: mpsc::UnboundedReceiver<serde_json::Value>,
    loop_handle: JoinHandle<()>,
}

impl ConnectionHandle {
    pub fn spawn(session: SessionController) -> Self {
        let (request_tx, request_rx) = mpsc::unbounded_channel();
        let (response_tx, response_rx) = mpsc::unbounded_channel();
        let (perm_tx, perm_rx) = mpsc::unbounded_channel();
        let loop_handle = tokio::spawn(async move {
            let mut session = session;
            run_session_loop(
                &mut session,
                request_rx,
                response_tx,
                perm_tx,
                perm_rx,
                std::sync::Arc::new(crate::terminal::TerminalHub::new()),
            )
            .await;
        });
        Self {
            request_tx,
            response_rx,
            loop_handle,
        }
    }

    pub async fn next_envelope(&mut self) -> Option<serde_json::Value> {
        self.response_rx.recv().await
    }

    pub fn abort(self) {
        self.loop_handle.abort();
    }
}

#[cfg(test)]
mod compact_error_tests {
    use super::compact_error_response;
    use crate::types::LitecodeError;

    fn wire(e: LitecodeError) -> serde_json::Value {
        serde_json::to_value(compact_error_response(serde_json::json!(7), &e)).unwrap()
    }

    #[test]
    fn structured_compaction_subtypes_keep_distinct_sync_wire_codes() {
        let cases = [
            (
                crate::types::CompactionFailureKind::SummaryFinish,
                "compaction_summary_finish",
            ),
            (
                crate::types::CompactionFailureKind::Quality,
                "compaction_quality",
            ),
            (
                crate::types::CompactionFailureKind::Transport,
                "compaction_transport",
            ),
        ];
        for (kind, expected) in cases {
            let v = wire(LitecodeError::CompactionFailure {
                kind,
                detail: "provider detail stays in logs".into(),
            });
            assert_eq!(v["error"]["data"]["code"], expected);
            assert_eq!(v["error"]["data"]["retryable"], false);
        }
        for legacy in [LitecodeError::NothingToCompact, LitecodeError::Canceled] {
            let v = wire(legacy);
            assert_eq!(v["error"]["code"], -32000);
            assert!(
                v["error"].get("data").is_none(),
                "legacy NothingToCompact/Canceled keep the plain body"
            );
        }
    }

    /// WP-024 G4 (wire half): session/compact while a turn runs.
    #[test]
    fn g4_compact_while_running_is_agent_already_running_retryable() {
        let v = wire(LitecodeError::AgentAlreadyRunning);
        assert_eq!(v["error"]["code"], -32000);
        assert_eq!(v["error"]["data"]["code"], "agent_already_running");
        assert_eq!(v["error"]["data"]["retryable"], true);
        assert_eq!(v["error"]["data"]["message"], v["error"]["message"]);
    }
}

#[cfg(test)]
mod pending_ask_tests {
    use super::{
        GrantApply, PendingAsk, abort_all_pending_asks, abort_pending_asks_for_session,
        apply_permission_grant, retain_pending_on_disconnect,
    };
    use crate::permission::{AskOutcome, AskReply};
    use std::collections::HashMap;
    use tokio::sync::oneshot;

    fn insert_ask(
        map: &mut HashMap<String, PendingAsk>,
        request_id: &str,
        session_id: &str,
    ) -> oneshot::Receiver<AskReply> {
        let (reply_tx, reply_rx) = oneshot::channel();
        map.insert(
            request_id.to_string(),
            PendingAsk {
                session_id: session_id.to_string(),
                agent_name: "default".into(),
                tool: "bash".into(),
                rule_id: "rule".into(),
                workspace_root: std::path::PathBuf::from("."),
                reply_tx,
            },
        );
        reply_rx
    }

    #[test]
    fn matching_accept_resolves_allow() {
        let mut pending = HashMap::new();
        let rx = insert_ask(&mut pending, "req-1", "sess-a");
        match apply_permission_grant(
            &mut pending,
            "req-1".into(),
            "bash".into(),
            true,
            false,
            None,
            Vec::new(),
            HashMap::new(),
        ) {
            GrantApply::Resolved {
                session_id,
                approved,
                always,
                ..
            } => {
                assert_eq!(session_id, "sess-a");
                assert!(approved);
                assert!(!always);
            }
            GrantApply::Unknown { .. } => panic!("expected resolved"),
        }
        let reply = rx.blocking_recv().unwrap();
        assert_eq!(reply.outcome, AskOutcome::Allow { always: false });
        assert!(pending.is_empty());
    }

    #[test]
    fn matching_reject_resolves_deny() {
        let mut pending = HashMap::new();
        let rx = insert_ask(&mut pending, "req-2", "sess-a");
        match apply_permission_grant(
            &mut pending,
            "req-2".into(),
            "bash".into(),
            false,
            false,
            None,
            Vec::new(),
            HashMap::new(),
        ) {
            GrantApply::Resolved { approved, .. } => assert!(!approved),
            GrantApply::Unknown { .. } => panic!("expected resolved"),
        }
        let reply = rx.blocking_recv().unwrap();
        assert_eq!(reply.outcome, AskOutcome::Deny);
    }

    #[test]
    fn abort_all_pending_is_aborted_not_deny() {
        let mut pending = HashMap::new();
        let rx_a = insert_ask(&mut pending, "a", "sess-a");
        let rx_b = insert_ask(&mut pending, "b", "sess-b");
        let rejected = abort_all_pending_asks(&mut pending);
        assert_eq!(rejected.len(), 2);
        assert!(pending.is_empty());
        assert_eq!(rx_a.blocking_recv().unwrap().outcome, AskOutcome::Aborted);
        assert_eq!(rx_b.blocking_recv().unwrap().outcome, AskOutcome::Aborted);
    }

    #[test]
    fn cancel_for_one_session_leaves_sibling_ask_pending() {
        let mut pending = HashMap::new();
        let rx_s1 = insert_ask(&mut pending, "req-s1", "s1");
        let mut rx_s2 = insert_ask(&mut pending, "req-s2", "s2");
        let aborted = abort_pending_asks_for_session(&mut pending, "s1");
        assert_eq!(aborted, vec![("s1".to_string(), "bash".to_string())]);
        assert_eq!(rx_s1.blocking_recv().unwrap().outcome, AskOutcome::Aborted);
        // s2 keeps its card and its waiting oneshot.
        assert!(pending.contains_key("req-s2"));
        assert!(rx_s2.try_recv().is_err());
    }

    #[test]
    fn retain_pending_on_disconnect_does_not_deny() {
        let mut pending = HashMap::new();
        let rx_a = insert_ask(&mut pending, "a", "sess-a");
        let listed = retain_pending_on_disconnect(&mut pending);
        assert_eq!(listed.len(), 1);
        assert!(pending.is_empty());
        // oneshot closed without Deny — recv errors / is cancelled.
        assert!(rx_a.blocking_recv().is_err());
    }

    #[test]
    fn concurrent_asks_resolve_independently() {
        let mut pending = HashMap::new();
        let mut rx_a = insert_ask(&mut pending, "a", "sess-a");
        let rx_b = insert_ask(&mut pending, "b", "sess-b");
        apply_permission_grant(
            &mut pending,
            "b".into(),
            "bash".into(),
            true,
            false,
            None,
            Vec::new(),
            HashMap::new(),
        );
        assert_eq!(pending.len(), 1);
        assert!(pending.contains_key("a"));
        assert_eq!(
            rx_b.blocking_recv().unwrap().outcome,
            AskOutcome::Allow { always: false }
        );
        assert!(rx_a.try_recv().is_err());
        apply_permission_grant(
            &mut pending,
            "a".into(),
            "bash".into(),
            false,
            false,
            None,
            Vec::new(),
            HashMap::new(),
        );
        assert_eq!(rx_a.blocking_recv().unwrap().outcome, AskOutcome::Deny);
        assert!(pending.is_empty());
    }
}

#[cfg(test)]
mod ask_loop_tests {
    use super::{PendingAsk, SessionRequest, run_session_loop};
    use crate::client_protocol::controller::SessionController;
    use crate::client_protocol::permission_bridge::PendingPermission;
    use crate::client_protocol::protocol::JsonRpcRequestEnvelope;
    use crate::config::TurnGuard;
    use crate::config::resolved::{WorkspaceState, resolve_without_catalog};
    use crate::config::schema::{AgentProfile, AgentRole, GlobalSettings};
    use crate::ide_base::IdeBaseHandle;
    use crate::permission::{AskKind, AskOutcome, AskReply};
    use crate::runtime::RuntimeHandle;
    use crate::session::SessionManager;
    use crate::workspace::WorkspaceService;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU64;
    use std::time::Duration;
    use tokio::sync::{mpsc, oneshot};
    use tokio_util::sync::CancellationToken;

    fn test_runtime(root: &std::path::Path) -> (RuntimeHandle, Arc<SessionManager>) {
        let mut global = GlobalSettings::default();
        global.agents.insert(
            "default".into(),
            AgentProfile {
                role: AgentRole::Primary,
                model_ref: "default".into(),
                ..Default::default()
            },
        );
        let workspace_state = WorkspaceState::new(root);
        let resolved = resolve_without_catalog(global, workspace_state.clone());
        let workspace = WorkspaceService::new(root.to_path_buf()).unwrap();
        let path_index = Arc::new(crate::workspace::PathIndex::new());
        let hub = Arc::new(crate::terminal::TerminalHub::new());
        let ide = IdeBaseHandle::new(workspace, path_index, Arc::clone(&hub));
        let runtime = RuntimeHandle::new(
            resolved,
            "default".into(),
            workspace_state,
            ide,
            Arc::new(AtomicU64::new(0)),
            root.join("global.db"),
        );
        let sessions = Arc::new(SessionManager::new_for_test(
            Arc::new(TurnGuard::new()),
            root.join("sessions.db").to_string_lossy().to_string(),
        ));
        (runtime, sessions)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unknown_grant_is_buffered_as_stray_then_consumed() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, sessions) = test_runtime(dir.path());
        let session_id = sessions
            .open_session("/proj", "default", None)
            .await
            .unwrap();
        sessions
            .begin_turn(
                &session_id,
                "turn-1".into(),
                CancellationToken::new(),
                5,
                "default",
                "/proj",
            )
            .unwrap();
        let turns = Arc::clone(&sessions);
        let mut controller = SessionController::with_turn_guard(runtime, None, sessions).unwrap();

        let (request_tx, request_rx) = mpsc::unbounded_channel();
        let (response_tx, _response_rx) = mpsc::unbounded_channel();
        let (perm_tx, perm_rx) = mpsc::unbounded_channel();
        let perm_tx_loop = perm_tx.clone();
        let hub = Arc::new(crate::terminal::TerminalHub::new());

        let loop_handle = tokio::spawn(async move {
            run_session_loop(
                &mut controller,
                request_rx,
                response_tx,
                perm_tx_loop,
                perm_rx,
                hub,
            )
            .await;
        });

        // Early grant before Ask registration.
        request_tx
            .send(SessionRequest::PermissionGrant {
                request_id: "req-early".into(),
                tool: "bash".into(),
                approved: true,
                always: false,
                free_text: None,
                selected: Vec::new(),
                answers: HashMap::new(),
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let (reply_tx, reply_rx) = oneshot::channel::<AskReply>();
        perm_tx
            .send(PendingPermission {
                session_id: session_id.clone(),
                agent_name: "default".into(),
                turn_id: "turn-1".into(),
                request_id: "req-early".into(),
                tool: "bash".into(),
                rule_id: "rule".into(),
                summary: "run".into(),
                kind: AskKind::Permission,
                free_text: false,
                options: Vec::new(),
                multi_select: false,
                questions: Vec::new(),
                reply_tx,
            })
            .unwrap();

        let reply = tokio::time::timeout(Duration::from_secs(2), reply_rx)
            .await
            .expect("stray grant should resolve Ask")
            .expect("oneshot open");
        assert_eq!(reply.outcome, AskOutcome::Allow { always: false });
        let _ = turns.finish_turn(&session_id, "turn-1");

        let _ = request_tx.send(SessionRequest::Quit);
        let _ = tokio::time::timeout(Duration::from_secs(2), loop_handle).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deferred_scoped_cancel_never_kills_a_sibling_ask() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, sessions) = test_runtime(dir.path());
        let s1 = sessions.open_session("/proj", "default", None).await.unwrap();
        let s2 = sessions.open_session("/proj", "default", None).await.unwrap();
        sessions
            .begin_turn(
                &s2,
                "turn-2".into(),
                CancellationToken::new(),
                5,
                "default",
                "/proj",
            )
            .unwrap();
        let mut controller = SessionController::with_turn_guard(runtime, None, sessions).unwrap();
        controller.subscribe(&s1).await;
        controller.subscribe(&s2).await;
        // A Cancel for s1 parked in s2's deferred queue used to abort s2.
        controller
            .projection_mut(&s2)
            .expect("s2 projection")
            .deferred_mut()
            .push_back(SessionRequest::Cancel {
                session_id: Some(s1.clone()),
            });

        let (request_tx, request_rx) = mpsc::unbounded_channel();
        let (response_tx, _response_rx) = mpsc::unbounded_channel();
        let (perm_tx, perm_rx) = mpsc::unbounded_channel();
        let perm_tx_loop = perm_tx.clone();
        let hub = Arc::new(crate::terminal::TerminalHub::new());

        // Queue the ask before the loop starts so iteration 1 registers it and
        // then drains the deferred cancel in the same pass.
        let (reply_tx, mut reply_rx) = oneshot::channel::<AskReply>();
        perm_tx
            .send(PendingPermission {
                session_id: s2.clone(),
                agent_name: "default".into(),
                turn_id: "turn-2".into(),
                request_id: "req-s2".into(),
                tool: "bash".into(),
                rule_id: "rule".into(),
                summary: "run".into(),
                kind: AskKind::Permission,
                free_text: false,
                options: Vec::new(),
                multi_select: false,
                questions: Vec::new(),
                reply_tx,
            })
            .unwrap();

        let loop_handle = tokio::spawn(async move {
            run_session_loop(
                &mut controller,
                request_rx,
                response_tx,
                perm_tx_loop,
                perm_rx,
                hub,
            )
            .await;
        });

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            reply_rx.try_recv().is_err(),
            "scoped cancel for s1 must not abort s2's ask"
        );

        request_tx
            .send(SessionRequest::PermissionGrant {
                request_id: "req-s2".into(),
                tool: "bash".into(),
                approved: true,
                always: false,
                free_text: None,
                selected: Vec::new(),
                answers: HashMap::new(),
            })
            .unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(2), &mut reply_rx)
            .await
            .expect("s2 ask must survive a sibling's cancel")
            .expect("oneshot open");
        assert_eq!(reply.outcome, AskOutcome::Allow { always: false });

        let _ = request_tx.send(SessionRequest::Quit);
        let _ = tokio::time::timeout(Duration::from_secs(2), loop_handle).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ask_after_its_turn_ended_is_rejected_without_a_card() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, sessions) = test_runtime(dir.path());
        let session_id = sessions
            .open_session("/proj", "default", None)
            .await
            .unwrap();
        let mut controller = SessionController::with_turn_guard(runtime, None, sessions).unwrap();

        let (request_tx, request_rx) = mpsc::unbounded_channel();
        let (response_tx, _response_rx) = mpsc::unbounded_channel();
        let (perm_tx, perm_rx) = mpsc::unbounded_channel();
        let perm_tx_loop = perm_tx.clone();
        let hub = Arc::new(crate::terminal::TerminalHub::new());
        let loop_handle = tokio::spawn(async move {
            run_session_loop(
                &mut controller,
                request_rx,
                response_tx,
                perm_tx_loop,
                perm_rx,
                hub,
            )
            .await;
        });

        let (reply_tx, reply_rx) = oneshot::channel::<AskReply>();
        perm_tx
            .send(PendingPermission {
                session_id,
                agent_name: "default".into(),
                turn_id: "dead-turn".into(),
                request_id: "req-late".into(),
                tool: "ask_user".into(),
                rule_id: "ask_user".into(),
                summary: "which one?".into(),
                kind: AskKind::AskUser,
                free_text: false,
                options: Vec::new(),
                multi_select: false,
                questions: Vec::new(),
                reply_tx,
            })
            .unwrap();

        let reply = tokio::time::timeout(Duration::from_secs(2), reply_rx)
            .await
            .expect("late ask should be answered immediately")
            .expect("oneshot open");
        assert_eq!(reply.outcome, AskOutcome::Aborted);

        let _ = request_tx.send(SessionRequest::Quit);
        let _ = tokio::time::timeout(Duration::from_secs(2), loop_handle).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn running_turn_ask_reaches_a_reconnected_loop() {
        use crate::client_protocol::protocol::methods;
        use crate::permission::AskPrompt;

        let dir = tempfile::tempdir().unwrap();
        let (runtime, sessions) = test_runtime(dir.path());
        let session_id = sessions
            .open_session("/proj", "default", None)
            .await
            .unwrap();
        sessions
            .begin_turn(
                &session_id,
                "turn-running".into(),
                CancellationToken::new(),
                5,
                "default",
                "/proj",
            )
            .unwrap();

        // Connection A created the running turn's bridge, then disappeared.
        let controller_a =
            SessionController::with_turn_guard(runtime.clone(), None, Arc::clone(&sessions))
                .unwrap();
        let (perm_tx_a, perm_rx_a) = mpsc::unbounded_channel();
        let old_sink = controller_a.permission_sink_for(&session_id, &perm_tx_a, "turn-running");
        drop(perm_rx_a);

        // Connection B reconnects and subscribes. Its loop must rebind the
        // session route; the old bridge must follow it for the next Ask.
        let mut controller_b =
            SessionController::with_turn_guard(runtime, None, Arc::clone(&sessions)).unwrap();
        let (request_tx_b, request_rx_b) = mpsc::unbounded_channel();
        let (response_tx_b, mut response_rx_b) = mpsc::unbounded_channel();
        let (perm_tx_b, perm_rx_b) = mpsc::unbounded_channel();
        let hub = Arc::new(crate::terminal::TerminalHub::new());
        let loop_b = tokio::spawn(async move {
            run_session_loop(
                &mut controller_b,
                request_rx_b,
                response_tx_b,
                perm_tx_b,
                perm_rx_b,
                hub,
            )
            .await;
        });

        request_tx_b
            .send(SessionRequest::JsonRpc(JsonRpcRequestEnvelope {
                jsonrpc: "2.0".into(),
                id: serde_json::json!(1),
                method: methods::SESSION_SUBSCRIBE.into(),
                workspace_id: None,
                params: serde_json::json!({"session_id": session_id}),
            }))
            .unwrap();
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(2), response_rx_b.recv())
                .await
                .expect("subscribe response timeout")
                .expect("loop closed before subscribe reply");
            if frame.get("id") == Some(&serde_json::json!(1)) {
                break;
            }
        }

        let ask = tokio::task::spawn_blocking(move || {
            old_sink.ask(
                &AskPrompt::approval("plan", "default", "Continue after reconnect"),
                &CancellationToken::new(),
            )
        });

        let pending = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let pending = sessions.pending_permissions_snapshot(&session_id);
                if !pending.is_empty() {
                    break pending;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("running turn's ask never reached the reconnected loop");

        request_tx_b
            .send(SessionRequest::PermissionGrant {
                request_id: pending[0].request_id.clone(),
                tool: "plan".into(),
                approved: true,
                always: false,
                free_text: None,
                selected: Vec::new(),
                answers: HashMap::new(),
            })
            .unwrap();

        let reply = tokio::time::timeout(Duration::from_secs(2), ask)
            .await
            .expect("ask should unblock")
            .expect("join");
        assert_eq!(reply.outcome, AskOutcome::Allow { always: false });

        let _ = sessions.finish_turn(&session_id, "turn-running");
        let _ = request_tx_b.send(SessionRequest::Quit);
        let _ = tokio::time::timeout(Duration::from_secs(2), loop_b).await;
    }

    // ── WP-091 ──
    use super::{SUBAGENT_READONLY_MESSAGE, handle_jsonrpc};

    async fn wp091_rpc(
        controller: &mut SessionController,
        method: &str,
        params: serde_json::Value,
    ) -> serde_json::Value {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (perm_tx, _perm_rx) = mpsc::unbounded_channel();
        let hub = Arc::new(crate::terminal::TerminalHub::new());
        let rpc = JsonRpcRequestEnvelope {
            jsonrpc: "2.0".into(),
            id: serde_json::json!(91),
            method: method.into(),
            workspace_id: None,
            params,
        };
        handle_jsonrpc(controller, &tx, &perm_tx, &rpc, &hub).await;
        drop(tx);
        let mut reply = serde_json::Value::Null;
        while let Some(msg) = rx.recv().await {
            if msg.get("id") == Some(&serde_json::json!(91)) {
                reply = msg;
            }
        }
        reply
    }

    fn wp091_assert_readonly(reply: &serde_json::Value) {
        assert_eq!(reply["error"]["code"], -32000, "{reply}");
        assert_eq!(
            reply["error"]["data"]["code"], "subagent_session_readonly",
            "{reply}"
        );
        assert_eq!(reply["error"]["message"], SUBAGENT_READONLY_MESSAGE);
        assert_eq!(reply["error"]["data"]["retryable"], false);
    }

    async fn wp091_parent_child(
        dir: &std::path::Path,
    ) -> (SessionController, Arc<SessionManager>, String, String) {
        let (runtime, sessions) = test_runtime(dir);
        let controller =
            SessionController::with_turn_guard(runtime, None, Arc::clone(&sessions)).unwrap();
        let project = dir.to_string_lossy().to_string();
        let parent = sessions
            .open_session(&project, "default", None)
            .await
            .unwrap();
        let child = sessions
            .test_child_session(&project, &parent, "call_wp091")
            .unwrap();
        (controller, sessions, parent, child)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp091_agent_run_on_child_rejected_readonly() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, _s, _p, child) = wp091_parent_child(dir.path()).await;
        let reply = wp091_rpc(
            &mut c,
            "agent/run",
            serde_json::json!({"session_id": child, "input": "hi"}),
        )
        .await;
        wp091_assert_readonly(&reply);
        let reply = wp091_rpc(
            &mut c,
            "agent/run",
            serde_json::json!({"session_id": child, "input": "hi", "plan_execution": true}),
        )
        .await;
        wp091_assert_readonly(&reply);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn plan_execution_auto_switches_plan_to_default_but_keeps_orchestrator() {
        let dir = tempfile::tempdir().unwrap();
        let mut global = GlobalSettings::default();
        for id in ["default", "plan", "orchestrator"] {
            global.agents.insert(
                id.into(),
                AgentProfile {
                    role: AgentRole::Primary,
                    model_ref: "default".into(),
                    ..Default::default()
                },
            );
        }
        let workspace_state = WorkspaceState::new(dir.path());
        let resolved = resolve_without_catalog(global, workspace_state.clone());
        let workspace = WorkspaceService::new(dir.path().to_path_buf()).unwrap();
        let path_index = Arc::new(crate::workspace::PathIndex::new());
        let hub = Arc::new(crate::terminal::TerminalHub::new());
        let ide = IdeBaseHandle::new(workspace, path_index, Arc::clone(&hub));
        let runtime = RuntimeHandle::new(
            resolved,
            "default".into(),
            workspace_state,
            ide,
            Arc::new(AtomicU64::new(0)),
            dir.path().join("global.db"),
        );
        let sessions = Arc::new(SessionManager::new_for_test(
            Arc::new(TurnGuard::new()),
            dir.path().join("sessions.db").to_string_lossy().to_string(),
        ));
        let mut controller =
            SessionController::with_turn_guard(runtime, None, Arc::clone(&sessions)).unwrap();
        let project = dir.path().to_string_lossy().to_string();

        let plan_sid = sessions.open_session(&project, "plan", None).await.unwrap();
        let _ = wp091_rpc(
            &mut controller,
            "agent/run",
            serde_json::json!({ "session_id": plan_sid, "input": "go", "plan_execution": true }),
        )
        .await;
        assert_eq!(sessions.agent_id(&plan_sid).as_deref(), Some("default"));

        let orch_sid = sessions
            .open_session(&project, "orchestrator", None)
            .await
            .unwrap();
        let _ = wp091_rpc(
            &mut controller,
            "agent/run",
            serde_json::json!({ "session_id": orch_sid, "input": "go", "plan_execution": true }),
        )
        .await;
        assert_eq!(
            sessions.agent_id(&orch_sid).as_deref(),
            Some("orchestrator")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp091_retry_on_child_rejected_readonly() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, _s, _p, child) = wp091_parent_child(dir.path()).await;
        let reply = wp091_rpc(
            &mut c,
            "agent/retry",
            serde_json::json!({"session_id": child}),
        )
        .await;
        wp091_assert_readonly(&reply);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp091_pending_enqueue_on_child_rejected_readonly() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, s, _p, child) = wp091_parent_child(dir.path()).await;
        let reply = wp091_rpc(
            &mut c,
            "session/pending-enqueue",
            serde_json::json!({"session_id": child, "text": "queued"}),
        )
        .await;
        wp091_assert_readonly(&reply);
        assert!(
            s.pending_messages_snapshot(&child).is_empty(),
            "nothing queued"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp091_enqueue_on_running_child_rejected_readonly() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, s, _p, child) = wp091_parent_child(dir.path()).await;
        let project = dir.path().to_string_lossy().to_string();
        s.begin_turn(
            &child,
            "t-run".into(),
            tokio_util::sync::CancellationToken::new(),
            5,
            "default",
            &project,
        )
        .expect("begin child turn");
        let reply = wp091_rpc(
            &mut c,
            "session/pending-enqueue",
            serde_json::json!({"session_id": child, "text": "queued"}),
        )
        .await;
        wp091_assert_readonly(&reply);
        assert!(s.pending_messages_snapshot(&child).is_empty());
        assert!(s.finish_turn(&child, "t-run").is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp091_agent_cancel_reports_false_when_idle() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, s, parent, child) = wp091_parent_child(dir.path()).await;
        let reply = wp091_rpc(
            &mut c,
            "agent/cancel",
            serde_json::json!({"session_id": child}),
        )
        .await;
        assert_eq!(reply["result"]["cancelled"], false, "{reply}");
        assert!(
            s.peek_context_box(&parent).1.is_empty(),
            "Q5: no stopped event when nothing ran"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp091_agent_cancel_child_writes_parent_notice_no_wake() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, s, parent, child) = wp091_parent_child(dir.path()).await;
        let project = dir.path().to_string_lossy().to_string();
        s.begin_turn(
            &child,
            "t-run".into(),
            tokio_util::sync::CancellationToken::new(),
            5,
            "default",
            &project,
        )
        .expect("begin child turn");
        let reply = wp091_rpc(
            &mut c,
            "agent/cancel",
            serde_json::json!({"session_id": child}),
        )
        .await;
        assert_eq!(reply["result"]["cancelled"], true, "{reply}");
        assert!(
            !s.has_waking_context(&parent),
            "stopped event must not wake the parent"
        );
        let (_, staged) = s.peek_context_box(&parent);
        assert_eq!(staged.len(), 1, "{staged:?}");
        let crate::session::ContextCommitEntry::Event(body) = &staged[0] else {
            panic!("expected ContextEvent: {staged:?}");
        };
        assert_eq!(body.source, "subagent");
        assert!(body.text.contains("status: stopped"), "{}", body.text);
        assert!(body.text.contains("stopped by user"), "{}", body.text);
        assert!(body.text.contains(&child), "{}", body.text);
        assert!(s.finish_turn(&child, "t-run").is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn disconnect_clears_the_pending_permission_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let (controller, sessions, _parent, child) = wp091_parent_child(dir.path()).await;
        let project = dir.path().to_string_lossy().to_string();
        sessions
            .begin_turn(
                &child,
                "t1".into(),
                CancellationToken::new(),
                5,
                "default",
                &project,
            )
            .unwrap();
        assert!(sessions
            .upsert_pending_permission(crate::session::pending::PendingPermissionRecord {
                session_id: child.clone(),
                turn_id: "t1".into(),
                request_id: "req1".into(),
                tool: "write".into(),
                rule_id: "rule".into(),
                summary: "write a file".into(),
                kind: AskKind::Permission,
                free_text: false,
                options: Vec::new(),
                multi_select: false,
                questions: Vec::new(),
                call_id: None,
            })
            .await);
        assert_eq!(sessions.pending_permissions_snapshot(&child).len(), 1);

        let (reply_tx, reply_rx) = oneshot::channel();
        let mut pending = HashMap::new();
        pending.insert(
            "req1".to_string(),
            PendingAsk {
                session_id: child.clone(),
                agent_name: "default".into(),
                tool: "write".into(),
                rule_id: "rule".into(),
                workspace_root: std::path::PathBuf::from("."),
                reply_tx,
            },
        );

        let listed = super::retain_and_clear_pending(&controller, &mut pending).await;
        assert_eq!(listed, vec![(child.clone(), "write".to_string())]);
        assert!(pending.is_empty());
        assert!(
            reply_rx.await.is_err(),
            "the oneshot closes without a Deny/Skip reply"
        );
        assert!(
            sessions.pending_permissions_snapshot(&child).is_empty(),
            "a rebuilt snapshot must not show a card with no live turn"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp091_delete_parent_with_running_child_returns_descendant_running() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, s, parent, child) = wp091_parent_child(dir.path()).await;
        let project = dir.path().to_string_lossy().to_string();
        s.begin_turn(
            &child,
            "t-run".into(),
            tokio_util::sync::CancellationToken::new(),
            5,
            "default",
            &project,
        )
        .expect("begin child turn");
        let reply = wp091_rpc(&mut c, "session/delete", serde_json::json!({"id": parent})).await;
        assert_eq!(reply["error"]["code"], -32000, "{reply}");
        assert_eq!(reply["error"]["data"]["code"], "descendant_running");
        assert_eq!(
            reply["error"]["message"],
            "cannot delete: a descendant subagent session is running"
        );
        assert_eq!(
            reply["error"]["data"]["running_session_ids"],
            serde_json::json!([child])
        );

        // A rejected delete is a no-op: both rows survive, and the child's log
        // stays intact until its turn actually ends.
        assert!(s.data().meta_blocking(&parent).is_ok());
        assert!(s.data().meta_blocking(&child).is_ok());

        assert!(s.finish_turn(&child, "t-run").is_some());
        let reply = wp091_rpc(&mut c, "session/delete", serde_json::json!({"id": parent})).await;
        assert!(reply.get("error").is_none(), "{reply}");
        assert!(s.data().meta_blocking(&parent).is_err());
        assert!(s.data().meta_blocking(&child).is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp091_delete_running_child_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, s, _parent, child) = wp091_parent_child(dir.path()).await;
        let project = dir.path().to_string_lossy().to_string();
        s.begin_turn(
            &child,
            "t-run".into(),
            tokio_util::sync::CancellationToken::new(),
            5,
            "default",
            &project,
        )
        .expect("begin child turn");
        let reply = wp091_rpc(&mut c, "session/delete", serde_json::json!({"id": child})).await;
        assert_eq!(
            reply["error"]["data"]["code"], "agent_already_running",
            "{reply}"
        );
        assert!(s.finish_turn(&child, "t-run").is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp091_delete_child_tombstone_and_notice() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, s, parent, child) = wp091_parent_child(dir.path()).await;
        let reply = wp091_rpc(&mut c, "session/delete", serde_json::json!({"id": child})).await;
        assert!(reply.get("error").is_none(), "{reply}");
        let (bindings, states) = c.subagent_bindings_and_states(&parent);
        assert_eq!(
            bindings.get("call_wp091"),
            Some(&child),
            "compat entry kept"
        );
        let st = states.get("call_wp091").expect("tombstone");
        assert_eq!(st.child_session_id, child);
        assert!(st.deleted);
        assert!(!s.has_waking_context(&parent));
        let (_, staged) = s.peek_context_box(&parent);
        assert_eq!(staged.len(), 1, "{staged:?}");
        let crate::session::ContextCommitEntry::Event(body) = &staged[0] else {
            panic!("expected ContextEvent: {staged:?}");
        };
        assert_eq!(body.source, "subagent");
        assert!(body.text.contains("status: deleted"), "{}", body.text);
        assert!(body.text.contains("deleted by user"), "{}", body.text);
        assert!(body.text.contains(&child), "{}", body.text);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp091_list_sessions_includes_empty_child() {
        let dir = tempfile::tempdir().unwrap();
        let (c, _s, _parent, child) = wp091_parent_child(dir.path()).await;
        let list =
            crate::client_protocol::controller::build_session_list(&c.service, &c.runtime.resolved)
                .await
                .unwrap();
        assert!(
            list.sessions.iter().any(|row| row.id == child),
            "empty child must be listed"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn session_layout_rpcs_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, _s, parent, _child) = wp091_parent_child(dir.path()).await;
        let list_now = |c: &SessionController| {
            let service = std::sync::Arc::clone(&c.service);
            let resolved = c.runtime.resolved.clone();
            async move {
                crate::client_protocol::controller::build_session_list(&service, &resolved)
                    .await
                    .unwrap()
            }
        };

        let created = wp091_rpc(
            &mut c,
            "session/folder/create",
            serde_json::json!({"name": "Work"}),
        )
        .await;
        assert!(created.get("error").is_none(), "{created}");
        let folder_id = created["result"]["folder_id"]
            .as_str()
            .expect("folder id")
            .to_string();

        let list = list_now(&c).await;
        assert_eq!(list.folders[0].name, "Work");

        let renamed = wp091_rpc(
            &mut c,
            "session/rename",
            serde_json::json!({"id": parent, "title": "Parent title"}),
        )
        .await;
        assert!(renamed.get("error").is_none(), "{renamed}");

        let moved = wp091_rpc(
            &mut c,
            "session/move",
            serde_json::json!({"id": parent, "folder_id": folder_id}),
        )
        .await;
        assert!(moved.get("error").is_none(), "{moved}");

        let list = list_now(&c).await;
        let row = list
            .sessions
            .iter()
            .find(|row| row.id == parent)
            .expect("parent listed");
        assert_eq!(row.title.as_deref(), Some("Parent title"));
        assert_eq!(row.folder_id.as_deref(), Some(folder_id.as_str()));

        let renamed_folder = wp091_rpc(
            &mut c,
            "session/folder/rename",
            serde_json::json!({"id": folder_id, "name": "Planning"}),
        )
        .await;
        assert!(renamed_folder.get("error").is_none(), "{renamed_folder}");
        let list = list_now(&c).await;
        assert_eq!(list.folders[0].name, "Planning");

        let deleted = wp091_rpc(
            &mut c,
            "session/folder/delete",
            serde_json::json!({"id": folder_id}),
        )
        .await;
        assert!(deleted.get("error").is_none(), "{deleted}");
        let list = list_now(&c).await;
        assert!(list.folders.is_empty());
        let row = list
            .sessions
            .iter()
            .find(|row| row.id == parent)
            .expect("parent still listed");
        assert!(
            row.folder_id.is_none(),
            "deleting the folder must ungroup the session: {row:?}"
        );

        let bot_folder = wp091_rpc(
            &mut c,
            "session/folder/create",
            serde_json::json!({"name": "Bot work", "scope": "bot"}),
        )
        .await;
        assert!(bot_folder.get("error").is_none(), "{bot_folder}");
        let bot_folder_id = bot_folder["result"]["folder_id"]
            .as_str()
            .expect("bot folder id")
            .to_string();
        assert!(crate::bot::is_bot_folder_id(&bot_folder_id));

        let rejected = wp091_rpc(
            &mut c,
            "session/move",
            serde_json::json!({"id": parent, "folder_id": bot_folder_id}),
        )
        .await;
        assert!(
            rejected.get("error").is_some(),
            "sessions must not enter a bot folder: {rejected}"
        );

        let deleted = wp091_rpc(
            &mut c,
            "session/folder/delete",
            serde_json::json!({"id": bot_folder_id}),
        )
        .await;
        assert!(deleted.get("error").is_none(), "{deleted}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn session_folder_reorder_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, _s, _parent, _child) = wp091_parent_child(dir.path()).await;

        let mut ids = Vec::new();
        for name in ["First", "Second", "Third"] {
            let created = wp091_rpc(
                &mut c,
                "session/folder/create",
                serde_json::json!({"name": name}),
            )
            .await;
            assert!(created.get("error").is_none(), "{created}");
            ids.push(
                created["result"]["folder_id"]
                    .as_str()
                    .expect("folder id")
                    .to_string(),
            );
        }

        let reordered = wp091_rpc(
            &mut c,
            "session/folder/reorder",
            serde_json::json!({"ids": [ids[2], ids[0]]}),
        )
        .await;
        assert!(reordered.get("error").is_none(), "{reordered}");

        let list =
            crate::client_protocol::controller::build_session_list(&c.service, &c.runtime.resolved)
                .await
                .unwrap();
        let names: Vec<&str> = list.folders.iter().map(|folder| folder.name.as_str()).collect();
        assert_eq!(names, vec!["Third", "First", "Second"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp091_buffer_load_returns_subagent_binding_states() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, _s, parent, child) = wp091_parent_child(dir.path()).await;
        let reply = wp091_rpc(&mut c, "session/delete", serde_json::json!({"id": child})).await;
        assert!(reply.get("error").is_none(), "{reply}");
        // buffer/load needs a bound projection.
        let sub = wp091_rpc(
            &mut c,
            "session/subscribe",
            serde_json::json!({"session_id": parent}),
        )
        .await;
        assert!(sub.get("error").is_none(), "{sub}");
        let reply = wp091_rpc(
            &mut c,
            "buffer/load",
            serde_json::json!({"session_id": parent, "from_seq": 0, "to_seq": 0}),
        )
        .await;
        let result = &reply["result"];
        assert_eq!(
            result["subagent_binding_states"]["call_wp091"],
            serde_json::json!({"child_session_id": child, "deleted": true}),
            "{reply}"
        );
        assert_eq!(
            result["subagent_bindings"]["call_wp091"],
            serde_json::json!(child)
        );
    }

    // ── WP-099 ──

    async fn wp099_turn_end(
        s: &SessionManager,
        sid: &str,
        turn: &str,
        reason: &str,
        by: Option<&str>,
    ) {
        let mut data = serde_json::json!({"turn": turn, "reason": reason, "final_text": ""});
        if let Some(by) = by {
            data["cancelled_by"] = serde_json::json!(by);
        }
        s.apply(
            sid,
            crate::session::store::SessionApply::Append(crate::session::EventDraft {
                time: 1,
                event_type: crate::session::EventType::TurnEnd,
                data,
                surface_op: None,
                source_seqs: None,
                ignorable: false,
                state: crate::session::LogState::Final,
            }),
        )
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp099_session_info_last_turn_cancelled_by_user_parent_null() {
        let dir = tempfile::tempdir().unwrap();
        let (c, s, parent, child) = wp091_parent_child(dir.path()).await;
        let list_now = || {
            let service = std::sync::Arc::clone(&c.service);
            let resolved = c.runtime.resolved.clone();
            async move {
                crate::client_protocol::controller::build_session_list(&service, &resolved)
                    .await
                    .unwrap()
            }
        };
        let row = |list: &[crate::client_protocol::protocol::SessionInfo], id: &str| {
            list.iter().find(|r| r.id == id).cloned().unwrap()
        };
        // No turn yet → null, and serialized explicitly.
        let list = list_now().await;
        let json = serde_json::to_value(row(&list.sessions, &child)).unwrap();
        assert!(
            json.as_object()
                .unwrap()
                .contains_key("last_turn_cancelled_by")
        );
        assert!(json["last_turn_cancelled_by"].is_null());

        wp099_turn_end(&s, &child, "t1", "cancelled", Some("user")).await;
        let r = row(&list_now().await.sessions, &child);
        assert_eq!(r.last_turn_reason, "cancelled");
        assert_eq!(r.last_turn_cancelled_by.as_deref(), Some("user"));

        wp099_turn_end(&s, &child, "t2", "cancelled", Some("parent")).await;
        let r = row(&list_now().await.sessions, &child);
        assert_eq!(r.last_turn_cancelled_by.as_deref(), Some("parent"));

        wp099_turn_end(&s, &child, "t3", "completed", None).await;
        let r = row(&list_now().await.sessions, &child);
        assert_eq!(r.last_turn_cancelled_by, None);

        // Main session: same rule as last_turn_reason → always null (Q6).
        // A real main turn has a user message; seed it so the row is listed.
        // `turn/end` alone is a control row and does not create a list entry.
        s.insert_detail_rows(&parent, &[crate::types::user_text("hello")])
            .await
            .unwrap();
        wp099_turn_end(&s, &parent, "p1", "cancelled", Some("user")).await;
        let r = row(&list_now().await.sessions, &parent);
        assert_eq!(r.last_turn_cancelled_by, None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp099_user_cancel_child_notice_by_user_and_no_wake() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, s, parent, child) = wp091_parent_child(dir.path()).await;
        let project = dir.path().to_string_lossy().to_string();
        s.begin_turn(
            &child,
            "t-run".into(),
            tokio_util::sync::CancellationToken::new(),
            5,
            "default",
            &project,
        )
        .expect("begin child turn");
        let reply = wp091_rpc(
            &mut c,
            "agent/cancel",
            serde_json::json!({"session_id": child}),
        )
        .await;
        assert_eq!(reply["result"]["cancelled"], true, "{reply}");
        assert!(
            !s.has_waking_context(&parent),
            "user stop must not wake the parent"
        );
        let (_, staged) = s.peek_context_box(&parent);
        assert_eq!(staged.len(), 1, "{staged:?}");
        let crate::session::ContextCommitEntry::Event(body) = &staged[0] else {
            panic!("expected ContextEvent: {staged:?}");
        };
        assert!(body.text.contains("stopped by user"), "{}", body.text);
        assert!(body.text.contains(&child), "{}", body.text);
        assert!(s.finish_turn(&child, "t-run").is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wp099_child_still_readonly_for_user() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, _s, _p, child) = wp091_parent_child(dir.path()).await;
        for (method, params) in [
            (
                "agent/run",
                serde_json::json!({"session_id": child, "input": "hi"}),
            ),
            (
                "agent/run",
                serde_json::json!({"session_id": child, "input": "hi", "plan_execution": true}),
            ),
            ("agent/retry", serde_json::json!({"session_id": child})),
            (
                "session/pending-enqueue",
                serde_json::json!({"session_id": child, "text": "x"}),
            ),
        ] {
            let reply = wp091_rpc(&mut c, method, params).await;
            wp091_assert_readonly(&reply);
        }
    }
}
