use crate::config::resolved::ResolvedConfig;
use crate::platform_knobs::{ContextMode, effective_context_window};
use crate::runtime::observer::{
    CompactionFailKind, CompactionStage, FailReason, InternalEvent, TurnEndReason, TurnErrorKind,
    TurnPhase,
};
use crate::session::SessionService;
use crate::session::live::{LifecycleEvent, TurnProgress};

use serde_json::{Value, json};

use super::protocol::{
    BufferState, ErrorCode, ModelInfo, OperationKind, PrimaryAgentInfo, SessionBindingProjection,
    SessionSnapshot, StructuredError, TurnSnapshot, TurnTokenStats, WireEvent, WireTurnPhase,
};

/// Whether HumanView hides this row on the wire.
///
/// `ctx/state` and `ctx/event` rows self-describe visibility via `data.visible`.
/// Historical `reminder/*` rows preserve their original read-only visibility.
pub fn is_hidden_event(event: &crate::session::event::SessionEvent) -> bool {
    match &event.event_type {
        crate::session::event::EventType::ContextState
        | crate::session::event::EventType::ContextEvent => !event
            .data
            .get("visible")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        crate::session::event::EventType::LegacyReminder(kind) => !matches!(
            kind.as_str(),
            "reminder/bash_exit" | "reminder/subagent_settled"
        ),
        _ => false,
    }
}

/// Project one durable SessionEvent row for `buffer/item`.
pub fn buffer_log_row(
    session_id: &str,
    event: &crate::session::event::SessionEvent,
    child_session_id: Option<String>,
) -> Value {
    let mut body = event.data.clone();
    let sources = crate::types::take_message_sources(&mut body);
    let mut params = json!({
        "session_id": session_id,
        "seq": event.seq,
        "kind": event.event_type.as_str(),
        "body": body,
        "cites": event.source_seqs.clone().unwrap_or_default(),
        "state": event.state.as_str(),
    });
    if let Some(data) = &event.result_data {
        params["result_data"] = data.clone();
    }
    if !sources.is_empty() {
        params["sources"] = serde_json::to_value(sources).unwrap_or(Value::Null);
    }
    if let Some(op) = &event.surface_op {
        params["surface_op"] = serde_json::to_value(op).unwrap_or(Value::Null);
    }
    if let Some(child_id) = child_session_id {
        params["child_session_id"] = Value::String(child_id);
    }
    if is_hidden_event(event) {
        params["hidden"] = Value::Bool(true);
    }
    notification(super::protocol::methods::BUFFER_ITEM, params)
}

/// Project sticky session binding + catalog effective fields for wire.
pub fn binding_projection(
    sessions: &SessionService,
    session_id: &str,
    resolved: &ResolvedConfig,
    default_primary: &str,
) -> SessionBindingProjection {
    let agent_id = sessions
        .agent_id(session_id)
        .unwrap_or_else(|| default_primary.to_string());
    let model_id = sessions
        .session_model_id(session_id)
        .filter(|s| !s.is_empty());
    let thinking_tier = sessions
        .thinking_tier(session_id)
        .unwrap_or_default()
        .as_str()
        .to_string();
    let context_mode = sessions
        .context_mode(session_id)
        .unwrap_or_default()
        .as_str()
        .to_string();
    let context_mode_enum = ContextMode::parse(&context_mode).unwrap_or_default();
    let (api_model_id, label, context_window, max_output_tokens) = match model_id.as_deref() {
        Some(id) => match resolved.catalog().model(id) {
            Some(m) => (
                m.id.clone(),
                m.display_label().to_string(),
                effective_context_window(m, context_mode_enum),
                m.max_output,
            ),
            None => (String::new(), String::new(), 0, 0),
        },
        None => (String::new(), String::new(), 0, 0),
    };
    let (acp_preset, acp_config_options, acp_handoff_pending) =
        project_acp_meta(sessions, session_id);
    SessionBindingProjection {
        agent_id,
        model_id,
        api_model_id,
        label,
        context_window,
        max_output_tokens,
        thinking_tier,
        context_mode,
        acp_preset,
        acp_config_options,
        acp_handoff_pending,
    }
}

fn project_acp_meta(
    sessions: &SessionService,
    session_id: &str,
) -> (Option<String>, Vec<crate::acp::AcpConfigOption>, bool) {
    let Ok(meta) = sessions.meta(session_id) else {
        return (None, Vec::new(), false);
    };
    let acp_preset = meta.acp_preset.filter(|s| !s.is_empty());
    let acp_config_options = meta
        .acp_config_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Vec<crate::acp::AcpConfigOption>>(raw).ok())
        .unwrap_or_default();
    let target_backend = match acp_preset.as_deref() {
        Some(p) => format!("acp:{p}"),
        None => "native".to_string(),
    };
    let acp_handoff_pending = meta
        .last_turn_backend
        .as_deref()
        .is_some_and(|prev| !prev.is_empty() && prev != target_backend);
    (acp_preset, acp_config_options, acp_handoff_pending)
}

/// List-row binding: live sticky ids when the session is loaded, else SQL.
pub fn list_binding_projection(
    sessions: &SessionService,
    session_id: &str,
    resolved: &ResolvedConfig,
    fallback_agent: String,
    fallback_model: Option<String>,
) -> SessionBindingProjection {
    let agent_id = sessions
        .agent_id(session_id)
        .filter(|id| !id.is_empty())
        .unwrap_or(fallback_agent);
    let model_id = sessions
        .session_model_id(session_id)
        .filter(|id| !id.is_empty())
        .or_else(|| fallback_model.filter(|id| !id.is_empty()));
    let thinking_tier = sessions
        .thinking_tier(session_id)
        .unwrap_or_default()
        .as_str()
        .to_string();
    let context_mode = sessions
        .context_mode(session_id)
        .unwrap_or_default()
        .as_str()
        .to_string();
    let context_mode_enum = ContextMode::parse(&context_mode).unwrap_or_default();
    let (api_model_id, label, context_window, max_output_tokens) = match model_id.as_deref() {
        Some(id) => match resolved.catalog().model(id) {
            Some(m) => (
                m.id.clone(),
                m.display_label().to_string(),
                effective_context_window(m, context_mode_enum),
                m.max_output,
            ),
            None => (String::new(), String::new(), 0, 0),
        },
        None => (String::new(), String::new(), 0, 0),
    };
    let (acp_preset, acp_config_options, acp_handoff_pending) =
        project_acp_meta(sessions, session_id);
    SessionBindingProjection {
        agent_id,
        model_id,
        api_model_id,
        label,
        context_window,
        max_output_tokens,
        thinking_tier,
        context_mode,
        acp_preset,
        acp_config_options,
        acp_handoff_pending,
    }
}

pub fn fail_reason_to_error_code(reason: FailReason) -> ErrorCode {
    match reason {
        FailReason::LlmHttp => ErrorCode::LlmHttp,
        FailReason::LlmParse => ErrorCode::LlmParse,
        FailReason::Internal => ErrorCode::Internal,
    }
}

