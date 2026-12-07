use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;

use crate::config::ResolvedConfig;
use crate::config::TurnGuard;
use crate::llm::reconnect::{LlmReconnect, LlmReconnectPhase};
use crate::runtime::RuntimeHandle;
use crate::runtime::TurnHandle;
use crate::runtime::observer::{
    CompactionFailKind, CompactionPhase, CompactionStage, CompactionTelemetry, CompactionTrigger,
    InternalEnvelope, InternalEvent, TurnEndReason, TurnPhase,
};
use crate::session::data::command::{MutationId, ReadValue, SessionMutation, SessionRead};
use crate::session::data::{SessionData, SessionDataReader};
use crate::session::event::{EventDraft, EventType};
use crate::session::live::{LifecycleEvent, TurnProgress};
use crate::session::memory::SessionMemory;
use crate::session::store::{
    ProviderUsage, ProviderUsageSeries, Session, SessionApply, SessionContextMeter, WorkspaceUsage,
};
use crate::session::task_state::{TaskReminders, prune_stale_active_plan};
use crate::types::{LitecodeError, Result};

/// One queued user message waiting for the turn's next request seam.
///
/// Process-local by contract: the queue is the live session's steering buffer,
/// it is never written as a SessionEvent, and a process restart drops it. The only
/// durable artifact of a queued message is the ordinary `item/user` row
/// written when the queue is consumed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingMessage {
    pub id: String,
    pub text: String,
    /// `litecode-media:` refs, in paste order. Empty for a text-only queue entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// Bot senders for this queue entry. Empty for human input.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<crate::types::MessageSource>,
}

/// One user message from a claimed queue: texts joined the way the client
/// seals the in-flight bubble (`"\n\n"`), images concatenated in order.
pub fn merge_pending(messages: &[PendingMessage]) -> crate::types::UserInput {
    crate::types::UserInput {
        text: messages
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n"),
        images: messages
            .iter()
            .flat_map(|message| message.images.iter().cloned())
            .collect(),
        sources: messages
            .iter()
            .flat_map(|message| message.sources.iter().cloned())
            .fold(Vec::new(), |mut sources, source| {
                if !sources.contains(&source) {
                    sources.push(source);
                }
                sources
            }),
    }
}

/// Live turn bookkeeping without wire types.
pub struct LiveTurnState {
    pub turn_id: String,
    pub cancel: CancellationToken,
    pub progress: TurnProgress,
    /// True after a cancel request while the runtime is still winding down.
    pub stopping: bool,
    /// WP-098: who requested the cancel (first writer wins).
    pub cancelled_by: Option<crate::types::StopOrigin>,
}

/// Process-local exclusive activity for one session.
///
/// The activity is reserved while holding `SessionManager::records`, before any
/// async work starts. This is the single check-and-set boundary shared by turns,
/// manual compaction, and destructive session operations.
enum SessionActivity {
    Idle,
    StartingTurn {
        turn_id: String,
        progress: TurnProgress,
        /// WP-090 R1: a cancel arrived before `start_turn` installed the
        /// RunningTurn; `start_turn` cancels the handle token immediately.
        cancel_requested: bool,
        /// WP-098: origin of the Starting-window cancel.
        cancelled_by: Option<crate::types::StopOrigin>,
    },
    RunningTurn(LiveTurnState),
    Exclusive {
        operation_id: String,
        kind: SessionOperationKind,
    },
}

/// Result of a single-lock cancel attempt on one session (WP-090 R1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    /// A RunningTurn existed; its token was cancelled and `stopping=true`.
    Running,
    /// A StartingTurn reservation existed; `cancel_requested=true` was recorded.
    Starting,
    /// Idle / Exclusive / unknown session: nothing to stop. No side effects.
    Idle,
}

/// WP-098 R-Q result of `enqueue_follow_up` / `cancel_and_follow_up`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowUpOutcome {
    /// Child idle: nothing queued; the caller starts the turn directly.
    Idle,
    /// Queued behind the live turn; 1-based position.
    Queued { position: usize },
}

/// Single-lock cancel body shared by `cancel_turn_sync` and
/// `cancel_and_follow_up`. First cancel origin wins.
fn cancel_locked(record: &mut SessionRecord, by: crate::types::StopOrigin) -> CancelOutcome {
    match &mut record.activity {
        SessionActivity::RunningTurn(live) => {
            live.stopping = true;
            live.cancelled_by.get_or_insert(by);
            live.cancel.cancel();
            CancelOutcome::Running
        }
        SessionActivity::StartingTurn {
            cancel_requested,
            cancelled_by,
            ..
        } => {
            *cancel_requested = true;
            cancelled_by.get_or_insert(by);
            CancelOutcome::Starting
        }
        SessionActivity::Idle | SessionActivity::Exclusive { .. } => CancelOutcome::Idle,
    }
}

impl CancelOutcome {
    /// true for Running | Starting (what `agent/cancel {"cancelled"}` reports).
    pub fn cancelled(self) -> bool {
        matches!(self, Self::Running | Self::Starting)
    }
}

/// WP-090 / WP-091 R8 hook: Runtime calls it after a turn activity transition
/// it owns has been decided (reservation→RunningTurn, reservation released,
/// turn finished). Always called **outside** the `records` lock, after the
/// matching lifecycle event (if any) has been emitted, on the transitioning
/// thread. Fires for child sessions too; parent aggregate
/// (`RunningWithSubagent`) is Session's to recompute.
pub type TurnStatusHook = Arc<dyn Fn(&str, SessionStatus) + Send + Sync>;

/// Public session status. `RunningWithSubagent` is the aggregate view for an
/// otherwise-idle parent whose subtree still has active turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStatus {
    Idle,
    Running,
    Stopping,
    RunningWithSubagent,
}

impl SessionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::RunningWithSubagent => "running_with_subagent",
        }
    }
}

/// Live child-session counts for the post-compaction reminder.
///
/// Counts only — ids, responsibilities, and results stay behind
/// `subagent_list`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildCounts {
    pub total: usize,
    pub running: usize,
}

/// One session's live activity, read from the process registry.
///
/// Durable session facts (last write, preview) live in `sessions.db`; only the
/// process knows which sessions hold a turn right now. Read-only projection for
/// the workspace panel: never written back, never a control channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionActivityRow {
    pub session_id: String,
    /// Own activity only. A parent whose child is running stays `Idle` here —
    /// the child row carries the running turn; use [`SessionManager::session_status`]
    /// for the promoted `RunningWithSubagent` view.
    pub status: SessionStatus,
    /// When the current turn started, while the session is occupied by one.
    pub turn_started_at_ms: Option<i64>,
    /// Current step of the running turn as `(step, step_max)`.
    pub step: Option<(u64, u32)>,
    pub agent_id: String,
    pub model_id: Option<String>,
    pub parent_session_id: Option<String>,
}

impl SessionActivity {
    fn status(&self) -> SessionStatus {
        match self {
            Self::Idle => SessionStatus::Idle,
            Self::StartingTurn { .. } => SessionStatus::Running,
            Self::RunningTurn(live) if live.stopping => SessionStatus::Stopping,
            Self::RunningTurn(_) => SessionStatus::Running,
            Self::Exclusive { .. } => SessionStatus::Running,
        }
    }

    fn is_turn(&self) -> bool {
        matches!(self, Self::StartingTurn { .. } | Self::RunningTurn(_))
    }

    fn is_busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    fn progress(&self) -> Option<&TurnProgress> {
        match self {
            Self::StartingTurn { progress, .. } => Some(progress),
            Self::RunningTurn(live) => Some(&live.progress),
            Self::Idle | Self::Exclusive { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionOperationKind {
    Revert,
    Delete,
}

/// RAII lease for a non-turn operation that must own an idle session across
/// async work. Dropping the lease releases only the matching operation.
pub struct SessionOperationLease {
    manager: Arc<SessionManager>,
    session_id: String,
    operation_id: String,
}

impl SessionOperationLease {
    pub fn operation_id(&self) -> &str {
        &self.operation_id
    }
}

impl Drop for SessionOperationLease {
    fn drop(&mut self) {
        self.manager
            .release_operation(&self.session_id, &self.operation_id);
    }
}

/// Why an episode ended without a committed result. Kept distinct from a
/// summary failure so telemetry and UI can tell "user/revert asked it to stop"
/// from "it tried and failed".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionCancelReason {
    Revert,
    Delete,
    OwnerDropped,
    /// The episode's own cancellation token fired (turn/runtime shutdown).
    External,
}

/// The one durable result an episode may produce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactionCommitKind {
    Checkpoint { seq: crate::session::event::Seq },
}

/// What the turn should do with a failed compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionFailureAction {
    /// Do not stop the turn here. The old surface may still be usable, or the
    /// committed surface is unverified and the session read decides.
    Continue,
    /// The surface is known bad; the turn cannot safely build/send its next request.
    StopTurn,
}

/// Terminal episode result. `Succeeded` always carries exactly one commit;
/// `Failed` and `Cancelled` never carry one. A `Failed` may still happen after
/// the durable commit when that commit could not deliver a verified surface;
/// it is not success, but `Continue` lets the session attempt the read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EpisodeOutcome {
    Succeeded {
        commit: CompactionCommitKind,
    },
    Failed {
        kind: CompactionFailKind,
        message: String,
        action: CompactionFailureAction,
    },
    Cancelled {
        reason: CompactionCancelReason,
    },
}

struct EpisodeDone {
    outcome: std::sync::Mutex<Option<EpisodeOutcome>>,
    cv: Condvar,
    tx: watch::Sender<Option<EpisodeOutcome>>,
}

impl EpisodeDone {
    fn new() -> Self {
        let (tx, _) = watch::channel(None);
        Self {
            outcome: std::sync::Mutex::new(None),
            cv: Condvar::new(),
            tx,
        }
    }

    fn complete(&self, outcome: EpisodeOutcome) {
        if let Ok(mut slot) = self.outcome.lock() {
            *slot = Some(outcome.clone());
            self.cv.notify_all();
        }
        let _ = self.tx.send(Some(outcome));
    }

    fn outcome(&self) -> Option<EpisodeOutcome> {
        self.outcome.lock().ok().and_then(|slot| slot.clone())
    }

    fn subscribe(&self) -> watch::Receiver<Option<EpisodeOutcome>> {
        self.tx.subscribe()
    }

    fn wait(&self) -> Option<EpisodeOutcome> {
        let mut slot = self.outcome.lock().ok()?;
        while slot.is_none() {
            slot = self.cv.wait(slot).ok()?;
        }
        slot.clone()
    }
}

/// The one session-owned compaction episode. There is no second owner: the
/// turn, manual path, and background worker all observe this record.
struct CompactionEpisode {
    id: String,
    trigger: CompactionTrigger,
    phase: CompactionPhase,
    at: Option<crate::session::event::Seq>,
    started_at_ms: i64,
    cancel: CancellationToken,
    done: Arc<EpisodeDone>,
    /// Telemetry from the lifecycle emitter's terminal, carried to the
    /// post-finish event so the last event still has measured token fields.
    terminal_telemetry: Option<CompactionTelemetry>,
}

/// Admission result for one episode. Dropping an unfinished lease records a
/// cancellation; a committed lease reports `Succeeded` only after its surface
/// was delivered. An unverified commit is reported as `Failed` with
/// `Continue`: it is not success, but the session may still try to read it.
pub struct CompactionEpisodeLease {
    manager: Arc<SessionManager>,
    session_id: String,
    id: String,
    finished: bool,
    committed: Option<CompactionCommitKind>,
    /// The committed surface has been read back and validated. A committed but
    /// undelivered lease must never become Succeeded.
    delivered: bool,
}

impl CompactionEpisodeLease {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn cancel_token(&self) -> CancellationToken {
        self.manager
            .records
            .lock()
            .unwrap()
            .get(&self.session_id)
            .and_then(|record| record.episode.as_ref())
            .filter(|episode| episode.id == self.id)
            .map(|episode| episode.cancel.clone())
            .unwrap_or_else(CancellationToken::new)
    }

    pub fn set_phase(&self, phase: CompactionPhase) {
        self.manager
            .set_compaction_phase(&self.session_id, &self.id, phase);
    }

    pub fn set_at(&self, at: crate::session::event::Seq) {
        self.manager
            .set_compaction_at(&self.session_id, &self.id, at);
    }

    pub fn mark_committed(&mut self, commit: CompactionCommitKind) {
        self.committed = Some(commit);
        self.delivered = false;
    }

    pub fn mark_delivered(&mut self) {
        self.delivered = self.committed.is_some();
    }

    pub fn committed_kind(&self) -> Option<CompactionCommitKind> {
        self.committed.clone()
    }

    pub fn is_delivered(&self) -> bool {
        self.delivered
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Returns true when this lease was the owner that finished the episode.
    pub fn finish(&mut self, outcome: EpisodeOutcome) -> bool {
        if self.finished {
            return false;
        }
        self.finished = true;
        self.manager
            .finish_compaction_episode(&self.session_id, &self.id, outcome)
    }
}

impl Drop for CompactionEpisodeLease {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let outcome = match self.committed.take() {
            Some(commit) if self.delivered => EpisodeOutcome::Succeeded { commit },
            Some(_) => EpisodeOutcome::Failed {
                kind: CompactionFailKind::Failed,
                message: "compaction committed but its surface was not verified".into(),
                action: CompactionFailureAction::Continue,
            },
            None => EpisodeOutcome::Cancelled {
                reason: CompactionCancelReason::OwnerDropped,
            },
        };
        self.manager
            .finish_compaction_episode(&self.session_id, &self.id, outcome);
    }
}

/// Client-facing projection of the active episode. The manager still owns the
/// full record; this type contains no admission logic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCompactionProjection {
    pub id: String,
    pub trigger: CompactionTrigger,
    pub phase: CompactionPhase,
    pub at: Option<crate::session::event::Seq>,
    pub started_at_ms: i64,
}

/// Session-level compaction state. `revision` is monotonic and bumps on every
/// transition, so a client can drop a snapshot older than the event it has
/// already applied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompactionStateSnapshot {
    pub revision: u64,
    pub active: Option<ActiveCompactionProjection>,
}

/// One session: exclusive activity + L2 subscription fanout + committed revision.
pub struct SessionRecord {
    pub revision: u64,
    pub task_state: TaskReminders,
    activity: SessionActivity,
    /// Revert requested while a turn is winding down. `finish_turn` transfers
    /// ownership directly to this exclusive operation without exposing Idle.
    pending_revert: Option<String>,
    /// Always present so L2 can subscribe before a turn starts.
    event_tx: broadcast::Sender<InternalEnvelope>,
    /// Ring buffer for reconnect replay (cleared on next start_turn).
    event_buffer: VecDeque<InternalEnvelope>,
    /// Queued user messages for the live turn. Outlives a turn (a cancel keeps
    /// the queue for the follow-up flush) but never touches the session log.
    pending_messages: Vec<PendingMessage>,
    /// B: asks owned by this process's live turn. Never hydrated from the DB;
    /// the sidecar row is a mirror for seal repair and the turn-end clear.
    pending_permissions: Vec<crate::session::pending::PendingPermissionRecord>,
    /// WP-098 R-Q: child follow-up turns. Separate from `pending_messages`,
    /// never claimed at a step seam, memory-only (ISSUE on restart loss).
    follow_ups: VecDeque<crate::types::UserInput>,
    subscriber_count: usize,
    /// Sticky agent selection — isomorphic with `sessions.agent_id`.
    pub agent_id: String,
    /// Sticky model catalog id — isomorphic with `sessions.model_id` (NULL = unset).
    pub model_id: Option<String>,
    /// Platform thinking tier — isomorphic with `sessions.thinking_tier`.
    pub thinking_tier: crate::platform_knobs::ThinkingTier,
    /// Platform context mode — isomorphic with `sessions.context_mode`.
    pub context_mode: crate::platform_knobs::ContextMode,
    /// Parent session when this is a subagent child; `None` for root sessions.
    pub parent_session_id: Option<String>,
    /// Parent `function_call.call_id` that launched this child.
    pub parent_call_id: Option<String>,
    pub project: Option<String>,
    last_permission_sink: Option<Arc<dyn crate::permission::PermissionSink>>,
    /// Files this process has seen the session touch. Not durable.
    file_tracker: crate::reminder::FileTracker,
    /// Last reconnect bubble that should survive a refresh. Not a log row.
    llm_reconnect: Option<LlmReconnect>,
    /// Process-lifetime compaction state; the lifecycle emitter is the single
    /// writer and every transition bumps `compaction_revision`.
    compaction_revision: u64,
    /// The one compaction episode. There is no second record.
    episode: Option<CompactionEpisode>,
    last_episode: Option<(String, EpisodeOutcome)>,
}

impl SessionRecord {
    fn from_meta(
        meta: &crate::session::model::SessionMeta,
        task_state: TaskReminders,
        revision: u64,
    ) -> Self {
        let (event_tx, _) = broadcast::channel(256);
        Self {
            revision,
            task_state,
            activity: SessionActivity::Idle,
            pending_revert: None,
            event_tx,
            event_buffer: VecDeque::new(),
            pending_messages: Vec::new(),
            pending_permissions: Vec::new(),
            follow_ups: VecDeque::new(),
            subscriber_count: 0,
            agent_id: meta.agent_id.clone(),
            model_id: meta.model_id.clone(),
            thinking_tier: crate::platform_knobs::ThinkingTier::parse(&meta.thinking_tier)
                .unwrap_or_default(),
            context_mode: crate::platform_knobs::ContextMode::parse(&meta.context_mode)
                .unwrap_or_default(),
            parent_session_id: meta.parent_session_id.clone(),
            parent_call_id: meta.parent_call_id.clone(),
            project: Some(meta.project.clone()),
            last_permission_sink: None,
            file_tracker: crate::reminder::FileTracker::default(),
            llm_reconnect: None,
            compaction_revision: 0,
            episode: None,
            last_episode: None,
        }
    }

    fn note_internal(&mut self, event: &InternalEvent) {
        match event {
            InternalEvent::LlmReconnect(notice) => {
                self.llm_reconnect = notice.retained();
            }
            InternalEvent::TurnStarted { .. } => {
                self.llm_reconnect = None;
            }
            InternalEvent::TurnCompleted { reason, .. } => {
                let keep = *reason == TurnEndReason::Error
                    && matches!(
                        self.llm_reconnect,
                        Some(LlmReconnect {
                            phase: LlmReconnectPhase::Failed,
                            ..
                        })
                    );
                if !keep {
                    self.llm_reconnect = None;
                }
            }
            _ => {}
        }
    }
}

/// Process-level manager: registry of sessions (durable + live). No wire types.
pub struct SessionManager {
    records: std::sync::Mutex<HashMap<String, SessionRecord>>,
    /// Session-level permission routes. A running turn's bridge follows the
    /// connection currently bound here, so a reconnect does not strand it.
    permission_routes: std::sync::Mutex<HashMap<String, crate::permission::PermissionRoute>>,
    activity_changed: Condvar,
    /// Async twin of [`Self::activity_changed`]. `try_begin_revert` awaits this
    /// instead of parking a Tokio worker on the `Condvar`; every place that
    /// calls `activity_changed.notify_all()` also calls
    /// `activity_notify.notify_waiters()`.
    activity_notify: tokio::sync::Notify,
    /// Process-wide settings write gate. `begin_turn` only from
    /// `reserve_turn` / `reserve_turn_and_claim_pending` / `begin_turn`;
    /// `end_turn` only from `release_turn_reservation` / `finish_turn` /
    /// `try_begin_revert`(StartingTurn) / `remove_session`. Fanout spawn
    /// failure must call `finish_turn` so this counter cannot stick.
    pub turn_guard: Arc<TurnGuard>,
    data: Arc<SessionData>,
    /// Keeps a test-created lease alive for the manager's writer lifetime.
    _test_lease: Option<crate::session::WorkspaceWriteLease>,
    lifecycle_tx: broadcast::Sender<LifecycleEvent>,
    /// WP-090: optional turn status hook (default none = no-op). Session installs.
    turn_status_hook: std::sync::RwLock<Option<TurnStatusHook>>,
    /// Derived session -> bot identity. Shared by every `SessionService` built
    /// on this manager; the bot directory remains the authority.
    bot_owners: std::sync::RwLock<HashMap<String, super::SessionBotOwner>>,
    /// WP-166: flips to `true` once, when the first `session/list` or
    /// `session/new` reply has been emitted on any connection. P2 startup work
    /// (session-index first tick, empty-session GC) waits on it.
    startup_settled: tokio::sync::watch::Sender<bool>,
    /// Test-only: next `start_turn` pretends fanout thread spawn failed.
    #[cfg(test)]
    fail_next_fanout_spawn: std::sync::atomic::AtomicBool,
}

/// WP-166 tests: park `resume_session` for one session id so a test can hold a
/// `session/subscribe` mid-replay. Compiled only under `cfg(test)`.
#[cfg(test)]
pub(crate) mod resume_gate_for_test {
    use std::collections::HashMap;
    use std::sync::{Arc, LazyLock, Mutex};

    pub(crate) struct Gate {
        pub(crate) entered: tokio::sync::Notify,
        pub(crate) release: tokio::sync::Semaphore,
    }

    static GATES: LazyLock<Mutex<HashMap<String, Arc<Gate>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    /// Install a closed gate for `session_id`; the next resume parks on it.
    pub(crate) fn install(session_id: &str) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
        });
        GATES
            .lock()
            .unwrap()
            .insert(session_id.to_string(), Arc::clone(&gate));
        gate
    }

    pub(crate) async fn wait(session_id: &str) {
        let gate = GATES.lock().unwrap().remove(session_id);
        if let Some(gate) = gate {
            gate.entered.notify_one();
            let _ = gate.release.acquire().await;
        }
    }
}

const EVENT_BUFFER_CAPACITY: usize = 1024;
pub const EMPTY_SESSION_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

