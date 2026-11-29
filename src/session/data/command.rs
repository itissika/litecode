//! Typed SessionData commands. Closed enums: adding a variant without a
//! writer/reader arm is a compile error.

use serde::{Deserialize, Serialize};

use crate::session::data::sqlite::session::{
    ProviderUsageSeries, SessionApply, SessionContextMeter,
};
use crate::session::event::Seq;
use crate::session::memory::SessionMemory;
use crate::session::task_state::TaskReminders;
use crate::session::working::WorkingRow;
use crate::types::Item;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MutationId(pub String);

impl MutationId {
    pub fn new() -> Self {
        Self(ulid::Ulid::new().to_string())
    }
}

impl Default for MutationId {
    fn default() -> Self {
        Self::new()
    }
}

impl From<&str> for MutationId {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRevision(pub u64);

/// Session-list preview patch written with a mutation (`last_message` / `last_assistant`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListPreview {
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant: Option<String>,
}

/// One `session/list` SQL row (roots and children).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionListRow {
    pub id: String,
    pub project: String,
    pub updated_at: i64,
    pub preview: String,
    pub assistant_preview: String,
    pub agent_id: String,
    pub model_id: Option<String>,
    pub parent_session_id: Option<String>,
    pub parent_call_id: Option<String>,
    pub responsibility: String,
    /// User title override; `None` means "use `preview`".
    pub title: Option<String>,
    /// Folder placement; `None` means ungrouped.
    pub folder_id: Option<String>,
    /// Unix timestamp (ms) when moved to the workspace trash; `None` when active.
    pub trashed_at: Option<i64>,
}

impl SessionListRow {
    /// List visibility that needs no transcript lookup: a child session, a
    /// user-claimed row (title / folder), something to render (preview text),
    /// or a live turn.
    ///
    /// Control-only rows (`turn/start`, reminders) have none of these;
    /// [`Self::is_listed`] adds the one durable check that can still prove the
    /// user talked to the session.
    pub fn is_listed_by_projection(&self, running: bool, busy: bool) -> bool {
        self.parent_session_id.is_some()
            || running
            || busy
            || self.title.is_some()
            || self.folder_id.is_some()
            || !self.preview.trim().is_empty()
            || !self.assistant_preview.trim().is_empty()
    }

    /// The full `session/list` visibility rule. `has_conversation` is the
    /// user/assistant row check; callers resolve it lazily so the common
    /// (visible) row never pays for a transcript query.
    pub fn is_listed(&self, running: bool, busy: bool, has_conversation: bool) -> bool {
        self.is_listed_by_projection(running, busy) || has_conversation
    }
}