pub(crate) fn compaction_failure_code(kind: crate::types::CompactionFailureKind) -> ErrorCode {
    match kind {
        crate::types::CompactionFailureKind::SummaryFinish => ErrorCode::CompactionSummaryFinish,
        crate::types::CompactionFailureKind::Quality => ErrorCode::CompactionQuality,
        crate::types::CompactionFailureKind::Transport => ErrorCode::CompactionTransport,
    }
}

pub(crate) fn compact_fail_code(kind: Option<CompactionFailKind>) -> ErrorCode {
    match kind {
        Some(CompactionFailKind::NothingToCompact) => ErrorCode::NothingToCompact,
        Some(CompactionFailKind::Canceled) => ErrorCode::Cancelled,
        Some(CompactionFailKind::SummaryFinish) => ErrorCode::CompactionSummaryFinish,
        Some(CompactionFailKind::Quality) => ErrorCode::CompactionQuality,
        Some(CompactionFailKind::Transport) => ErrorCode::CompactionTransport,
        Some(CompactionFailKind::Failed) | None => ErrorCode::CompactionFailed,
    }
}

pub fn wire_phase(phase: &TurnPhase) -> WireTurnPhase {
    match phase {
        TurnPhase::Idle => WireTurnPhase::Idle,
        TurnPhase::Starting => WireTurnPhase::Starting,
        TurnPhase::Compacting => WireTurnPhase::Compacting,
        TurnPhase::CallingLlm => WireTurnPhase::CallingLlm,
        TurnPhase::Streaming => WireTurnPhase::Streaming,
        TurnPhase::ExecutingTools => WireTurnPhase::ExecutingTools,
        TurnPhase::AwaitingPermission {
            tool,
            rule_id,
            summary,
        } => WireTurnPhase::AwaitingPermission {
            tool: tool.clone(),
            rule_id: rule_id.clone(),
            summary: summary.clone(),
        },
        TurnPhase::Cancelling => WireTurnPhase::Cancelling,
        TurnPhase::Finalizing => WireTurnPhase::Finalizing,
        TurnPhase::Failed { reason } => WireTurnPhase::Failed {
            code: fail_reason_to_error_code(*reason),
        },
    }
}

/// Reverse of [`wire_phase`]: map a protocol [`WireTurnPhase`] back to the
/// runtime [`TurnPhase`] used for a reconnecting viewer's local view (R7).
///
/// `Failed` uses [`FailReason::Internal`] since the wire shape only carries an
/// `ErrorCode`; `AwaitingPermission` is reconstructed from the relayed tool/risk.
pub fn wire_phase_to_internal(phase: &WireTurnPhase) -> TurnPhase {
    match phase {
        WireTurnPhase::Idle => TurnPhase::Idle,
        WireTurnPhase::Starting => TurnPhase::Starting,
        WireTurnPhase::Compacting => TurnPhase::Compacting,
        WireTurnPhase::CallingLlm => TurnPhase::CallingLlm,
        WireTurnPhase::Streaming => TurnPhase::Streaming,
        WireTurnPhase::ExecutingTools => TurnPhase::ExecutingTools,
        WireTurnPhase::AwaitingPermission {
            tool,
            rule_id,
            summary,
        } => TurnPhase::AwaitingPermission {
            tool: tool.clone(),
            rule_id: rule_id.clone(),
            summary: summary.clone(),
        },
        WireTurnPhase::Cancelling => TurnPhase::Cancelling,
        WireTurnPhase::Finalizing => TurnPhase::Finalizing,
        // FIX-4: preserve ErrorCode granularity where FailReason can carry it
        // (LlmHttp/LlmParse); codes without a dedicated FailReason collapse to
        // Internal — the wire shape keeps the original `code` as the authority.
        WireTurnPhase::Failed { code } => {
            let reason = match code {
                ErrorCode::LlmHttp => FailReason::LlmHttp,
                ErrorCode::LlmParse => FailReason::LlmParse,
                _ => FailReason::Internal,
            };
            TurnPhase::Failed { reason }
        }
    }
}

pub fn notification(method: &str, params: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    })
}

/// WS notification tagged with its owning workspace at the envelope root, so a
/// multiplexed connection routes without touching any `params` schema.
pub fn notification_ws(
    method: &str,
    workspace_id: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "method": method,
        "workspace_id": workspace_id,
        "params": params,
    })
}

#[cfg(test)]
mod workspace_envelope_tests {
    use super::*;

    fn entry(id: &str) -> crate::serve::WorkspaceListEntry {
        crate::serve::WorkspaceListEntry {
            workspace_id: id.to_string(),
            root: format!("/repo/{id}"),
            display_name: id.to_string(),
            last_opened_at: 7,
            pinned: false,
            sort_index: 0,
            mounted: true,
            active_turns: false,
            is_default: false,
        }
    }

    #[test]
    fn notification_ws_tags_root_and_keeps_params() {
        let frame = notification_ws("git/head", "ws_a", serde_json::json!({ "history": true }));
        assert_eq!(frame["jsonrpc"], "2.0");
        assert_eq!(frame["method"], "git/head");
        assert_eq!(frame["workspace_id"], "ws_a");
        assert_eq!(frame["params"]["history"], true);
        assert!(frame.get("id").is_none(), "a notification carries no id");
    }

    #[test]
    fn server_hello_carries_workspaces_next_to_existing_fields() {
        let hello = server_hello(
            "1.2.3".into(),
            "nightly".into(),
            "sess".into(),
            "/repo".into(),
            "ws_a".into(),
            9,
            "default".into(),
            Vec::new(),
            Vec::new(),
            vec![entry("ws_a"), entry("ws_b")],
        );
        let params = &hello["params"];
        for field in ["version", "project", "workspace_id", "settings_revision"] {
            assert!(params.get(field).is_some(), "missing handshake field {field}");
        }
        assert_eq!(params["settings_revision"], 9);
        let ids: Vec<&str> = params["workspaces"]
            .as_array()
            .expect("workspaces array")
            .iter()
            .filter_map(|row| row["workspace_id"].as_str())
            .collect();
        assert_eq!(ids, ["ws_a", "ws_b"]);
    }
}

/// True when the wire payload embeds a full `SessionSnapshot`.
pub fn event_needs_snapshot(ev: &InternalEvent) -> bool {
    matches!(
        ev,
        InternalEvent::CompactionLifecycle { .. }
            | InternalEvent::TurnCompleted { .. }
    )
}

pub fn project(ev: &InternalEvent, snapshot: &SessionSnapshot) -> Option<serde_json::Value> {
    project_with(
        ev,
        &snapshot.session_id,
        snapshot.turn.as_ref().map(|t| t.turn_id.as_str()),
        Some(snapshot),
    )
}