impl SessionManager {
    /// Test-only convenience constructor. Production must inject `SessionData`
    /// through [`SessionManager::from_data`] so the workspace lease remains
    /// owned by the process root.
    pub fn new_for_test(turn_guard: Arc<TurnGuard>, db_path: String) -> Self {
        let (data, test_lease) = if db_path.is_empty() {
            (
                SessionData::open_ephemeral().expect("ephemeral sessions.db"),
                None,
            )
        } else {
            let root = std::path::Path::new(&db_path)
                .parent()
                .expect("sessions.db parent");
            let lease = crate::session::WorkspaceWriteLease::acquire(root)
                .expect("acquire test workspace lease");
            let data = SessionData::open(&lease, std::path::Path::new(&db_path))
                .expect("open sessions.db");
            (data, Some(lease))
        };
        let (lifecycle_tx, _) = broadcast::channel(256);
        Self {
            records: std::sync::Mutex::new(HashMap::new()),
            permission_routes: std::sync::Mutex::new(HashMap::new()),
            activity_changed: Condvar::new(),
            activity_notify: tokio::sync::Notify::new(),
            turn_guard,
            data,
            _test_lease: test_lease,
            lifecycle_tx,
            turn_status_hook: std::sync::RwLock::new(None),
            bot_owners: std::sync::RwLock::new(HashMap::new()),
            startup_settled: tokio::sync::watch::Sender::new(false),
            #[cfg(test)]
            fail_next_fanout_spawn: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn from_data(turn_guard: Arc<TurnGuard>, data: Arc<SessionData>) -> Self {
        let (lifecycle_tx, _) = broadcast::channel(256);
        let manager = Self {
            records: std::sync::Mutex::new(HashMap::new()),
            permission_routes: std::sync::Mutex::new(HashMap::new()),
            activity_changed: Condvar::new(),
            activity_notify: tokio::sync::Notify::new(),
            turn_guard,
            data,
            _test_lease: None,
            lifecycle_tx,
            turn_status_hook: std::sync::RwLock::new(None),
            bot_owners: std::sync::RwLock::new(HashMap::new()),
            startup_settled: tokio::sync::watch::Sender::new(false),
            #[cfg(test)]
            fail_next_fanout_spawn: std::sync::atomic::AtomicBool::new(false),
        };
        let orphans = manager.remove_orphan_child_sessions();
        if orphans > 0 {
            tracing::warn!(removed = orphans, "removed orphan subagent sessions");
        }
        manager
    }

    pub fn data(&self) -> &Arc<SessionData> {
        &self.data
    }

    /// Shared derived query: which bot owns this ordinary session.
    pub fn bot_owner_for_session(&self, session_id: &str) -> Option<super::SessionBotOwner> {
        if session_id.is_empty() {
            return None;
        }
        self.bot_owners
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .get(session_id)
            .cloned()
    }

    pub(crate) fn replace_bot_owners(
        &self,
        owners: impl IntoIterator<Item = super::SessionBotOwner>,
    ) {
        let next: HashMap<String, super::SessionBotOwner> = owners
            .into_iter()
            .filter(|owner| !owner.session_id.is_empty())
            .map(|owner| (owner.session_id.clone(), owner))
            .collect();
        *self
            .bot_owners
            .write()
            .unwrap_or_else(|error| error.into_inner()) = next;
    }

    pub(crate) fn upsert_bot_owner(&self, owner: super::SessionBotOwner) {
        if owner.session_id.is_empty() {
            return;
        }
        self.bot_owners
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .insert(owner.session_id.clone(), owner);
    }

    pub(crate) fn remove_bot_owner(&self, session_id: &str) {
        if session_id.is_empty() {
            return;
        }
        self.bot_owners
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .remove(session_id);
    }

    pub(crate) fn is_bot_id(&self, bot_id: &str) -> bool {
        !bot_id.is_empty()
            && self
                .bot_owners
                .read()
                .unwrap_or_else(|error| error.into_inner())
                .values()
                .any(|owner| owner.bot_id == bot_id)
    }

    /// Test-only: next `start_turn` rolls back as if fanout thread spawn failed.
    #[cfg(test)]
    pub fn inject_fanout_spawn_failure(&self) {
        self.fail_next_fanout_spawn
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub fn reader(&self) -> SessionDataReader {
        self.data.reader()
    }

    /// Current workspace sessions DB path.
    pub fn db_path(&self) -> String {
        self.data.path().display().to_string()
    }

    fn expected_revision(&self, session_id: &str) -> u64 {
        // The durable revision is the CAS authority.  A manager may observe a
        // receipt produced by a different in-process adapter after a restart
        // or during transition, so its hot record is only a post-commit cache.
        self.data.revision_blocking(session_id).unwrap_or(0)
    }

    /// Async twin of [`Self::expected_revision`] for `async fn` bodies: the
    /// async methods below must not park a Tokio worker on a SQLite read
    /// either. A failed read is `0`, exactly like the blocking twin.
    async fn expected_revision_async(&self, session_id: &str) -> u64 {
        self.data.revision(session_id).await.unwrap_or(0)
    }

    fn note_receipt(&self, receipt: &crate::session::data::command::CommitReceipt) {
        if receipt.session_id.is_empty() {
            return;
        }
        if let Some(record) = self
            .records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&receipt.session_id)
        {
            record.revision = receipt.revision;
        }
    }

    pub fn mutate_blocking(
        &self,
        mutation: SessionMutation,
    ) -> Result<crate::session::data::command::CommitReceipt> {
        let receipt = self.data.mutate_blocking(mutation)?;
        self.note_receipt(&receipt);
        Ok(receipt)
    }

    /// Async twin of [`Self::mutate_blocking`]. Prefer this from `async fn`:
    /// it awaits the writer actor instead of parking a Tokio worker on a
    /// blocking send/recv pair.
    pub async fn mutate(
        &self,
        mutation: SessionMutation,
    ) -> Result<crate::session::data::command::CommitReceipt> {
        let receipt = self.data.mutate(mutation).await?;
        self.note_receipt(&receipt);
        Ok(receipt)
    }

    /// WP-166: record that the first `session/list` / `session/new` reply went
    /// out. Idempotent; only the first call has an effect.
    pub fn mark_startup_settled(&self) {
        self.startup_settled.send_if_modified(|settled| {
            if *settled {
                false
            } else {
                *settled = true;
                true
            }
        });
    }

    pub fn is_startup_settled(&self) -> bool {
        *self.startup_settled.borrow()
    }

    /// WP-166: resolves once [`Self::mark_startup_settled`] has been called
    /// (immediately if it already was). No timeout: P2 work starts only after
    /// the client has its list / new reply.
    pub async fn wait_startup_settled(&self) {
        let mut rx = self.startup_settled.subscribe();
        let _ = rx.wait_for(|settled| *settled).await;
    }

    /// Private in-memory registry for tests that need an isolated manager
    /// without a workspace DB path.
    #[cfg(test)]
    pub fn ephemeral_registry() -> Self {
        Self::new_for_test(Arc::new(TurnGuard::new()), String::new())
    }

    pub fn insert_session_for_test(&self, session_id: &str) {
        let meta = self.data.meta_blocking(session_id).unwrap_or_else(|_| {
            crate::session::model::SessionMeta {
                id: session_id.to_string(),
                project: String::new(),
                created_at: 0,
                parent_session_id: None,
                parent_call_id: None,
                responsibility: String::new(),
                subagent_depth: 0,
                agent_id: "default".into(),
                model_id: None,
                thinking_tier: "medium".into(),
                context_mode: "standard".into(),
                updated_at: 0,
                compacted_seq: None,
                spine_from: 0,
                todos: Vec::new(),
                plan_slug: None,
                plan_revision: None,
                preview: String::new(),
                title: None,
                folder_id: None,
                trashed_at: None,
            }
        });
        let revision = self.data.revision_blocking(session_id).unwrap_or(0);
        let record = SessionRecord::from_meta(
            &meta,
            crate::session::task_state::TaskReminders::default(),
            revision,
        );
        self.records
            .lock()
            .unwrap()
            .insert(session_id.to_string(), record);
    }

    pub fn subscribe_lifecycle(&self) -> broadcast::Receiver<LifecycleEvent> {
        self.lifecycle_tx.subscribe()
    }

    /// Whether `session_id` is a persisted subagent child (has a parent).
    pub fn is_child_session(&self, session_id: &str) -> bool {
        if let Some(record) = self.records.lock().unwrap().get(session_id) {
            return record.parent_session_id.is_some();
        }
        self.data
            .meta_blocking(session_id)
            .map(|m| m.parent_session_id.is_some())
            .unwrap_or(false)
    }

    fn emit_lifecycle(&self, event: LifecycleEvent) {
        let _ = self.lifecycle_tx.send(event);
    }

    pub async fn open_session(
        &self,
        project: &str,
        agent_id: &str,
        model_id: Option<&str>,
    ) -> Result<String> {
        let receipt = self
            .mutate(SessionMutation::Create {
                operation_id: MutationId::new(),
                project: project.to_string(),
                agent_id: agent_id.to_string(),
                model_id: model_id.map(|s| s.to_string()),
                parent_session_id: None,
                parent_call_id: None,
                responsibility: String::new(),
            })
            .await?;
        let sid = receipt.session_id.clone();
        let meta = self.data.meta(&sid).await?;
        let mut task_state = TaskReminders {
            todos: meta
                .todos
                .iter()
                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                .collect(),
            active_plan: meta.plan_slug.as_ref().map(|slug| {
                crate::session::task_state::PlanRef::with_revision(slug, meta.plan_revision.clone())
            }),
        };
        let mut revision = receipt.revision;
        let plan_dir = self.plan_dir_path();
        if prune_stale_active_plan(&mut task_state, &plan_dir) {
            match self
                .mutate(SessionMutation::SaveTaskState {
                    session_id: sid.clone(),
                    expected_revision: revision,
                    operation_id: MutationId::new(),
                    state: task_state.clone(),
                })
                .await
            {
                // Record is not in `records` yet, so note_receipt cannot sync it (S1).
                Ok(saved) => revision = saved.revision,
                Err(e) => {
                    tracing::warn!(error = %e, "failed to persist pruned active plan on open")
                }
            }
        }
        self.record_opened_session(&sid, &meta, task_state, revision, project);
        Ok(sid)
    }

    pub fn open_session_sync(
        &self,
        project: &str,
        agent_id: &str,
        model_id: Option<&str>,
    ) -> Result<String> {
        let receipt = self.mutate_blocking(SessionMutation::Create {
            operation_id: MutationId::new(),
            project: project.to_string(),
            agent_id: agent_id.to_string(),
            model_id: model_id.map(|s| s.to_string()),
            parent_session_id: None,
            parent_call_id: None,
            responsibility: String::new(),
        })?;
        let sid = receipt.session_id.clone();
        let meta = self.data.meta_blocking(&sid)?;
        let mut task_state = TaskReminders {
            todos: meta
                .todos
                .iter()
                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                .collect(),
            active_plan: meta.plan_slug.as_ref().map(|slug| {
                crate::session::task_state::PlanRef::with_revision(slug, meta.plan_revision.clone())
            }),
        };
        let mut revision = receipt.revision;
        let plan_dir = self.plan_dir_path();
        if prune_stale_active_plan(&mut task_state, &plan_dir) {
            match self.mutate_blocking(SessionMutation::SaveTaskState {
                session_id: sid.clone(),
                expected_revision: revision,
                operation_id: MutationId::new(),
                state: task_state.clone(),
            }) {
                // Record is not in `records` yet, so note_receipt cannot sync it (S1).
                Ok(saved) => revision = saved.revision,
                Err(e) => {
                    tracing::warn!(error = %e, "failed to persist pruned active plan on open")
                }
            }
        }
        self.record_opened_session(&sid, &meta, task_state, revision, project);
        Ok(sid)
    }

    /// Register a created row and announce it to the lifecycle bus.
    fn record_opened_session(
        &self,
        sid: &str,
        meta: &crate::session::model::SessionMeta,
        task_state: TaskReminders,
        revision: u64,
        project: &str,
    ) {
        let mut record = SessionRecord::from_meta(meta, task_state, revision);
        record.project = Some(project.to_string());
        self.records
            .lock()
            .unwrap()
            .insert(sid.to_string(), record);
        // Align incremental `created` with `SessionListRow::is_listed`:
        // child sessions enter the list immediately, while an empty root
        // session stays unlisted until it has content, a turn, a title, or a folder.
        if meta.parent_session_id.is_some() {
            self.emit_lifecycle(LifecycleEvent::SessionAdded {
                session_id: sid.to_string(),
                project: project.to_string(),
                agent_id: meta.agent_id.clone(),
                parent_session_id: meta.parent_session_id.clone(),
                parent_call_id: meta.parent_call_id.clone(),
                responsibility: meta.responsibility.clone(),
                updated_at: meta.updated_at,
            });
        }
    }

    /// Open a durable child session linked to a parent `subagent_launch` call.
    pub async fn open_child_session(
        &self,
        project: &str,
        agent_id: &str,
        model_id: Option<&str>,
        parent_session_id: &str,
        parent_call_id: &str,
    ) -> Result<String> {
        self.open_child_session_with_responsibility(
            project,
            agent_id,
            model_id,
            parent_session_id,
            parent_call_id,
            "",
        )
        .await
    }

    pub async fn open_child_session_with_responsibility(
        &self,
        project: &str,
        agent_id: &str,
        model_id: Option<&str>,
        parent_session_id: &str,
        parent_call_id: &str,
        responsibility: &str,
    ) -> Result<String> {
        if self.db_path().is_empty() || self.db_path() == ":memory:" {
            return Err(LitecodeError::ToolExecution(
                "open_child_session requires a workspace SessionManager".into(),
            ));
        }
        let receipt = self
            .mutate(SessionMutation::Create {
                operation_id: MutationId::new(),
                project: project.to_string(),
                agent_id: agent_id.to_string(),
                model_id: model_id.map(|s| s.to_string()),
                parent_session_id: Some(parent_session_id.to_string()),
                parent_call_id: Some(parent_call_id.to_string()),
                responsibility: responsibility.to_string(),
            })
            .await?;
        let sid = receipt.session_id.clone();
        let meta = self.data.meta(&sid).await?;
        let mut task_state = TaskReminders::default();
        let mut revision = receipt.revision;
        let plan_dir = self.plan_dir_path();
        if prune_stale_active_plan(&mut task_state, &plan_dir) {
            match self
                .mutate(SessionMutation::SaveTaskState {
                    session_id: sid.clone(),
                    expected_revision: revision,
                    operation_id: MutationId::new(),
                    state: task_state.clone(),
                })
                .await
            {
                // Record is not in `records` yet, so note_receipt cannot sync it (S1).
                Ok(saved) => revision = saved.revision,
                Err(e) => {
                    tracing::warn!(error = %e, "failed to persist pruned active plan on open")
                }
            }
        }
        self.record_opened_session(&sid, &meta, task_state, revision, project);
        Ok(sid)
    }

    pub async fn resume_session(&self, session_id: &str) -> Result<()> {
        #[cfg(test)]
        resume_gate_for_test::wait(session_id).await;
        // P1-7: the registry lock is the one process-wide lock every session
        // shares. Holding it across the SQLite reads below (and the optional
        // `synchronous=FULL` write after them) serialized all parallel
        // subscribes behind one disk round trip. Nothing is held here except
        // this fast membership probe.
        if self.records.lock().unwrap().contains_key(session_id) {
            return Ok(());
        }
        let meta = self.data.meta(session_id).await?;
        let mut revision = self.data.revision(session_id).await.unwrap_or(0);
        let mut task_state = TaskReminders {
            todos: meta
                .todos
                .iter()
                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                .collect(),
            active_plan: meta.plan_slug.as_ref().map(|slug| {
                crate::session::task_state::PlanRef::with_revision(slug, meta.plan_revision.clone())
            }),
        };
        let plan_dir = self.plan_dir_path();
        if prune_stale_active_plan(&mut task_state, &plan_dir) {
            // No lock is held, so this is the ordinary async path: the write
            // queues on the writer actor and the caller awaits it.
            match self
                .data
                .mutate(SessionMutation::SaveTaskState {
                    session_id: session_id.to_string(),
                    expected_revision: revision,
                    operation_id: MutationId::new(),
                    state: task_state.clone(),
                })
                .await
            {
                // Record is not in `records` yet, so note_receipt cannot sync it (S1).
                Ok(saved) => revision = saved.revision,
                Err(e) => {
                    tracing::warn!(error = %e, "failed to persist pruned active plan on open")
                }
            }
        }
        let mut record = SessionRecord::from_meta(&meta, task_state, revision);
        record.project = None;
        // B: the sidecar is a live-turn marker. A resumed session has no live
        // turn in this process, so it must not rehydrate a card from the DB.
        // Re-check under the lock: a concurrent resume may have won the race
        // while this one was reading. First insert wins; both agree on content.
        let mut records = self.records.lock().unwrap();
        if !records.contains_key(session_id) {
            records.insert(session_id.to_string(), record);
        }
        Ok(())
    }

    pub async fn ensure_entry(&self, session_id: &str) -> Result<()> {
        if self.records.lock().unwrap().contains_key(session_id) {
            return Ok(());
        }
        self.resume_session(session_id).await
    }

    pub fn entry_buffer_len(&self, session_id: &str) -> usize {
        self.data
            .working_set_blocking(session_id)
            .map(|rows| rows.len())
            .unwrap_or(0)
    }

    pub fn entry_truncate_epoch(&self, session_id: &str) -> u64 {
        self.data.truncate_epoch_blocking(session_id).unwrap_or(0)
    }

    pub fn entry_wire_seq_cursor(&self, session_id: &str) -> (i64, u64) {
        match self.data.seq_cursor_blocking(session_id) {
            Ok(cursor) => cursor,
            Err(_) => (-1, 0),
        }
    }

    pub fn entry_load_events_range(
        &self,
        session_id: &str,
        from_seq: crate::session::event::Seq,
        to_seq: crate::session::event::Seq,
    ) -> Result<Vec<crate::session::event::SessionEvent>> {
        self.data
            .events_range_blocking(session_id, from_seq as i64, to_seq as i64)
    }

    pub async fn entry_revert_to_user_anchor(&self, session_id: &str, seq: i64) -> Result<()> {
        let expected = self.expected_revision_async(session_id).await;
        self.mutate(SessionMutation::Apply {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            op: SessionApply::Truncate { anchor_seq: seq },
        })
        .await?;
        Ok(())
    }

    pub fn entry_user_anchor_window(
        &self,
        session_id: &str,
        anchor_seq: Option<i64>,
        before: i64,
        after: i64,
    ) -> Result<crate::session::data::command::UserAnchorWindow> {
        match self.data.read_blocking(SessionRead::UserAnchors {
            session_id: session_id.to_string(),
            anchor_seq,
            before,
            after,
        })? {
            ReadValue::UserAnchors(window) => Ok(window),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected user anchors".into(),
            )),
        }
    }

