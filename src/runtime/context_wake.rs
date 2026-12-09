//! Unified idle auto-turn scheduler for waking context deliveries.
//!
//! Replaces separate bash/subagent auto-turn listeners. Probes only the kernel's
//! business-agnostic [`SessionService::has_waking_context`] predicate, reserves
//! a turn when a UI subscriber is attached and the session is idle, and spawns a
//! `TurnInput::Wake` turn whose request seam atomically commits the context box.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::permission::PermissionSink;
use crate::session::{LifecycleEvent, SessionService};
use crate::types::LitecodeError;

use super::{RuntimeHandle, TurnOptions};

pub enum ContextWakeDecision {
    Prepared {
        session_id: String,
        turn_id: String,
        primary_agent: String,
        project: String,
        sink: Arc<dyn PermissionSink>,
    },
    SkippedBusy,
    SkippedNoUi,
    SkippedNoPending,
    SkippedSessionGone,
}

/// Decide whether an idle, watched session should start a turn for waking context items.
pub fn try_begin_context_wake(
    runtime: &RuntimeHandle,
    service: &SessionService,
    workspace_root: &Path,
    session_id: &str,
) -> ContextWakeDecision {
    if session_id.is_empty() || session_id == "_" {
        return ContextWakeDecision::SkippedNoUi;
    }
    if service
        .meta(session_id)
        .ok()
        .and_then(|meta| meta.trashed_at)
        .is_some()
    {
        return ContextWakeDecision::SkippedSessionGone;
    }
    if !service.has_waking_context(session_id) {
        return ContextWakeDecision::SkippedNoPending;
    }
    if service.subscriber_count_blocking(session_id) == 0 {
        return ContextWakeDecision::SkippedNoUi;
    }
    if service.is_session_busy_blocking(session_id) {
        return ContextWakeDecision::SkippedBusy;
    }

    let default_primary = runtime.desired_primary_agent();
    let primary_agent =
        match service.resolve_primary_agent_for_session(runtime, session_id, default_primary) {
            Ok(id) => id,
            Err(_) => return ContextWakeDecision::SkippedSessionGone,
        };
    let project = service
        .project(session_id)
        .unwrap_or_else(|| workspace_root.display().to_string());
    let step_max = crate::agent::AGENT_MAX_STEPS;
    let turn_id = uuid::Uuid::new_v4().to_string();
    match service.reserve_auto_turn(session_id, turn_id.clone(), step_max, &primary_agent, &project)
    {
        Ok(_) => {}
        Err(LitecodeError::AgentAlreadyRunning) => return ContextWakeDecision::SkippedBusy,
        Err(_) => return ContextWakeDecision::SkippedSessionGone,
    }

    // Re-check after reserving: a concurrent seam may have committed and acked the box.
    if !service.has_waking_context(session_id) {
        service.release_auto_turn(session_id, &turn_id);
        return ContextWakeDecision::SkippedNoPending;
    }
    let sink = service.auto_turn_permission_sink(session_id);
    ContextWakeDecision::Prepared {
        session_id: session_id.to_string(),
        turn_id,
        primary_agent,
        project,
        sink,
    }
}

fn spawn_prepared(
    runtime: &RuntimeHandle,
    service: &Arc<SessionService>,
    decision: ContextWakeDecision,
) {
    let ContextWakeDecision::Prepared {
        session_id,
        turn_id,
        primary_agent,
        project,
        sink,
    } = decision
    else {
        return;
    };
    let service = Arc::clone(service);
    let handle = match service.spawn_auto_turn(
        runtime,
        session_id.clone(),
        super::TurnInput::Wake {
            anchor_user_seq: None,
        },
        sink,
        turn_id.clone(),
        TurnOptions::default(),
    ) {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!(%session_id, %error, "context wake auto-turn spawn failed");
            service.release_auto_turn(&session_id, &turn_id);
            return;
        }
    };
    let thread_service = Arc::clone(&service);
    let thread_session = session_id.clone();
    let thread_turn = turn_id.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("ctx-wake-{session_id}"))
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(error) => {
                    tracing::warn!(
                        session_id = %thread_session,
                        %error,
                        "context wake auto-turn runtime failed"
                    );
                    thread_service.release_auto_turn(&thread_session, &thread_turn);
                    return;
                }
            };
            if let Err(error) = rt.block_on(thread_service.start_auto_turn_with_handle(
                &thread_session,
                handle,
                &primary_agent,
                &project,
            )) {
                tracing::warn!(
                    session_id = %thread_session,
                    %error,
                    "context wake auto-turn start failed"
                );
                thread_service.release_auto_turn(&thread_session, &thread_turn);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%session_id, %error, "context wake auto-turn thread failed to spawn");
        service.release_auto_turn(&session_id, &turn_id);
    }
}

fn maybe_spawn_context_wake(
    runtime: &RwLock<RuntimeHandle>,
    service: &Arc<SessionService>,
    workspace_root: &Path,
    session_id: &str,
) {
    let snapshot = runtime.read().expect("runtime lock").clone();
    let decision = try_begin_context_wake(&snapshot, service, workspace_root, session_id);
    spawn_prepared(&snapshot, service, decision);
}

/// Install the single unified idle wake hook + post-turn flush for waking context items.
pub fn install_context_wake(
    runtime: Arc<RwLock<RuntimeHandle>>,
    service: Arc<SessionService>,
    workspace_root: PathBuf,
) {
    let rt_hook = Arc::downgrade(&runtime);
    let svc_hook = Arc::downgrade(&service);
    let root_hook = workspace_root.clone();
    service.set_context_wake_hook(Arc::new(move |session_id| {
        let (Some(runtime), Some(service)) = (rt_hook.upgrade(), svc_hook.upgrade()) else {
            return;
        };
        maybe_spawn_context_wake(&runtime, &service, &root_hook, session_id);
    }));

    let rt_life = Arc::downgrade(&runtime);
    let svc_life = Arc::downgrade(&service);
    service.on_lifecycle(move |event| match event {
        Ok(LifecycleEvent::TurnFinished { session_id, .. }) => {
            let (Some(runtime), Some(service)) = (rt_life.upgrade(), svc_life.upgrade()) else {
                return false;
            };
            maybe_spawn_context_wake(&runtime, &service, &workspace_root, &session_id);
            true
        }
        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
        Err(tokio::sync::broadcast::error::RecvError::Closed) => false,
    });
}