/// Live turn frames: `session_id` + `turn_id` only, no snapshot rebuild.
pub fn project_live(
    ev: &InternalEvent,
    session_id: &str,
    turn_id: Option<&str>,
) -> Option<serde_json::Value> {
    project_with(ev, session_id, turn_id, None)
}

fn project_with(
    ev: &InternalEvent,
    session_id: &str,
    turn_id: Option<&str>,
    snapshot: Option<&SessionSnapshot>,
) -> Option<serde_json::Value> {
    match ev {
        InternalEvent::TurnStarted {
            turn_id,
            input,
            step_max,
        } => Some(notification(
            "agent/turn_started",
            serde_json::json!({
                "session_id": session_id,
                "turn_id": turn_id,
                "input": input,
                "step_max": step_max,
            }),
        )),
        InternalEvent::PhaseChanged { phase, step } => turn_event_ids(
            session_id,
            turn_id,
            WireEvent::PhaseChanged {
                phase: wire_phase(phase),
                step: *step,
            },
        ),
        InternalEvent::StepStarted { step, step_max } => turn_event_ids(
            session_id,
            turn_id,
            WireEvent::StepStarted {
                step: *step,
                step_max: *step_max,
            },
        ),
        InternalEvent::TodoProgress {
            pending,
            in_progress,
            completed,
            items,
        } => turn_event_ids(
            session_id,
            turn_id,
            WireEvent::TodoProgress {
                pending: *pending,
                in_progress: *in_progress,
                completed: *completed,
                items: items.clone(),
            },
        ),
        InternalEvent::MemoryUpdated { entries } => turn_event_ids(
            session_id,
            turn_id,
            WireEvent::MemoryUpdated {
                entries: entries.clone(),
            },
        ),
        InternalEvent::PlanChanged { active_plan_path } => turn_event_ids(
            session_id,
            turn_id,
            WireEvent::PlanChanged {
                active_plan_path: active_plan_path.clone(),
            },
        ),
        InternalEvent::LlmRequestBuilt {
            model,
            endpoint,
            token_estimate,
            tools_count,
            context_window,
            token_breakdown,
            context_envelope,
            context_meter,
            sticky_model_id,
            turn_model_ref,
            turn_provider_id,
            turn_endpoint_type,
            bind_matches_sticky,
            origin_provider_id,
            origin_endpoint_type,
            origin_model_ref,
            ciphertexts_stripped,
            rebased_stripped,
            reasoning_dropped,
            rebased_true_count,
            projection_rewrote,
            severity,
            code,
            message,
        } => turn_event_ids(
            session_id,
            turn_id,
            WireEvent::LlmRequestBuilt {
                model: model.clone(),
                endpoint: endpoint.clone(),
                token_estimate: *token_estimate,
                tools_count: *tools_count,
                context_window: *context_window,
                token_breakdown: token_breakdown.clone(),
                context_envelope: context_envelope.clone(),
                context_meter: context_meter.clone(),
                sticky_model_id: sticky_model_id.clone(),
                turn_model_ref: turn_model_ref.clone(),
                turn_provider_id: turn_provider_id.clone(),
                turn_endpoint_type: turn_endpoint_type.clone(),
                bind_matches_sticky: *bind_matches_sticky,
                origin_provider_id: origin_provider_id.clone(),
                origin_endpoint_type: origin_endpoint_type.clone(),
                origin_model_ref: origin_model_ref.clone(),
                ciphertexts_stripped: *ciphertexts_stripped,
                rebased_stripped: *rebased_stripped,
                reasoning_dropped: *reasoning_dropped,
                rebased_true_count: *rebased_true_count,
                projection_rewrote: *projection_rewrote,
                severity: severity.clone(),
                code: code.clone(),
                message: message.clone(),
            },
        ),
        InternalEvent::LlmCompleted {
            prompt_tokens,
            completion_tokens,
            cache_hit_tokens,
            cache_miss_tokens,
            stop_reason,
            context_meter,
        } => turn_event_ids(
            session_id,
            turn_id,
            WireEvent::LlmCompleted {
                prompt_tokens: *prompt_tokens,
                completion_tokens: *completion_tokens,
                cache_hit_tokens: *cache_hit_tokens,
                cache_miss_tokens: *cache_miss_tokens,
                stop_reason: stop_reason.clone(),
                context_meter: context_meter.clone(),
            },
        ),
        InternalEvent::CompactionLifecycle {
            trigger,
            stage,
            operation_id,
            fail_kind,
            error,
            telemetry,
            at,
        } => {
            // The state transition already happened before the emitter published
            // this event, so this snapshot is the post-transition authority.
            let snapshot = snapshot?;
            let error = if *stage == CompactionStage::Failed {
                Some(StructuredError {
                    code: compact_fail_code(*fail_kind),
                    message: error.clone().unwrap_or_else(|| "compaction failed".into()),
                    retryable: false,
                })
            } else {
                None
            };
            Some(notification(
                super::protocol::methods::SESSION_COMPACT_LIFECYCLE,
                serde_json::json!({
                    "session_id": snapshot.session_id,
                    "trigger": trigger,
                    "stage": stage,
                    "operation_id": operation_id,
                    "error": error,
                    "telemetry": telemetry,
                    "at": at,
                    "snapshot": snapshot,
                }),
            ))
        }
        InternalEvent::PermissionResolved {
            tool,
            approved,
            always,
        } => turn_event_ids(
            session_id,
            turn_id,
            WireEvent::PermissionResolved {
                tool: tool.clone(),
                approved: *approved,
                always: *always,
            },
        ),
        InternalEvent::PermissionAwaiting { .. } => None,
        // The provider's raw stream stays on the runtime bus: turn progress and
        // diagnosis read it. It is not a body — the row the projection writes is
        // the only thing a client renders, and that row is already durable.
        InternalEvent::StreamEvent(_) => None,
        InternalEvent::Error(error) => turn_event_ids(
            session_id,
            turn_id,
            WireEvent::Error {
                code: fail_reason_to_error_code(error.reason),
                message: error.message.clone(),
            },
        ),
        InternalEvent::LlmReconnect(notice) => Some(notification(
            "agent/turn_event",
            serde_json::json!({
                "session_id": session_id,
                "turn_id": turn_id.unwrap_or(""),
                "event": WireEvent::LlmReconnect {
                    phase: notice.phase,
                    attempt: notice.attempt,
                    max_attempts: notice.max_attempts,
                    delay_ms: notice.delay_ms,
                },
            }),
        )),
        InternalEvent::PermissionAsk {
            session_id,
            turn_id,
            request_id,
            tool,
            rule_id,
            summary,
            kind,
            free_text,
            questions,
            ..
        } => Some(notification(
            "agent/permission_request",
            serde_json::json!({
                "session_id": session_id,
                "turn_id": turn_id,
                "request_id": request_id,
                "tool": tool,
                "rule_id": rule_id,
                "summary": summary,
                "kind": kind,
                "free_text": free_text,
                "questions": questions,
            }),
        )),
        InternalEvent::StepCommitted => None,
        InternalEvent::ProjectionLagged { .. } => None,
        InternalEvent::SessionPreviewUpdated { .. } => None,
        InternalEvent::BufferItem {
            event,
            child_session_id,
        } => Some(buffer_log_row(session_id, event, child_session_id.clone())),
        InternalEvent::BufferRestamp { .. } => None,
        InternalEvent::SubagentBound {
            call_id,
            child_session_id,
        } => Some(notification(
            super::protocol::methods::AGENT_SUBAGENT_BOUND,
            serde_json::json!({
                "session_id": session_id,
                "call_id": call_id,
                "child_session_id": child_session_id,
            }),
        )),
        InternalEvent::TurnCompleted {
            turn_id,
            final_text,
            reason,
            turn_token_stats,
            committed_next_seq: _,
            error_kind,
            ..
        } => {
            let snapshot = snapshot?;
            let error = turn_error(reason, final_text, *error_kind, snapshot.llm_reconnect);
            let mut params = serde_json::json!({
                "session_id": snapshot.session_id,
                "turn_id": turn_id,
                "reason": reason,
                "snapshot": snapshot,
            });
            if let Some(ft) = final_text {
                params["final_text"] = serde_json::Value::String(ft.clone());
            }
            if let Some(err) = error {
                params["error"] = serde_json::to_value(err).unwrap_or_default();
            }
            params["turn_token_stats"] = serde_json::to_value(turn_token_stats).unwrap_or_default();
            Some(notification("agent/turn_finished", params))
        }
        InternalEvent::BufferChanged { .. } => {
            // Degraded: no longer auto-emit session/snapshot
            None
        }
        InternalEvent::WorkspaceChanged { paths, kind } => Some(notification(
            "workspace/changed",
            serde_json::json!({
                "paths": paths,
                "kind": kind,
            }),
        )),
        InternalEvent::BashJobs { snapshot: bash } => Some(notification(
            super::protocol::methods::BASH_JOBS,
            serde_json::json!({
                "session_id": session_id,
                "jobs": bash.jobs,
                "waits": bash.waits,
            }),
        )),
        // Full authority list on every change: the client overwrites, never
        // merges, so a dropped frame can only be healed, not diverged.
        InternalEvent::PendingMessages { pending } => Some(notification(
            super::protocol::methods::SESSION_PENDING_MESSAGES,
            serde_json::json!({
                "session_id": session_id,
                "pending_messages": pending,
            }),
        )),
    }
}