    pub fn entry_user_detail_count(&self, session_id: &str) -> Result<i64> {
        match self.data.read_blocking(SessionRead::UserDetailCount {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Count(n) => Ok(n),
            _ => Err(LitecodeError::SessionStorage("unexpected count".into())),
        }
    }

    #[doc(hidden)]
    pub fn records_lock_free(&self) -> bool {
        self.records.try_lock().is_ok()
    }

    pub async fn save_task_state(&self, session_id: &str) -> anyhow::Result<()> {
        let state = {
            let records = self.records.lock().unwrap();
            let entry = records
                .get(session_id)
                .ok_or_else(|| anyhow::anyhow!("session entry not found: {}", session_id))?;
            entry.task_state.clone()
        };
        let expected = self.expected_revision_async(session_id).await;
        self.mutate(SessionMutation::SaveTaskState {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            state,
        })
        .await?;
        Ok(())
    }

    /// Load the current session-scoped memory document.
    pub fn load_memory(&self, session_id: &str) -> Result<SessionMemory> {
        self.data.memory_blocking(session_id)
    }

    /// Async twin of [`Self::load_memory`].
    pub async fn load_memory_async(&self, session_id: &str) -> Result<SessionMemory> {
        self.data.memory(session_id).await
    }

    /// Read-modify-write memory under the durable revision CAS. A conflict
    /// means another writer (for example a parallel tool call) got there first,
    /// so re-read and re-apply instead of overwriting their entries.
    pub async fn update_memory<F, T>(
        &self,
        session_id: &str,
        mut apply: F,
    ) -> Result<(SessionMemory, T)>
    where
        F: FnMut(&mut SessionMemory) -> Result<T>,
    {
        for attempt in 0..3 {
            // Read the CAS revision before the snapshot. If a writer commits
            // between the two reads, the snapshot is newer than `expected` and
            // the save conflicts instead of overwriting that writer.
            let expected = self.expected_revision_async(session_id).await;
            let mut memory = self.load_memory_async(session_id).await?;
            let value = apply(&mut memory)?;
            match self
                .mutate(SessionMutation::SaveMemory {
                    session_id: session_id.to_string(),
                    expected_revision: expected,
                    operation_id: MutationId::new(),
                    memory: memory.clone(),
                })
                .await
            {
                Ok(_) => {
                    self.publish_internal(
                        session_id,
                        InternalEvent::MemoryUpdated {
                            entries: memory.entries.clone(),
                        },
                    );
                    return Ok((memory, value));
                }
                Err(LitecodeError::SessionConflict { .. }) if attempt < 2 => continue,
                Err(e) => return Err(e),
            }
        }
        Err(LitecodeError::SessionStorage(
            "session memory update conflicted repeatedly".into(),
        ))
    }

    /// Workspace-owned plan directory for this manager's `.litecode` root.
    pub fn plan_dir_path(&self) -> std::path::PathBuf {
        self.data_root_path().join("plan")
    }

    /// One settled `read` / `write` / `edit` of the active plan file.
    ///
    /// Direct and nested calls both reach this from the shared tool entry, and
    /// all three name the file `path`.
    pub fn note_plan_tool_touch(
        self: &Arc<Self>,
        session_id: &str,
        call: &crate::types::FunctionToolCall,
    ) {
        let Ok(args) = serde_json::from_str::<serde_json::Value>(&call.arguments) else {
            return;
        };
        let raw = match call.name.as_str() {
            "read" | "write" | "edit" => args.get("path"),
            _ => return,
        };
        let Some(raw) = raw.and_then(|value| value.as_str()) else {
            return;
        };
        let Ok(Some(plan)) =
            self.with_entry_task_state(session_id, |state| Ok(state.active_plan.clone()))
        else {
            return;
        };
        let normalized = raw.replace('\\', "/");
        if !normalized
            .trim_start_matches("./")
            .ends_with(plan.relative_path.as_str())
        {
            return;
        }
        let path = self.plan_dir_path().join(format!("{}.md", plan.slug));
        let Some(revision) = crate::session::task_state::plan_file_revision(&path) else {
            return;
        };
        // This runs inside the sync `PlanTouch` callback the tool executor
        // invokes from a Tokio worker, so it must not write here. Hand the
        // durable revision bump to the runtime. The tool call already holds the
        // workspace write lock, so a lossy touch only costs a later re-touch.
        let manager = Arc::clone(self);
        let session_id = session_id.to_string();
        let slug = plan.slug.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    if let Err(error) = manager
                        .update_active_plan_revision(&session_id, &slug, &revision)
                        .await
                    {
                        tracing::warn!(
                            session_id,
                            error = %error,
                            "failed to persist active plan revision"
                        );
                    }
                });
            }
            Err(_) => tracing::warn!(
                session_id,
                "plan touch outside a runtime; revision not persisted"
            ),
        }
    }

    /// Update the content hash the session last saw for its active plan.
    pub async fn update_active_plan_revision(
        &self,
        session_id: &str,
        slug: &str,
        revision: &str,
    ) -> anyhow::Result<()> {
        self.with_entry_task_state_mut(session_id, |state| {
            if let Some(plan) = state.active_plan.as_mut()
                && plan.slug == slug
            {
                plan.revision = Some(revision.to_string());
            }
            Ok(())
        })?;
        self.save_task_state(session_id).await
    }

    /// Drop an active-plan pointer whose plan file is gone, just before a model call.
    ///
    /// The system owns file loss, not the model: when the pointer was stale the
    /// cleared state is persisted and a PlanChanged event is published so the UI
    /// stops showing a plan that no longer exists. Persistence and publish
    /// failures are logged, never fatal — the caller still gets the settled state.
    ///
    /// The plan directory comes from this manager's data root; compaction runs
    /// on shared workers that have no workspace context.
    pub async fn settle_stale_plan(&self, session_id: &str) -> anyhow::Result<TaskReminders> {
        let plan_dir = self.plan_dir_path();
        let (state, changed) = self.with_entry_task_state_mut(session_id, |s| {
            let changed = prune_stale_active_plan(s, &plan_dir);
            Ok((s.clone(), changed))
        })?;
        if !changed {
            return Ok(state);
        }
        if let Err(e) = self.save_task_state(session_id).await {
            tracing::warn!(session_id, error = %e, "failed to persist cleared active plan");
        }
        if !self.publish_internal(
            session_id,
            InternalEvent::PlanChanged {
                active_plan_path: None,
            },
        ) {
            tracing::warn!(session_id, "failed to publish cleared active plan");
        }
        Ok(state)
    }

    pub fn with_entry_task_state_mut<F, R>(&self, session_id: &str, f: F) -> anyhow::Result<R>
    where
        F: FnOnce(&mut TaskReminders) -> anyhow::Result<R>,
    {
        let mut records = self
            .records
            .lock()
            .map_err(|e| anyhow::anyhow!("records lock poisoned: {}", e))?;
        let entry = records
            .get_mut(session_id)
            .ok_or_else(|| anyhow::anyhow!("session entry not found: {}", session_id))?;
        f(&mut entry.task_state)
    }

    pub fn with_entry_task_state<F, R>(&self, session_id: &str, f: F) -> anyhow::Result<R>
    where
        F: FnOnce(&TaskReminders) -> anyhow::Result<R>,
    {
        let records = self
            .records
            .lock()
            .map_err(|e| anyhow::anyhow!("records lock poisoned: {}", e))?;
        let entry = records
            .get(session_id)
            .ok_or_else(|| anyhow::anyhow!("session entry not found: {}", session_id))?;
        f(&entry.task_state)
    }

    /// Attach a viewer; returns cached progress when a turn is running.
    pub fn attach(&self, session_id: &str) -> Option<TurnProgress> {
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(session_id)?;
        record.subscriber_count += 1;
        record.activity.progress().cloned()
    }

    pub fn detach(&self, session_id: &str) {
        let mut records = self.records.lock().unwrap();
        if let Some(record) = records.get_mut(session_id) {
            record.subscriber_count = record.subscriber_count.saturating_sub(1);
        }
    }

    /// Atomically reserve an idle session before a runtime is spawned.
    pub fn reserve_turn(
        &self,
        session_id: &str,
        turn_id: String,
        step_max: u32,
        primary_agent: &str,
        project: &str,
    ) -> Result<TurnProgress> {
        let started_at_ms = chrono::Utc::now().timestamp_millis();
        let progress = TurnProgress {
            turn_id: turn_id.clone(),
            phase: TurnPhase::Starting,
            step: 1,
            step_max,
            started_at_ms,
            awaiting_permission: false,
        };

        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(session_id).ok_or_else(|| {
            LitecodeError::ToolExecution(format!("session {session_id} not found"))
        })?;
        if record.activity.is_busy() {
            return Err(LitecodeError::AgentAlreadyRunning);
        }
        record.agent_id = primary_agent.to_string();
        record.project = Some(project.to_string());
        record.event_buffer.clear();
        // Leave a failed reconnect in place until TurnStarted. A spawn that
        // never starts must still be retryable.
        record.activity = SessionActivity::StartingTurn {
            turn_id,
            progress: progress.clone(),
            cancel_requested: false,
            cancelled_by: None,
        };
        drop(records);

        self.turn_guard.begin_turn();
        Ok(progress)
    }

    /// Release a failed pre-spawn turn reservation.
    pub fn release_turn_reservation(&self, session_id: &str, turn_id: &str) -> bool {
        let released = {
            let mut records = self.records.lock().unwrap();
            let Some(record) = records.get_mut(session_id) else {
                return false;
            };
            let matches = matches!(
                &record.activity,
                SessionActivity::StartingTurn {
                    turn_id: reserved,
                    ..
                } if reserved == turn_id
            );
            if matches {
                record.activity = SessionActivity::Idle;
            }
            matches
        };
        if released {
            self.turn_guard.end_turn();
            self.fire_turn_status(session_id, SessionStatus::Idle);
        }
        released
    }

    /// Install the turn status hook (Session, WP-091 R8). Replaces any previous.
    pub fn set_turn_status_hook(&self, hook: TurnStatusHook) {
        *self.turn_status_hook.write().unwrap() = Some(hook);
    }

    /// Call the hook outside `records`. Never call while holding the lock.
    fn fire_turn_status(&self, session_id: &str, status: SessionStatus) {
        let hook = self.turn_status_hook.read().unwrap().clone();
        if let Some(hook) = hook {
            hook(session_id, status);
        }
    }

    /// Begin a turn directly. Used by tests and inline runtimes that cannot
    /// split reservation from activation.
    pub fn begin_turn(
        &self,
        session_id: &str,
        turn_id: String,
        cancel: CancellationToken,
        step_max: u32,
        primary_agent: &str,
        project: &str,
    ) -> Result<TurnProgress> {
        let started_at_ms = chrono::Utc::now().timestamp_millis();
        let progress = TurnProgress {
            turn_id: turn_id.clone(),
            phase: TurnPhase::Starting,
            step: 1,
            step_max,
            started_at_ms,
            awaiting_permission: false,
        };

        {
            let mut records = self.records.lock().unwrap();
            let record = records.get_mut(session_id).ok_or_else(|| {
                LitecodeError::ToolExecution(format!("session {session_id} not found"))
            })?;
            if record.activity.is_busy() {
                return Err(LitecodeError::AgentAlreadyRunning);
            }
            record.agent_id = primary_agent.to_string();
            record.project = Some(project.to_string());
            record.event_buffer.clear();
            record.activity = SessionActivity::RunningTurn(LiveTurnState {
                turn_id,
                cancel,
                progress: progress.clone(),
                stopping: false,
                cancelled_by: None,
            });
        }

        self.turn_guard.begin_turn();
        self.emit_lifecycle(LifecycleEvent::TurnStarted {
            session_id: session_id.to_string(),
            progress: progress.clone(),
        });
        Ok(progress)
    }

    /// Update Running progress (turn_id must match).
    pub fn apply_progress(&self, session_id: &str, progress: TurnProgress) -> Result<()> {
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(session_id).ok_or_else(|| {
            LitecodeError::ToolExecution(format!("session {session_id} not found"))
        })?;
        let SessionActivity::RunningTurn(live) = &mut record.activity else {
            return Ok(());
        };
        if live.turn_id != progress.turn_id {
            return Ok(());
        }
        live.progress = progress.clone();
        drop(records);
        self.emit_lifecycle(LifecycleEvent::TurnProgress {
            session_id: session_id.to_string(),
            progress,
        });
        Ok(())
    }

    /// Finish a turn. This is the sole path that clears `RunningTurn`; normally
    /// it becomes Idle, but a queued revert receives the exclusive lease directly.
    ///
    /// Idempotent when already Idle or turn_id mismatches a different live turn.
    pub fn finish_turn(&self, session_id: &str, turn_id: &str) -> Option<TurnProgress> {
        // B: this turn's asks are unanswerable from here on, even when the
        // activity already moved on (a repeated finish must not leave a row).
        self.clear_pending_permissions_for_turn(session_id, turn_id);
        let progress = {
            let mut records = self.records.lock().unwrap();
            let record = records.get_mut(session_id)?;
            let SessionActivity::RunningTurn(live) = &record.activity else {
                return None;
            };
            if live.turn_id != turn_id {
                return None;
            }
            let activity = std::mem::replace(&mut record.activity, SessionActivity::Idle);
            let SessionActivity::RunningTurn(live) = activity else {
                unreachable!("activity checked as RunningTurn");
            };
            if let Some(operation_id) = record.pending_revert.take() {
                record.activity = SessionActivity::Exclusive {
                    operation_id,
                    kind: SessionOperationKind::Revert,
                };
            }
            let mut progress = live.progress;
            progress.awaiting_permission = false;
            (progress, record.activity.status())
        };
        let (progress, status_after) = progress;
        self.turn_guard.end_turn();
        // WP-098: reason and cancelled_by both come from the durable turn/end,
        // so the live event carries exactly what was persisted.
        let (reason, cancelled_by) = self
            .data()
            .latest_turn_end_blocking(session_id)
            .ok()
            .flatten()
            .filter(|(turn_id, _, _)| *turn_id == progress.turn_id)
            .map_or((None, None), |(_, reason, by)| (Some(reason), by));
        self.emit_lifecycle(LifecycleEvent::TurnFinished {
            session_id: session_id.to_string(),
            progress: progress.clone(),
            reason,
            cancelled_by,
        });
        self.activity_changed.notify_all();
        self.activity_notify.notify_waiters();
        self.fire_turn_status(session_id, status_after);
        Some(progress)
    }

    pub async fn start_turn(
        &self,
        session_id: &str,
        handle: TurnHandle,
        primary_agent: &str,
        project: &str,
        manager: Arc<SessionManager>,
    ) -> Result<()> {
        let turn_id = handle.turn_id.clone();
        let cancel = handle.cancel.clone();
        let (event_tx, progress, cancel_requested) = {
            let mut records = self.records.lock().unwrap();
            let record = records.get_mut(session_id).ok_or_else(|| {
                LitecodeError::ToolExecution(format!("session {session_id} not found"))
            })?;
            let activity = std::mem::replace(&mut record.activity, SessionActivity::Idle);
            let (reserved_turn_id, progress, cancel_requested, cancelled_by) = match activity {
                SessionActivity::StartingTurn {
                    turn_id,
                    progress,
                    cancel_requested,
                    cancelled_by,
                } => (turn_id, progress, cancel_requested, cancelled_by),
                other => {
                    record.activity = other;
                    cancel.cancel();
                    return Err(LitecodeError::AgentAlreadyRunning);
                }
            };
            if reserved_turn_id != turn_id {
                record.activity = SessionActivity::StartingTurn {
                    turn_id: reserved_turn_id,
                    progress,
                    cancel_requested,
                    cancelled_by,
                };
                cancel.cancel();
                return Err(LitecodeError::AgentAlreadyRunning);
            }
            record.agent_id = primary_agent.to_string();
            record.project = Some(project.to_string());
            record.activity = SessionActivity::RunningTurn(LiveTurnState {
                turn_id: turn_id.clone(),
                cancel: cancel.clone(),
                progress: progress.clone(),
                stopping: cancel_requested,
                cancelled_by,
            });
            if cancel_requested {
                // R1: cancel requested during the Starting window takes effect
                // the moment the token is installed; the turn winds down via
                // the normal cancel path (TurnFinished reason=Cancelled).
                cancel.cancel();
            }
            (record.event_tx.clone(), progress, cancel_requested)
        };

        self.emit_lifecycle(LifecycleEvent::TurnStarted {
            session_id: session_id.to_string(),
            progress,
        });
        self.fire_turn_status(
            session_id,
            if cancel_requested {
                SessionStatus::Stopping
            } else {
                SessionStatus::Running
            },
        );

        // Fanout must outlive the caller's runtime. Idle bash auto-turn starts
        // the turn on a throwaway current-thread runtime that exits as soon as
        // `start_turn` returns; `tokio::spawn` on that runtime would abort
        // fanout and the agent panel would never see `agent/turn_started` /
        // `buffer/item` even though session-list lifecycle already flipped to
        // running.
        #[cfg(test)]
        if self
            .fail_next_fanout_spawn
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            cancel.cancel();
            let _ = self.finish_turn(session_id, &turn_id);
            return Err(LitecodeError::ToolExecution(
                "turn fanout spawn failed: injected".into(),
            ));
        }

        let session_id_owned = session_id.to_string();
        let turn_id_owned = turn_id.clone();
        std::thread::Builder::new()
            .name(format!("turn-fanout-{session_id}"))
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(error) => {
                        tracing::error!(error = %error, "turn fanout runtime failed");
                        let _ = manager.finish_turn(&session_id_owned, &turn_id_owned);
                        return;
                    }
                };
                rt.block_on(fanout_turn(session_id_owned, handle, event_tx, manager));
            })
            .map_err(|error| {
                cancel.cancel();
                // RunningTurn + TurnGuard were already taken; mirror the runtime
                // build failure path so the session and settings writes unblock.
                let _ = self.finish_turn(session_id, &turn_id);
                LitecodeError::ToolExecution(format!("turn fanout spawn failed: {error}"))
            })?;
        Ok(())
    }

    pub async fn cancel_turn(
        &self,
        session_id: &str,
        by: crate::types::StopOrigin,
    ) -> CancelOutcome {
        self.cancel_turn_sync(session_id, by)
    }

    /// Cancel a live turn without taking the exclusive lease. Decision and
    /// action happen under one `records` lock. Never touches pending queues,
    /// mailboxes or completion inboxes (K3), and emits no parent notice.
    pub fn cancel_turn_sync(
        &self,
        session_id: &str,
        by: crate::types::StopOrigin,
    ) -> CancelOutcome {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(session_id) else {
            return CancelOutcome::Idle;
        };
        cancel_locked(record, by)
    }

    /// WP-098: who cancelled the live turn `turn_id`, if anyone. Read by the
    /// runtime right before it writes `turn/end`.
    pub fn turn_cancelled_by(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Option<crate::types::StopOrigin> {
        let records = self.records.lock().unwrap();
        match &records.get(session_id)?.activity {
            SessionActivity::RunningTurn(live) if live.turn_id == turn_id => live.cancelled_by,
            _ => None,
        }
    }

    // ── follow-up queue (WP-098 R-Q, children only, memory-only) ──

    /// Queue a follow-up turn for a busy child. Never claimed at a step seam;
    /// the end-of-turn flush runs one turn per message, FIFO. `Idle` means
    /// nothing was queued: the caller starts the turn itself.
    pub fn enqueue_follow_up(
        &self,
        session_id: &str,
        input: crate::types::UserInput,
    ) -> Result<FollowUpOutcome> {
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(session_id).ok_or_else(|| {
            LitecodeError::ToolExecution(format!("session {session_id} not found"))
        })?;
        if record
            .parent_session_id
            .as_deref()
            .is_none_or(str::is_empty)
        {
            return Err(LitecodeError::ToolExecution(
                "follow-up queue is only for child sessions".into(),
            ));
        }
        if !record.activity.is_busy() {
            return Ok(FollowUpOutcome::Idle);
        }
        record.follow_ups.push_back(input);
        Ok(FollowUpOutcome::Queued {
            position: record.follow_ups.len(),
        })
    }

    /// WP-098 R-SS: cancel the live turn and put `input` at the head of the
    /// follow-up queue under one `records` lock. Emits nothing.
    pub fn cancel_and_follow_up(
        &self,
        session_id: &str,
        input: crate::types::UserInput,
        by: crate::types::StopOrigin,
    ) -> Result<(CancelOutcome, FollowUpOutcome)> {
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(session_id).ok_or_else(|| {
            LitecodeError::ToolExecution(format!("session {session_id} not found"))
        })?;
        if record
            .parent_session_id
            .as_deref()
            .is_none_or(str::is_empty)
        {
            return Err(LitecodeError::ToolExecution(
                "follow-up queue is only for child sessions".into(),
            ));
        }
        if !record.activity.is_busy() {
            return Ok((CancelOutcome::Idle, FollowUpOutcome::Idle));
        }
        let outcome = cancel_locked(record, by);
        record.follow_ups.push_front(input);
        Ok((outcome, FollowUpOutcome::Queued { position: 1 }))
    }

    pub fn has_follow_ups(&self, session_id: &str) -> bool {
        self.records
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|record| !record.follow_ups.is_empty())
    }

    pub fn follow_ups_len(&self, session_id: &str) -> usize {
        self.records
            .lock()
            .unwrap()
            .get(session_id)
            .map_or(0, |record| record.follow_ups.len())
    }

    /// Reserve an idle turn and pop exactly one follow-up for it, in one
    /// critical section. `Ok(None)` = queue empty.
    pub(crate) fn reserve_turn_and_pop_follow_up(
        &self,
        session_id: &str,
        turn_id: String,
        step_max: u32,
        primary_agent: &str,
        project: &str,
    ) -> Result<Option<(TurnProgress, crate::types::UserInput)>> {
        let progress = TurnProgress {
            turn_id: turn_id.clone(),
            phase: TurnPhase::Starting,
            step: 1,
            step_max,
            started_at_ms: chrono::Utc::now().timestamp_millis(),
            awaiting_permission: false,
        };
        let input = {
            let mut records = self.records.lock().unwrap();
            let record = records.get_mut(session_id).ok_or_else(|| {
                LitecodeError::ToolExecution(format!("session {session_id} not found"))
            })?;
            if record.follow_ups.is_empty() {
                return Ok(None);
            }
            if record.activity.is_busy() {
                return Err(LitecodeError::AgentAlreadyRunning);
            }
            let input = record.follow_ups.pop_front().expect("non-empty");
            record.agent_id = primary_agent.to_string();
            record.project = Some(project.to_string());
            record.event_buffer.clear();
            record.activity = SessionActivity::StartingTurn {
                turn_id,
                progress: progress.clone(),
                cancel_requested: false,
                cancelled_by: None,
            };
            input
        };
        self.turn_guard.begin_turn();
        Ok(Some((progress, input)))
    }

    pub(crate) fn restore_follow_up_front(&self, session_id: &str, input: crate::types::UserInput) {
        if let Some(record) = self.records.lock().unwrap().get_mut(session_id) {
            record.follow_ups.push_front(input);
        }
    }

    /// WP-090 R11: in-memory child sessions that are not busy, as
    /// `(child_session_id, parent_session_id)`. Read-only.
    pub(crate) fn idle_child_session_ids(&self) -> Vec<(String, String)> {
        let records = self.records.lock().unwrap();
        records
            .iter()
            .filter(|(_, record)| !record.activity.is_busy())
            .filter_map(|(id, record)| {
                record
                    .parent_session_id
                    .as_ref()
                    .filter(|parent| !parent.is_empty())
                    .map(|parent| (id.clone(), parent.clone()))
            })
            .collect()
    }

    // ── queued user messages (memory-only) ──

    /// Queue a user message for the live session. Never persisted: only the
    /// consuming append writes an `item/user` row.
    pub fn enqueue_pending_message(&self, session_id: &str, text: &str) -> Result<PendingMessage> {
        self.enqueue_user_input(session_id, crate::types::UserInput::text(text))
    }

    /// Queue a composer payload. Image refs are stored as-is; the caller has
    /// already checked they are `litecode-media:` names.
    pub fn enqueue_user_input(
        &self,
        session_id: &str,
        input: crate::types::UserInput,
    ) -> Result<PendingMessage> {
        let message = PendingMessage {
            id: uuid::Uuid::new_v4().to_string(),
            text: input.text,
            images: input.images,
            sources: input.sources,
        };
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(session_id).ok_or_else(|| {
            LitecodeError::ToolExecution(format!("session {session_id} not found"))
        })?;
        record.pending_messages.push(message.clone());
        emit_pending_messages_locked(record);
        Ok(message)
    }

    /// Remove one queued message by id. Idempotent: `false` when the id was
    /// already consumed or never existed. A bot-sourced entry is never removed
    /// here: a bot's message is consumed by the turn, not withdrawn by a person.
    pub fn remove_pending_message(&self, session_id: &str, id: &str) -> bool {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(session_id) else {
            return false;
        };
        let Some(index) = record
            .pending_messages
            .iter()
            .position(|message| message.id == id)
        else {
            return false;
        };
        if !record.pending_messages[index].sources.is_empty() {
            return false;
        }
        record.pending_messages.remove(index);
        emit_pending_messages_locked(record);
        true
    }

    pub fn pending_messages_snapshot(&self, session_id: &str) -> Vec<PendingMessage> {
        self.records
            .lock()
            .unwrap()
            .get(session_id)
            .map(|record| record.pending_messages.clone())
            .unwrap_or_default()
    }

    /// WP-186: snapshot pending user-gate asks for wire `pending_permissions`.
    pub fn pending_permissions_snapshot(
        &self,
        session_id: &str,
    ) -> Vec<crate::session::pending::PendingPermissionRecord> {
        self.records
            .lock()
            .unwrap()
            .get(session_id)
            .map(|record| record.pending_permissions.clone())
            .unwrap_or_default()
    }

    /// B: register one live ask in memory + the sidecar marker. Returns false
    /// when the owning turn is no longer live; the caller must reply Aborted
    /// instead of showing a card.
    pub async fn upsert_pending_permission(
        &self,
        rec: crate::session::pending::PendingPermissionRecord,
    ) -> bool {
        let session_id = rec.session_id.clone();
        {
            let mut records = self.records.lock().unwrap();
            let Some(record) = records.get_mut(&session_id) else {
                tracing::warn!(
                    session_id = %session_id,
                    request_id = %rec.request_id,
                    "upsert_pending_permission: no session record"
                );
                return false;
            };
            let live = matches!(
                &record.activity,
                SessionActivity::RunningTurn(live)
                    if live.turn_id.as_str() == rec.turn_id.as_str()
            ) || matches!(
                &record.activity,
                SessionActivity::StartingTurn { turn_id, .. }
                    if turn_id.as_str() == rec.turn_id.as_str()
            );
            if !live {
                tracing::warn!(
                    session_id = %session_id,
                    request_id = %rec.request_id,
                    turn_id = %rec.turn_id,
                    "upsert_pending_permission: turn is no longer live"
                );
                return false;
            }
            if let Some(pos) = record
                .pending_permissions
                .iter()
                .position(|p| p.request_id == rec.request_id)
            {
                record.pending_permissions[pos] = rec;
            } else {
                record.pending_permissions.push(rec);
            }
        }
        self.persist_pending_permissions_async(&session_id).await;
        true
    }

    /// B: remove one pending ask (user answered / cancelled that request).
    pub async fn remove_pending_permission(&self, session_id: &str, request_id: &str) {
        let changed = {
            let mut records = self.records.lock().unwrap();
            let Some(record) = records.get_mut(session_id) else {
                return;
            };
            let before = record.pending_permissions.len();
            record
                .pending_permissions
                .retain(|p| p.request_id != request_id);
            record.pending_permissions.len() != before
        };
        if changed {
            self.persist_pending_permissions_async(session_id).await;
        }
    }

    /// B: clear all pending asks (Cancel → Aborted path).
    pub async fn clear_pending_permissions(&self, session_id: &str) {
        let changed = {
            let mut records = self.records.lock().unwrap();
            let Some(record) = records.get_mut(session_id) else {
                return;
            };
            if record.pending_permissions.is_empty() {
                return;
            }
            record.pending_permissions.clear();
            true
        };
        if changed {
            self.persist_pending_permissions_async(session_id).await;
        }
    }

    /// B: a finished turn's asks can never be answered again.
    ///
    /// Sync by contract: [`Self::finish_turn`] is sync and reachable from both
    /// a Tokio worker and the fanout thread. The durable rewrite is handed to
    /// the runtime, so no worker ever runs it inline.
    pub fn clear_pending_permissions_for_turn(&self, session_id: &str, turn_id: &str) {
        let changed = {
            let mut records = self.records.lock().unwrap();
            let Some(record) = records.get_mut(session_id) else {
                return;
            };
            let before = record.pending_permissions.len();
            record
                .pending_permissions
                .retain(|p| p.turn_id.as_str() != turn_id);
            record.pending_permissions.len() != before
        };
        if changed {
            self.spawn_persist_pending_permissions(session_id);
        }
    }

    /// B: a grant for a dead turn cannot wake anyone; drop its stale row and
    /// report the session so the caller can resolve the card. `None` means the
    /// turn is still live (another connection may own the ask) or no row
    /// matches (an early grant).
    pub async fn clear_pending_permission_if_turn_dead(&self, request_id: &str) -> Option<String> {
        let session_id = {
            let mut records = self.records.lock().unwrap();
            let mut hit: Option<(String, String)> = None;
            for (session_id, record) in records.iter() {
                if let Some(pending) = record
                    .pending_permissions
                    .iter()
                    .find(|p| p.request_id == request_id)
                {
                    hit = Some((session_id.clone(), pending.turn_id.clone()));
                    break;
                }
            }
            let (session_id, turn_id) = hit?;
            let live = records
                .get(&session_id)
                .is_some_and(|record| match &record.activity {
                    SessionActivity::RunningTurn(live) => live.turn_id.as_str() == turn_id.as_str(),
                    SessionActivity::StartingTurn { turn_id: t, .. } => t.as_str() == turn_id.as_str(),
                    _ => false,
                });
            if live {
                return None;
            }
            let record = records.get_mut(&session_id)?;
            record
                .pending_permissions
                .retain(|p| p.request_id != request_id);
            session_id
        };
        self.persist_pending_permissions_async(&session_id).await;
        Some(session_id)
    }

    /// Rewrite the sidecar from the in-memory list on the writer actor.
    ///
    /// The durable revision is the CAS authority; a concurrent turn write may
    /// win between the list snapshot and the save, so on conflict recapture and
    /// retry.
    async fn persist_pending_permissions_async(&self, session_id: &str) -> bool {
        for _ in 0..3 {
            let pending = {
                let records = self.records.lock().unwrap();
                let Some(record) = records.get(session_id) else {
                    return false;
                };
                record.pending_permissions.clone()
            };
            let expected = self.expected_revision_async(session_id).await;
            match self
                .data
                .save_pending_permissions(session_id, expected, pending)
                .await
            {
                Ok(receipt) => {
                    self.note_receipt(&receipt);
                    return true;
                }
                Err(LitecodeError::SessionConflict { .. }) => continue,
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        session_id,
                        "persist pending_permissions failed"
                    );
                    return false;
                }
            }
        }
        tracing::warn!(
            session_id,
            "persist pending_permissions kept conflicting; gave up"
        );
        false
    }

    /// Rewrite the sidecar without blocking the caller.
    ///
    /// Only reachable from sync code that a Tokio worker can call. The write
    /// itself is spawned onto the current runtime, so the worker keeps running;
    /// off-runtime (plain thread) callers keep the blocking path.
    fn spawn_persist_pending_permissions(&self, session_id: &str) {
        let pending = {
            let records = self.records.lock().unwrap();
            match records.get(session_id) {
                Some(record) => record.pending_permissions.clone(),
                None => return,
            }
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            let expected = self.data.revision_blocking(session_id).unwrap_or(0);
            let _ = self
                .data
                .save_pending_permissions_blocking(session_id, expected, pending);
            return;
        };
        let data = Arc::clone(&self.data);
        let session_id = session_id.to_string();
        handle.spawn(async move {
            for _ in 0..3 {
                let Ok(expected) = data.revision(&session_id).await else {
                    return;
                };
                match data
                    .save_pending_permissions(&session_id, expected, pending.clone())
                    .await
                {
                    Ok(_) => return,
                    Err(LitecodeError::SessionConflict { .. }) => continue,
                    Err(error) => {
                        tracing::warn!(
                            error = %error,
                            "persist pending_permissions failed"
                        );
                        return;
                    }
                }
            }
            tracing::warn!("persist pending_permissions kept conflicting; gave up");
        });
    }

    /// B: rewrite the sidecar from the in-memory list. The durable revision is
    /// the CAS authority; a concurrent turn write may win between the list
    /// snapshot and the save, so on conflict recapture and retry.
    fn persist_pending_permissions(&self, session_id: &str) -> bool {
        for _ in 0..3 {
            let pending = {
                let records = self.records.lock().unwrap();
                let Some(record) = records.get(session_id) else {
                    return false;
                };
                record.pending_permissions.clone()
            };
            let expected = self.data.revision_blocking(session_id).unwrap_or(0);
            match self
                .data
                .save_pending_permissions_blocking(session_id, expected, pending)
            {
                Ok(_) => {
                    if let Ok(revision) = self.data.revision_blocking(session_id) {
                        if let Some(record) = self.records.lock().unwrap().get_mut(session_id) {
                            record.revision = revision;
                        }
                    }
                    return true;
                }
                Err(LitecodeError::SessionConflict { .. }) => continue,
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        session_id,
                        "persist pending_permissions failed"
                    );
                    return false;
                }
            }
        }
        tracing::warn!(
            session_id,
            "persist pending_permissions kept conflicting; gave up"
        );
        false
    }

    pub fn has_pending_messages(&self, session_id: &str) -> bool {
        self.records
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|record| !record.pending_messages.is_empty())
    }

    /// Atomically take the queued messages for a running, non-stopping turn.
    ///
    /// `None` means the session is not running that turn (or a cancel already
    /// claimed the stopping flag): the queue is left untouched for the
    /// follow-up flush. `Some(vec![])` means the claim succeeded and nothing
    /// was queued.
    pub fn claim_pending_messages_for_turn(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Option<Vec<PendingMessage>> {
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(session_id)?;
        match &record.activity {
            SessionActivity::RunningTurn(live) if live.turn_id == turn_id && !live.stopping => {}
            _ => return None,
        }
        let claimed = std::mem::take(&mut record.pending_messages);
        if !claimed.is_empty() {
            emit_pending_messages_locked(record);
        }
        Some(claimed)
    }

    /// Put claimed messages back at the head, in order, ahead of anything that
    /// was queued after the claim.
    pub fn restore_pending_messages(&self, session_id: &str, claimed: Vec<PendingMessage>) {
        if claimed.is_empty() {
            return;
        }
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(session_id) else {
            return;
        };
        record.pending_messages.splice(0..0, claimed);
        emit_pending_messages_locked(record);
    }

    /// Drop the queue once a revert has taken the log back to anchor `k`.
    ///
    /// Only the revert that owns the session may call this: while that lease is
    /// held no turn can start and no end-of-turn flush can claim the queue, so a
    /// success here means nothing the user discarded can be delivered later.
    /// Returns false when the caller does not hold the revert lease.
    pub fn discard_pending_messages_for_revert(
        &self,
        session_id: &str,
        operation_id: &str,
    ) -> bool {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(session_id) else {
            return false;
        };
        let owns_revert = matches!(
            &record.activity,
            SessionActivity::Exclusive {
                operation_id: active,
                kind: SessionOperationKind::Revert,
            } if active == operation_id
        );
        if !owns_revert {
            return false;
        }
        if record.pending_messages.is_empty() {
            return true;
        }
        record.pending_messages.clear();
        emit_pending_messages_locked(record);
        true
    }

    /// Take the queue only when the session is idle (no live turn or exclusive
    /// operation).
    ///
    /// `None` = busy: the queue is untouched and a live turn (or its end flush)
    /// owns it. `Some(vec![])` = idle, nothing was queued.
    pub fn claim_pending_if_idle(&self, session_id: &str) -> Option<Vec<PendingMessage>> {
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(session_id)?;
        if record.activity.is_busy() {
            return None;
        }
        let claimed = std::mem::take(&mut record.pending_messages);
        if !claimed.is_empty() {
            emit_pending_messages_locked(record);
        }
        Some(claimed)
    }

    /// Reserve an idle turn and take the queue for it in one critical section.
    ///
    /// `Ok(None)` = nothing queued, no state changed. `Err(AgentAlreadyRunning)`
    /// = a live turn owns the session; the running turn (or its own end flush)
    /// will consume the queue.
    #[allow(clippy::type_complexity)]
    pub fn reserve_turn_and_claim_pending(
        &self,
        session_id: &str,
        turn_id: String,
        step_max: u32,
        primary_agent: &str,
        project: &str,
    ) -> Result<Option<(TurnProgress, Vec<PendingMessage>)>> {
        let started_at_ms = chrono::Utc::now().timestamp_millis();
        let progress = TurnProgress {
            turn_id: turn_id.clone(),
            phase: TurnPhase::Starting,
            step: 1,
            step_max,
            started_at_ms,
            awaiting_permission: false,
        };

        let claimed = {
            let mut records = self.records.lock().unwrap();
            let record = records.get_mut(session_id).ok_or_else(|| {
                LitecodeError::ToolExecution(format!("session {session_id} not found"))
            })?;
            if record.pending_messages.is_empty() {
                return Ok(None);
            }
            if record.activity.is_busy() {
                return Err(LitecodeError::AgentAlreadyRunning);
            }
            record.agent_id = primary_agent.to_string();
            record.project = Some(project.to_string());
            record.event_buffer.clear();
            record.activity = SessionActivity::StartingTurn {
                turn_id,
                progress: progress.clone(),
                cancel_requested: false,
                cancelled_by: None,
            };
            let claimed = std::mem::take(&mut record.pending_messages);
            emit_pending_messages_locked(record);
            claimed
        };

        self.turn_guard.begin_turn();
        Ok(Some((progress, claimed)))
    }

    /// Public own+descendant status for a session. Descendants only promote an
    /// idle session; they never demote the session's own `running`/`stopping`.
    pub fn session_status(&self, session_id: &str) -> Option<SessionStatus> {
        let own = {
            let records = self.records.lock().unwrap();
            records
                .get(session_id)
                .map(|record| record.activity.status())?
        };
        if own != SessionStatus::Idle {
            return Some(own);
        }
        let descendants = self.descendant_session_ids(session_id);
        if descendants.is_empty() {
            return Some(own);
        }
        let records = self.records.lock().unwrap();
        let has_active_descendant = descendants.iter().any(|id| {
            records
                .get(id)
                .is_some_and(|record| record.activity.status() != SessionStatus::Idle)
        });
        Some(if has_active_descendant {
            SessionStatus::RunningWithSubagent
        } else {
            SessionStatus::Idle
        })
    }

    /// Live activity of every session known to this process, sorted by id.
    ///
    /// Cheap: one lock, no I/O. Sessions that only exist on disk (from an
    /// earlier process) are not included — count those with
    /// `SessionDataReader::list_session_ids_blocking`.
    pub fn activity_snapshot(&self) -> Vec<SessionActivityRow> {
        let records = self.records.lock().unwrap();
        let mut rows: Vec<SessionActivityRow> = records
            .iter()
            .map(|(session_id, record)| SessionActivityRow {
                session_id: session_id.clone(),
                status: record.activity.status(),
                turn_started_at_ms: record.activity.progress().map(|p| p.started_at_ms),
                step: record.activity.progress().map(|p| (p.step, p.step_max)),
                agent_id: record.agent_id.clone(),
                model_id: record.model_id.clone(),
                parent_session_id: record.parent_session_id.clone(),
            })
            .collect();
        rows.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        rows
    }

    /// Public descendant ids for session-level tooling; root excluded.
    pub fn descendant_session_ids(&self, session_id: &str) -> Vec<String> {
        self.collect_child_ids_blocking(session_id)
    }

    /// Remember files a tool in this session just touched.
    pub fn note_touched_files(&self, session_id: &str, paths: &[std::path::PathBuf]) {
        let Ok(mut records) = self.records.lock() else {
            return;
        };
        if let Some(record) = records.get_mut(session_id) {
            record.file_tracker.record_paths(paths);
        }
    }

    /// Re-snapshot tracked files after this session's own tool batch.
    pub fn absorb_touched_files(&self, session_id: &str) {
        let Ok(mut records) = self.records.lock() else {
            return;
        };
        if let Some(record) = records.get_mut(session_id) {
            record.file_tracker.absorb();
        }
    }

    /// External changes since the last snapshot. Updates the snapshots.
    pub fn take_changed_files(&self, session_id: &str) -> Vec<std::path::PathBuf> {
        let Ok(mut records) = self.records.lock() else {
            return Vec::new();
        };
        records
            .get_mut(session_id)
            .map(|record| record.file_tracker.take_changes())
            .unwrap_or_default()
    }

    /// Undo a prior [`take_changed_files`] consumption so the next take can
    /// re-report `paths` (ISSUE-032). Thin wrap over `FileTracker::mark_dirty`.
    pub fn restore_changed_files(&self, session_id: &str, paths: &[std::path::PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let Ok(mut records) = self.records.lock() else {
            return;
        };
        if let Some(record) = records.get_mut(session_id) {
            record.file_tracker.mark_dirty(paths);
        }
    }

    /// Live child-session counts for the whole subtree: total and non-idle.
    ///
    /// Cheap read used by the post-compaction reminder so a window reset does
    /// not erase the fact that child sessions exist. Details stay behind
    /// `subagent_list`; this never spawns work.
    pub fn child_counts(&self, session_id: &str) -> ChildCounts {
        let ids = self.descendant_session_ids(session_id);
        if ids.is_empty() {
            return ChildCounts {
                total: 0,
                running: 0,
            };
        }
        let records = self.records.lock().unwrap();
        let running = ids
            .iter()
            .filter(|id| {
                records
                    .get(id.as_str())
                    .is_some_and(|record| record.activity.status() != SessionStatus::Idle)
            })
            .count();
        ChildCounts {
            total: ids.len(),
            running,
        }
    }

    /// Signal cancel to every descendant running turn. Revert uses this before
    /// truncating the parent log; the call is fire-and-forget and leaves child
    /// sessions and their transcripts intact.
    fn cancel_descendant_turns(&self, session_id: &str) -> usize {
        let descendants = self.collect_child_ids_blocking(session_id);
        let mut records = self.records.lock().unwrap();
        let mut cancelled = 0usize;
        for id in descendants {
            if let Some(record) = records.get_mut(&id)
                && let SessionActivity::RunningTurn(live) = &mut record.activity
            {
                live.stopping = true;
                live.cancel.cancel();
                cancelled += 1;
            }
        }
        cancelled
    }

    /// Acquire the revert lease. If a turn is running, signal cancellation and
    /// wait until `finish_turn` atomically hands this request exclusive ownership.
    /// No Idle state is observable between the old turn and the truncate.
    ///
    /// Async: the wait is a `tokio::sync::Notify`, never a `Condvar`, so a serve
    /// worker is not pinned while a turn winds down.
    pub async fn try_begin_revert(
        self: &Arc<Self>,
        session_id: &str,
    ) -> Result<Option<SessionOperationLease>> {
        self.cancel_descendant_turns(session_id);
        let operation_id = uuid::Uuid::new_v4().to_string();
        loop {
            // Register before observing state: a notify that lands between the
            // probe and the await is then not lost.
            let notified = self.activity_notify.notified();
            enum Step {
                Owned,
                StartingOwned,
                Wait,
            }
            let step = {
                let mut records = self.records.lock().unwrap();
                let record = records.get_mut(session_id).ok_or_else(|| {
                    LitecodeError::ToolExecution(format!("session {session_id} not found"))
                })?;
                match &mut record.activity {
                    SessionActivity::Idle => {
                        record.activity = SessionActivity::Exclusive {
                            operation_id: operation_id.clone(),
                            kind: SessionOperationKind::Revert,
                        };
                        Step::Owned
                    }
                    SessionActivity::RunningTurn(live) => {
                        match &record.pending_revert {
                            Some(pending) if pending != &operation_id => {
                                return Err(LitecodeError::AgentAlreadyRunning);
                            }
                            Some(_) => {}
                            None => record.pending_revert = Some(operation_id.clone()),
                        }
                        live.stopping = true;
                        live.cancel.cancel();
                        Step::Wait
                    }
                    SessionActivity::StartingTurn { .. } => {
                        record.activity = SessionActivity::Exclusive {
                            operation_id: operation_id.clone(),
                            kind: SessionOperationKind::Revert,
                        };
                        Step::StartingOwned
                    }
                    SessionActivity::Exclusive { .. } => {
                        return Err(LitecodeError::AgentAlreadyRunning);
                    }
                }
            };
            match step {
                Step::Owned => {
                    self.cancel_compaction_and_wait(session_id).await;
                    return Ok(Some(SessionOperationLease {
                        manager: Arc::clone(self),
                        session_id: session_id.to_string(),
                        operation_id,
                    }));
                }
                Step::StartingOwned => {
                    self.turn_guard.end_turn();
                    self.cancel_compaction_and_wait(session_id).await;
                    return Ok(Some(SessionOperationLease {
                        manager: Arc::clone(self),
                        session_id: session_id.to_string(),
                        operation_id,
                    }));
                }
                Step::Wait => notified.await,
            }
            // `finish_turn` hands a queued revert the lease directly. Take it
            // only when the exclusive owner is this operation.
            let owns_revert = {
                let records = self.records.lock().unwrap();
                records.get(session_id).is_some_and(|record| {
                    matches!(
                        &record.activity,
                        SessionActivity::Exclusive {
                            operation_id: active,
                            kind: SessionOperationKind::Revert,
                        } if active == &operation_id
                    )
                })
            };
            if owns_revert {
                self.cancel_compaction_and_wait(session_id).await;
                return Ok(Some(SessionOperationLease {
                    manager: Arc::clone(self),
                    session_id: session_id.to_string(),
                    operation_id,
                }));
            }
            if !self.records.lock().unwrap().contains_key(session_id) {
                return Err(LitecodeError::ToolExecution(format!(
                    "session {session_id} not found"
                )));
            }
            // Someone else moved the session out of the pending state (a
            // competing exclusive operation won): fail like the blocking twin.
            let blocked = {
                let records = self.records.lock().unwrap();
                records.get(session_id).is_some_and(|record| {
                    matches!(record.activity, SessionActivity::Exclusive { .. })
                })
            };
            if blocked {
                return Err(LitecodeError::AgentAlreadyRunning);
            }
        }
    }

    pub async fn is_turn_running(&self, session_id: &str) -> bool {
        let records = self.records.lock().unwrap();
        records
            .get(session_id)
            .is_some_and(|r| r.activity.is_turn())
    }

    pub fn is_turn_running_blocking(&self, session_id: &str) -> bool {
        let records = self.records.lock().unwrap();
        records
            .get(session_id)
            .is_some_and(|r| r.activity.is_turn())
    }

    pub fn is_session_busy_blocking(&self, session_id: &str) -> bool {
        let records = self.records.lock().unwrap();
        records
            .get(session_id)
            .is_some_and(|r| r.activity.is_busy() || r.episode.is_some())
    }

    /// The old lifecycle emitter reports `Started` for the episode it was
    /// already given. This only updates the display anchor; it never creates a
    /// second record. Admission is `try_begin_compaction_episode`.
    pub fn begin_compaction_blocking(
        &self,
        session_id: &str,
        operation_id: Option<&str>,
        _trigger: CompactionTrigger,
        at: Option<u64>,
    ) -> (u64, String) {
        let operation_id = operation_id
            .map(str::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(session_id) else {
            return (0, operation_id);
        };
        if let Some(episode) = record.episode.as_mut()
            && episode.id == operation_id
        {
            if let Some(at) = at {
                episode.at = Some(at);
            }
            record.compaction_revision = record.compaction_revision.saturating_add(1);
        }
        (record.compaction_revision, operation_id)
    }

    /// Read the one compaction state a snapshot/event should project. The
    /// session-owned episode is the only source; there is no reaper and no
    /// second lifecycle-owned flag.
    pub fn compaction_state_blocking(&self, session_id: &str) -> CompactionStateSnapshot {
        let records = self.records.lock().unwrap();
        let Some(record) = records.get(session_id) else {
            return CompactionStateSnapshot::default();
        };
        let active = record
            .episode
            .as_ref()
            .map(|episode| ActiveCompactionProjection {
                id: episode.id.clone(),
                trigger: episode.trigger,
                phase: episode.phase,
                at: episode.at,
                started_at_ms: episode.started_at_ms,
            });
        CompactionStateSnapshot {
            revision: record.compaction_revision,
            active,
        }
    }

    /// Whether a compaction episode is active. Admission state, not the
    /// client projection; snapshots read [`Self::compaction_state_blocking`].
    pub fn is_compacting_blocking(&self, session_id: &str) -> bool {
        let records = self.records.lock().unwrap();
        records
            .get(session_id)
            .is_some_and(|record| record.episode.is_some())
    }

    /// Claim the session's one compaction episode. Auto/manual/overflow all
    /// come through here; a second claim is refused, never joined.
    pub fn try_begin_compaction_episode(
        self: &Arc<Self>,
        session_id: &str,
        trigger: CompactionTrigger,
    ) -> Result<CompactionEpisodeLease> {
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(session_id).ok_or_else(|| {
            LitecodeError::ToolExecution(format!("session {session_id} not found"))
        })?;
        if record.episode.is_some() {
            return Err(LitecodeError::AgentAlreadyRunning);
        }
        // Revert/delete own the session exclusively. A compaction must never be
        // admitted into that window.
        if matches!(&record.activity, SessionActivity::Exclusive { .. }) {
            return Err(LitecodeError::AgentAlreadyRunning);
        }
        let id = uuid::Uuid::new_v4().to_string();
        record.episode = Some(CompactionEpisode {
            id: id.clone(),
            trigger,
            phase: CompactionPhase::Deciding,
            at: None,
            started_at_ms: chrono::Utc::now().timestamp_millis(),
            cancel: CancellationToken::new(),
            done: Arc::new(EpisodeDone::new()),
            terminal_telemetry: None,
        });
        record.compaction_revision = record.compaction_revision.saturating_add(1);
        drop(records);
        Ok(CompactionEpisodeLease {
            manager: Arc::clone(self),
            session_id: session_id.to_string(),
            id,
            finished: false,
            committed: None,
            delivered: false,
        })
    }

    fn set_compaction_phase(&self, session_id: &str, id: &str, phase: CompactionPhase) {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(session_id) else {
            return;
        };
        if let Some(episode) = record.episode.as_mut()
            && episode.id == id
        {
            episode.phase = phase;
            record.compaction_revision = record.compaction_revision.saturating_add(1);
        }
    }

    fn set_compaction_at(&self, session_id: &str, id: &str, at: crate::session::event::Seq) {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(session_id) else {
            return;
        };
        if let Some(episode) = record.episode.as_mut()
            && episode.id == id
        {
            episode.at = Some(at);
            record.compaction_revision = record.compaction_revision.saturating_add(1);
        }
    }

    /// Finish exactly one episode. Late terminals from a replaced owner are
    /// ignored; the id is the ownership token.
    fn finish_compaction_episode(
        &self,
        session_id: &str,
        id: &str,
        outcome: EpisodeOutcome,
    ) -> bool {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(session_id) else {
            return false;
        };
        let owns = record
            .episode
            .as_ref()
            .is_some_and(|episode| episode.id == id);
        if !owns {
            return false;
        }
        let episode = record.episode.take().expect("checked above");
        record.compaction_revision = record.compaction_revision.saturating_add(1);
        record.last_episode = Some((id.to_string(), outcome.clone()));
        drop(records);

        // The episode record is gone before this event is published, so every
        // finish path (worker, spawn failure, precheck, owner drop) leaves the
        // client with exactly one terminal. Publishing here, rather than from
        // each caller, makes "ended without a result" unrepresentable.
        let telemetry = episode.terminal_telemetry.clone().unwrap_or_default();
        let (stage, fail_kind, error) = match &outcome {
            EpisodeOutcome::Succeeded { .. } => (CompactionStage::Succeeded, None, None),
            EpisodeOutcome::Failed { kind, message, .. } => {
                (CompactionStage::Failed, Some(*kind), Some(message.clone()))
            }
            EpisodeOutcome::Cancelled { reason } => (
                CompactionStage::Cancelled,
                None,
                Some(format!("{reason:?}")),
            ),
        };
        self.publish_internal(
            session_id,
            InternalEvent::CompactionLifecycle {
                trigger: episode.trigger,
                stage,
                operation_id: Some(episode.id.clone()),
                fail_kind,
                error,
                telemetry,
                at: None,
            },
        );
        episode.done.complete(outcome);
        true
    }

    pub fn set_compaction_terminal_telemetry(
        &self,
        session_id: &str,
        operation_id: Option<&str>,
        telemetry: CompactionTelemetry,
    ) {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(session_id) else {
            return;
        };
        if let Some(episode) = record.episode.as_mut()
            && operation_id.is_none_or(|id| episode.id == id)
        {
            episode.terminal_telemetry = Some(telemetry);
        }
    }

    pub fn take_compaction_terminal_telemetry(
        &self,
        session_id: &str,
        operation_id: &str,
    ) -> Option<CompactionTelemetry> {
        let mut records = self.records.lock().unwrap();
        records
            .get_mut(session_id)
            .and_then(|record| record.episode.as_mut())
            .filter(|episode| episode.id == operation_id)
            .and_then(|episode| episode.terminal_telemetry.take())
    }

    pub fn active_compaction(&self, session_id: &str) -> Option<ActiveCompactionProjection> {
        let records = self.records.lock().unwrap();
        records
            .get(session_id)
            .and_then(|record| record.episode.as_ref())
            .map(|episode| ActiveCompactionProjection {
                id: episode.id.clone(),
                trigger: episode.trigger,
                phase: episode.phase,
                at: episode.at,
                started_at_ms: episode.started_at_ms,
            })
    }

    pub fn last_episode_outcome(&self, session_id: &str, id: &str) -> Option<EpisodeOutcome> {
        let records = self.records.lock().unwrap();
        records
            .get(session_id)
            .and_then(|record| record.last_episode.as_ref())
            .filter(|(last, _)| last == id)
            .map(|(_, outcome)| outcome.clone())
    }

    /// Wait for one episode. Returns the terminal it produced; if the episode
    /// already finished, the remembered terminal is returned by id.
    pub async fn wait_compaction(&self, session_id: &str, id: &str) -> Option<EpisodeOutcome> {
        let (rx, existing) = {
            let records = self.records.lock().unwrap();
            let record = records.get(session_id)?;
            match record.episode.as_ref().filter(|episode| episode.id == id) {
                Some(episode) => (Some(episode.done.subscribe()), episode.done.outcome()),
                None => (
                    None,
                    record
                        .last_episode
                        .as_ref()
                        .filter(|(last, _)| last == id)
                        .map(|(_, outcome)| outcome.clone()),
                ),
            }
        };
        if existing.is_some() {
            return existing;
        }
        let mut rx = rx?;
        loop {
            if let Some(outcome) = rx.borrow().clone() {
                return Some(outcome);
            }
            if rx.changed().await.is_err() {
                return None;
            }
        }
    }

    pub fn wait_compaction_blocking(&self, session_id: &str, id: &str) -> Option<EpisodeOutcome> {
        let (done, existing) = {
            let records = self.records.lock().unwrap();
            let record = records.get(session_id)?;
            match record.episode.as_ref().filter(|episode| episode.id == id) {
                Some(episode) => (Some(Arc::clone(&episode.done)), episode.done.outcome()),
                None => (
                    None,
                    record
                        .last_episode
                        .as_ref()
                        .filter(|(last, _)| last == id)
                        .map(|(_, outcome)| outcome.clone()),
                ),
            }
        };
        existing.or_else(|| done.and_then(|done| done.wait()))
    }

    /// Cancel and wait for the terminal. Used by revert/delete after they own
    /// the session exclusively; it never mutates a surface itself.
    pub async fn cancel_compaction_and_wait(&self, session_id: &str) -> Option<EpisodeOutcome> {
        let (id, cancel) = {
            let records = self.records.lock().unwrap();
            let record = records.get(session_id)?;
            let episode = record.episode.as_ref()?;
            (episode.id.clone(), episode.cancel.clone())
        };
        cancel.cancel();
        self.wait_compaction(session_id, &id)
            .await
            .or_else(|| self.last_episode_outcome(session_id, &id))
    }

    /// Cancel and wait for the terminal. Used by revert/delete after they own
    /// the session exclusively; it never mutates a surface itself.
    pub fn cancel_compaction_and_wait_blocking(&self, session_id: &str) -> Option<EpisodeOutcome> {
        let (id, done) = {
            let records = self.records.lock().unwrap();
            let record = records.get(session_id)?;
            let episode = record.episode.as_ref()?;
            episode.cancel.cancel();
            (episode.id.clone(), Arc::clone(&episode.done))
        };
        done.wait()
            .or_else(|| self.last_episode_outcome(session_id, &id))
    }

    /// Acquire a process-local exclusive lease while the session is idle.
    ///
    /// Manual compaction must hold this lease from snapshot load through the
    /// final checkpoint commit; destructive revert/delete should hold it for
    /// their complete operation as well.
    pub fn try_begin_operation(
        self: &Arc<Self>,
        session_id: &str,
        kind: SessionOperationKind,
    ) -> Result<SessionOperationLease> {
        if kind == SessionOperationKind::Delete && self.has_active_descendants(session_id) {
            return Err(LitecodeError::AgentAlreadyRunning);
        }
        let operation_id = uuid::Uuid::new_v4().to_string();
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(session_id).ok_or_else(|| {
            LitecodeError::ToolExecution(format!("session {session_id} not found"))
        })?;
        if record.activity.is_busy() {
            return Err(LitecodeError::AgentAlreadyRunning);
        }
        record.activity = SessionActivity::Exclusive {
            operation_id: operation_id.clone(),
            kind,
        };
        drop(records);
        Ok(SessionOperationLease {
            manager: Arc::clone(self),
            session_id: session_id.to_string(),
            operation_id,
        })
    }

    fn release_operation(&self, session_id: &str, operation_id: &str) {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(session_id) else {
            return;
        };
        let matches = matches!(
            &record.activity,
            SessionActivity::Exclusive {
                operation_id: active,
                ..
            } if active == operation_id
        );
        if matches {
            record.activity = SessionActivity::Idle;
            self.activity_changed.notify_all();
            self.activity_notify.notify_waiters();
        }
    }

    /// List / GC emptiness: no SessionEvent rows yet. Not AgentView.
    ///
    /// Fold / working-set load must not hide a session that still has transcript
    /// rows. A busy turn is treated as non-empty so a just-started session stays
    /// listed before the first append lands.
    pub async fn is_session_empty(&self, session_id: &str) -> bool {
        {
            let records = self.records.lock().unwrap();
            if let Some(record) = records.get(session_id)
                && (record.activity.is_busy() || record.episode.is_some())
            {
                return false;
            }
        }
        match self.data.seq_cursor_blocking(session_id) {
            Ok((last_seq, _)) => last_seq < 0,
            Err(error) => {
                tracing::warn!(
                    session_id,
                    error = %error,
                    "session empty-check failed; treating as non-empty"
                );
                false
            }
        }
    }

    pub async fn subscriber_count(&self, session_id: &str) -> usize {
        self.subscriber_count_blocking(session_id)
    }

    pub fn subscriber_count_blocking(&self, session_id: &str) -> usize {
        let records = self.records.lock().unwrap();
        records
            .get(session_id)
            .map(|r| r.subscriber_count)
            .unwrap_or(0)
    }

    pub fn project(&self, session_id: &str) -> Option<String> {
        let records = self.records.lock().unwrap();
        records.get(session_id).and_then(|r| r.project.clone())
    }

    pub fn set_last_permission_sink(
        &self,
        session_id: &str,
        sink: Arc<dyn crate::permission::PermissionSink>,
    ) {
        let mut records = self.records.lock().unwrap();
        if let Some(record) = records.get_mut(session_id) {
            record.last_permission_sink = Some(sink);
        }
    }

    /// Shared route for this session. Created on first use and kept for the
    /// process lifetime; the bridge and every connection bind the same object.
    pub fn permission_route(&self, session_id: &str) -> crate::permission::PermissionRoute {
        self.permission_routes
            .lock()
            .unwrap()
            .entry(session_id.to_string())
            .or_default()
            .clone()
    }

    pub fn existing_permission_route(
        &self,
        session_id: &str,
    ) -> Option<crate::permission::PermissionRoute> {
        self.permission_routes
            .lock()
            .unwrap()
            .get(session_id)
            .cloned()
    }

    pub fn remove_permission_route(&self, session_id: &str) {
        self.permission_routes.lock().unwrap().remove(session_id);
    }

    pub fn last_permission_sink(
        &self,
        session_id: &str,
    ) -> Option<Arc<dyn crate::permission::PermissionSink>> {
        let records = self.records.lock().unwrap();
        records
            .get(session_id)
            .and_then(|r| r.last_permission_sink.clone())
    }

    pub async fn shutdown_cleanup(&self) {
        let ids: Vec<String> = self.records.lock().unwrap().keys().cloned().collect();
        for id in &ids {
            let _ = self.cancel_turn(id, crate::types::StopOrigin::User).await;
        }
        self.data.shutdown();
    }

    /// Remove only stale, empty durable sessions. Closing a panel merely
    /// releases its subscription; it must never make a valid session ID stale.
    pub async fn gc_stale_empty_sessions(&self, max_age: Duration) {
        let cutoff = chrono::Utc::now().timestamp_millis()
            - i64::try_from(max_age.as_millis()).unwrap_or(i64::MAX);
        let rows = match self.data.list_gc_blocking() {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(error = %error, "session GC: failed to list sessions");
                return;
            }
        };

        for (session_id, updated_at) in rows {
            if self.is_child_session(&session_id)
                || updated_at >= cutoff
                || self.subscriber_count(&session_id).await > 0
                || self.is_turn_running(&session_id).await
                || self.has_active_descendants(&session_id)
                || !self.is_session_empty(&session_id).await
            {
                continue;
            }
            let _ = self.remove_session(&session_id).await;
        }
    }

    /// True when any descendant session is not idle. Used to fence durable
    /// subtree operations (delete) that must not run under a live child turn.
    fn has_active_descendants(&self, session_id: &str) -> bool {
        let children = self.collect_child_ids_blocking(session_id);
        if children.is_empty() {
            return false;
        }
        let records = self.records.lock().unwrap();
        children.iter().any(|id| {
            records
                .get(id)
                .is_some_and(|record| record.activity.is_busy())
        })
    }
    /// Delete child sessions whose durable parent row is gone. This is the
    /// startup repair for databases written by pre-convergence builds.
    pub fn remove_orphan_child_sessions(&self) -> usize {
        let ids = match self
            .data
            .read_blocking(SessionRead::ListOrphanChildSessions)
        {
            Ok(ReadValue::Ids(ids)) => ids,
            _ => return 0,
        };
        if ids.is_empty() {
            return 0;
        }
        // Runs from the sync constructor, which is itself reached inside a
        // Tokio runtime in `serve`. The registry is still empty here, so the
        // delete needs nothing but the durable cascade: hand it to the runtime
        // instead of parking a worker on the writer actor.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let data = Arc::clone(&self.data);
            handle.spawn(async move {
                for id in ids {
                    let expected = data.revision(&id).await.unwrap_or(0);
                    let _ = data
                        .mutate(SessionMutation::Delete {
                            session_id: id,
                            expected_revision: expected,
                            operation_id: MutationId::new(),
                        })
                        .await;
                }
            });
            return 0;
        }
        let mut removed = 0usize;
        for id in ids {
            let expected = self.expected_revision(&id);
            if self
                .mutate_blocking(SessionMutation::Delete {
                    session_id: id,
                    expected_revision: expected,
                    operation_id: MutationId::new(),
                })
                .is_ok()
            {
                removed += 1;
            }
        }
        removed
    }

    /// Collect the durable subtree ids (children first order is not required)
    /// plus any in-memory child records so a delete cannot leak a live turn.
    fn collect_child_ids_blocking(&self, session_id: &str) -> Vec<String> {
        // One recursive query resolves the whole durable subtree. The old shape
        // opened one connection per visited node, so a parent with twenty
        // children paid twenty SQLite opens to answer one `session/status`.
        let mut out = self
            .data
            .descendant_ids_blocking(session_id)
            .unwrap_or_default();
        // A child that was spawned but has not committed yet has no row, so it
        // cannot appear above. Merge the in-memory registry on top: the union is
        // the whole subtree a caller may act on.
        let in_memory: Vec<(String, String)> = {
            let records = self.records.lock().unwrap();
            records
                .iter()
                .filter_map(|(id, record)| {
                    record
                        .parent_session_id
                        .as_ref()
                        .map(|parent| (id.clone(), parent.clone()))
                })
                .collect()
        };
        if in_memory.is_empty() {
            return out;
        }
        let mut children_of: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for (id, parent) in in_memory {
            children_of.entry(parent).or_default().push(id);
        }
        let mut seen: std::collections::HashSet<String> = out.iter().cloned().collect();
        seen.insert(session_id.to_string());
        let mut queue = std::collections::VecDeque::from([session_id.to_string()]);
        while let Some(parent) = queue.pop_front() {
            for child in children_of.remove(&parent).unwrap_or_default() {
                if seen.insert(child.clone()) {
                    out.push(child.clone());
                    queue.push_back(child);
                }
            }
        }
        out
    }

    /// Remove root + descendants from the in-memory registry and release exactly
    /// one turn-guard slot for each removed turn. Must be called only after the
    /// durable delete has been accepted (or was already gone).
    fn take_removed_sessions(&self, session_id: &str, known_children: &[String]) -> Vec<String> {
        let mut records = self.records.lock().unwrap();
        let mut remove_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        remove_ids.insert(session_id.to_string());
        remove_ids.extend(known_children.iter().cloned());

        // Close the small spawn/delete race: any in-memory child whose parent is
        // inside the removed set is removed with it.
        loop {
            let mut added = false;
            for (id, record) in records.iter() {
                if remove_ids.contains(id) {
                    continue;
                }
                if let Some(parent) = record.parent_session_id.as_deref()
                    && remove_ids.contains(parent)
                {
                    remove_ids.insert(id.clone());
                    added = true;
                }
            }
            if !added {
                break;
            }
        }

        let mut pending_turn_ends = 0usize;
        let mut episode_done = Vec::new();
        for id in &remove_ids {
            if let Some(record) = records.get_mut(id) {
                if matches!(
                    record.activity,
                    SessionActivity::StartingTurn { .. } | SessionActivity::RunningTurn(_)
                ) {
                    pending_turn_ends += 1;
                }
                record.activity = SessionActivity::Idle;
                // The worker is outside the turn machinery; cancel it before
                // the record disappears so it cannot commit into a deleted
                // session. Its guard then finds no record and stays silent.
                if let Some(episode) = record.episode.take() {
                    episode.cancel.cancel();
                    episode_done.push(episode.done);
                }
            }
        }
        for id in &remove_ids {
            records.remove(id);
        }
        drop(records);

        for _ in 0..pending_turn_ends {
            self.turn_guard.end_turn();
        }
        for done in episode_done {
            let _ = done.wait();
        }

        let mut removed_children: Vec<String> = remove_ids
            .into_iter()
            .filter(|id| id != session_id)
            .collect();
        removed_children.sort();
        removed_children
    }

    /// Public remove primitive. Bot-owned sessions are refused here too; the
    /// bot lifecycle uses [`Self::remove_session_unchecked`].
    pub(crate) async fn remove_session(&self, session_id: &str) -> Result<Vec<String>> {
        if let Some(owner) = self.bot_owner_for_session(session_id) {
            return Err(LitecodeError::BotOwnedSession(owner.bot_id));
        }
        self.remove_session_unchecked(session_id).await
    }

    /// Bot-lifecycle remove. Only `session::delete::delete_session_tree_for_bot`
    /// reaches this crate-private entry.
    pub(crate) async fn remove_session_unchecked(&self, session_id: &str) -> Result<Vec<String>> {
        // Returns every removed session id: descendants (sorted) first, root last
        // (WP-090 interface v1 §2; implementation owned by Session / WP-091).
        // The idempotent SessionNotFound path returns the ids it could still
        // collect, root included. Each `SessionRemoved` carries its parent id.
        // Cancel live turns across the durable subtree before deleting rows.
        let known_children = self.collect_child_ids_blocking(session_id);
        {
            let records = self.records.lock().unwrap();
            if let Some(record) = records.get(session_id)
                && let SessionActivity::RunningTurn(live) = &record.activity
            {
                live.cancel.cancel();
            }
            for child_id in &known_children {
                if let Some(record) = records.get(child_id)
                    && let SessionActivity::RunningTurn(live) = &record.activity
                {
                    live.cancel.cancel();
                }
            }
        }
        // Cancel and wait for every episode in the subtree *before* the rows
        // disappear. A worker that already passed its cancel check must land
        // its terminal (and any commit) before the delete starts.
        self.cancel_compaction_and_wait(session_id).await;
        for child_id in &known_children {
            self.cancel_compaction_and_wait(child_id).await;
        }

        // WP-091 R7: parents must be read before the rows go.
        let mut parents: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        parents.insert(
            session_id.to_string(),
            self.parent_session_id_of(session_id),
        );
        for child_id in &known_children {
            parents.insert(child_id.clone(), self.parent_session_id_of(child_id));
        }

        // Durable cascade (children first) via SessionData delete.
        let expected = self.expected_revision_async(session_id).await;
        match self
            .mutate(SessionMutation::Delete {
                session_id: session_id.to_string(),
                expected_revision: expected,
                operation_id: MutationId::new(),
            })
            .await
        {
            // Second arm is idempotent: already gone from the durable store.
            Ok(_) | Err(LitecodeError::SessionNotFound(_)) => {
                let removed_children = self.take_removed_sessions(session_id, &known_children);
                for child_id in &removed_children {
                    self.emit_lifecycle(LifecycleEvent::SessionRemoved {
                        session_id: child_id.clone(),
                        parent_session_id: parents.get(child_id).cloned().flatten(),
                    });
                }
                self.emit_lifecycle(LifecycleEvent::SessionRemoved {
                    session_id: session_id.to_string(),
                    parent_session_id: parents.get(session_id).cloned().flatten(),
                });
                let mut removed = removed_children;
                removed.push(session_id.to_string());
                for removed_id in &removed {
                    self.remove_permission_route(removed_id);
                }
                Ok(removed)
            }
            Err(e) => {
                tracing::error!(
                    session_id,
                    error = %e,
                    "remove_session: SQLite delete failed, keeping record"
                );
                Err(e)
            }
        }
    }

    /// Parent of a session from memory, else durable meta.
    pub fn parent_session_id_of(&self, session_id: &str) -> Option<String> {
        if let Some(record) = self.records.lock().unwrap().get(session_id) {
            return record.parent_session_id.clone();
        }
        self.data
            .meta_blocking(session_id)
            .ok()
            .and_then(|m| m.parent_session_id)
    }

    /// WP-091 R6: busy descendants (root excluded), sorted.
    pub fn running_descendant_ids(&self, session_id: &str) -> Vec<String> {
        let children = self.collect_child_ids_blocking(session_id);
        let records = self.records.lock().unwrap();
        let mut out: Vec<String> = children
            .into_iter()
            .filter(|id| {
                records
                    .get(id)
                    .is_some_and(|record| record.activity.is_busy())
            })
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Test-only helper for creating child sessions in unit tests (protocol /
    /// delete / status tests). Production code must not call it; children are
    /// created only by the subagent launch path (architecture_layers).
    #[cfg(test)]
    pub(crate) fn test_child_session(
        &self,
        project: &str,
        parent_session_id: &str,
        call_id: &str,
    ) -> Result<String> {
        // Several modules use this from synchronous test helpers, so bridge to
        // the async open path on a short-lived thread instead of making every
        // caller async (and instead of parking the caller's test runtime).
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("test child session runtime");
                    rt.block_on(self.open_child_session(
                        project,
                        "default",
                        None,
                        parent_session_id,
                        call_id,
                    ))
                })
                .join()
                .map_err(|_| {
                    LitecodeError::SessionStorage("child session thread panicked".into())
                })?
        })
    }

    /// WP-091 R8: broadcast an aggregate status change (Session's R8 hook).
    pub fn emit_status_changed(&self, session_id: &str, status: SessionStatus) {
        self.emit_lifecycle(LifecycleEvent::SessionStatusChanged {
            session_id: session_id.to_string(),
            status: status.as_str().to_string(),
        });
    }

    /// WP-091 R7: tombstones `{call_id: child_session_id}` for children
    /// deleted while this parent survived.
    pub fn deleted_child_bindings_for_parent(
        &self,
        parent_session_id: &str,
    ) -> std::collections::HashMap<String, String> {
        match self.data.read_blocking(SessionRead::DeletedChildBindings {
            parent_session_id: parent_session_id.to_string(),
        }) {
            Ok(ReadValue::ChildBindings(pairs)) => pairs.into_iter().collect(),
            _ => std::collections::HashMap::new(),
        }
    }

    /// Subscribe to a session's internal envelope broadcast (works while idle).
    pub fn subscribe(&self, session_id: &str) -> Option<broadcast::Receiver<InternalEnvelope>> {
        let records = self.records.lock().unwrap();
        records.get(session_id).map(|r| r.event_tx.subscribe())
    }

    /// Publish an internal event onto a session's broadcast (and reconnect buffer).
    ///
    /// Used for cross-session signals such as `SubagentBound` on the parent while
    /// the child turn runs on its own channel.
    pub fn publish_internal(&self, session_id: &str, event: InternalEvent) -> bool {
        let envelope = InternalEnvelope {
            event,
            parent_session_id: None,
        };
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(session_id) else {
            return false;
        };
        if record.event_buffer.len() >= EVENT_BUFFER_CAPACITY {
            record.event_buffer.pop_front();
        }
        record.note_internal(&envelope.event);
        record.event_buffer.push_back(envelope.clone());
        let _ = record.event_tx.send(envelope);
        true
    }

    /// Reconnect bubble still showing for this session, if any.
    pub fn llm_reconnect(&self, session_id: &str) -> Option<LlmReconnect> {
        self.records
            .lock()
            .unwrap()
            .get(session_id)
            .and_then(|record| record.llm_reconnect)
    }

    pub fn llm_reconnect_retryable(&self, session_id: &str) -> bool {
        self.llm_reconnect(session_id)
            .is_some_and(|notice| notice.is_failed())
    }

    pub fn child_session_id_for_call(
        &self,
        parent_session_id: &str,
        parent_call_id: &str,
    ) -> Option<String> {
        // Prefer in-memory records (same process as the launch).
        {
            let records = self.records.lock().unwrap();
            for (id, record) in records.iter() {
                if record.parent_session_id.as_deref() == Some(parent_session_id)
                    && record.parent_call_id.as_deref() == Some(parent_call_id)
                {
                    return Some(id.clone());
                }
            }
        }
        match self.data.read_blocking(SessionRead::ChildForCall {
            parent_session_id: parent_session_id.to_string(),
            parent_call_id: parent_call_id.to_string(),
        }) {
            Ok(ReadValue::OptionalId(id)) => id,
            _ => None,
        }
    }

    pub fn child_bindings_for_parent(
        &self,
        parent_session_id: &str,
    ) -> std::collections::HashMap<String, String> {
        match self.data.read_blocking(SessionRead::ChildBindings {
            parent_session_id: parent_session_id.to_string(),
        }) {
            Ok(ReadValue::ChildBindings(pairs)) => pairs.into_iter().collect(),
            _ => std::collections::HashMap::new(),
        }
    }

    /// Find the persisted function_call event for `call_id`.
    pub fn find_function_call_event(
        &self,
        session_id: &str,
        call_id: &str,
    ) -> Option<crate::session::event::SessionEvent> {
        let events = self.data.events_blocking(session_id).ok()?;
        events.into_iter().find(|event| {
            crate::session::event::item_from_event(event)
                .ok()
                .is_some_and(|item| {
                    matches!(
                        item,
                        crate::types::Item::FunctionCall(ref fc) if fc.call_id == call_id
                    )
                })
        })
    }

    /// WP-186: latest unanswered FunctionCall matching `tool_name` from transcript.
    /// Used to link `pending_permissions.call_id` when the ask is upserted.
    pub fn latest_unanswered_call_id_for_tool(
        &self,
        session_id: &str,
        tool_name: &str,
    ) -> Option<String> {
        let events = self.data.events_blocking(session_id).ok()?;
        let mut answered = std::collections::HashSet::new();
        let mut calls: Vec<(String, String)> = Vec::new();
        for event in events {
            let Ok(item) = crate::session::event::item_from_event(&event) else {
                continue;
            };
            match item {
                crate::types::Item::FunctionCall(fc) if !fc.call_id.is_empty() => {
                    calls.push((fc.call_id, fc.name));
                }
                crate::types::Item::FunctionCallOutput(out) => {
                    answered.insert(out.call_id);
                }
                _ => {}
            }
        }
        calls
            .into_iter()
            .rev()
            .find(|(cid, name)| name == tool_name && !answered.contains(cid))
            .map(|(cid, _)| cid)
    }

    /// Snapshot of the replay buffer (bounded at EVENT_BUFFER_CAPACITY). Each
    /// subscriber gets the same recent events — draining on first consume would
    /// lose replay for every later subscriber (6a-6j).
    pub fn event_buffer_snapshot(&self, session_id: &str) -> Vec<InternalEnvelope> {
        let records = self.records.lock().unwrap();
        if let Some(record) = records.get(session_id) {
            return record.event_buffer.iter().cloned().collect();
        }
        Vec::new()
    }

    pub fn get_cached_progress(&self, session_id: &str) -> Option<TurnProgress> {
        let records = self.records.lock().unwrap();
        records
            .get(session_id)
            .and_then(|r| r.activity.progress())
            .cloned()
    }

    /// Persist sticky session model catalog id. Does not touch `agent_id`.
    pub async fn set_session_model_id(
        &self,
        session_id: &str,
        model_id: Option<String>,
    ) -> Result<()> {
        self.set_session_model_id_inner(session_id, model_id).await?;
        Ok(())
    }

    async fn set_session_model_id_inner(
        &self,
        session_id: &str,
        model_id: Option<String>,
    ) -> Result<crate::session::data::command::CommitReceipt> {
        let normalized = model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let expected = self.expected_revision_async(session_id).await;
        let receipt = self
            .mutate(SessionMutation::SetModel {
                session_id: session_id.to_string(),
                expected_revision: expected,
                operation_id: MutationId::new(),
                model_id: normalized.clone(),
            })
            .await?;
        if let Some(record) = self.records.lock().unwrap().get_mut(session_id) {
            record.model_id = normalized;
        }
        Ok(receipt)
    }

    pub fn session_model_id(&self, session_id: &str) -> Option<String> {
        let records = self.records.lock().unwrap();
        records.get(session_id).and_then(|r| r.model_id.clone())
    }

    pub fn loaded_session_ids(&self) -> Vec<String> {
        let records = self.records.lock().unwrap();
        records.keys().cloned().collect()
    }

    pub(crate) fn emit_model_changed(
        &self,
        session_id: &str,
        model_id: Option<String>,
        api_model_id: String,
        label: String,
    ) {
        self.emit_lifecycle(LifecycleEvent::SessionModelChanged {
            session_id: session_id.to_string(),
            model_id,
            api_model_id,
            label,
        });
    }

    /// Persist the agent-id mirror. Crate-private: only bot lifecycle/startup
    /// reconciliation and the guarded primary-agent setter may write it.
    pub(crate) async fn set_agent_id(&self, session_id: &str, agent_id: String) -> Result<()> {
        let expected = self.expected_revision_async(session_id).await;
        self.mutate(SessionMutation::SetAgent {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            agent_id: agent_id.clone(),
        })
        .await?;
        if let Some(record) = self.records.lock().unwrap().get_mut(session_id) {
            record.agent_id = agent_id;
        }
        Ok(())
    }

    /// Blocking twin of [`Self::set_agent_id`]. Only for callers that provably
    /// run outside Tokio (`BotService::new` startup reconciliation).
    pub(crate) fn set_agent_id_sync(&self, session_id: &str, agent_id: String) -> Result<()> {
        let expected = self.expected_revision(session_id);
        self.mutate_blocking(SessionMutation::SetAgent {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            agent_id: agent_id.clone(),
        })?;
        if let Some(record) = self.records.lock().unwrap().get_mut(session_id) {
            record.agent_id = agent_id;
        }
        Ok(())
    }

    pub fn agent_id(&self, session_id: &str) -> Option<String> {
        let records = self.records.lock().unwrap();
        records.get(session_id).map(|r| r.agent_id.clone())
    }

    pub fn thinking_tier(&self, session_id: &str) -> Option<crate::platform_knobs::ThinkingTier> {
        let records = self.records.lock().unwrap();
        records.get(session_id).map(|r| r.thinking_tier)
    }

    pub fn context_mode(&self, session_id: &str) -> Option<crate::platform_knobs::ContextMode> {
        let records = self.records.lock().unwrap();
        records.get(session_id).map(|r| r.context_mode)
    }

    pub async fn set_thinking_tier(
        &self,
        session_id: &str,
        tier: crate::platform_knobs::ThinkingTier,
    ) -> Result<()> {
        let expected = self.expected_revision_async(session_id).await;
        self.mutate(SessionMutation::SetThinkingTier {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            tier,
        })
        .await?;
        if let Some(record) = self.records.lock().unwrap().get_mut(session_id) {
            record.thinking_tier = tier;
        }
        Ok(())
    }

    pub async fn set_context_mode(
        &self,
        session_id: &str,
        mode: crate::platform_knobs::ContextMode,
    ) -> Result<()> {
        let expected = self.expected_revision_async(session_id).await;
        self.mutate(SessionMutation::SetContextMode {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            mode,
        })
        .await?;
        if let Some(record) = self.records.lock().unwrap().get_mut(session_id) {
            record.context_mode = mode;
        }
        Ok(())
    }

    /// Blocking twin of [`Self::set_context_mode`]. Only for callers that
    /// provably run outside Tokio (`CliConversation::open` pre-runtime).
    pub fn set_context_mode_sync(
        &self,
        session_id: &str,
        mode: crate::platform_knobs::ContextMode,
    ) -> Result<()> {
        let expected = self.expected_revision(session_id);
        self.mutate_blocking(SessionMutation::SetContextMode {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            mode,
        })?;
        if let Some(record) = self.records.lock().unwrap().get_mut(session_id) {
            record.context_mode = mode;
        }
        Ok(())
    }

    /// Resolved primary for a turn: per-session binding, else workspace default.
    ///
    /// I2: the agent set is closed, so an old session may still carry the id of
    /// an agent this build no longer ships (custom agents are deleted at boot).
    /// That is a fallback, not an error: warn and use `default_primary`, else
    /// `"default"`. A session pointing at an agent that *does* exist is still
    /// held to the primary-role rule — e.g. `explore` stays rejected.
    pub fn resolve_primary_agent(
        &self,
        session_id: &str,
        default_primary: &str,
        resolved: &ResolvedConfig,
    ) -> Result<String> {
        let mut agent_id = self
            .agent_id(session_id)
            .unwrap_or_else(|| default_primary.to_string());
        if !resolved.agents().contains_key(&agent_id) {
            let fallback = if resolved.agents().contains_key(default_primary) {
                default_primary.to_string()
            } else {
                "default".to_string()
            };
            tracing::warn!(
                session = %session_id,
                agent = %agent_id,
                fallback = %fallback,
                "session references an agent this build does not ship; falling back"
            );
            agent_id = fallback;
        }
        RuntimeHandle::validate_primary_agent(resolved, &agent_id)?;
        Ok(agent_id)
    }

    pub async fn register_session(&self, session_id: &str, mut task_state: TaskReminders) {
        let meta = self.data.meta(session_id).await.ok();
        let mut revision = self.data.revision(session_id).await.unwrap_or(0);
        let plan_dir = self.plan_dir_path();
        if prune_stale_active_plan(&mut task_state, &plan_dir) {
            match self
                .mutate(SessionMutation::SaveTaskState {
                    session_id: session_id.to_string(),
                    expected_revision: revision,
                    operation_id: MutationId::new(),
                    state: task_state.clone(),
                })
                .await
            {
                // Record is not in `records` yet, so note_receipt cannot sync it (S1).
                Ok(saved) => revision = saved.revision,
                Err(e) => {
                    tracing::warn!(error = %e, "failed to persist pruned active plan on open")
                }
            }
        }
        if let Some(meta) = meta {
            let mut record = SessionRecord::from_meta(&meta, task_state, revision);
            record.project = None;
            self.records
                .lock()
                .unwrap()
                .insert(session_id.to_string(), record);
        }
    }

    pub fn register_for_test(&self, session: Session) {
        let id = session.id.clone();
        drop(session);
        self.insert_session_for_test(&id);
    }

    pub fn data_root_path(&self) -> std::path::PathBuf {
        self.data.data_root().to_path_buf()
    }

    pub async fn apply(
        &self,
        session_id: &str,
        op: SessionApply,
    ) -> anyhow::Result<crate::session::data::command::CommitReceipt> {
        let expected = self.expected_revision_async(session_id).await;
        Ok(self
            .mutate(SessionMutation::Apply {
                session_id: session_id.to_string(),
                expected_revision: expected,
                operation_id: MutationId::new(),
                op,
            })
            .await?)
    }

    pub async fn persist_item(
        &self,
        session_id: &str,
        item: &crate::types::Item,
    ) -> anyhow::Result<()> {
        let expected = self.expected_revision_async(session_id).await;
        self.mutate(SessionMutation::PersistItem {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            item: item.clone(),
        })
        .await?;
        Ok(())
    }

    /// Run one physical stream checkpoint under the session revision CAS.
    ///
    /// A compaction branch can commit a checkpoint while the main turn is
    /// still streaming. The resulting revision move is a legitimate race, not
    /// a reason to fail the turn or lose a flushed batch. Re-read the durable
    /// token and retry. The writer's per-row `in_progress` check remains the
    /// correctness guard: if a different writer settled or removed the row,
    /// that error is returned rather than retried.
    async fn mutate_stream_checkpoint(
        &self,
        session_id: &str,
        mut make: impl FnMut(u64) -> SessionMutation,
    ) -> Result<crate::session::data::command::CommitReceipt> {
        const MAX_ATTEMPTS: usize = 3;
        let mut last_conflict = None;
        for attempt in 0..MAX_ATTEMPTS {
            let expected = self.expected_revision_async(session_id).await;
            match self.mutate(make(expected)).await {
                Ok(receipt) => return Ok(receipt),
                Err(error @ LitecodeError::SessionConflict { .. })
                    if attempt + 1 < MAX_ATTEMPTS =>
                {
                    tracing::debug!(
                        session_id,
                        attempt = attempt + 1,
                        "stream checkpoint lost the revision CAS; retrying on the fresh revision"
                    );
                    last_conflict = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_conflict.unwrap_or_else(|| {
            LitecodeError::SessionStorage(
                "stream checkpoint retry exhausted without a recorded conflict".into(),
            )
        }))
    }

    /// Open the log row for a streaming provider item; returns its `seq`.
    ///
    /// The returned seq is the item's identity for the rest of its life: every
    /// later update and the final seal address it, and the client orders by it.
    pub async fn begin_stream_item(
        &self,
        session_id: &str,
        item: &crate::types::Item,
        turn_id: &str,
    ) -> crate::types::Result<crate::session::event::Seq> {
        let receipt = self
            .mutate_stream_checkpoint(session_id, |expected| SessionMutation::BeginStreamItem {
                session_id: session_id.to_string(),
                expected_revision: expected,
                operation_id: MutationId::new(),
                item: item.clone(),
                turn_id: turn_id.to_string(),
            })
            .await?;
        match receipt.outcome {
            crate::session::data::command::CommitKind::Appended { seq } => Ok(seq),
            other => Err(crate::types::LitecodeError::InvalidSessionEvent(format!(
                "begin_stream_item: unexpected commit outcome {other:?}"
            ))),
        }
    }

    /// Replace several in-flight stream rows in one CAS revision.
    ///
    /// The stream keeps one provider callback's coalesced batch together, so
    /// one flush can never pay a revision per row. The writer still validates
    /// the batch and applies it atomically.
    pub async fn update_stream_items(
        &self,
        session_id: &str,
        rows: Vec<crate::session::data::StreamItemUpdate>,
    ) -> crate::types::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        self.mutate_stream_checkpoint(session_id, |expected| SessionMutation::UpdateStreamItems {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            rows: rows.clone(),
        })
        .await?;
        Ok(())
    }

    pub async fn update_stream_item(
        &self,
        session_id: &str,
        seq: crate::session::event::Seq,
        item: &crate::types::Item,
    ) -> crate::types::Result<()> {
        self.mutate_stream_checkpoint(session_id, |expected| SessionMutation::UpdateStreamItem {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            seq,
            item: item.clone(),
        })
        .await?;
        Ok(())
    }

    /// Settle a streaming row with its authoritative (terminal) payload.
    pub async fn seal_stream_item(
        &self,
        session_id: &str,
        seq: crate::session::event::Seq,
        item: &crate::types::Item,
    ) -> crate::types::Result<()> {
        self.mutate_stream_checkpoint(session_id, |expected| SessionMutation::SealStreamItem {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            seq,
            item: item.clone(),
        })
        .await?;
        Ok(())
    }

    pub async fn append_reminder(
        &self,
        session_id: &str,
        reminder: &crate::reminder::Reminder,
    ) -> anyhow::Result<crate::session::event::Seq> {
        let expected = self.expected_revision_async(session_id).await;
        let receipt = self
            .mutate(SessionMutation::AppendReminder {
                session_id: session_id.to_string(),
                expected_revision: expected,
                operation_id: MutationId::new(),
                reminder: reminder.clone(),
            })
            .await?;
        match receipt.outcome {
            crate::session::data::command::CommitKind::Appended { seq } => Ok(seq),
            other => Err(anyhow::anyhow!(
                "append_reminder: unexpected outcome {other:?}"
            )),
        }
    }

    pub async fn spine_reminder_view(
        &self,
        session_id: &str,
    ) -> crate::types::Result<crate::reminder::SpineReminderView> {
        match self
            .data
            .read(SessionRead::SpineReminderView {
                session_id: session_id.to_string(),
            })
            .await?
        {
            crate::session::data::command::ReadValue::SpineReminders(view) => Ok(view),
            _ => Err(crate::types::LitecodeError::SessionStorage(
                "unexpected spine reminder view".into(),
            )),
        }
    }

    /// Record the origin of one LLM request (`request/header`).
    ///
    /// Control-plane only: the row never enters the spine, the UI transcript, or
    /// model input. It exists so a later request can ask "which provider produced
    /// this reasoning ciphertext?" without rewriting any existing item.
    ///
    /// Returns the seq the record landed on, which is what later items of the same
    /// request are attributed to.
    pub async fn append_request_origin(
        &self,
        session_id: &str,
        record: &serde_json::Value,
    ) -> crate::types::Result<crate::session::event::Seq> {
        let receipt = self
            .apply(
                session_id,
                SessionApply::Append(EventDraft {
                    time: chrono::Utc::now().timestamp_millis(),
                    event_type: EventType::RequestHeader,
                    data: record.clone(),
                    surface_op: None,
                    source_seqs: None,
                    ignorable: false,
                    state: crate::session::model::LogState::Final,
                }),
            )
            .await?;
        match receipt.outcome {
            crate::session::data::command::CommitKind::Appended { seq } => Ok(seq),
            other => Err(crate::types::LitecodeError::InvalidSessionEvent(format!(
                "append_request_origin: unexpected commit outcome {other:?}"
            ))),
        }
    }

    /// `(seq, body)` of the request origins that can attribute one item window,
    /// oldest first: the headers inside `[from_seq, through_seq]` plus the newest
    /// header before `from_seq`. Nothing else can be any window item's newest
    /// predecessor, so reading the rest of the session would be waste.
    pub fn request_origins(
        &self,
        session_id: &str,
        from_seq: crate::session::event::Seq,
        through_seq: crate::session::event::Seq,
    ) -> crate::types::Result<Vec<(crate::session::event::Seq, serde_json::Value)>> {
        match self.data.read_blocking(SessionRead::RequestOrigins {
            session_id: session_id.to_string(),
            from_seq: from_seq.min(i64::MAX as u64) as i64,
            through_seq: through_seq.min(i64::MAX as u64) as i64,
        })? {
            ReadValue::RequestOrigins(rows) => Ok(rows
                .into_iter()
                .map(|(seq, body)| (seq.max(0) as crate::session::event::Seq, body))
                .collect()),
            _ => Err(crate::types::LitecodeError::SessionStorage(
                "unexpected request origins read".into(),
            )),
        }
    }

    /// `(seq, usage)` of the newest billed `request/header`, if any.
    ///
    /// Occupancy is a point measurement, so it needs exactly this row. Reading
    /// the whole rollup here would make every step scan the session's history.
    pub fn latest_provider_bill(
        &self,
        session_id: &str,
    ) -> crate::types::Result<Option<(crate::session::event::Seq, ProviderUsage)>> {
        match self.data.read_blocking(SessionRead::LatestProviderBill {
            session_id: session_id.to_string(),
        })? {
            ReadValue::ProviderBill(row) => {
                Ok(row.map(|(seq, usage)| (seq.max(0) as crate::session::event::Seq, usage)))
            }
            _ => Err(crate::types::LitecodeError::SessionStorage(
                "unexpected latest provider bill read".into(),
            )),
        }
    }

    /// The newest `request/header` body that carries a `context_envelope`.
    pub fn latest_request_envelope(
        &self,
        session_id: &str,
    ) -> crate::types::Result<Option<serde_json::Value>> {
        match self
            .data
            .read_blocking(SessionRead::LatestRequestEnvelope {
                session_id: session_id.to_string(),
            })? {
            ReadValue::RequestEnvelope(body) => Ok(body),
            _ => Err(crate::types::LitecodeError::SessionStorage(
                "unexpected latest request envelope read".into(),
            )),
        }
    }

    /// Store one request's provider bill on its header row.
    ///
    /// The update names only `provider_usage`. A missing row, a non-header seq,
    /// or a column that already has a value changes nothing. The session
    /// revision is left alone.
    pub async fn record_provider_usage(
        &self,
        session_id: &str,
        seq: crate::session::event::Seq,
        usage: &ProviderUsage,
    ) -> Result<()> {
        let usage_json = serde_json::to_string(usage).map_err(|err| {
            LitecodeError::SessionStorage(format!("provider usage encode: {err}"))
        })?;
        self.mutate(SessionMutation::RecordProviderUsage {
            session_id: session_id.to_string(),
            operation_id: MutationId::new(),
            seq,
            usage_json,
        })
        .await?;
        Ok(())
    }

    /// Whether this session has stored any provider bill.
    ///
    /// Presence, not a sum: an all-zero bill is still a bill, so callers must not
    /// infer "no bills" from `cum_* == 0`.
    pub fn has_provider_bills(&self, session_id: &str) -> Result<bool> {
        match self.data.read_blocking(SessionRead::HasProviderBills {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Count(count) => Ok(count > 0),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected provider bill presence read".into(),
            )),
        }
    }

    /// Bills for the usage chart: the last `limit` requests plus totals over
    /// every bill. Same rows as `provider_usage_rollup`, so chart and totals
    /// cannot disagree.
    pub fn provider_usage_series(
        &self,
        session_id: &str,
        limit: i64,
    ) -> Result<ProviderUsageSeries> {
        match self.data.read_blocking(SessionRead::ProviderUsageSeries {
            session_id: session_id.to_string(),
            limit,
        })? {
            ReadValue::ProviderUsageSeries(series) => Ok(series),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected provider usage series".into(),
            )),
        }
    }

    /// Authoritative workspace spend: per natural day, per session, plus totals.
    ///
    /// The only usage read that is not scoped to one session — it answers "what
    /// did this whole workspace pay for", from the same rows the per-session
    /// chart reads.
    pub fn workspace_usage(&self) -> Result<WorkspaceUsage> {
        match self.data.read_blocking(SessionRead::WorkspaceUsage)? {
            ReadValue::WorkspaceUsage(usage) => Ok(usage),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected workspace usage read".into(),
            )),
        }
    }

    /// Persist a consumed queue as one ordinary user message.
    ///
    /// The only durable artifact of the memory-only pending queue: it must be
    /// indistinguishable from a message typed into the composer — same
    /// `item/user` kind, same revert-anchor status, same rendering.
    pub async fn append_user_message(
        &self,
        session_id: &str,
        input: impl Into<crate::types::UserInput>,
    ) -> anyhow::Result<crate::session::event::Seq> {
        let input = input.into();
        let sources = input.sources.clone();
        let item = crate::types::user_message(input.text, &input.images);
        let mut draft = EventDraft::surface_item(
            EventType::ItemUser,
            &item,
            crate::session::surface::SurfaceOp::Append,
        )?;
        if !sources.is_empty() {
            // Durable sidecar beside the Item body; readers put it back on the
            // wire as sources and the model still sees the ordinary message.
            draft.data["sources"] = serde_json::to_value(sources)?;
        }
        draft.time = chrono::Utc::now().timestamp_millis();
        let receipt = self.apply(session_id, SessionApply::Append(draft)).await?;
        match receipt.outcome {
            crate::session::data::command::CommitKind::Appended { seq } => Ok(seq),
            other => Err(anyhow::anyhow!(
                "append_user_message: unexpected outcome {other:?}"
            )),
        }
    }

    /// Persist a user message, then the hidden knowledge-status attachment.
    ///
    /// The user's own citation text is the pointer to what they referenced;
    /// mentions are not expanded into the transcript. A failed attachment is
    /// logged and does not undo the user row.
    pub async fn append_user_message_with_knowledge_status(
        &self,
        session_id: &str,
        input: impl Into<crate::types::UserInput>,
        workspace: &std::path::Path,
    ) -> anyhow::Result<crate::session::event::Seq> {
        let seq = self.append_user_message(session_id, input).await?;
        self.append_knowledge_status_for(session_id, workspace).await;
        Ok(seq)
    }

    /// Write `reminder/knowledge_status` after a human message.
    ///
    /// A library with no enabled node writes nothing. The same class still on
    /// the live surface is left as it is. A failed write does not undo the user row.
    pub async fn append_knowledge_status_for(&self, session_id: &str, workspace: &std::path::Path) {
        // `build` only reads the resident knowledge snapshot; its parts
        // (lookup / wait_fresh / snapshot_read) are on the
        // `knowledge_status.note` line.
        let mut stages = crate::telemetry::latency::Stages::new("knowledge_status", None);
        let built = crate::reminder::knowledge_status::build(workspace);
        stages.mark("build");
        let Some(reminder) = built else {
            return;
        };
        let view = self.spine_reminder_view(session_id).await;
        stages.mark("spine_view");
        if let Ok(view) = view
            && let Some(previous) = view.latest(crate::reminder::ReminderKind::KnowledgeStatus)
            && previous.same_snapshot(&reminder)
        {
            return;
        }
        if let Err(error) = self.append_reminder(session_id, &reminder).await {
            tracing::warn!(%error, "knowledge status reminder was not saved");
        }
        stages.mark("append");
    }

    /// Persist the plan-execution trigger as a dedicated `plan/execute` spine Item.
    ///
    /// System-issued on the human's behalf; deliberately not a revert anchor.
    pub async fn append_plan_execute(
        &self,
        session_id: &str,
        item: &crate::types::Item,
    ) -> anyhow::Result<()> {
        let expected = self.expected_revision_async(session_id).await;
        self.mutate(SessionMutation::AppendPlanExecute {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            item: item.clone(),
        })
        .await?;
        Ok(())
    }

    pub async fn seal_in_progress_items(
        &self,
        session_id: &str,
    ) -> anyhow::Result<Vec<crate::session::event::Seq>> {
        let expected = self.expected_revision_async(session_id).await;
        match self
            .mutate(SessionMutation::SealInProgress {
                session_id: session_id.to_string(),
                expected_revision: expected,
                operation_id: MutationId::new(),
            })
            .await
        {
            Ok(receipt) => match receipt.outcome {
                crate::session::data::command::CommitKind::Sealed { seqs } => Ok(seqs),
                crate::session::data::command::CommitKind::Idempotent => Ok(Vec::new()),
                _ => Ok(Vec::new()),
            },
            Err(e) => Err(e.into()),
        }
    }

    pub async fn save_context_meter(
        &self,
        session_id: &str,
        meter: &SessionContextMeter,
    ) -> anyhow::Result<()> {
        let expected = self.expected_revision_async(session_id).await;
        self.mutate(SessionMutation::SaveContextMeter {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            meter: meter.clone(),
        })
        .await?;
        Ok(())
    }

    pub async fn insert_detail_rows(
        &self,
        session_id: &str,
        items: &[crate::types::Item],
    ) -> anyhow::Result<()> {
        let expected = self.expected_revision_async(session_id).await;
        self.mutate(SessionMutation::InsertDetails {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            items: items.to_vec(),
            turn_id: String::new(),
        })
        .await?;
        Ok(())
    }

    #[allow(clippy::type_complexity)]
    pub async fn commit_turn_delta(
        &self,
        session_id: &str,
        rows: Vec<crate::session::working::WorkingRow>,
        expected_max_seq: i64,
        turn_id: &str,
        result_data: &[crate::types::ToolResultData],
    ) -> anyhow::Result<(
        crate::session::data::command::CommitKind,
        Vec<crate::session::working::WorkingRow>,
        Option<crate::session::data::command::SessionListPreview>,
    )> {
        let expected = self.expected_revision_async(session_id).await;
        let receipt = self
            .mutate(SessionMutation::CommitTurnDelta {
                session_id: session_id.to_string(),
                expected_revision: expected,
                operation_id: MutationId::new(),
                rows,
                expected_max_seq,
                turn_id: turn_id.to_string(),
                result_data: result_data.to_vec(),
            })
            .await?;
        let working = receipt
            .working_set
            .ok_or_else(|| anyhow::anyhow!("CommitTurnDelta receipt missing writer working set"))?;
        let preview = match (receipt.preview, receipt.assistant_preview) {
            (None, None) => None,
            (user, assistant) => {
                let updated_at = user
                    .as_ref()
                    .map(|(_, ts)| *ts)
                    .or_else(|| assistant.as_ref().map(|(_, ts)| *ts))
                    .unwrap_or(0);
                Some(crate::session::data::command::SessionListPreview {
                    updated_at,
                    user: user.map(|(text, _)| text),
                    assistant: assistant.map(|(text, _)| text),
                })
            }
        };
        Ok((receipt.outcome, working, preview))
    }
}