/// One folder row for the session sidebar. Display-only and workspace-local.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFolderRow {
    pub id: String,
    pub name: String,
    pub sort_order: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommitReceipt {
    pub session_id: String,
    pub operation_id: String,
    pub revision: u64,
    pub outcome: CommitKind,
    /// Live session-list preview when this mutation updated `last_message`.
    /// Not part of operation identity; omitted from durable receipt JSON when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<(String, i64)>,
    /// Live session-list assistant preview when this mutation updated `last_assistant`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_preview: Option<(String, i64)>,
    /// After `CommitTurnDelta`, the writer projection window (same skip rules
    /// as reader fold). Never durable; ignored by receipt JSON.
    #[serde(skip)]
    pub working_set: Option<Vec<WorkingRow>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommitKind {
    Created,
    Appended {
        seq: Seq,
    },
    Sealed {
        seqs: Vec<Seq>,
    },
    Truncated {
        from_seq: i64,
    },
    Compacted {
        seq: Seq,
    },
    MetaUpdated,
    Deleted,
    Idempotent,
}

/// One row rewrite in a batch of in-flight stream checkpoints.
#[derive(Debug, Clone)]
pub struct StreamItemUpdate {
    pub seq: Seq,
    pub item: Item,
}

/// Hard upper bound for one stream-checkpoint batch.
///
/// The projection chunks at this size; the writer rejects anything larger so
/// a caller cannot turn one flush into an unbounded transaction.
pub const MAX_STREAM_BATCH_ROWS: usize = 8;

#[derive(Debug)]
pub enum SessionMutation {
    Create {
        operation_id: MutationId,
        project: String,
        agent_id: String,
        model_id: Option<String>,
        parent_session_id: Option<String>,
        parent_call_id: Option<String>,
        responsibility: String,
    },
    Apply {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        op: SessionApply,
    },
    InsertDetails {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        items: Vec<Item>,
        turn_id: String,
    },
    PersistItem {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        item: Item,
    },
    /// Open the log row for a streaming provider item and return its `seq`.
    ///
    /// This is the **only** way a row enters the log un-settled. The row's
    /// lifecycle state comes from this command, never from the item payload: a
    /// provider's optional `status` field is content, not storage state, and a
    /// dialect that omits it must not be mistaken for "already settled".
    BeginStreamItem {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        item: Item,
        turn_id: String,
    },
    /// Replace the payload of a row opened by [`Self::BeginStreamItem`].
    ///
    /// Refused once the row is settled: a final row is immutable, so late
    /// content has to be a new row or nothing at all.
    UpdateStreamItem {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        seq: Seq,
        item: Item,
    },
    /// Replace several in-flight rows in one atomic write.
    ///
    /// Every row must still be in flight; a settled row rejects the whole
    /// batch. Rows must be unique and strictly ordered by `seq`. This is a
    /// physical checkpoint batch, not a retryable operation: it leaves no
    /// `session_operations` receipt and advances revision once.
    UpdateStreamItems {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        rows: Vec<StreamItemUpdate>,
    },
    /// Settle a row opened by [`Self::BeginStreamItem`] with its **authoritative**
    /// payload — the terminal response's copy of the item, which is the only
    /// version the provider will accept back on replay.
    SealStreamItem {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        seq: Seq,
        item: Item,
    },
    AppendReminder {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        reminder: crate::reminder::Reminder,
    },
    AppendPlanExecute {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        item: Item,
    },
    SealInProgress {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
    },
    CommitTurnDelta {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        rows: Vec<WorkingRow>,
        expected_max_seq: i64,
        turn_id: String,
        /// UI-only structured `run_code` result data, keyed by `call_id`.
        /// Persisted beside the matching `item/tool_result` row; never an Item.
        result_data: Vec<crate::types::ToolResultData>,
    },
    Compact {
        session_id: String,
        operation_id: MutationId,
        /// Raw, role-free checkpoint summary. Never a projected model Item.
        summary: String,
        token_estimate: i64,
        kept_from: Option<Seq>,
        /// Trigger-time tail seq, persisted as the checkpoint's display anchor.
        /// Display only; the shadow range stays `kept_from`.
        at: Option<Seq>,
        /// Leading checkpoint the plan saw. A different one means another
        /// compaction already rewrote the prefix, so this plan must not commit.
        expected_prior_checkpoint: Option<Seq>,
        /// First surface node the plan summarised. `kept_from` alone is not
        /// enough: an empty-keep plan and a first-row replacement both need the
        /// same identity check.
        expected_from: Seq,
        /// Bill for the summarizer request that produced `summary`. Stored on the
        /// checkpoint row itself, so the call is never silently free.
        usage: Option<crate::session::store::ProviderUsage>,
        /// Provider that paid the summarizer request. `None` for synthetic
        /// checkpoints and callers that predate provider attribution.
        provider_id: Option<String>,
    },
    SaveTaskState {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        state: TaskReminders,
    },
    /// Receipt-only side state, like `SaveTaskState`: bounded memory entries
    /// never produce transcript rows.
    SaveMemory {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        memory: SessionMemory,
    },
    SaveContextMeter {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        meter: SessionContextMeter,
    },
    /// Fill `provider_usage` on one `request/header` row. Does not bump revision.
    RecordProviderUsage {
        session_id: String,
        operation_id: MutationId,
        seq: Seq,
        usage_json: String,
    },
    /// Replace the durable pending-permissions list for a session (WP-186).
    SavePendingPermissions {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        pending: Vec<crate::session::pending::PendingPermissionRecord>,
    },
    SetAgent {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        agent_id: String,
    },
    SetModel {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        model_id: Option<String>,
    },
    SetThinkingTier {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        tier: crate::platform_knobs::ThinkingTier,
    },
    SetContextMode {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
        mode: crate::platform_knobs::ContextMode,
    },
    Delete {
        session_id: String,
        expected_revision: u64,
        operation_id: MutationId,
    },
    /// Display-only title override. `None` means "use the auto preview".
    /// Revision-neutral: it must not bump `sessions.revision` or `updated_at`.
    SetTitle {
        session_id: String,
        operation_id: MutationId,
        title: Option<String>,
    },
    /// Display-only folder placement. `None` means ungrouped.
    /// Revision-neutral, like `SetTitle`.
    SetFolder {
        session_id: String,
        operation_id: MutationId,
        folder_id: Option<String>,
    },
    /// Soft-trash or restore a root session and its entire descendant tree.
    /// Revision-neutral, like `SetTitle` and `SetFolder`.
    SetTrashedTree {
        session_id: String,
        operation_id: MutationId,
        trashed_at: Option<i64>,
    },
    CreateFolder {
        id: String,
        name: String,
        operation_id: MutationId,
    },
    RenameFolder {
        id: String,
        name: String,
        operation_id: MutationId,
    },
    DeleteFolder {
        id: String,
        operation_id: MutationId,
    },
    /// Rewrite sidebar folder order. Unknown ids are ignored; folders not
    /// listed keep their relative order at the end.
    ReorderFolders {
        ids: Vec<String>,
        operation_id: MutationId,
    },
}

impl SessionMutation {
    pub fn operation_id(&self) -> &str {
        match self {
            Self::Create { operation_id, .. }
            | Self::Apply { operation_id, .. }
            | Self::InsertDetails { operation_id, .. }
            | Self::PersistItem { operation_id, .. }
            | Self::BeginStreamItem { operation_id, .. }
            | Self::UpdateStreamItem { operation_id, .. }
            | Self::UpdateStreamItems { operation_id, .. }
            | Self::SealStreamItem { operation_id, .. }
            | Self::AppendReminder { operation_id, .. }
            | Self::AppendPlanExecute { operation_id, .. }
            | Self::SealInProgress { operation_id, .. }
            | Self::CommitTurnDelta { operation_id, .. }
            | Self::Compact { operation_id, .. }
            | Self::SaveTaskState { operation_id, .. }
            | Self::SaveMemory { operation_id, .. }
            | Self::SaveContextMeter { operation_id, .. }
            | Self::RecordProviderUsage { operation_id, .. }
            | Self::SavePendingPermissions { operation_id, .. }
            | Self::SetAgent { operation_id, .. }
            | Self::SetModel { operation_id, .. }
            | Self::SetThinkingTier { operation_id, .. }
            | Self::SetContextMode { operation_id, .. }
            | Self::Delete { operation_id, .. }
            | Self::SetTitle { operation_id, .. }
            | Self::SetFolder { operation_id, .. }
            | Self::SetTrashedTree { operation_id, .. }
            | Self::CreateFolder { operation_id, .. }
            | Self::RenameFolder { operation_id, .. }
            | Self::DeleteFolder { operation_id, .. }
            | Self::ReorderFolders { operation_id, .. } => &operation_id.0,
        }
    }

    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::Create { .. }
            | Self::CreateFolder { .. }
            | Self::RenameFolder { .. }
            | Self::DeleteFolder { .. }
            | Self::ReorderFolders { .. } => None,
            Self::Apply { session_id, .. }
            | Self::InsertDetails { session_id, .. }
            | Self::PersistItem { session_id, .. }
            | Self::BeginStreamItem { session_id, .. }
            | Self::UpdateStreamItem { session_id, .. }
            | Self::UpdateStreamItems { session_id, .. }
            | Self::SealStreamItem { session_id, .. }
            | Self::AppendReminder { session_id, .. }
            | Self::AppendPlanExecute { session_id, .. }
            | Self::SealInProgress { session_id, .. }
            | Self::CommitTurnDelta { session_id, .. }
            | Self::Compact { session_id, .. }
            | Self::SaveTaskState { session_id, .. }
            | Self::SaveMemory { session_id, .. }
            | Self::SaveContextMeter { session_id, .. }
            | Self::RecordProviderUsage { session_id, .. }
            | Self::SavePendingPermissions { session_id, .. }
            | Self::SetAgent { session_id, .. }
            | Self::SetModel { session_id, .. }
            | Self::SetThinkingTier { session_id, .. }
            | Self::SetContextMode { session_id, .. }
            | Self::Delete { session_id, .. }
            | Self::SetTitle { session_id, .. }
            | Self::SetFolder { session_id, .. }
            | Self::SetTrashedTree { session_id, .. } => Some(session_id),
        }
    }

    pub fn expected_revision(&self) -> Option<u64> {
        match self {
            Self::Create { .. }
            | Self::RecordProviderUsage { .. }
            | Self::Compact { .. }
            | Self::SetTitle { .. }
            | Self::SetFolder { .. }
            | Self::SetTrashedTree { .. }
            | Self::CreateFolder { .. }
            | Self::RenameFolder { .. }
            | Self::DeleteFolder { .. }
            | Self::ReorderFolders { .. } => None,
            Self::Apply {
                expected_revision, ..
            }
            | Self::InsertDetails {
                expected_revision, ..
            }
            | Self::PersistItem {
                expected_revision, ..
            }
            | Self::BeginStreamItem {
                expected_revision, ..
            }
            | Self::UpdateStreamItem {
                expected_revision, ..
            }
            | Self::UpdateStreamItems {
                expected_revision, ..
            }
            | Self::SealStreamItem {
                expected_revision, ..
            }
            | Self::AppendReminder {
                expected_revision, ..
            }
            | Self::AppendPlanExecute {
                expected_revision, ..
            }
            | Self::SealInProgress {
                expected_revision, ..
            }
            | Self::CommitTurnDelta {
                expected_revision, ..
            }
            | Self::SaveTaskState {
                expected_revision, ..
            }
            | Self::SaveMemory {
                expected_revision, ..
            }
            | Self::SaveContextMeter {
                expected_revision, ..
            }
            | Self::SavePendingPermissions {
                expected_revision, ..
            }
            | Self::SetAgent {
                expected_revision, ..
            }
            | Self::SetModel {
                expected_revision, ..
            }
            | Self::SetThinkingTier {
                expected_revision, ..
            }
            | Self::SetContextMode {
                expected_revision, ..
            }
            | Self::Delete {
                expected_revision, ..
            } => Some(*expected_revision),
        }
    }
}