fn turn_error(
    reason: &TurnEndReason,
    final_text: &Option<String>,
    error_kind: Option<TurnErrorKind>,
    reconnect: Option<crate::llm::reconnect::LlmReconnect>,
) -> Option<StructuredError> {
    match reason {
        TurnEndReason::Error => {
            // WP-069 / ISSUE-036: typed category from Runtime TurnCompleted.error_kind
            // (not final_text string equality). CompactionFailed → dedicated,
            // non-retryable code; message still from final_text.
            let compaction_code = match error_kind {
                Some(TurnErrorKind::CompactionFailed) => Some(ErrorCode::CompactionFailed),
                Some(TurnErrorKind::CompactionSummaryFinish) => {
                    Some(ErrorCode::CompactionSummaryFinish)
                }
                Some(TurnErrorKind::CompactionQuality) => Some(ErrorCode::CompactionQuality),
                Some(TurnErrorKind::CompactionTransport) => Some(ErrorCode::CompactionTransport),
                _ => None,
            };
            if let Some(code) = compaction_code {
                return Some(StructuredError {
                    code,
                    message: final_text
                        .clone()
                        .unwrap_or_else(|| "compaction failed".into()),
                    retryable: false,
                });
            }
            let retryable = reconnect.is_some_and(|notice| notice.is_failed());
            Some(StructuredError {
                code: if retryable {
                    ErrorCode::LlmHttp
                } else {
                    ErrorCode::Internal
                },
                message: final_text.clone().unwrap_or_else(|| "turn failed".into()),
                retryable,
            })
        }
        TurnEndReason::Cancelled => Some(StructuredError {
            code: ErrorCode::Cancelled,
            message: "cancelled".into(),
            retryable: false,
        }),
        TurnEndReason::MaxSteps => Some(StructuredError {
            code: ErrorCode::MaxSteps,
            message: "max steps reached".into(),
            retryable: false,
        }),
        TurnEndReason::Completed => None,
    }
}

pub fn daemon_roster(snapshot: &crate::serve::DaemonRosterSnapshot) -> serde_json::Value {
    notification(
        super::protocol::methods::DAEMON_ROSTER,
        serde_json::json!({
            "workspaces": snapshot.workspaces,
            "rosters": snapshot.rosters,
        }),
    )
}

pub fn daemon_workspaces(workspaces: &[crate::serve::WorkspaceListEntry]) -> serde_json::Value {
    notification(
        super::protocol::methods::DAEMON_WORKSPACES,
        serde_json::json!({
            "workspaces": workspaces,
        }),
    )
}

pub fn daemon_workspace_roster(roster: &crate::serve::WorkspaceRoster) -> serde_json::Value {
    notification_ws(
        super::protocol::methods::DAEMON_WORKSPACE_ROSTER,
        &roster.workspace_id,
        serde_json::json!({
            "workspace_id": roster.workspace_id,
            "mounted": roster.mounted,
            "sessions": roster.sessions,
            "folders": roster.folders,
            "bots": roster.bots,
        }),
    )
}

fn turn_event_ids(
    session_id: &str,
    turn_id: Option<&str>,
    event: WireEvent,
) -> Option<serde_json::Value> {
    let turn_id = turn_id?;
    Some(notification(
        "agent/turn_event",
        serde_json::json!({
            "session_id": session_id,
            "turn_id": turn_id,
            "event": event,
        }),
    ))
}

pub fn operation_result(
    op: OperationKind,
    ok: bool,
    error: Option<StructuredError>,
    snapshot: SessionSnapshot,
) -> serde_json::Value {
    let mut params = serde_json::json!({
        "op": op,
        "ok": ok,
        "snapshot": snapshot,
    });
    if let Some(ref err) = error {
        params["error"] = serde_json::to_value(err).unwrap_or_default();
    }
    notification("agent/operation_result", params)
}

pub fn server_hello(
    version: String,
    version_channel: String,
    session_id: String,
    project: String,
    workspace_id: String,
    settings_revision: u64,
    active_primary: String,
    primary_agents: Vec<super::protocol::PrimaryAgentInfo>,
    models: Vec<ModelInfo>,
    workspaces: Vec<crate::serve::WorkspaceListEntry>,
) -> serde_json::Value {
    notification(
        "server/hello",
        serde_json::json!({
            "version": version,
            "version_channel": version_channel,
            "session_id": session_id,
            "project": project,
            "workspace_id": workspace_id,
            "settings_revision": settings_revision,
            "active_primary": active_primary,
            "primary_agents": primary_agents,
            "models": models,
            "workspaces": workspaces,
            "host_os": std::env::consts::OS,
        }),
    )
}