async fn fanout_turn(
    session_id: String,
    mut handle: TurnHandle,
    event_tx: broadcast::Sender<InternalEnvelope>,
    manager: Arc<SessionManager>,
) {
    let mut progress = {
        let records = manager.records.lock().unwrap();
        records
            .get(&session_id)
            .and_then(|r| r.activity.progress())
            .cloned()
            .unwrap_or(TurnProgress {
                turn_id: handle.turn_id.clone(),
                phase: TurnPhase::Starting,
                step: 1,
                step_max: handle.step_max,
                started_at_ms: chrono::Utc::now().timestamp_millis(),
                awaiting_permission: false,
            })
    };
    // Dedupe discrete turn-step announces by stream item id (added + first delta).
    let mut announced_step_items = std::collections::HashSet::<String>::new();
    let mut saw_completed = false;

    loop {
        match handle.rx.recv().await {
            Some(envelope) => {
                let is_completed = matches!(&envelope.event, InternalEvent::TurnCompleted { .. });
                if is_completed {
                    saw_completed = true;
                    // Finish before forwarding so gates open at the same moment as end events.
                    let _ = manager.finish_turn(&session_id, &handle.turn_id);
                }

                let progress_changed = apply_event_to_progress(&mut progress, &envelope.event);
                if progress_changed && !is_completed {
                    let _ = manager.apply_progress(&session_id, progress.clone());
                }

                match &envelope.event {
                    InternalEvent::SessionPreviewUpdated {
                        preview,
                        assistant_preview,
                        updated_at,
                    } => {
                        manager.emit_lifecycle(LifecycleEvent::SessionPreviewUpdated {
                            session_id: session_id.clone(),
                            preview: preview.clone(),
                            assistant_preview: assistant_preview.clone(),
                            updated_at: *updated_at,
                        });
                    }
                    InternalEvent::StreamEvent(ev) => {
                        if let Some((item_id, kind)) = turn_step_from_stream(ev)
                            && announced_step_items.insert(item_id)
                        {
                            manager.emit_lifecycle(LifecycleEvent::TurnStep {
                                session_id: session_id.clone(),
                                kind,
                                progress: progress.clone(),
                            });
                        }
                    }
                    _ => {}
                }

                {
                    let mut records = manager.records.lock().unwrap();
                    if let Some(record) = records.get_mut(&session_id) {
                        record.note_internal(&envelope.event);
                        if record.event_buffer.len() >= EVENT_BUFFER_CAPACITY {
                            record.event_buffer.pop_front();
                        }
                        record.event_buffer.push_back(envelope.clone());
                    }
                }

                let _ = event_tx.send(envelope);
            }
            None => break,
        }
    }

    if !saw_completed {
        tracing::error!(
            session_id = %session_id,
            turn_id = %handle.turn_id,
            "turn event channel closed without TurnCompleted"
        );
    }
    if let Some(join) = handle.handle.take() {
        match join.join() {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => tracing::error!(
                session_id = %session_id,
                turn_id = %handle.turn_id,
                error = %error,
                "agent turn thread returned error"
            ),
            Err(_) => tracing::error!(
                session_id = %session_id,
                turn_id = %handle.turn_id,
                "agent turn thread panicked"
            ),
        }
    }

    // Safety net if the turn thread died without TurnCompleted.
    let _ = manager.finish_turn(&session_id, &handle.turn_id);
}