#[derive(Debug, Clone)]
pub enum SessionRead {
    Meta {
        session_id: String,
    },
    /// WP-186 durable pending user-gate asks.
    PendingPermissions {
        session_id: String,
    },
    Transcript {
        session_id: String,
    },
    WorkingSet {
        session_id: String,
    },
    /// Rows plus the seqs still in flight, for compaction's sealed-prefix gate.
    WorkingSetState {
        session_id: String,
    },
    Events {
        session_id: String,
    },
    EventsRange {
        session_id: String,
        from: i64,
        to: i64,
    },
    SeqCursor {
        session_id: String,
    },
    TruncateEpoch {
        session_id: String,
    },
    ContextMeter {
        session_id: String,
    },
    /// Session-scoped working memory document.
    Memory {
        session_id: String,
    },
    ListSessions,
    ListFolders,
    ListSessionIds,
    TrashedSessionIds,
    TrashedRootIds,
    ListSessionsForGc,
    /// Sessions whose `updated_at` is at or after `since_ms` (activity report).
    ListSessionActivity {
        since_ms: i64,
    },
    ListChildIds {
        parent_session_id: String,
    },
    /// Every durable descendant of a session, resolved in one recursive query.
    /// The caller merges in-memory children separately.
    DescendantIds {
        session_id: String,
    },
    ListOrphanChildSessions,
    ChildForCall {
        parent_session_id: String,
        parent_call_id: String,
    },
    ChildBindings {
        parent_session_id: String,
    },
    /// WP-091 R7: tombstones `(parent_call_id, child_session_id)` of children
    /// deleted while this parent survived.
    DeletedChildBindings {
        parent_session_id: String,
    },
    SubagentDepth {
        session_id: String,
    },
    ResolveRef {
        refer: String,
    },
    SurfaceSeqs {
        session_id: String,
    },
    UserDetailCount {
        session_id: String,
    },
    /// Whether the session has any `item/user` or `item/assistant` row.
    /// Control rows (`turn/start`, reminders) do not count.
    HasConversationRows {
        session_id: String,
    },
    /// Snapshot stem (`seq + 1`) when `seq` is an `item/user` row.
    UserAnchorStem {
        session_id: String,
        seq: i64,
    },
    /// `item/user` seqs around an anchor. `anchor_seq: None` means the latest user row.
    UserAnchors {
        session_id: String,
        anchor_seq: Option<i64>,
        before: i64,
        after: i64,
    },
    CheckpointSeq {
        session_id: String,
    },
    Revision {
        session_id: String,
    },
    SearchableRows {
        session_id: Option<String>,
    },
    /// `(session_id, seq)` of every final searchable row. The cheap half of a
    /// reconciliation: integers only, no bodies.
    SearchableKeys {
        session_id: Option<String>,
    },
    /// `request/header` rows that can attribute one working-set window: every
    /// header in `[from_seq, through_seq]` plus the newest header before
    /// `from_seq`. The body is the request's origin record — the only durable
    /// answer to "which service minted the items in this turn/step". Outside
    /// that range a header cannot be any window item's newest predecessor.
    RequestOrigins {
        session_id: String,
        from_seq: i64,
        through_seq: i64,
    },
    /// The newest recorded bill on a `request/header` row. Occupancy only needs
    /// this one: a bill is a point measurement of the prompt, not a sum.
    LatestProviderBill {
        session_id: String,
    },
    /// The newest `turn/end` row, and nothing else. Reading the whole log to
    /// find it made every `session/list` row cost a full transcript load.
    LatestTurnEnd {
        session_id: String,
    },
    /// The newest `request/header` body that carries a `context_envelope`. A
    /// cold snapshot needs the last assembled request shape, not the history.
    LatestRequestEnvelope {
        session_id: String,
    },
    /// Whether the session has any stored bill. A presence probe: an all-zero
    /// usage is still a real bill, so `cum_* != 0` is not a substitute.
    HasProviderBills {
        session_id: String,
    },
    /// Last `limit` bills for the usage chart, plus whole-session totals.
    ProviderUsageSeries {
        session_id: String,
        limit: i64,
    },
    /// Authoritative workspace spend: per natural day, per session, plus totals.
    /// No session filter — this is the one read that spans the whole workspace.
    WorkspaceUsage,
    /// Diff/Restore baseline for the reminder engine, folded from the live spine.
    SpineReminderView {
        session_id: String,
    },
    /// Bodies for exactly these rows, so an incremental refresh decodes only what
    /// is new instead of the whole corpus.
    SearchableRowsFor {
        keys: Vec<(String, i64)>,
    },
    DirtySessionsSince {
        last_change_id: i64,
    },
    LatestChangeId,
}