/// Active models for every model picker.
///
/// The single projection: `server/hello` and `models/changed` both use it, so a
/// credential change can never produce a different list than a reconnect.
pub fn model_infos(resolved: &crate::config::ResolvedConfig) -> Vec<ModelInfo> {
    resolved
        .active_models()
        .iter()
        .map(|model| ModelInfo {
            id: model.reference.clone(),
            api_model_id: model.id.clone(),
            label: model.display_label().to_string(),
            context_window: model.context_window,
            provider_id: model.provider_id.clone(),
            provider_name: model.provider_name.clone(),
            modalities: model
                .modalities
                .iter()
                .map(|modality| modality.as_str().to_string())
                .collect(),
        })
        .collect()
}

/// Pushed whenever the LLM document changes, so an open model switcher
/// refreshes without a reconnect.
pub fn models_changed(models: Vec<ModelInfo>) -> serde_json::Value {
    notification("models/changed", serde_json::json!({ "models": models }))
}

/// Primary agents for the chat-input picker.
///
/// The single projection: `server/hello` and `agents/changed` both use it, so an
/// agent edit can never produce a different list than a reconnect.
pub fn primary_agent_infos(resolved: &crate::config::ResolvedConfig) -> Vec<PrimaryAgentInfo> {
    crate::config::bridge::primary_agent_infos(resolved)
        .into_iter()
        .map(|(id, description)| PrimaryAgentInfo { id, description })
        .collect()
}

/// Pushed whenever the agents document changes, so an open agent picker
/// refreshes without a reconnect.
pub fn primary_agents_changed(agents: Vec<PrimaryAgentInfo>) -> serde_json::Value {
    notification("agents/changed", serde_json::json!({ "agents": agents }))
}

pub fn settings_changed(
    revision: u64,
    docs: &[crate::config::DocId],
    summary: crate::config::SettingsSummary,
) -> serde_json::Value {
    notification(
        "settings/changed",
        serde_json::json!({
            "revision": revision,
            "docs": docs,
            "summary": summary,
        }),
    )
}

/// Daemon-tree RSS aggregate (daemon + shared embed worker + every mounted
/// workspace): one unscoped frame per connection.
pub fn server_stats(sample: crate::telemetry::MemorySample) -> serde_json::Value {
    notification(
        "server/stats",
        serde_json::json!({
            "rss_kb": sample.total_kb(),
            "core_rss_kb": sample.core_kb,
            "embed_rss_kb": sample.embed_kb,
            "lsp_rss_kb": sample.lsp_kb,
            "tools_rss_kb": sample.tools_kb,
            "ts_ms": chrono::Utc::now().timestamp_millis(),
        }),
    )
}

pub fn terminal_data(id: &str, data: &str) -> serde_json::Value {
    notification(
        "terminal/data",
        serde_json::json!({
            "id": id,
            "data": data,
        }),
    )
}

pub fn terminal_exit(id: &str, code: Option<u32>) -> serde_json::Value {
    notification(
        "terminal/exit",
        serde_json::json!({
            "id": id,
            "code": code,
        }),
    )
}

pub fn session_snapshot(snapshot: SessionSnapshot) -> serde_json::Value {
    notification(
        "session/snapshot",
        serde_json::to_value(snapshot).unwrap_or_default(),
    )
}

/// Omit server-owned context fields when a cold runtime could not be built.
///
/// A zero/default envelope is not a measurement: leaving it on the wire would
/// make the client claim a fake `LocalEnvelope`. Omitted optional fields mean
/// "unknown" and the UI keeps the ring in its unavailable state.
pub fn omit_snapshot_context_fields(msg: &mut serde_json::Value) {
    fn strip(obj: &mut serde_json::Map<String, serde_json::Value>) {
        for key in [
            "context_meter",
            "context_envelope",
            "context_token_breakdown",
            "context_window",
            "compact_eligible",
        ] {
            obj.remove(key);
        }
    }

    let Some(params) = msg
        .get_mut("params")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    strip(params);
    if let Some(snapshot) = params
        .get_mut("snapshot")
        .and_then(serde_json::Value::as_object_mut)
    {
        strip(snapshot);
    }
}

/// G0: lifecycle event — session deleted (sent before the entry is removed).
pub fn session_lifecycle_deleted(session_id: &str, parent_session_id: Option<&str>) -> Value {
    // WP-091 R7 / P5: `parent_session_id` is always present (null for roots).
    notification(
        "session/lifecycle",
        json!({
            "session_id": session_id,
            "event": "deleted",
            "turn": null,
            "parent_session_id": parent_session_id,
        }),
    )
}

/// Product-layer bot directory change. Kept outside session/lifecycle so a
/// bot identity can change without inventing a session kind.
pub fn bot_changed(event: &crate::bot::BotEvent) -> Value {
    match event {
        crate::bot::BotEvent::Created(bot) => notification(
            super::protocol::methods::BOT_CHANGED,
            json!({
                "event": "created",
                "bot": super::protocol::BotInfo::from(bot.clone()),
            }),
        ),
        crate::bot::BotEvent::Updated(bot) => notification(
            super::protocol::methods::BOT_CHANGED,
            json!({
                "event": "updated",
                "bot": super::protocol::BotInfo::from(bot.clone()),
            }),
        ),
        crate::bot::BotEvent::Removed { bot_id, session_id } => notification(
            super::protocol::methods::BOT_CHANGED,
            json!({
                "event": "deleted",
                "bot_id": bot_id,
                "session_id": session_id,
            }),
        ),
    }
}

/// G0: lifecycle event — a turn started.
pub fn session_lifecycle_turn_started(session_id: &str, turn: &TurnSnapshot) -> Value {
    notification(
        "session/lifecycle",
        json!({
            "session_id": session_id,
            "event": "turn_started",
            "turn": turn,
        }),
    )
}

/// G0: lifecycle event — a turn finished.
pub fn session_lifecycle_turn_finished(
    session_id: &str,
    turn: &TurnSnapshot,
    reason: Option<&str>,
) -> Value {
    let mut params = json!({
        "session_id": session_id,
        "event": "turn_finished",
        "turn": turn,
    });
    if let Some(reason) = reason.filter(|value| !value.is_empty()) {
        params["reason"] = json!(reason);
    }
    notification("session/lifecycle", params)
}

pub fn session_lifecycle_preview_updated(
    session_id: &str,
    preview: Option<&str>,
    assistant_preview: Option<&str>,
    updated_at: i64,
) -> Value {
    let mut params = json!({
        "session_id": session_id,
        "event": "preview_updated",
        "updated_at": updated_at,
        "turn": null,
    });
    if let Some(preview) = preview {
        params["preview"] = json!(preview);
    }
    if let Some(assistant_preview) = assistant_preview {
        params["assistant_preview"] = json!(assistant_preview);
    }
    notification("session/lifecycle", params)
}