/// Fan out the full pending-message list to this session's subscribers.
///
/// Must be called while the `records` lock is held: the list and the broadcast
/// then stay one sequence, so a later mutation can never be observed before an
/// earlier one.
fn emit_pending_messages_locked(record: &mut SessionRecord) {
    let envelope = InternalEnvelope {
        event: InternalEvent::PendingMessages {
            pending: record.pending_messages.clone(),
        },
        parent_session_id: None,
    };
    if record.event_buffer.len() >= EVENT_BUFFER_CAPACITY {
        record.event_buffer.pop_front();
    }
    record.event_buffer.push_back(envelope.clone());
    let _ = record.event_tx.send(envelope);
}

/// Map a stream event to a one-shot list step kind + stable item id (for dedupe).
fn turn_step_from_stream(
    ev: &crate::types::StreamEvents,
) -> Option<(String, crate::session::live::TurnStepKind)> {
    use crate::authority::responses::{OutputItem, ResponseStreamEvent};
    use crate::session::live::TurnStepKind;

    match ev {
        ResponseStreamEvent::ResponseOutputItemAdded(e) => match &e.item {
            OutputItem::Reasoning(r) => {
                let id =
                    r.id.clone()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| format!("reasoning-{}", e.output_index));
                Some((id, TurnStepKind::Reasoning))
            }
            OutputItem::FunctionCall(fc) => {
                let id = fc
                    .id
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| fc.call_id.clone());
                if id.is_empty() {
                    None
                } else {
                    Some((id, TurnStepKind::Toolcall))
                }
            }
            OutputItem::Message(m) if !m.id.is_empty() => Some((m.id.clone(), TurnStepKind::Text)),
            _ => None,
        },
        ResponseStreamEvent::ResponseReasoningTextDelta(e) if !e.item_id.is_empty() => {
            Some((e.item_id.clone(), TurnStepKind::Reasoning))
        }
        ResponseStreamEvent::ResponseOutputTextDelta(e) if !e.item_id.is_empty() => {
            Some((e.item_id.clone(), TurnStepKind::Text))
        }
        ResponseStreamEvent::ResponseFunctionCallArgumentsDelta(e) if !e.item_id.is_empty() => {
            Some((e.item_id.clone(), TurnStepKind::Toolcall))
        }
        _ => None,
    }
}