/// One session whose searchable keys changed after a watermark.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirtySession {
    pub change_id: i64,
    pub session_id: String,
}

/// One page of persisted user-message anchors (`item/user` seqs only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserAnchorWindow {
    /// Ascending seqs: up to `before` strictly older, the anchor when it is a user row, then up to `after` newer.
    pub seqs: Vec<i64>,
    /// Set when the split point itself is an `item/user` row.
    pub anchor: Option<i64>,
    pub has_more_before: bool,
    pub has_more_after: bool,
}

#[derive(Debug, Clone)]
pub struct WorkingSetState {
    pub rows: Vec<WorkingRow>,
    pub in_progress: std::collections::HashSet<crate::session::event::Seq>,
}

#[derive(Debug, Clone)]
pub enum ReadValue {
    Meta(crate::session::model::SessionMeta),
    Transcript(crate::types::Transcript),
    WorkingSet(Vec<WorkingRow>),
    WorkingSetState(WorkingSetState),
    Events(Vec<crate::session::event::SessionEvent>),
    SeqCursor {
        last_seq: i64,
        next_seq: u64,
    },
    TruncateEpoch(u64),
    Meter(SessionContextMeter),
    Memory(crate::session::memory::SessionMemory),
    List(Vec<SessionListRow>),
    Folders(Vec<SessionFolderRow>),
    Ids(Vec<String>),
    GcList(Vec<(String, i64)>),
    /// `(id, parent_session_id, updated_at, agent_id, last_message)` activity rows.
    SessionActivity(Vec<(String, Option<String>, i64, String, String)>),
    OptionalId(Option<String>),
    ChildBindings(Vec<(String, String)>),
    Depth(u32),
    Seqs(Vec<i64>),
    UserAnchors(UserAnchorWindow),
    Count(i64),
    Revision(u64),
    Searchable(Vec<crate::session::transcript_file::SearchableRow>),
    SearchableKeys(Vec<(String, i64)>),
    /// `request/header` rows as `(seq, body)` — the durable origin record of
    /// each LLM request, used to decide whether a replayed item identity still
    /// belongs to the endpoint being called.
    RequestOrigins(Vec<(i64, serde_json::Value)>),
    /// `(seq, usage)` of the newest billed `request/header`, or `None`.
    ProviderBill(Option<(i64, crate::session::store::ProviderUsage)>),
    /// The newest `turn/end` event, without loading the rest of the log.
    LatestTurnEnd(Option<crate::session::event::SessionEvent>),
    /// The newest `request/header` body carrying a `context_envelope`.
    RequestEnvelope(Option<serde_json::Value>),
    ProviderUsageSeries(ProviderUsageSeries),
    WorkspaceUsage(crate::session::store::WorkspaceUsage),
    SpineReminders(crate::reminder::SpineReminderView),
    DirtySessions(Vec<DirtySession>),
    /// WP-186 durable pending user-gate asks.
    PendingPermissions(Vec<crate::session::pending::PendingPermissionRecord>),
    Empty,
}