pub fn session_lifecycle_created(
    session_id: &str,
    project: &str,
    agent_id: &str,
    parent_session_id: Option<&str>,
    parent_call_id: Option<&str>,
    responsibility: &str,
    updated_at: i64,
) -> Value {
    let mut params = json!({
        "session_id": session_id,
        "event": "created",
        "status": "idle",
        "project": project,
        "agent_id": agent_id,
        "responsibility": responsibility,
        "updated_at": updated_at,
        "turn": null,
    });
    if let Some(parent_session_id) = parent_session_id {
        params["parent_session_id"] = json!(parent_session_id);
    }
    if let Some(parent_call_id) = parent_call_id {
        params["parent_call_id"] = json!(parent_call_id);
    }
    notification("session/lifecycle", params)
}

pub fn session_lifecycle_turn_step(
    session_id: &str,
    kind: &crate::session::live::TurnStepKind,
    turn: &TurnSnapshot,
) -> Value {
    notification(
        "session/lifecycle",
        json!({
            "session_id": session_id,
            "event": "turn_step",
            "step_kind": kind,
            "turn": turn,
        }),
    )
}

/// G0: lifecycle event — a running turn's coarse snapshot changed
/// (phase / step transition). Carries the same [`TurnSnapshot`] as
/// `turn_started` / `turn_finished` so the session list can reflect live
/// step progress without subscribing to the per-session token stream.
pub fn session_lifecycle_turn_updated(session_id: &str, turn: &TurnSnapshot) -> Value {
    notification(
        "session/lifecycle",
        json!({
            "session_id": session_id,
            "event": "turn_updated",
            "turn": turn,
        }),
    )
}

/// Notify a freshly-(re)subscribed connection of a running turn's cached state.
///
/// Sent immediately after `attach` when the session service reports a live
/// [`TurnSnapshot`] (R7 reconnect): lets the late-joining viewer render the
/// in-progress turn instead of appearing idle.
pub fn turn_progress_to_snapshot(p: &TurnProgress) -> TurnSnapshot {
    TurnSnapshot {
        turn_id: p.turn_id.clone(),
        phase: wire_phase(&p.phase),
        step: p.step,
        step_max: p.step_max,
        started_at_ms: p.started_at_ms,
        awaiting_permission: p.awaiting_permission,
    }
}

pub fn lifecycle_event_to_wire(ev: &LifecycleEvent) -> Value {
    match ev {
        LifecycleEvent::SessionRemoved {
            session_id,
            parent_session_id,
        } => session_lifecycle_deleted(session_id, parent_session_id.as_deref()),
        LifecycleEvent::TurnStarted {
            session_id,
            progress,
        } => session_lifecycle_turn_started(session_id, &turn_progress_to_snapshot(progress)),
        LifecycleEvent::SessionStatusChanged { session_id, status } => notification(
            "session/lifecycle",
            json!({ "session_id": session_id, "event": "status_changed", "status": status }),
        ),
        LifecycleEvent::TurnProgress {
            session_id,
            progress,
        } => session_lifecycle_turn_updated(session_id, &turn_progress_to_snapshot(progress)),
        LifecycleEvent::TurnFinished {
            session_id,
            progress,
            reason,
            ..
        } => session_lifecycle_turn_finished(
            session_id,
            &turn_progress_to_snapshot(progress),
            reason.as_deref(),
        ),
        LifecycleEvent::SessionPreviewUpdated {
            session_id,
            preview,
            assistant_preview,
            updated_at,
        } => session_lifecycle_preview_updated(
            session_id,
            preview.as_deref(),
            assistant_preview.as_deref(),
            *updated_at,
        ),
        LifecycleEvent::SessionAdded {
            session_id,
            project,
            agent_id,
            parent_session_id,
            parent_call_id,
            responsibility,
            updated_at,
        } => session_lifecycle_created(
            session_id,
            project,
            agent_id,
            parent_session_id.as_deref(),
            parent_call_id.as_deref(),
            responsibility,
            *updated_at,
        ),
        LifecycleEvent::TurnStep {
            session_id,
            kind,
            progress,
        } => session_lifecycle_turn_step(session_id, kind, &turn_progress_to_snapshot(progress)),
        LifecycleEvent::SessionModelChanged {
            session_id,
            model_id,
            api_model_id,
            label,
        } => notification(
            "session/lifecycle",
            json!({
                "session_id": session_id,
                "event": "model_changed",
                "turn": null,
                "model_id": model_id,
                "api_model_id": api_model_id,
                "label": label,
            }),
        ),
    }
}

pub fn session_attached(session_id: &str, turn: &TurnSnapshot) -> serde_json::Value {
    notification(
        "session/attached",
        serde_json::json!({
            "session_id": session_id,
            "turn": turn,
        }),
    )
}

/// CLI-facing view of an incoming notification.
#[derive(Debug)]
pub enum IncomingWire {
    TurnEvent(WireEvent),
    /// Assistant text just landed in the durable log. Consumers that print the
    /// answer as it arrives read it from here rather than from the provider
    /// stream, so what they show is what a reload shows.
    AssistantText {
        seq: u64,
        text: String,
    },
    PermissionRequest {
        session_id: String,
        turn_id: String,
        request_id: String,
        tool: String,
        rule_id: String,
        summary: String,
        kind: crate::permission::AskKind,
        free_text: bool,
        options: Vec<crate::permission::AskOption>,
        multi_select: bool,
        questions: Vec<crate::permission::AskQuestion>,
    },
    TurnFinished {
        session_id: String,
        turn_id: String,
        reason: TurnEndReason,
        final_text: Option<String>,
        error: Option<StructuredError>,
        /// Provider usage of this turn's last request, off the frame.
        turn_token_stats: Option<TurnTokenStats>,
        /// The session meter at turn end (`snapshot.cumulative_token_stats`).
        cumulative_token_stats: Option<TurnTokenStats>,
    },
    OperationFailed(String),
    Ignored,
}