#[cfg(test)]
mod request_origin_tests {
    use super::*;

    /// A switch moves only the column: it advances the revision once, appends
    /// no log row, never becomes model input, and is not a request origin.
    #[tokio::test]
    async fn model_change_moves_only_the_column() {
        let manager = SessionManager::ephemeral_registry();
        let session_id = manager
            .open_session("", "default", None)
            .await
            .expect("session opens");
        manager
            .set_session_model_id(&session_id, Some("p/a".into()))
            .await
            .expect("initial model");
        let revision = manager
            .data()
            .revision_blocking(&session_id)
            .expect("revision");
        let rows_before = manager
            .data()
            .events_blocking(&session_id)
            .expect("events")
            .len();

        manager
            .set_session_model_id(&session_id, Some("p/b".into()))
            .await
            .expect("switch commits");

        assert_eq!(
            manager.session_model_id(&session_id).as_deref(),
            Some("p/b")
        );
        assert_eq!(
            manager
                .data()
                .revision_blocking(&session_id)
                .expect("revision"),
            revision + 1,
            "one user action must advance the session revision once"
        );
        let events = manager.data().events_blocking(&session_id).expect("events");
        assert_eq!(
            events.len(),
            rows_before,
            "a switch writes the column, not a log row"
        );

        let messages = crate::session::surface::derive_messages(&events).expect("derive");
        assert!(
            messages.is_empty(),
            "a switch must never reach the model: {messages:?}"
        );
        assert!(
            manager
                .request_origins(&session_id, 0, u64::MAX)
                .unwrap()
                .is_empty(),
            "a switch is not a request origin"
        );
    }

    #[tokio::test]
    async fn failed_model_change_rolls_back_the_column() {
        let manager = SessionManager::ephemeral_registry();
        let session_id = manager
            .open_session("", "default", None)
            .await
            .expect("session opens");
        manager
            .set_session_model_id(&session_id, Some("p/a".into()))
            .await
            .expect("initial model");
        let revision = manager
            .data()
            .revision_blocking(&session_id)
            .expect("revision");

        manager
            .data()
            .hooks()
            .inject(crate::session::FaultKind::BeforeCommit);
        let error = manager
            .set_session_model_id(&session_id, Some("p/b".into()))
            .await
            .expect_err("injected commit failure must fail the switch");
        assert!(error.to_string().contains("before commit"), "{error}");

        assert_eq!(
            manager.session_model_id(&session_id).as_deref(),
            Some("p/a"),
            "a switch that fails before commit must not move the column"
        );
        assert_eq!(
            manager
                .data()
                .revision_blocking(&session_id)
                .expect("revision"),
            revision,
            "a failed switch must not advance the revision"
        );
    }
}

