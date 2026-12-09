//! L1 persistence — session store and process-level session management.
//!
//! **Disk truth** is the session log: `seq` + product `kind` + kind-specific body.
//! `Item[]` is an AgentView projection, never log identity.
//!
//! **Schema policy:** delete-and-rebuild only. Half-old `sessions.db` shapes fail closed;
//! delete `.litecode/sessions.db` to recreate. Empty leftover `messages` may be DROP'd.

pub mod context_box;
pub mod data;
pub mod delete;
pub mod estimate;
pub mod event;
pub mod live;
pub mod manager;
pub mod media;
pub mod memory;
pub mod model;
pub mod owner;
pub mod pending;
pub mod service;
pub mod store;
pub mod surface;
pub mod task_state;
pub mod transcript_file;
pub mod view;
pub mod working;
pub mod workspace_lock;

pub use context_box::{
    ContextBox, ContextCommitEntry, ContextDelivery, ContextDisplay, ContextEventBody,
    ContextSpineView, ContextStateBody, ContextStateEntry, ContextStateUpdate,
    SYSTEM_REMINDER_CLOSE, SYSTEM_REMINDER_OPEN, Visibility, WakePolicy,
};
pub use crate::types::StopOrigin;
pub use data::{
    CommitReceipt, FaultKind, MutationId, ReadValue, SessionData, SessionDataReader,
    SessionMutation, SessionRead, SessionRevision, WRITER_QUEUE_CAPACITY,
    WriteOptions, WriterMetricsSnapshot, WriterState,
};
pub use estimate::{
    ItemTokenBreakdown, apply_prompt_overhead, autocompact_threshold, compute_token_breakdown,
    compute_token_estimate, count_text_tokens, truncate_text_tokens,
};
pub use event::{EventDraft, EventLog, EventType, Seq, SessionEvent};
pub use live::{LifecycleEvent, LiveTurn, TurnProgress};
pub use manager::{CancelOutcome, FollowUpOutcome, SessionManager, SessionRecord};
pub use memory::{MemoryEntry, SessionMemory};
pub use model::{
    CompactedBody, LogState, SESSION_LOG_SCHEMA_VERSION, SessionKind, SessionLogRow, SessionMeta,
};
pub use owner::SessionBotOwner;
pub use service::SessionService;
pub use store::{Session, SessionContextMeter, TranscriptRow};
pub use surface::{
    Surface, SurfaceOp, derive_messages, derive_transcript_items, fold_surface,
    project_working_payloads,
};
pub use task_state::{
    PlanRef, TaskReminders, TodoItem, TodoStatus, prune_stale_active_plan, render_todos,
};
pub use working::{CompactedView, CompactionCheckpoint, WorkingPayload, WorkingRow, project_items};
pub use workspace_lock::{WorkspaceLock, WorkspaceWriteLease};