#[cfg(test)]
mod list_visibility_tests {
    use super::SessionListRow;

    fn row() -> SessionListRow {
        SessionListRow {
            id: "s".into(),
            project: "/p".into(),
            updated_at: 0,
            preview: String::new(),
            assistant_preview: String::new(),
            agent_id: "default".into(),
            model_id: None,
            parent_session_id: None,
            parent_call_id: None,
            responsibility: String::new(),
            title: None,
            folder_id: None,
            trashed_at: None,
        }
    }

    #[test]
    fn control_only_root_is_not_listed() {
        assert!(!row().is_listed_by_projection(false, false));
        assert!(!row().is_listed(false, false, false));
    }

    #[test]
    fn conversation_row_lists_a_textless_session() {
        assert!(!row().is_listed_by_projection(false, false));
        assert!(row().is_listed(false, false, true));
    }

    #[test]
    fn preview_or_assistant_preview_lists_without_a_query() {
        let mut user = row();
        user.preview = "hello".into();
        assert!(user.is_listed_by_projection(false, false));

        let mut assistant = row();
        assistant.assistant_preview = "done".into();
        assert!(assistant.is_listed_by_projection(false, false));

        let mut blank = row();
        blank.preview = "   ".into();
        assert!(!blank.is_listed_by_projection(false, false));
    }

    #[test]
    fn title_or_folder_lists_an_empty_session() {
        let mut titled = row();
        titled.title = Some("Planning".into());
        assert!(titled.is_listed_by_projection(false, false));

        let mut foldered = row();
        foldered.folder_id = Some("f".into());
        assert!(foldered.is_listed_by_projection(false, false));
    }

    #[test]
    fn live_turn_lists_an_empty_session() {
        assert!(row().is_listed_by_projection(true, false));
        assert!(row().is_listed_by_projection(false, true));
    }

    #[test]
    fn child_sessions_always_list() {
        let mut child = row();
        child.parent_session_id = Some("parent".into());
        assert!(child.is_listed_by_projection(false, false));
        assert!(child.is_listed(false, false, false));
    }
}