fn apply_event_to_progress(progress: &mut TurnProgress, ev: &InternalEvent) -> bool {
    match ev {
        InternalEvent::TurnStarted {
            turn_id, step_max, ..
        } => {
            progress.turn_id = turn_id.clone();
            progress.phase = TurnPhase::Starting;
            progress.step = 1;
            progress.step_max = *step_max;
            progress.started_at_ms = chrono::Utc::now().timestamp_millis();
            progress.awaiting_permission = false;
            true
        }
        InternalEvent::PhaseChanged { phase, step } => {
            progress.phase = phase.clone();
            progress.step = *step;
            true
        }
        InternalEvent::StepStarted { step, step_max } => {
            progress.step = *step;
            progress.step_max = *step_max;
            true
        }
        InternalEvent::PermissionAwaiting { awaiting } => {
            progress.awaiting_permission = *awaiting;
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod child_session_tests {
    use super::*;
    use crate::config::TurnGuard;

    use std::sync::Arc;

    fn wp090_mgr(dir: &tempfile::TempDir) -> (Arc<TurnGuard>, Arc<SessionManager>) {
        let guard = Arc::new(TurnGuard::new());
        let mgr = Arc::new(SessionManager::new_for_test(
            Arc::clone(&guard),
            dir.path().join("sessions.db").to_str().unwrap().to_string(),
        ));
        (guard, mgr)
    }

    #[tokio::test]
    async fn bot_message_sources_round_trip_beside_the_user_item() {
        let dir = tempfile::tempdir().unwrap();
        let (_guard, mgr) = wp090_mgr(&dir);
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        let source = crate::types::MessageSource::bot("bot-1", "Sender");
        mgr.append_user_message(
            &sid,
            crate::types::UserInput::from_bot(
                "[from bot id=bot-1 name=Sender]\nhello",
                "bot-1",
                "Sender",
            ),
        )
        .await
        .unwrap();
        let events = mgr.entry_load_events_range(&sid, 0, 10).unwrap();
        let event = events
            .iter()
            .find(|event| event.event_type == crate::session::EventType::ItemUser)
            .expect("user row");
        assert_eq!(crate::types::message_sources(&event.data), vec![source]);
        // The model-facing payload is still an ordinary Item.
        assert!(crate::session::event::item_from_event(event).is_ok());
    }

    #[tokio::test]
    async fn cancel_during_starting_turn_cancels_on_start() {
        let dir = tempfile::tempdir().unwrap();
        let (_guard, mgr) = wp090_mgr(&dir);
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        mgr.reserve_turn(&sid, "t-start".into(), 5, "default", "/proj")
            .unwrap();
        assert_eq!(
            mgr.cancel_turn_sync(&sid, crate::types::StopOrigin::User),
            CancelOutcome::Starting
        );
        assert_eq!(
            mgr.cancel_turn(&sid, crate::types::StopOrigin::User).await,
            CancelOutcome::Starting
        );
        let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let token = CancellationToken::new();
        let handle = crate::runtime::TurnHandle {
            handle: None,
            rx,
            cancel: token.clone(),
            turn_id: "t-start".into(),
            step_max: 5,
        };
        mgr.start_turn(&sid, handle, "default", "/proj", Arc::clone(&mgr))
            .await
            .unwrap();
        assert!(
            token.is_cancelled(),
            "token cancelled the moment it installs"
        );
        assert_eq!(mgr.session_status(&sid), Some(SessionStatus::Stopping));
        assert_eq!(
            mgr.cancel_turn_sync(&sid, crate::types::StopOrigin::User),
            CancelOutcome::Running
        );
        assert!(mgr.finish_turn(&sid, "t-start").is_some());
        assert_eq!(
            mgr.cancel_turn_sync(&sid, crate::types::StopOrigin::User),
            CancelOutcome::Idle
        );
    }

    #[tokio::test]
    async fn cancel_turn_sync_reports_idle_when_nothing_running() {
        let dir = tempfile::tempdir().unwrap();
        let (_guard, mgr) = wp090_mgr(&dir);
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        assert_eq!(
            mgr.cancel_turn_sync(&sid, crate::types::StopOrigin::User),
            CancelOutcome::Idle
        );
        assert!(!CancelOutcome::Idle.cancelled());
        assert_eq!(
            mgr.cancel_turn_sync("missing", crate::types::StopOrigin::User),
            CancelOutcome::Idle
        );
        assert_eq!(mgr.session_status(&sid), Some(SessionStatus::Idle));
        assert!(CancelOutcome::Running.cancelled() && CancelOutcome::Starting.cancelled());
    }

    #[tokio::test]
    async fn cancel_leaves_pending_queue_intact() {
        let dir = tempfile::tempdir().unwrap();
        let (_guard, mgr) = wp090_mgr(&dir);
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        mgr.begin_turn(
            &sid,
            "t-run".into(),
            CancellationToken::new(),
            5,
            "default",
            "/proj",
        )
        .unwrap();
        mgr.enqueue_pending_message(&sid, "queued").unwrap();
        assert_eq!(
            mgr.cancel_turn_sync(&sid, crate::types::StopOrigin::User),
            CancelOutcome::Running
        );
        assert_eq!(mgr.pending_messages_snapshot(&sid).len(), 1);
        assert!(mgr.finish_turn(&sid, "t-run").is_some());
        assert_eq!(mgr.pending_messages_snapshot(&sid).len(), 1);
    }

    #[tokio::test]
    async fn turn_status_hook_fires_on_start_and_release() {
        let dir = tempfile::tempdir().unwrap();
        let (_guard, mgr) = wp090_mgr(&dir);
        let seen: Arc<std::sync::Mutex<Vec<(String, SessionStatus)>>> = Arc::default();
        let sink = Arc::clone(&seen);
        mgr.set_turn_status_hook(Arc::new(move |sid, status| {
            sink.lock().unwrap().push((sid.to_string(), status));
        }));
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        mgr.reserve_turn(&sid, "t-rel".into(), 5, "default", "/proj")
            .unwrap();
        assert!(mgr.release_turn_reservation(&sid, "t-rel"));
        mgr.reserve_turn(&sid, "t-go".into(), 5, "default", "/proj")
            .unwrap();
        let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = crate::runtime::TurnHandle {
            handle: None,
            rx,
            cancel: CancellationToken::new(),
            turn_id: "t-go".into(),
            step_max: 5,
        };
        mgr.start_turn(&sid, handle, "default", "/proj", Arc::clone(&mgr))
            .await
            .unwrap();
        assert!(mgr.finish_turn(&sid, "t-go").is_some());
        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                (sid.clone(), SessionStatus::Idle),
                (sid.clone(), SessionStatus::Running),
                (sid.clone(), SessionStatus::Idle),
            ]
        );
    }

    #[tokio::test]
    async fn begin_turn_rejects_second_while_running() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.db");
        let db_path = db.to_str().unwrap().to_string();
        let guard = Arc::new(TurnGuard::new());
        let mgr = Arc::new(SessionManager::new_for_test(Arc::clone(&guard), db_path));
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();

        mgr.begin_turn(
            &sid,
            "t1".into(),
            CancellationToken::new(),
            5,
            "default",
            "/proj",
        )
        .unwrap();
        assert!(mgr.is_turn_running_blocking(&sid));
        assert!(guard.is_turn_in_progress());

        let err = mgr
            .begin_turn(
                &sid,
                "t2".into(),
                CancellationToken::new(),
                5,
                "default",
                "/proj",
            )
            .unwrap_err();
        assert!(matches!(err, LitecodeError::AgentAlreadyRunning));
    }

    async fn append_turn_end(mgr: &SessionManager, sid: &str, turn: &str, reason: &str) {
        mgr.apply(
            sid,
            crate::session::store::SessionApply::Append(crate::session::EventDraft {
                time: 1,
                event_type: crate::session::EventType::TurnEnd,
                data: serde_json::json!({"turn": turn, "reason": reason, "final_text": "llm error: boom"}),
                surface_op: None,
                source_seqs: None,
                ignorable: false,
                state: crate::session::LogState::Final,
            }),
        )
        .await
        .unwrap();
    }

    /// WP-024 G3: error termination (reconnect exhausted / auto compact failed)
    /// persists turn/end before finish_turn, so TurnFinished carries a non-empty reason.
    #[tokio::test]
    async fn g3_turn_finished_reason_non_empty_on_error_termination() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("sessions.db").to_str().unwrap().to_string();
        let mgr = Arc::new(SessionManager::new_for_test(
            Arc::new(TurnGuard::new()),
            db_path,
        ));
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        mgr.begin_turn(
            &sid,
            "t1".into(),
            CancellationToken::new(),
            5,
            "default",
            "/proj",
        )
        .unwrap();
        let mut rx = mgr.subscribe_lifecycle();
        append_turn_end(&mgr, &sid, "t1", "error").await;
        assert!(mgr.finish_turn(&sid, "t1").is_some());
        let mut reason = None;
        while let Ok(ev) = rx.try_recv() {
            if let LifecycleEvent::TurnFinished {
                session_id,
                reason: r,
                ..
            } = ev
            {
                if session_id == sid {
                    reason = Some(r);
                }
            }
        }
        let reason = reason
            .expect("TurnFinished emitted")
            .expect("reason present");
        assert!(!reason.is_empty());
        assert_eq!(reason, "error");
    }

    /// WP-024 G4 (manager half): while a turn runs, a Compact operation is
    /// rejected with AgentAlreadyRunning; the wire mapping is asserted in
    /// client_protocol::connection::compact_error_tests.
    /// WP-024 G5: after error termination the session is Idle and a new turn
    /// starts (no stuck RunningTurn), and compact is admitted again.
    #[tokio::test]
    async fn g4_g5_compact_rejected_while_running_and_turn_restarts_after_error() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("sessions.db").to_str().unwrap().to_string();
        let guard = Arc::new(TurnGuard::new());
        let mgr = Arc::new(SessionManager::new_for_test(Arc::clone(&guard), db_path));
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        mgr.begin_turn(
            &sid,
            "t1".into(),
            CancellationToken::new(),
            5,
            "default",
            "/proj",
        )
        .unwrap();
        // Manual is independent of the turn axis: it may be claimed while a
        // turn is running.
        let compact = mgr
            .try_begin_compaction_episode(&sid, CompactionTrigger::Manual)
            .expect("manual episode admitted during a turn");
        drop(compact);
        append_turn_end(&mgr, &sid, "t1", "error").await;
        mgr.finish_turn(&sid, "t1").unwrap();
        assert!(!mgr.is_turn_running_blocking(&sid));
        assert!(!guard.is_turn_in_progress());
        {
            let _lease = mgr
                .try_begin_compaction_episode(&sid, CompactionTrigger::Manual)
                .expect("manual episode admitted after error termination");
        }
        mgr.begin_turn(
            &sid,
            "t2".into(),
            CancellationToken::new(),
            5,
            "default",
            "/proj",
        )
        .expect("new turn after error termination");
        assert!(mgr.is_turn_running_blocking(&sid));
    }

    /// WP-024 S1 repro: reopening a session whose active plan file is gone
    /// prunes it with SaveTaskState; in-memory revision must follow the DB,
    /// otherwise the next CAS write conflicts.
    #[tokio::test]
    async fn s1_reopen_prune_keeps_revision_in_sync() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("sessions.db").to_str().unwrap().to_string();
        let sid = {
            let mgr = SessionManager::new_for_test(Arc::new(TurnGuard::new()), db_path.clone());
            let sid = mgr.open_session("/proj", "default", None).await.unwrap();
            mgr.records
                .lock()
                .unwrap()
                .get_mut(&sid)
                .unwrap()
                .task_state
                .active_plan = Some(crate::session::task_state::PlanRef::new("gone"));
            mgr.save_task_state(&sid).await.unwrap();
            sid
        };
        let mgr = SessionManager::new_for_test(Arc::new(TurnGuard::new()), db_path);
        mgr.ensure_entry(&sid).await.unwrap();
        assert!(
            mgr.records.lock().unwrap()[&sid]
                .task_state
                .active_plan
                .is_none()
        );
        assert_eq!(
            mgr.expected_revision(&sid),
            mgr.data().revision_blocking(&sid).unwrap(),
            "in-memory revision must match DB after prune-on-open"
        );
        mgr.save_task_state(&sid)
            .await
            .expect("next CAS write must not conflict");
    }

    #[tokio::test]
    async fn finish_turn_clears_running_immediately_and_allows_rebegin() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.db");
        let db_path = db.to_str().unwrap().to_string();
        let guard = Arc::new(TurnGuard::new());
        let mgr = Arc::new(SessionManager::new_for_test(Arc::clone(&guard), db_path));
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();

        mgr.begin_turn(
            &sid,
            "t1".into(),
            CancellationToken::new(),
            5,
            "default",
            "/proj",
        )
        .unwrap();
        assert!(mgr.finish_turn(&sid, "t1").is_some());
        assert!(!mgr.is_turn_running_blocking(&sid));
        assert!(!guard.is_turn_in_progress());

        // Second finish is a no-op (no double TurnGuard end).
        assert!(mgr.finish_turn(&sid, "t1").is_none());

        mgr.begin_turn(
            &sid,
            "t2".into(),
            CancellationToken::new(),
            5,
            "default",
            "/proj",
        )
        .unwrap();
        assert!(mgr.is_turn_running_blocking(&sid));
        assert_eq!(
            mgr.get_cached_progress(&sid).map(|p| p.turn_id),
            Some("t2".into())
        );
    }

    fn pending_ask(
        session_id: &str,
        turn_id: &str,
        request_id: &str,
    ) -> crate::session::pending::PendingPermissionRecord {
        crate::session::pending::PendingPermissionRecord {
            session_id: session_id.into(),
            turn_id: turn_id.into(),
            request_id: request_id.into(),
            tool: "ask_user".into(),
            rule_id: "ask_user".into(),
            summary: "which one?".into(),
            kind: crate::permission::AskKind::AskUser,
            free_text: false,
            options: Vec::new(),
            multi_select: false,
            questions: Vec::new(),
            call_id: Some(format!("call-{request_id}")),
        }
    }

    #[tokio::test]
    async fn finish_turn_clears_its_pending_asks() {
        let dir = tempfile::tempdir().unwrap();
        let (_guard, mgr) = wp090_mgr(&dir);
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        mgr.begin_turn(
            &sid,
            "t-ask".into(),
            CancellationToken::new(),
            5,
            "default",
            "/proj",
        )
        .unwrap();

        assert!(
            mgr.upsert_pending_permission(pending_ask(&sid, "t-ask", "req-ask"))
                .await
        );
        assert_eq!(mgr.pending_permissions_snapshot(&sid).len(), 1);
        assert_eq!(
            mgr.data().pending_permissions_blocking(&sid).unwrap().len(),
            1
        );

        assert!(mgr.finish_turn(&sid, "t-ask").is_some());
        assert!(mgr.pending_permissions_snapshot(&sid).is_empty());
        // `finish_turn` persists the cleared sidecar asynchronously on the
        // runtime so it never blocks a Tokio worker; poll briefly until landed.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !mgr
            .data()
            .pending_permissions_blocking(&sid)
            .unwrap()
            .is_empty()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "turn end must clear the sidecar row"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn ask_for_a_dead_turn_is_not_registered() {
        let dir = tempfile::tempdir().unwrap();
        let (_guard, mgr) = wp090_mgr(&dir);
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();

        assert!(
            !mgr.upsert_pending_permission(pending_ask(&sid, "dead-turn", "req-dead"))
                .await
        );
        assert!(mgr.pending_permissions_snapshot(&sid).is_empty());
        assert!(
            mgr.data()
                .pending_permissions_blocking(&sid)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn dead_turn_grant_clears_the_stale_row() {
        let dir = tempfile::tempdir().unwrap();
        let (_guard, mgr) = wp090_mgr(&dir);
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        let stale = pending_ask(&sid, "dead-turn", "req-dead");
        mgr.records
            .lock()
            .unwrap()
            .get_mut(&sid)
            .unwrap()
            .pending_permissions
            .push(stale.clone());
        mgr.data()
            .save_pending_permissions(
                &sid,
                mgr.data().revision_blocking(&sid).unwrap(),
                vec![stale],
            )
            .await
            .unwrap();

        assert_eq!(
            mgr.clear_pending_permission_if_turn_dead("req-dead").await,
            Some(sid.clone())
        );
        assert!(mgr.pending_permissions_snapshot(&sid).is_empty());
        assert!(
            mgr.data()
                .pending_permissions_blocking(&sid)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn compact_lease_atomically_blocks_turn_and_revert() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.db");
        let mgr = Arc::new(SessionManager::new_for_test(
            Arc::new(TurnGuard::new()),
            db.to_str().unwrap().to_string(),
        ));
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();

        let compact = mgr
            .try_begin_compaction_episode(&sid, CompactionTrigger::Manual)
            .expect("reserve manual episode");
        assert!(mgr.is_session_busy_blocking(&sid));
        assert!(mgr.is_compacting_blocking(&sid));
        assert!(!mgr.is_turn_running_blocking(&sid));

        // Manual does not occupy the turn axis: a turn may start beside it.
        mgr.reserve_turn(&sid, "t1".into(), 5, "default", "/proj")
            .expect("manual must not block a turn");
        assert!(mgr.release_turn_reservation(&sid, "t1"));

        drop(compact);
        assert!(!mgr.is_session_busy_blocking(&sid));
        assert!(!mgr.is_compacting_blocking(&sid));
    }

    #[tokio::test]
    async fn revert_during_running_turn_waits_for_finish_and_holds_exclusive_lease() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.db");
        let mgr = Arc::new(SessionManager::new_for_test(
            Arc::new(TurnGuard::new()),
            db.to_str().unwrap().to_string(),
        ));
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        mgr.insert_detail_rows(
            &sid,
            &[
                crate::types::user_text("u0"),
                crate::types::user_text("u1"),
                crate::types::user_text("u2"),
            ],
        )
        .await
        .unwrap();
        let cancel = CancellationToken::new();
        mgr.begin_turn(
            &sid,
            "t-revert".into(),
            cancel.clone(),
            5,
            "default",
            "/proj",
        )
        .unwrap();

        let (acquired_tx, acquired_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let waiter = {
            let mgr = Arc::clone(&mgr);
            let sid = sid.clone();
            std::thread::spawn(move || {
                // `try_begin_revert` is async but waits on a real condition
                // variable, so it needs a thread of its own rather than the
                // test's runtime: parking here must not stop this task from
                // calling `finish_turn`.
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("revert waiter runtime");
                rt.block_on(async move {
                    let lease = mgr
                        .try_begin_revert(&sid)
                        .await
                        .expect("revert during turn must proceed")
                        .expect("revert must acquire a lease");
                    acquired_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    drop(lease);
                });
            })
        };

        tokio::time::timeout(Duration::from_secs(1), cancel.cancelled())
            .await
            .expect("revert must signal cancellation");
        assert_eq!(mgr.session_status(&sid), Some(SessionStatus::Stopping));
        assert!(
            acquired_rx.try_recv().is_err(),
            "revert must not acquire before the old turn finishes"
        );

        assert!(mgr.finish_turn(&sid, "t-revert").is_some());
        acquired_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("finish_turn must hand ownership to revert");
        assert!(mgr.is_session_busy_blocking(&sid));
        let sneak = mgr
            .reserve_turn(&sid, "sneak".into(), 5, "default", "/proj")
            .unwrap_err();
        assert!(matches!(sneak, LitecodeError::AgentAlreadyRunning));

        mgr.entry_revert_to_user_anchor(&sid, 1).await.unwrap();
        assert_eq!(mgr.data().transcript_blocking(&sid).unwrap().len(), 1);
        release_tx.send(()).unwrap();
        waiter.join().unwrap();
        assert!(!mgr.is_session_busy_blocking(&sid));
    }

    #[tokio::test]
    async fn turn_reservation_closes_pre_spawn_idle_window() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.db");
        let guard = Arc::new(TurnGuard::new());
        let mgr = Arc::new(SessionManager::new_for_test(
            Arc::clone(&guard),
            db.to_str().unwrap().to_string(),
        ));
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();

        mgr.reserve_turn(&sid, "reserved".into(), 5, "default", "/proj")
            .expect("reserve turn");
        assert!(mgr.is_turn_running_blocking(&sid));
        assert!(mgr.is_session_busy_blocking(&sid));
        assert!(guard.is_turn_in_progress());
        assert_eq!(
            mgr.get_cached_progress(&sid).map(|p| p.turn_id),
            Some("reserved".into())
        );
        // Manual may be claimed beside a reserved turn; it is a separate axis.
        let compact = mgr
            .try_begin_compaction_episode(&sid, CompactionTrigger::Manual)
            .expect("manual admitted beside a reserved turn");
        assert!(mgr.release_turn_reservation(&sid, "reserved"));
        drop(compact);
        assert!(!mgr.is_session_busy_blocking(&sid));
        assert!(!guard.is_turn_in_progress());
    }

    #[tokio::test]
    async fn start_turn_fanout_spawn_failure_rolls_back_running_and_turn_guard() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.db");
        let guard = Arc::new(TurnGuard::new());
        let mgr = Arc::new(SessionManager::new_for_test(
            Arc::clone(&guard),
            db.to_str().unwrap().to_string(),
        ));
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        let _ = mgr.attach(&sid);
        mgr.reserve_turn(&sid, "t-spawn-fail".into(), 5, "default", "/proj")
            .expect("reserve");
        assert!(guard.is_turn_in_progress());
        assert!(mgr.is_turn_running_blocking(&sid));

        mgr.inject_fanout_spawn_failure();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = crate::runtime::TurnHandle {
            handle: None,
            rx,
            cancel: CancellationToken::new(),
            turn_id: "t-spawn-fail".into(),
            step_max: 5,
        };
        let err = mgr
            .start_turn(&sid, handle, "default", "/proj", Arc::clone(&mgr))
            .await
            .expect_err("injected fanout spawn failure must surface");
        assert!(err.to_string().contains("fanout spawn failed"), "got {err}");
        drop(tx);

        assert!(
            !mgr.is_turn_running_blocking(&sid),
            "RunningTurn must roll back to Idle"
        );
        assert!(
            !guard.is_turn_in_progress(),
            "TurnGuard must end_turn on spawn failure"
        );
        // Session must accept a new reservation (not stuck AgentAlreadyRunning).
        mgr.reserve_turn(&sid, "t-after".into(), 5, "default", "/proj")
            .expect("re-reserve after spawn failure rollback");
        assert!(mgr.release_turn_reservation(&sid, "t-after"));
    }

    #[tokio::test]
    async fn delete_operation_is_blocked_by_active_descendant_turns() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.db");
        let mgr = Arc::new(SessionManager::new_for_test(
            Arc::new(TurnGuard::new()),
            db.to_str().unwrap().to_string(),
        ));
        let parent = mgr.open_session("/proj", "default", None).await.unwrap();
        let child = mgr
            .open_child_session("/proj", "reviewer", None, &parent, "call_gate")
            .await
            .unwrap();

        mgr.reserve_turn(&child, "t-child-start".into(), 5, "reviewer", "/proj")
            .expect("reserve child turn");
        assert!(
            matches!(
                mgr.try_begin_operation(&parent, SessionOperationKind::Delete),
                Err(LitecodeError::AgentAlreadyRunning)
            ),
            "starting descendant must fence parent delete"
        );
        assert!(mgr.release_turn_reservation(&child, "t-child-start"));

        let cancel = CancellationToken::new();
        mgr.begin_turn(&child, "t-child-run".into(), cancel, 5, "reviewer", "/proj")
            .expect("begin child turn");
        assert!(
            matches!(
                mgr.try_begin_operation(&parent, SessionOperationKind::Delete),
                Err(LitecodeError::AgentAlreadyRunning)
            ),
            "running descendant must fence parent delete"
        );
        assert!(mgr.finish_turn(&child, "t-child-run").is_some());

        let lease = mgr
            .try_begin_operation(&parent, SessionOperationKind::Delete)
            .expect("idle descendant must permit parent delete");
        drop(lease);
    }
}

#[cfg(test)]
mod usage_series_tests {
    use super::*;

    fn usage(prompt: u64, hit: u64, completion: u64) -> ProviderUsage {
        ProviderUsage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            cache_hit_tokens: hit,
            cache_miss_tokens: prompt - hit,
        }
    }

    async fn seeded() -> (SessionManager, String) {
        let manager = SessionManager::ephemeral_registry();
        let session_id = manager
            .open_session("", "default", None)
            .await
            .expect("session opens");
        for step in 0..5u64 {
            let header = manager
                .append_request_origin(
                    &session_id,
                    &serde_json::json!({
                        "schema": 1,
                        "step": step,
                        "provider_id": "test-provider",
                        "model": "test/model",
                    }),
                )
                .await
                .expect("header row");
            manager
                .record_provider_usage(&session_id, header, &usage(1_000 + step, 900, 10))
                .await
                .expect("bill");
        }
        (manager, session_id)
    }

    /// The tail is a window; totals and the request count are not. Same rows
    /// feed both, so a truncated chart can never be read as the whole session.
    #[tokio::test]
    async fn series_returns_tail_with_whole_session_totals() {
        let (manager, session_id) = seeded().await;

        let all = manager
            .provider_usage_series(&session_id, 10)
            .expect("series");
        assert_eq!(all.samples.len(), 5);
        assert_eq!(all.requests, 5);
        assert!(!all.truncated);
        assert_eq!(all.samples[0].prompt, 1_000);
        assert_eq!(all.samples[4].prompt, 1_004);
        assert_eq!(all.samples[4].hit, 900);
        assert_eq!(all.samples[4].miss, 104, "hit + miss is the prompt");
        // The chart total is the meter's, not a fresh sum over the bills.
        let meter = manager.data().meter_blocking(&session_id).expect("meter row");
        assert_eq!(all.totals.prompt_tokens, meter.cum_prompt_tokens);
        assert_eq!(all.totals.completion_tokens, meter.cum_completion_tokens);
        assert_eq!(all.totals.prompt_tokens, 5_010);
        assert_eq!(all.totals.completion_tokens, 50);
        assert_eq!(all.totals.cache_hit_tokens, 4_500);
        assert_eq!(all.totals.cache_miss_tokens, 510);

        let tail = manager.provider_usage_series(&session_id, 2).expect("tail");
        assert!(tail.truncated, "the window hides older bills");
        assert_eq!(tail.samples.len(), 2);
        assert_eq!(tail.requests, 5, "requests stay whole-session");
        assert_eq!(tail.totals.prompt_tokens, all.totals.prompt_tokens);
        assert_eq!(tail.samples[1].prompt, 1_004, "newest bill is last");
    }

    /// Workspace spend is the same rows without the session filter: two sessions,
    /// one day bucket, and totals that cover both.
    #[tokio::test]
    async fn workspace_usage_sums_every_session() {
        let manager = SessionManager::ephemeral_registry();
        let small = manager.open_session("", "default", None).await.unwrap();
        let large = manager.open_session("", "default", None).await.unwrap();
        assert_ne!(small, large);
        for (session_id, prompt, provider_id) in
            [(&small, 1_000u64, "alpha"), (&large, 3_000, "beta")]
        {
            let header = manager
                .append_request_origin(
                    session_id,
                    &serde_json::json!({
                        "schema": 1,
                        "provider_id": provider_id,
                        "model": "test/model",
                    }),
                )
                .await
                .expect("header row");
            manager
                .record_provider_usage(session_id, header, &usage(prompt, 900, 10))
                .await
                .expect("bill");
        }
        manager
            .insert_detail_rows(&small, &[crate::types::user_text("seed")])
            .await
            .unwrap();
        let rows = manager.data().working_set_blocking(&small).unwrap();
        let expected_from = rows.first().and_then(|row| row.log_seq).expect("seed row");
        manager
            .mutate(SessionMutation::Compact {
                session_id: small.clone(),
                operation_id: MutationId::new(),
                summary: "legacy summary".into(),
                token_estimate: 1,
                kept_from: None,
                at: None,
                expected_prior_checkpoint: None,
                expected_from,
                usage: Some(usage(500, 400, 20)),
                provider_id: None,
            })
            .await
            .expect("unknown compact bill");

        let workspace = manager.workspace_usage().expect("workspace usage");
        assert_eq!(workspace.requests, 3, "two requests plus one summary call");
        assert_eq!(workspace.totals.prompt_tokens, 4_500);
        assert_eq!(workspace.totals.completion_tokens, 40);
        assert_eq!(workspace.days.len(), 1, "all bills share today's bucket");
        assert_eq!(workspace.days[0].prompt, 4_500);
        assert_eq!(workspace.days[0].requests, 3);
        assert_eq!(workspace.session_count, 2, "both sessions paid a bill");
        // Same rows, second resolution: today's hours add up to the same money.
        assert_eq!(
            workspace.hours.iter().map(|hour| hour.prompt).sum::<u64>(),
            4_500
        );
        assert_eq!(
            workspace
                .hours
                .iter()
                .map(|hour| hour.requests)
                .sum::<u64>(),
            3
        );
        assert_eq!(workspace.today.len(), 10, "a YYYY-MM-DD anchor");
        assert_eq!(workspace.providers.len(), 3);
        assert_eq!(
            workspace
                .providers
                .iter()
                .map(|provider| provider.provider_id.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("beta"), Some("alpha"), None],
            "historical billed descending, with unknown last"
        );
        assert_eq!(
            workspace
                .providers
                .iter()
                .map(|provider| { provider.days.iter().map(|day| day.prompt).sum::<u64>() })
                .sum::<u64>(),
            workspace.totals.prompt_tokens,
            "provider buckets must reconcile with the workspace total"
        );
        assert_eq!(
            workspace
                .providers
                .iter()
                .flat_map(|provider| provider.days.iter())
                .map(|day| day.requests)
                .sum::<u64>(),
            workspace.requests
        );
    }

    /// The header body carries the model; a missing model must not fail the row.
    #[tokio::test]
    async fn series_labels_the_request_model_from_the_header_body() {
        let (manager, session_id) = seeded().await;
        let series = manager
            .provider_usage_series(&session_id, 10)
            .expect("series");
        assert_eq!(
            series.samples[0].model.as_deref(),
            Some("test/model"),
            "model comes off the request header body"
        );
    }
}

#[cfg(test)]
mod pending_message_tests {
    use super::*;
    use crate::config::TurnGuard;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    fn mgr() -> Arc<SessionManager> {
        Arc::new(SessionManager::new_for_test(
            Arc::new(TurnGuard::new()),
            String::new(),
        ))
    }