pub fn classify_incoming(msg: &serde_json::Value) -> IncomingWire {
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = msg.get("params");

    match method {
        "agent/turn_event" => {
            if let Some(params) = params
                && let Some(event) = params.get("event")
                && let Ok(ev) = serde_json::from_value::<WireEvent>(event.clone())
            {
                return IncomingWire::TurnEvent(ev);
            }
            IncomingWire::Ignored
        }
        "buffer/item" => {
            // Only the answer is printed: reasoning items are log rows too, and
            // announcing them on stdout would mix thinking into the reply.
            if let Some(params) = params
                && let Some(seq) = params.get("seq").and_then(serde_json::Value::as_u64)
                && let Ok(item) = serde_json::from_value::<crate::types::Item>(
                    params
                        .get("body")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null),
                )
                && matches!(
                    item,
                    crate::types::Item::Message(crate::authority::responses::MessageItem::Output(
                        _
                    ))
                )
            {
                return IncomingWire::AssistantText {
                    seq,
                    text: crate::types::item_text_preview(&item),
                };
            }
            IncomingWire::Ignored
        }
        "agent/permission_request" => {
            if let Some(params) = params {
                let session_id = params
                    .get("session_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let turn_id = params
                    .get("turn_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let request_id = params
                    .get("request_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let tool = params
                    .get("tool")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let rule_id = params
                    .get("rule_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let summary = params
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let kind = params
                    .get("kind")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let free_text = params
                    .get("free_text")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let options = params
                    .get("options")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let multi_select = params
                    .get("multi_select")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let questions = params
                    .get("questions")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                return IncomingWire::PermissionRequest {
                    session_id,
                    turn_id,
                    request_id,
                    tool,
                    rule_id,
                    summary,
                    kind,
                    free_text,
                    options,
                    multi_select,
                    questions,
                };
            }
            IncomingWire::Ignored
        }
        "agent/turn_finished" => {
            if let Some(params) = params {
                let session_id = params
                    .get("session_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let turn_id = params
                    .get("turn_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let reason: TurnEndReason = params
                    .get("reason")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or(TurnEndReason::Completed);
                let final_text = params
                    .get("final_text")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let error = params
                    .get("error")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                let turn_token_stats = params
                    .get("turn_token_stats")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                let cumulative_token_stats = params
                    .get("snapshot")
                    .and_then(|snapshot| snapshot.get("cumulative_token_stats"))
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                return IncomingWire::TurnFinished {
                    session_id,
                    turn_id,
                    reason,
                    final_text,
                    error,
                    turn_token_stats,
                    cumulative_token_stats,
                };
            }
            IncomingWire::Ignored
        }
        "agent/operation_result" => {
            if let Some(params) = params {
                let ok = params.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
                if !ok {
                    let msg = params
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("operation failed")
                        .to_string();
                    return IncomingWire::OperationFailed(msg);
                }
            }
            IncomingWire::Ignored
        }
        _ => IncomingWire::Ignored,
    }
}

pub fn as_turn_finished(msg: &serde_json::Value) -> Option<serde_json::Value> {
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    if method == "agent/turn_finished" {
        Some(msg.clone())
    } else {
        None
    }
}

/// WP-186: project a durable pending row onto the wire `PermissionRequest` shape.
/// `kind` is always copied explicitly (required on snapshot write).
pub fn pending_record_to_wire(
    rec: &crate::session::pending::PendingPermissionRecord,
) -> super::protocol::PermissionRequest {
    super::protocol::PermissionRequest {
        session_id: rec.session_id.clone(),
        turn_id: rec.turn_id.clone(),
        request_id: rec.request_id.clone(),
        tool: rec.tool.clone(),
        rule_id: rec.rule_id.clone(),
        summary: rec.summary.clone(),
        kind: rec.kind,
        free_text: rec.free_text,
        questions: rec.questions.clone(),
    }
}

pub fn pending_records_to_wire(
    recs: &[crate::session::pending::PendingPermissionRecord],
) -> Vec<super::protocol::PermissionRequest> {
    recs.iter().map(pending_record_to_wire).collect()
}

/// Project the session-level compaction state onto the wire type. Snapshots
/// and lifecycle events both read the same record, so they cannot disagree.
pub fn compaction_state_wire(
    state: &crate::session::manager::CompactionStateSnapshot,
) -> super::protocol::CompactionStateWire {
    super::protocol::CompactionStateWire {
        revision: state.revision,
        active: state.active.is_some(),
        operation_id: state.active.as_ref().map(|active| active.id.clone()),
        trigger: state.active.as_ref().map(|active| active.trigger),
        at: state.active.as_ref().and_then(|active| active.at),
        phase: state.active.as_ref().map(|active| active.phase),
    }
}

pub fn buffer_snapshot(
    session_id: &str,
    project: &str,
    binding: &SessionBindingProjection,
    last_seq: i64,
    next_seq: u64,
    revision: u64,
    turn: Option<super::protocol::TurnSnapshot>,
    last_turn_token_stats: Option<TurnTokenStats>,
    cumulative_token_stats: Option<TurnTokenStats>,
    context_meter: &crate::context_pipeline::ContextMeter,
    context_envelope: &crate::context_pipeline::ContextEnvelope,
    compaction: super::protocol::CompactionStateWire,
) -> SessionSnapshot {
    SessionSnapshot {
        session_id: session_id.to_string(),
        project: project.to_string(),
        agent_id: binding.agent_id.clone(),
        model_id: binding.model_id.clone(),
        api_model_id: binding.api_model_id.clone(),
        label: binding.label.clone(),
        buffer: BufferState {
            last_seq,
            next_seq,
            revision,
        },
        turn,
        context_window: context_meter.context_window,
        context_token_breakdown: crate::session::estimate::ItemTokenBreakdown::default(),
        context_meter: context_meter.clone(),
        context_envelope: context_envelope.clone(),
        compact_eligible: context_meter.manual_eligible(),
        compaction,
        last_turn_token_stats,
        cumulative_token_stats,
        provider_billed_tokens: None,
        thinking_tier: binding.thinking_tier.clone(),
        context_mode: binding.context_mode.clone(),
        bash: None,
        todos: Vec::new(),
        memory: Vec::new(),
        pending_messages: Vec::new(),
        active_plan_path: None,
        llm_reconnect: None,
        // WP-186: always present (even empty) — filled by Projection/manager.
        pending_permissions: Vec::new(),
        acp_preset: binding.acp_preset.clone(),
        acp_config_options: binding.acp_config_options.clone(),
        acp_handoff_pending: binding.acp_handoff_pending,
    }
}

#[cfg(test)]
mod bot_source_projection_tests {
    use super::*;

    #[test]
    fn sources_ride_beside_a_pure_item_body() {
        let mut data = json!({
            "type": "message",
            "role": "user",
            "content": [{ "type": "input_text", "text": "hi" }],
        });
        data["sources"] = json!([{ "kind": "bot", "id": "b1", "name": "Sender" }]);
        let event = crate::session::event::SessionEvent {
            seq: 3,
            time: 0,
            event_type: crate::session::EventType::ItemUser,
            data,
            result_data: None,
            surface_op: Some(crate::session::surface::SurfaceOp::Append),
            source_seqs: None,
            state: crate::session::LogState::Final,
            ignorable: false,
        };
        let value = buffer_log_row("s", &event, None);
        assert_eq!(value["params"]["sources"][0]["id"], "b1");
        assert!(value["params"]["body"].get("sources").is_none());
    }
}

#[cfg(test)]
mod wp025_turn_error_tests {
    use super::*;

    #[test]
    fn structured_compaction_subtypes_map_to_distinct_wire_codes() {
        let cases = [
            (
                crate::types::CompactionFailureKind::SummaryFinish,
                CompactionFailKind::SummaryFinish,
                ErrorCode::CompactionSummaryFinish,
            ),
            (
                crate::types::CompactionFailureKind::Quality,
                CompactionFailKind::Quality,
                ErrorCode::CompactionQuality,
            ),
            (
                crate::types::CompactionFailureKind::Transport,
                CompactionFailKind::Transport,
                ErrorCode::CompactionTransport,
            ),
        ];
        for (structured, lifecycle, wire) in cases {
            assert_eq!(compaction_failure_code(structured), wire);
            assert_eq!(compact_fail_code(Some(lifecycle)), wire);
        }
        assert_eq!(
            compact_fail_code(Some(CompactionFailKind::NothingToCompact)),
            ErrorCode::NothingToCompact
        );
        assert_eq!(
            compact_fail_code(Some(CompactionFailKind::Canceled)),
            ErrorCode::Cancelled
        );
        assert_eq!(
            compact_fail_code(Some(CompactionFailKind::Failed)),
            ErrorCode::CompactionFailed
        );
        assert_eq!(compact_fail_code(None), ErrorCode::CompactionFailed);

        let error = turn_error(
            &TurnEndReason::Error,
            &Some("quality rejected".into()),
            Some(TurnErrorKind::CompactionQuality),
            None,
        )
        .expect("typed compaction turn error");
        assert!(matches!(error.code, ErrorCode::CompactionQuality));
        assert!(!error.retryable);
    }

    #[test]
    fn auto_compact_failure_maps_to_compaction_failed_not_retryable() {
        let msg = "compaction blew up".to_string();
        let err = turn_error(
            &TurnEndReason::Error,
            &Some(msg.clone()),
            Some(TurnErrorKind::CompactionFailed),
            None,
        )
        .expect("error turn must carry a StructuredError");
        assert!(
            matches!(err.code, ErrorCode::CompactionFailed),
            "got {:?}",
            err.code
        );
        assert!(!err.retryable);
        assert_eq!(err.message, msg);

        // Other errors keep the previous mapping (no error_kind).
        let other = turn_error(&TurnEndReason::Error, &Some("boom".into()), None, None).unwrap();
        assert!(matches!(other.code, ErrorCode::Internal));
        assert!(!other.retryable);

        // Text that happens to match CompactionFailed Display must NOT map
        // when error_kind is absent (ISSUE-036: no string equality).
        let coincidental = crate::types::LitecodeError::CompactionFailed.to_string();
        let not_compaction =
            turn_error(&TurnEndReason::Error, &Some(coincidental), None, None).unwrap();
        assert!(
            matches!(not_compaction.code, ErrorCode::Internal),
            "string-only match must not yield CompactionFailed, got {:?}",
            not_compaction.code
        );
        assert!(!not_compaction.retryable);
    }
}

#[cfg(test)]
mod wp186_pending_permissions_tests {

    use crate::client_protocol::protocol::{
        BufferState, PermissionRequest, SessionSnapshot, WireTurnPhase,
    };
    use crate::permission::{AskKind, AskOption, AskQuestion};

    fn empty_snap() -> SessionSnapshot {
        SessionSnapshot {
            session_id: "s".into(),
            project: "p".into(),
            agent_id: "a".into(),
            model_id: None,
            api_model_id: String::new(),
            label: String::new(),
            buffer: BufferState {
                last_seq: -1,
                next_seq: 0,
                revision: 0,
            },
            turn: None,
            context_window: 0,
            context_token_breakdown: Default::default(),
            context_meter: Default::default(),
            context_envelope: Default::default(),
            compact_eligible: false,
            compaction: Default::default(),
            last_turn_token_stats: None,
            cumulative_token_stats: None,
            provider_billed_tokens: None,
            thinking_tier: "medium".into(),
            context_mode: "standard".into(),
            bash: None,
            todos: Vec::new(),
            memory: Vec::new(),
            pending_messages: Vec::new(),
            active_plan_path: None,
            llm_reconnect: None,
            pending_permissions: Vec::new(),
            acp_preset: None,
            acp_config_options: Vec::new(),
            acp_handoff_pending: false,
        }
    }

    #[test]
    fn snapshot_always_serializes_pending_permissions_even_when_empty() {
        let v = serde_json::to_value(empty_snap()).unwrap();
        let arr = v.get("pending_permissions").expect("field must be present");
        assert!(arr.is_array());
        assert_eq!(arr.as_array().unwrap().len(), 0);
    }

    #[test]
    fn snapshot_always_serializes_memory_even_when_empty() {
        let v = serde_json::to_value(empty_snap()).unwrap();
        let arr = v.get("memory").expect("memory field must be present");
        assert!(arr.is_array());
        assert_eq!(arr.as_array().unwrap().len(), 0);
    }

    #[test]
    fn wire_phase_writes_waiting_for_user() {
        let phase = WireTurnPhase::AwaitingPermission {
            tool: "ask_user".into(),
            rule_id: "ask_user".into(),
            summary: "q".into(),
        };
        let v = serde_json::to_value(&phase).unwrap();
        let obj = v.as_object().unwrap();
        assert!(
            obj.contains_key("waiting_for_user"),
            "write must use waiting_for_user, got {v}"
        );
        assert!(!obj.contains_key("awaiting_permission"));
    }

    #[test]
    fn pending_permissions_matches_frozen_shape_fields() {
        let req = PermissionRequest {
            session_id: "sess_example_001".into(),
            turn_id: "turn_example_001".into(),
            request_id: "req_ask_user_001".into(),
            tool: "ask_user".into(),
            rule_id: "ask_user".into(),
            summary: "Choose deploy target".into(),
            kind: AskKind::AskUser,
            free_text: false,
            questions: vec![AskQuestion {
                id: "q_env".into(),
                prompt: "Which environment?".into(),
                options: vec![
                    AskOption {
                        id: "staging".into(),
                        label: "Staging".into(),
                    },
                    AskOption {
                        id: "prod".into(),
                        label: "Production".into(),
                    },
                ],
                multi_select: false,
                free_text: true,
            }],
        };
        let mut snap = empty_snap();
        snap.pending_permissions = vec![req];
        let v = serde_json::to_value(&snap).unwrap();
        let item = &v["pending_permissions"][0];
        for key in [
            "session_id",
            "turn_id",
            "request_id",
            "tool",
            "rule_id",
            "summary",
            "kind",
        ] {
            assert!(item.get(key).is_some(), "missing {key}");
        }
        assert_eq!(item["kind"], "ask_user");
    }

    #[test]
    fn turn_awaiting_permission_derived_from_list_len() {
        let mut snap = empty_snap();
        assert!(snap.pending_permissions.is_empty());
        let derived = !snap.pending_permissions.is_empty();
        assert!(!derived);
        snap.pending_permissions.push(PermissionRequest {
            session_id: "s".into(),
            turn_id: "t".into(),
            request_id: "r".into(),
            tool: "bash".into(),
            rule_id: "bash.exec".into(),
            summary: "x".into(),
            kind: AskKind::Permission,
            free_text: false,
            questions: vec![],
        });
        assert!(!snap.pending_permissions.is_empty());
    }
}
