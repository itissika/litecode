use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::runtime::observer::{InternalEnvelope, TurnPhase};

/// Coarse turn progress for reconnect and lifecycle broadcasts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnProgress {
    pub turn_id: String,
    pub phase: TurnPhase,
    pub step: u64,
    pub step_max: u32,
    pub started_at_ms: i64,
    /// Whether the running turn is currently blocked awaiting a permission grant.
    pub awaiting_permission: bool,
}

/// Active turn handle used while a fanout task is driving events.
#[derive(Debug)]
pub struct LiveTurn {
    pub turn_id: String,
    pub cancel: CancellationToken,
    pub progress: TurnProgress,
    pub event_tx: broadcast::Sender<InternalEnvelope>,
}

/// One-shot list activity for the current turn (not a continuous state).
///
/// Emitted when a reasoning / toolcall / text segment **starts**. Frontend
/// decides presentation; backend does not aggregate or attach content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStepKind {
    Reasoning,
    Toolcall,
    Text,
}

/// Process-level session lifecycle events (L2 projects to wire JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LifecycleEvent {
    SessionRemoved {
        session_id: String,
        /// WP-091 R7: parent of the removed session (None for roots).
        parent_session_id: Option<String>,
    },
    TurnStarted {
        session_id: String,
        progress: TurnProgress,
    },
    /// WP-091 R8 / P7: a session's aggregate status changed (pushed for
    /// parents whose `running_with_subagent` flips). `status` is the
    /// `SessionStatus::as_str` wire value.
    SessionStatusChanged { session_id: String, status: String },
    TurnProgress {
        session_id: String,
        progress: TurnProgress,
    },
    TurnFinished {
        session_id: String,
        progress: TurnProgress,
        /// Durable `turn/end.reason` when the log has it (`completed` / `cancelled` / `error` / `max_steps`).
        reason: Option<String>,
        /// WP-098: durable `turn/end.cancelled_by` (same value as persisted);
        /// `None` unless the turn was cancelled with a recorded origin.
        cancelled_by: Option<crate::types::StopOrigin>,
    },
    /// `sessions.last_message` / `last_assistant` changed — session list preview patch.
    SessionPreviewUpdated {
        session_id: String,
        preview: Option<String>,
        assistant_preview: Option<String>,
        updated_at: i64,
    },
    /// A durable session row was created (including subagent children).
    SessionAdded {
        session_id: String,
        project: String,
        agent_id: String,
        parent_session_id: Option<String>,
        parent_call_id: Option<String>,
        responsibility: String,
        updated_at: i64,
    },
    /// Discrete turn-step start (reasoning / toolcall / text). Not merged.
    TurnStep {
        session_id: String,
        kind: TurnStepKind,
        progress: TurnProgress,
    },
    /// A session's stored model was updated or cleared to stay in sync with runnable models.
    SessionModelChanged {
        session_id: String,
        model_id: Option<String>,
        api_model_id: String,
        label: String,
    },
}