    #[tokio::test]
    async fn bot_queued_message_is_not_withdrawable_by_a_person() {
        let mgr = mgr();
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        let bot = mgr
            .enqueue_user_input(
                &sid,
                crate::types::UserInput {
                    text: "from the bot".to_string(),
                    images: Vec::new(),
                    sources: vec![crate::types::MessageSource::bot("b1", "Sender")],
                },
            )
            .unwrap();
        let mine = mgr.enqueue_pending_message(&sid, "mine").unwrap();

        assert!(!mgr.remove_pending_message(&sid, &bot.id));
        assert_eq!(mgr.pending_messages_snapshot(&sid).len(), 2);

        assert!(mgr.remove_pending_message(&sid, &mine.id));
        let left = mgr.pending_messages_snapshot(&sid);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, bot.id);
    }

    #[tokio::test]
    async fn enqueue_remove_and_claim_never_touch_the_log() {
        let mgr = mgr();
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        let revision_before = mgr.data().revision_blocking(&sid).unwrap();
        let events_before = mgr.data().events_blocking(&sid).unwrap().len();

        let first = mgr.enqueue_pending_message(&sid, "first").unwrap();
        mgr.enqueue_pending_message(&sid, "second").unwrap();
        assert_eq!(mgr.pending_messages_snapshot(&sid).len(), 2);
        assert!(mgr.has_pending_messages(&sid));

        assert!(mgr.remove_pending_message(&sid, &first.id));
        assert!(!mgr.remove_pending_message(&sid, &first.id));
        assert_eq!(mgr.pending_messages_snapshot(&sid).len(), 1);

        // Memory-only by contract: nothing here is a log write.
        assert_eq!(mgr.data().revision_blocking(&sid).unwrap(), revision_before);
        assert_eq!(
            mgr.data().events_blocking(&sid).unwrap().len(),
            events_before
        );
    }

    #[tokio::test]
    async fn claim_only_for_the_running_turn_and_restore_prepends() {
        let mgr = mgr();
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        mgr.enqueue_pending_message(&sid, "a").unwrap();
        mgr.enqueue_pending_message(&sid, "b").unwrap();

        // Idle and wrong-turn-id claims are refused without touching the queue.
        assert!(mgr.claim_pending_messages_for_turn(&sid, "t1").is_none());
        let cancel = CancellationToken::new();
        mgr.begin_turn(&sid, "t1".into(), cancel.clone(), 5, "default", "/proj")
            .unwrap();
        assert!(mgr.claim_pending_messages_for_turn(&sid, "t2").is_none());
        assert_eq!(mgr.pending_messages_snapshot(&sid).len(), 2);

        let claimed = mgr.claim_pending_messages_for_turn(&sid, "t1").unwrap();
        assert_eq!(claimed.len(), 2);
        assert!(!mgr.has_pending_messages(&sid));
        assert!(
            mgr.claim_pending_messages_for_turn(&sid, "t1")
                .unwrap()
                .is_empty()
        );

        // A message queued after the claim survives a restore and lands after
        // the claimed block.
        mgr.enqueue_pending_message(&sid, "c").unwrap();
        mgr.restore_pending_messages(&sid, claimed);
        let restored: Vec<String> = mgr
            .pending_messages_snapshot(&sid)
            .into_iter()
            .map(|message| message.text)
            .collect();
        assert_eq!(restored, vec!["a", "b", "c"]);

        // Cancel marks the turn stopping: it may no longer claim the queue.
        assert!(
            mgr.cancel_turn_sync(&sid, crate::types::StopOrigin::User)
                .cancelled()
        );
        assert!(mgr.claim_pending_messages_for_turn(&sid, "t1").is_none());
        assert_eq!(mgr.pending_messages_snapshot(&sid).len(), 3);
    }

    #[tokio::test]
    async fn a_reverted_log_drops_the_queue_it_made_meaningless() {
        let mgr = mgr();
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        mgr.insert_detail_rows(
            &sid,
            &[crate::types::user_text("u0"), crate::types::user_text("u1")],
        )
        .await
        .unwrap();
        mgr.enqueue_pending_message(&sid, "discarded").unwrap();

        // Only the revert that owns the session may drop the queue: another
        // exclusive operation blocks it and a foreign caller is refused.
        let compact = mgr
            .try_begin_operation(&sid, SessionOperationKind::Revert)
            .expect("exclusive revert lease");
        let busy = match mgr.try_begin_revert(&sid).await {
            Ok(_) => panic!("compact must block the revert"),
            Err(error) => error,
        };
        assert!(matches!(busy, LitecodeError::AgentAlreadyRunning));
        assert!(!mgr.discard_pending_messages_for_revert(&sid, "not-the-owner"));
        assert_eq!(mgr.pending_messages_snapshot(&sid).len(), 1);
        drop(compact);

        // A revert that does own the session clears it, and the end-of-turn
        // flush then has nothing left to deliver.
        let lease = mgr
            .try_begin_revert(&sid)
            .await
            .expect("revert after compact releases the lease")
            .expect("revert acquires a lease");
        assert!(mgr.discard_pending_messages_for_revert(&sid, lease.operation_id()));
        assert!(!mgr.has_pending_messages(&sid));
        assert_eq!(mgr.pending_messages_snapshot(&sid).len(), 0);
        // Idempotent, and still owned.
        assert!(mgr.discard_pending_messages_for_revert(&sid, lease.operation_id()));
        drop(lease);

        // The cleared queue is not re-created: an idle claim finds nothing.
        assert_eq!(mgr.claim_pending_if_idle(&sid).map(|c| c.len()), Some(0));
        assert!(
            mgr.reserve_turn_and_claim_pending(&sid, "t1".into(), 5, "default", "/proj")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_failed_revert_keeps_the_queue() {
        let mgr = mgr();
        let sid = mgr.open_session("/proj", "default", None).await.unwrap();
        mgr.insert_detail_rows(&sid, &[crate::types::user_text("u0")])
            .await
            .unwrap();
        mgr.enqueue_pending_message(&sid, "still mine").unwrap();

        let lease = mgr
            .try_begin_revert(&sid)
            .await
            .expect("revert acquires a lease")
            .expect("lease");
        // A bad anchor truncates nothing, and the controller only clears on the
        // success branch — so the queue must survive the attempt.
        assert!(mgr.entry_revert_to_user_anchor(&sid, 99).await.is_err());
        assert!(mgr.has_pending_messages(&sid));
        drop(lease);
        assert_eq!(mgr.pending_messages_snapshot(&sid).len(), 1);
    }
}

#[cfg(test)]
mod compaction_state_tests {
    use super::*;

    #[test]
    fn compaction_state_has_one_id_and_a_monotonic_revision() {
        let manager = Arc::new(SessionManager::ephemeral_registry());
        let sid = manager.open_session_sync("", "default", None).unwrap();
        assert_eq!(
            manager.compaction_state_blocking(&sid),
            CompactionStateSnapshot::default()
        );

        let mut lease = manager
            .try_begin_compaction_episode(&sid, CompactionTrigger::Auto)
            .expect("claim");
        let id = lease.id().to_string();
        lease.set_at(41);
        let state = manager.compaction_state_blocking(&sid);
        assert!(state.revision >= 1);
        let active = state.active.expect("started state must be visible");
        assert_eq!(active.id, id);
        assert_eq!(active.trigger, CompactionTrigger::Auto);
        assert_eq!(active.at, Some(41));

        assert!(
            manager
                .try_begin_compaction_episode(&sid, CompactionTrigger::Manual)
                .is_err(),
            "the one episode is exclusive"
        );

        lease.finish(EpisodeOutcome::Succeeded {
            commit: CompactionCommitKind::Checkpoint { seq: 1 },
        });
        let state = manager.compaction_state_blocking(&sid);
        assert!(state.active.is_none());
        assert!(state.revision > 1);
    }

    #[test]
    fn unknown_session_reads_idle() {
        let manager = SessionManager::ephemeral_registry();
        assert_eq!(
            manager.compaction_state_blocking("missing"),
            CompactionStateSnapshot::default()
        );
    }
}

#[cfg(test)]
mod memory_tests {
    use super::*;
    use crate::session::memory::MemoryUpsertRequest;

    #[tokio::test]
    async fn update_memory_does_not_overwrite_a_concurrent_write() {
        let manager = SessionManager::ephemeral_registry();
        let sid = manager.open_session("", "default", None).await.unwrap();
        let injected = std::cell::Cell::new(false);
        let request = |text: &str| MemoryUpsertRequest {
            id: None,
            text: text.into(),
        };

        let (memory, _) = manager
            .update_memory(&sid, |memory| {
                if !injected.replace(true) {
                    // Commit a different writer's snapshot after the outer
                    // read. The outer save must conflict, not overwrite it.
                    // The visitor is a sync `FnMut`, so the competing commit
                    // cannot be awaited here: it runs on its own thread with its
                    // own runtime, which keeps the writer's blocking send off the
                    // Tokio worker this test is running on.
                    std::thread::scope(|scope| {
                        scope
                            .spawn(|| {
                                let rt = tokio::runtime::Builder::new_current_thread()
                                    .enable_all()
                                    .build()
                                    .expect("competing writer runtime");
                                rt.block_on(async {
                                    let other_revision =
                                        manager.data().revision(&sid).await.unwrap();
                                    let mut other_memory =
                                        manager.data().memory(&sid).await.unwrap();
                                    let _ = other_memory.apply_upsert(&[request("other")], 2);
                                    manager
                                        .data()
                                        .mutate(SessionMutation::SaveMemory {
                                            session_id: sid.clone(),
                                            expected_revision: other_revision,
                                            operation_id: MutationId::new(),
                                            memory: other_memory,
                                        })
                                        .await
                                        .expect("concurrent writer commits");
                                });
                            })
                            .join()
                            .expect("competing writer thread");
                    });
                }
                Ok(memory.apply_upsert(&[request("outer")], 1))
            })
            .await
            .unwrap();

        assert!(memory.entry("m1").is_some());
        assert!(memory.entry("m2").is_some());
        let loaded = manager.load_memory(&sid).unwrap();
        assert!(loaded.entries.iter().any(|entry| entry.text == "other"));
        assert!(loaded.entries.iter().any(|entry| entry.text == "outer"));
    }

    #[tokio::test]
    async fn update_memory_publishes_the_full_list_on_the_session_bus() {
        let manager = SessionManager::ephemeral_registry();
        let sid = manager.open_session("", "default", None).await.unwrap();
        let mut events = manager.subscribe(&sid).unwrap();

        manager
            .update_memory(&sid, |memory| {
                Ok(memory.apply_upsert(
                    &[MemoryUpsertRequest {
                        id: None,
                        text: "use pnpm".into(),
                    }],
                    1,
                ))
            })
            .await
            .unwrap();

        let envelope = events.try_recv().expect("memory event");
        match envelope.event {
            InternalEvent::MemoryUpdated { entries } => {
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].id, "m1");
                assert_eq!(entries[0].text, "use pnpm");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn memory_round_trips_and_updates() {
        let manager = SessionManager::ephemeral_registry();
        let sid = manager.open_session("", "default", None).await.unwrap();
        assert!(manager.load_memory(&sid).unwrap().entries.is_empty());

        let (_, result) = manager
            .update_memory(&sid, |memory| {
                Ok(memory.apply_upsert(
                    &[MemoryUpsertRequest {
                        id: None,
                        text: "use pnpm".into(),
                    }],
                    1,
                ))
            })
            .await
            .unwrap();
        assert_eq!(result.added, ["m1"]);

        let loaded = manager.load_memory(&sid).unwrap();
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].text, "use pnpm");

        let (_, result) = manager
            .update_memory(&sid, |memory| Ok(memory.apply_delete(&["m1".into()])))
            .await
            .unwrap();
        assert_eq!(result.deleted, ["m1"]);
        assert!(manager.load_memory(&sid).unwrap().entries.is_empty());
    }
}

#[cfg(test)]
mod compaction_episode_tests {
    use super::*;
    use crate::runtime::observer::{CompactionPhase, CompactionTrigger};

    #[test]
    fn claim_is_exclusive_and_terminal_is_observable() {
        let manager = Arc::new(SessionManager::ephemeral_registry());
        let session_id = manager.open_session_sync("", "default", None).unwrap();
        let mut lease = manager
            .try_begin_compaction_episode(&session_id, CompactionTrigger::Manual)
            .expect("first claim");
        let id = lease.id().to_string();
        assert!(
            manager
                .try_begin_compaction_episode(&session_id, CompactionTrigger::Auto)
                .is_err(),
            "a second episode must be refused, never joined"
        );
        lease.set_phase(CompactionPhase::Summarizing);
        lease.set_at(7);
        let active = manager.active_compaction(&session_id).expect("active");
        assert_eq!(active.id, id);
        assert_eq!(active.phase, CompactionPhase::Summarizing);
        assert_eq!(active.at, Some(7));

        lease.finish(EpisodeOutcome::Succeeded {
            commit: CompactionCommitKind::Checkpoint { seq: 9 },
        });
        assert!(manager.active_compaction(&session_id).is_none());
        assert!(matches!(
            manager.last_episode_outcome(&session_id, &id),
            Some(EpisodeOutcome::Succeeded {
                commit: CompactionCommitKind::Checkpoint { seq: 9 }
            })
        ));
        assert!(manager.wait_compaction_blocking(&session_id, &id).is_some());
    }

    #[test]
    fn dropping_an_unfinished_lease_records_cancellation() {
        let manager = Arc::new(SessionManager::ephemeral_registry());
        let session_id = manager.open_session_sync("", "default", None).unwrap();
        let lease = manager
            .try_begin_compaction_episode(&session_id, CompactionTrigger::Auto)
            .expect("claim");
        let id = lease.id().to_string();
        drop(lease);
        assert!(matches!(
            manager.last_episode_outcome(&session_id, &id),
            Some(EpisodeOutcome::Cancelled {
                reason: CompactionCancelReason::OwnerDropped
            })
        ));
        assert!(manager.active_compaction(&session_id).is_none());
    }

    #[test]
    fn dropping_unfinished_lease_publishes_one_cancelled_terminal() {
        let manager = Arc::new(SessionManager::ephemeral_registry());
        let session_id = manager.open_session_sync("", "default", None).unwrap();
        let mut events = manager.subscribe(&session_id).expect("subscribe");
        let lease = manager
            .try_begin_compaction_episode(&session_id, CompactionTrigger::Auto)
            .expect("claim");
        drop(lease);

        let mut cancelled = 0;
        while let Ok(envelope) = events.try_recv() {
            if let InternalEvent::CompactionLifecycle {
                stage: CompactionStage::Cancelled,
                ..
            } = envelope.event
            {
                cancelled += 1;
            }
        }
        assert_eq!(
            cancelled, 1,
            "owner drop must publish one terminal, not leave the client active"
        );
    }

    #[test]
    fn a_committed_but_undelivered_lease_drops_as_unverified() {
        let manager = Arc::new(SessionManager::ephemeral_registry());
        let session_id = manager.open_session_sync("", "default", None).unwrap();
        let mut lease = manager
            .try_begin_compaction_episode(&session_id, CompactionTrigger::Auto)
            .expect("claim");
        let id = lease.id().to_string();
        lease.mark_committed(CompactionCommitKind::Checkpoint { seq: 2 });
        drop(lease);
        assert!(matches!(
            manager.last_episode_outcome(&session_id, &id),
            Some(EpisodeOutcome::Failed {
                action: CompactionFailureAction::Continue,
                ..
            })
        ));
    }

    #[test]
    fn a_delivered_commit_survives_owner_drop() {
        let manager = Arc::new(SessionManager::ephemeral_registry());
        let session_id = manager.open_session_sync("", "default", None).unwrap();
        let mut lease = manager
            .try_begin_compaction_episode(&session_id, CompactionTrigger::Auto)
            .expect("claim");
        let id = lease.id().to_string();
        lease.mark_committed(CompactionCommitKind::Checkpoint { seq: 2 });
        lease.mark_delivered();
        drop(lease);
        assert!(matches!(
            manager.last_episode_outcome(&session_id, &id),
            Some(EpisodeOutcome::Succeeded {
                commit: CompactionCommitKind::Checkpoint { seq: 2 }
            })
        ));
    }

    #[test]
    fn cancel_and_wait_blocks_until_the_worker_terminal() {
        let manager = Arc::new(SessionManager::ephemeral_registry());
        let session_id = manager.open_session_sync("", "default", None).unwrap();
        let mut lease = manager
            .try_begin_compaction_episode(&session_id, CompactionTrigger::Auto)
            .expect("claim");
        let cancel = lease.cancel_token();
        let id = lease.id().to_string();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let waiter = {
            let manager = Arc::clone(&manager);
            let session_id = session_id.clone();
            std::thread::spawn(move || {
                started_tx.send(()).expect("waiter started");
                manager.cancel_compaction_and_wait_blocking(&session_id)
            })
        };
        started_rx.recv().expect("waiter running");
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(cancel.is_cancelled(), "cancel must reach the worker token");
        lease.finish(EpisodeOutcome::Cancelled {
            reason: CompactionCancelReason::Revert,
        });
        let outcome = waiter.join().expect("waiter");
        assert!(
            matches!(
                outcome,
                Some(EpisodeOutcome::Cancelled {
                    reason: CompactionCancelReason::Revert
                })
            ),
            "waiter must observe the terminal by id, got {outcome:?}"
        );
        assert!(manager.last_episode_outcome(&session_id, &id).is_some());
    }

    #[test]
    fn exclusive_revert_blocks_claim_until_released() {
        let manager = Arc::new(SessionManager::ephemeral_registry());
        let session_id = manager.open_session_sync("", "default", None).unwrap();
        let lease = manager
            .try_begin_operation(&session_id, SessionOperationKind::Revert)
            .expect("revert lease");
        assert!(
            manager
                .try_begin_compaction_episode(&session_id, CompactionTrigger::Manual)
                .is_err(),
            "revert owns the surface until it releases"
        );
        drop(lease);
        assert!(
            manager
                .try_begin_compaction_episode(&session_id, CompactionTrigger::Manual)
                .is_ok()
        );
    }
}

#[cfg(test)]
mod stream_checkpoint_retry_tests {
    use super::*;
    use crate::authority::responses::{
        AssistantRole, MessageItem, OutputMessage, OutputMessageContent, OutputStatus,
        OutputTextContent,
    };
    use crate::config::TurnGuard;
    use crate::session::data::StreamItemUpdate;
    use crate::types::Item;

    fn streaming_item(text: &str) -> Item {
        Item::Message(MessageItem::Output(OutputMessage {
            id: "asst_retry".into(),
            role: AssistantRole::Assistant,
            content: vec![OutputMessageContent::OutputText(OutputTextContent {
                text: text.into(),
                annotations: vec![],
                logprobs: None,
            })],
            status: OutputStatus::InProgress,
            phase: None,
        }))
    }

    /// A compaction checkpoint may commit while the main turn's stream batch
    /// is already queued against the previous revision. That is a legitimate
    /// physical-write race, not a reason to fail the turn: the batch must
    /// re-read the revision and retry, while the writer still rejects rows that
    /// have actually settled.
    #[tokio::test]
    async fn stream_batch_retries_a_concurrent_revision_commit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("sessions.db");
        let db_path = db_path.to_string_lossy().into_owned();
        let manager = Arc::new(SessionManager::new_for_test(
            Arc::new(TurnGuard::new()),
            db_path.clone(),
        ));
        let session_id = manager
            .open_session("/p", "default", None)
            .await
            .expect("open session");
        let seq = manager
            .begin_stream_item(&session_id, &streaming_item("start"), "turn-retry")
            .await
            .expect("begin stream row");
        let revision_before = manager
            .data()
            .revision_blocking(&session_id)
            .expect("revision");

        let hooks = manager.data().hooks();
        hooks.pause();
        let worker_manager = Arc::clone(&manager);
        let worker_session_id = session_id.clone();
        let update = std::thread::spawn(move || {
            // The write is async but the test needs it on its own thread so the
            // pause/park hooks below can be observed from this one.
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("stream update runtime");
            rt.block_on(worker_manager.update_stream_items(
                &worker_session_id,
                vec![StreamItemUpdate {
                    seq,
                    item: streaming_item("after"),
                }],
            ))
        });

        // The writer has dequeued the request, so the manager has already read
        // `revision_before`. Advance the durable revision exactly like a
        // compaction commit would, then let the writer execute.
        hooks.wait_until_parked();
        {
            let conn = rusqlite::Connection::open(&db_path).expect("second connection");
            conn.busy_timeout(std::time::Duration::from_secs(5))
                .expect("busy timeout");
            let updated = conn
                .execute(
                    "UPDATE sessions SET revision = revision + 1 WHERE id = ?1",
                    rusqlite::params![session_id],
                )
                .expect("advance revision");
            assert_eq!(updated, 1, "the competing commit must advance one session");
        }
        hooks.resume();

        let result = update.join().expect("stream update thread");
        assert!(
            result.is_ok(),
            "a concurrent compaction revision must be retried, not surfaced: {result:?}"
        );
        assert_eq!(
            manager
                .data()
                .revision_blocking(&session_id)
                .expect("revision after retry"),
            revision_before + 2,
            "one competing commit plus one successful batch must both be durable"
        );
        let body: String = rusqlite::Connection::open(&db_path)
            .expect("read connection")
            .query_row(
                "SELECT body FROM transcript_items WHERE session_id = ?1 AND seq = ?2",
                rusqlite::params![session_id, seq as i64],
                |row| row.get(0),
            )
            .expect("stream body");
        assert!(
            body.contains("after"),
            "the retried batch must persist the newest streamed content: {body}"
        );
    }
}

#[cfg(test)]
mod cum_usage_tests {
    use super::*;

    fn usage(prompt: u64) -> ProviderUsage {
        ProviderUsage {
            prompt_tokens: prompt,
            completion_tokens: 1,
            cache_hit_tokens: 0,
            cache_miss_tokens: prompt,
        }
    }

    fn meter(manager: &SessionManager, session_id: &str) -> SessionContextMeter {
        manager
            .data()
            .meter_blocking(session_id)
            .expect("meter row")
    }

    /// A bill advances the session totals exactly once, and a bill whose turn
    /// never finished (the old under-count) still counts.
    #[tokio::test]
    async fn a_bill_advances_the_totals_once_and_survives_an_unfinished_turn() {
        let manager = SessionManager::ephemeral_registry();
        let session_id = manager
            .open_session("", "default", None)
            .await
            .expect("session opens");
        let header = manager
            .append_request_origin(&session_id, &serde_json::json!({ "schema": 1 }))
            .await
            .expect("header");

        manager
            .record_provider_usage(&session_id, header, &usage(100))
            .await
            .expect("bill");
        assert_eq!(meter(&manager, &session_id).cum_prompt_tokens, 100);

        // A retry of the same write must not count the bill twice.
        manager
            .record_provider_usage(&session_id, header, &usage(100))
            .await
            .expect("retry is a no-op");
        assert_eq!(
            meter(&manager, &session_id).cum_prompt_tokens,
            100,
            "the stored bill may advance the totals only once"
        );

        // Interruption: a second bill lands and the turn never writes turn/end.
        let header = manager
            .append_request_origin(&session_id, &serde_json::json!({ "schema": 1 }))
            .await
            .expect("header");
        manager
            .record_provider_usage(&session_id, header, &usage(50))
            .await
            .expect("bill");
        assert_eq!(
            meter(&manager, &session_id).cum_prompt_tokens,
            150,
            "a bill outside a finished turn is still a bill"
        );
    }

    /// Turn end writes the last request's figures and nothing else: the totals
    /// already include every bill of the turn, so adding the turn's sum here
    /// would count a multi-step turn twice.
    #[tokio::test]
    async fn turn_end_does_not_touch_the_totals() {
        let manager = SessionManager::ephemeral_registry();
        let session_id = manager
            .open_session("", "default", None)
            .await
            .expect("session opens");
        for prompt in [100u64, 200] {
            let header = manager
                .append_request_origin(&session_id, &serde_json::json!({ "schema": 1 }))
                .await
                .expect("header");
            manager
                .record_provider_usage(&session_id, header, &usage(prompt))
                .await
                .expect("bill");
        }
        assert_eq!(meter(&manager, &session_id).cum_prompt_tokens, 300);

        manager
            .save_context_meter(
                &session_id,
                &SessionContextMeter {
                    prompt_tokens: 200,
                    completion_tokens: 1,
                    ..SessionContextMeter::default()
                },
            )
            .await
            .expect("turn end meter");
        let m = meter(&manager, &session_id);
        assert_eq!(
            m.prompt_tokens, 200,
            "the last request wins the last-turn row"
        );
        assert_eq!(
            m.cum_prompt_tokens, 300,
            "turn end must not add the turn's requests again"
        );
    }

    /// The summarizer call is a provider request like any other; its bill rides
    /// the checkpoint row and belongs to the totals.
    #[test]
    fn a_compaction_bill_lands_in_the_totals() {
        use crate::session::data::command::{MutationId, SessionMutation};

        let manager = SessionManager::ephemeral_registry();
        let session_id = manager
            .open_session_sync("", "default", None)
            .expect("session opens");
        manager
            .data()
            .insert_items(&session_id, &[crate::types::user_text("seed")])
            .expect("seed row");
        let expected_from = manager
            .data()
            .working_set_blocking(&session_id)
            .expect("working set")
            .first()
            .and_then(|row| row.log_seq)
            .expect("seed seq");

        manager
            .mutate_blocking(SessionMutation::Compact {
                session_id: session_id.clone(),
                operation_id: MutationId::new(),
                summary: "summary".into(),
                token_estimate: 1,
                kept_from: None,
                at: None,
                expected_prior_checkpoint: None,
                expected_from,
                usage: Some(usage(70)),
                provider_id: Some("p".into()),
            })
            .expect("compaction bill");

        assert_eq!(
            meter(&manager, &session_id).cum_prompt_tokens,
            70,
            "the summarizer call is billed into the same totals"
        );
    }
}

/// I2: a session whose sticky `agent_id` is gone falls back, but a session
/// pointing at an existing non-primary agent is still refused.
#[cfg(test)]
mod primary_agent_fallback_tests {
    use super::*;
    use crate::config::{ConfigManager, WorkspaceState};
    use std::sync::Arc;

    fn resolved_with_seeded_agents(dir: &tempfile::TempDir) -> ResolvedConfig {
        let db = dir.path().join("litecode.db");
        let global = ConfigManager::load_global_from(&db).expect("seed");
        ConfigManager::resolve_without_catalog(global, WorkspaceState::new(dir.path().join("ws")))
    }

    fn manager() -> Arc<SessionManager> {
        Arc::new(SessionManager::new_for_test(
            Arc::new(crate::config::TurnGuard::new()),
            String::new(),
        ))
    }

    #[test]
    fn missing_session_agent_falls_back_to_the_default_primary() {
        let dir = tempfile::tempdir().expect("dir");
        let resolved = resolved_with_seeded_agents(&dir);
        assert!(
            !resolved.agents().contains_key("legacy_custom"),
            "a custom agent must not resolve"
        );

        let manager = manager();
        let session = manager
            .open_session_sync("/proj", "legacy_custom", None)
            .expect("session");
        assert_eq!(
            manager
                .resolve_primary_agent(&session, "default", &resolved)
                .expect("fallback"),
            "default"
        );

        // A seat that still exists wins over the literal "default".
        assert_eq!(
            manager
                .resolve_primary_agent(&session, "plan", &resolved)
                .expect("fallback to default_primary"),
            "plan"
        );

        // An unknown default_primary collapses to "default" too.
        assert_eq!(
            manager
                .resolve_primary_agent(&session, "also_gone", &resolved)
                .expect("fallback to default"),
            "default"
        );
    }

    #[test]
    fn existing_subagent_is_still_rejected_as_primary() {
        let dir = tempfile::tempdir().expect("dir");
        let resolved = resolved_with_seeded_agents(&dir);
        let manager = manager();
        let session = manager
            .open_session_sync("/proj", "explore", None)
            .expect("session");

        let err = manager
            .resolve_primary_agent(&session, "default", &resolved)
            .expect_err("explore is not a primary agent");
        assert!(err.to_string().contains("not a primary agent"), "got: {err}");
    }
}
