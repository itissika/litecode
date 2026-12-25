//! Session persistence owner: one writer actor, read-only executor, blob store.

pub mod blob;
pub mod command;
#[cfg(test)]
mod final_immutability_tests;
mod metrics;
pub(crate) mod sqlite;
mod writer;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::session::workspace_lock::WorkspaceWriteLease;
use crate::types::{LitecodeError, Result};

pub use blob::{
    BLOB_PREFIX, DEFAULT_SPILL_THRESHOLD, blob_dir, gc_unreferenced, put_bytes, put_text,
    read_bytes,
};
pub use command::{
    CommitKind, CommitReceipt, DirtySession, MAX_STREAM_BATCH_ROWS, MutationId, ReadValue,
    SessionFolderRow, SessionListPreview, SessionListRow, SessionMutation, SessionRead,
    SessionRevision, StreamItemUpdate,
};
pub use metrics::{WriterMetricsSnapshot, WriterState};
pub use sqlite::read_pool::SessionReadPool;
pub use writer::{FaultKind, MAX_GROUP_COMMIT, WRITER_QUEUE_CAPACITY, WriteOptions};
use writer::{WriterHandle, WriterHooks};

/// Read/write owner of `sessions.db` for one workspace.
pub struct SessionData {
    path: PathBuf,
    data_root: PathBuf,
    writer: WriterHandle,
    reader: SessionReadPool,
}

/// Read-only face. Cannot be upgraded to a writer.
#[derive(Clone)]
pub struct SessionDataReader {
    reader: SessionReadPool,
    data_root: PathBuf,
}

/// Boundary data for an isolated read-only worker.
#[derive(Clone)]
pub struct SessionDataReaderConfig {
    path: PathBuf,
}

/// `(turn_id, reason, cancelled_by)` from one durable `turn/end` row.
///
/// One projection so a blocking and an async caller can never disagree about
/// how a turn/end row decodes. `cancelled_by` is absent on logs written before
/// WP-098, which reads as `None`.
#[allow(clippy::type_complexity)]
fn latest_turn_end_fields(
    event: Option<crate::session::event::SessionEvent>,
) -> Option<(String, String, Option<crate::types::StopOrigin>)> {
    let event = event?;
    if event.event_type != crate::session::event::EventType::TurnEnd {
        return None;
    }
    let turn_id = event.data.get("turn").and_then(|value| value.as_str())?;
    let reason = event
        .data
        .get("reason")
        .and_then(|value| value.as_str())
        .unwrap_or("unknown");
    let cancelled_by = event
        .data
        .get("cancelled_by")
        .and_then(|value| value.as_str())
        .and_then(crate::types::StopOrigin::parse);
    Some((turn_id.to_string(), reason.to_string(), cancelled_by))
}

impl SessionData {
    pub fn open(_lease: &WorkspaceWriteLease, db_path: &Path) -> Result<Arc<Self>> {
        Self::open_inner(db_path)
    }

    pub fn open_ephemeral() -> Result<Arc<Self>> {
        let (writer, path) = WriterHandle::spawn_ephemeral()?;
        Ok(Arc::new(Self {
            path: path.clone(),
            data_root: std::env::temp_dir().join("litecode"),
            reader: SessionReadPool::new(path),
            writer,
        }))
    }

    fn open_inner(db_path: &Path) -> Result<Arc<Self>> {
        let data_root = db_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let writer = WriterHandle::spawn(db_path, data_root.clone())?;
        Ok(Arc::new(Self {
            path: db_path.to_path_buf(),
            data_root,
            reader: SessionReadPool::new(db_path.to_path_buf()),
            writer,
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    pub fn reader(&self) -> SessionDataReader {
        SessionDataReader {
            reader: self.reader.clone(),
            data_root: self.data_root.clone(),
        }
    }

    pub fn hooks(&self) -> Arc<WriterHooks> {
        Arc::clone(&self.writer.hooks)
    }

    pub async fn mutate(&self, mutation: SessionMutation) -> Result<CommitReceipt> {
        self.writer.submit(mutation).await
    }

    /// Opt-in queue/reply deadline. The default mutate path has none.
    ///
    /// A timeout before execution skips the command; a timeout after a
    /// transaction has begun cannot undo it. Retry with the same operation id
    /// to recover a possible commit.
    pub async fn mutate_with(
        &self,
        mutation: SessionMutation,
        options: WriteOptions,
    ) -> Result<CommitReceipt> {
        self.writer.submit_with(mutation, options).await
    }

    pub fn mutate_blocking(&self, mutation: SessionMutation) -> Result<CommitReceipt> {
        self.writer.submit_blocking(mutation)
    }

    /// Blocking opt-in deadline. A timeout may still have committed; retry the
    /// same operation id to recover the receipt.
    pub fn mutate_blocking_with(
        &self,
        mutation: SessionMutation,
        options: WriteOptions,
    ) -> Result<CommitReceipt> {
        self.writer.submit_blocking_with(mutation, options)
    }

    pub fn try_mutate(
        &self,
        mutation: SessionMutation,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<CommitReceipt>>> {
        self.writer.try_submit_nowait(mutation)
    }

    /// Non-blocking enqueue with an optional queue deadline. The caller owns
    /// the receiver wait; the deadline only controls enqueue and pre-transaction
    /// execution. A caller-side timeout can still race with a committed write.
    pub fn try_mutate_with(
        &self,
        mutation: SessionMutation,
        options: WriteOptions,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<CommitReceipt>>> {
        self.writer.try_submit_with(mutation, options)
    }

    /// Lifecycle snapshot: Starting / Ready / Draining / Closed.
    pub fn writer_state(&self) -> WriterState {
        self.writer.state()
    }

    /// In-process queue and commit counters. Percentiles cover the most recent
    /// bounded sample window, not the lifetime of the process.
    pub fn writer_metrics(&self) -> WriterMetricsSnapshot {
        self.writer.metrics()
    }

    pub async fn read(&self, query: SessionRead) -> Result<ReadValue> {
        self.reader.execute(query).await
    }

    pub fn read_blocking(&self, query: SessionRead) -> Result<ReadValue> {
        self.reader.execute_blocking(query)
    }

    /// Async typed reads. These run on the blocking pool, so an async caller
    /// (`resume_session`, `session/list`) never parks a Tokio worker on SQLite.
    pub async fn meta(&self, session_id: &str) -> Result<crate::session::model::SessionMeta> {
        match self
            .read(SessionRead::Meta {
                session_id: session_id.to_string(),
            })
            .await?
        {
            ReadValue::Meta(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected meta".into())),
        }
    }

    pub async fn revision(&self, session_id: &str) -> Result<u64> {
        match self
            .read(SessionRead::Revision {
                session_id: session_id.to_string(),
            })
            .await?
        {
            ReadValue::Revision(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected revision read".into(),
            )),
        }
    }

    pub async fn list_sessions(&self) -> Result<Vec<crate::session::data::command::SessionListRow>> {
        match self.read(SessionRead::ListSessions).await? {
            ReadValue::List(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected list".into())),
        }
    }

    pub async fn list_folders(&self) -> Result<Vec<SessionFolderRow>> {
        match self.read(SessionRead::ListFolders).await? {
            ReadValue::Folders(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected folders".into())),
        }
    }

    pub async fn has_conversation_rows(&self, session_id: &str) -> Result<bool> {
        match self
            .read(SessionRead::HasConversationRows {
                session_id: session_id.to_string(),
            })
            .await?
        {
            ReadValue::Count(count) => Ok(count > 0),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected conversation-row count".into(),
            )),
        }
    }

    pub fn revision_blocking(&self, session_id: &str) -> Result<u64> {
        match self.read_blocking(SessionRead::Revision {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Revision(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected revision read".into(),
            )),
        }
    }

    pub fn working_set_blocking(
        &self,
        session_id: &str,
    ) -> Result<Vec<crate::session::working::WorkingRow>> {
        match self.read_blocking(SessionRead::WorkingSet {
            session_id: session_id.to_string(),
        })? {
            ReadValue::WorkingSet(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected working set".into(),
            )),
        }
    }

    pub fn working_set_state_blocking(
        &self,
        session_id: &str,
    ) -> Result<crate::session::data::command::WorkingSetState> {
        match self.read_blocking(SessionRead::WorkingSetState {
            session_id: session_id.to_string(),
        })? {
            ReadValue::WorkingSetState(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected working-set state".into(),
            )),
        }
    }

    pub fn events_blocking(
        &self,
        session_id: &str,
    ) -> Result<Vec<crate::session::event::SessionEvent>> {
        match self.read_blocking(SessionRead::Events {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Events(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected events".into())),
        }
    }

    pub fn events_range_blocking(
        &self,
        session_id: &str,
        from: i64,
        to: i64,
    ) -> Result<Vec<crate::session::event::SessionEvent>> {
        match self.read_blocking(SessionRead::EventsRange {
            session_id: session_id.to_string(),
            from,
            to,
        })? {
            ReadValue::Events(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected events".into())),
        }
    }

    pub fn seq_cursor_blocking(&self, session_id: &str) -> Result<(i64, u64)> {
        match self.read_blocking(SessionRead::SeqCursor {
            session_id: session_id.to_string(),
        })? {
            ReadValue::SeqCursor { last_seq, next_seq } => Ok((last_seq, next_seq)),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected seq cursor".into(),
            )),
        }
    }

    /// How many times this session's tail has been truncated (revert). A fold
    /// built against a different value must be rebuilt.
    pub fn truncate_epoch_blocking(&self, session_id: &str) -> Result<u64> {
        match self.read_blocking(SessionRead::TruncateEpoch {
            session_id: session_id.to_string(),
        })? {
            ReadValue::TruncateEpoch(epoch) => Ok(epoch),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected truncate epoch".into(),
            )),
        }
    }

    /// WP-186: load durable pending permissions for a session.
    pub fn pending_permissions_blocking(
        &self,
        session_id: &str,
    ) -> Result<Vec<crate::session::pending::PendingPermissionRecord>> {
        match self.read_blocking(SessionRead::PendingPermissions {
            session_id: session_id.to_string(),
        })? {
            ReadValue::PendingPermissions(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected read value for pending_permissions".into(),
            )),
        }
    }

    /// Async twin of [`Self::save_pending_permissions_blocking`].
    pub async fn save_pending_permissions(
        &self,
        session_id: &str,
        expected_revision: u64,
        pending: Vec<crate::session::pending::PendingPermissionRecord>,
    ) -> Result<CommitReceipt> {
        self.mutate(SessionMutation::SavePendingPermissions {
            session_id: session_id.to_string(),
            expected_revision,
            operation_id: MutationId::new(),
            pending,
        })
        .await
    }

    /// WP-186: replace durable pending permissions (full list write).
    pub fn save_pending_permissions_blocking(
        &self,
        session_id: &str,
        expected_revision: u64,
        pending: Vec<crate::session::pending::PendingPermissionRecord>,
    ) -> Result<CommitReceipt> {
        self.mutate_blocking(SessionMutation::SavePendingPermissions {
            session_id: session_id.to_string(),
            expected_revision,
            operation_id: MutationId::new(),
            pending,
        })
    }

    /// Async twin of [`Self::memory_blocking`].
    pub async fn memory(&self, session_id: &str) -> Result<crate::session::memory::SessionMemory> {
        match self
            .read(SessionRead::Memory {
                session_id: session_id.to_string(),
            })
            .await?
        {
            ReadValue::Memory(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected memory".into())),
        }
    }

    pub fn meta_blocking(&self, session_id: &str) -> Result<crate::session::model::SessionMeta> {
        match self.read_blocking(SessionRead::Meta {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Meta(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected meta".into())),
        }
    }

    pub fn memory_blocking(
        &self,
        session_id: &str,
    ) -> Result<crate::session::memory::SessionMemory> {
        match self.read_blocking(SessionRead::Memory {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Memory(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected memory".into())),
        }
    }

    pub fn meter_blocking(
        &self,
        session_id: &str,
    ) -> Result<crate::session::store::SessionContextMeter> {
        match self.read_blocking(SessionRead::ContextMeter {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Meter(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected meter".into())),
        }
    }

    pub fn transcript_blocking(&self, session_id: &str) -> Result<crate::types::Transcript> {
        match self.read_blocking(SessionRead::Transcript {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Transcript(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected transcript".into(),
            )),
        }
    }

    /// Reconstruct one completed turn from the durable Session log.
    pub fn turn_result_blocking(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Result<crate::session::model::TurnResult> {
        use crate::authority::responses::MessageItem;
        use crate::session::event::{EventType, item_from_event};
        use crate::types::{Item, item_text_preview};

        let events = self.events_blocking(session_id)?;
        let start_seq = events
            .iter()
            .find(|event| {
                event.event_type == EventType::TurnStart
                    && event.data.get("turn").and_then(|value| value.as_str()) == Some(turn_id)
            })
            .map(|event| event.seq)
            .ok_or_else(|| {
                LitecodeError::SessionStorage(format!(
                    "turn '{turn_id}' was not found in session '{session_id}'"
                ))
            })?;
        let end = events
            .iter()
            .find(|event| {
                event.seq >= start_seq
                    && event.event_type == EventType::TurnEnd
                    && event.data.get("turn").and_then(|value| value.as_str()) == Some(turn_id)
            })
            .ok_or_else(|| {
                LitecodeError::SessionStorage(format!(
                    "turn '{turn_id}' has not completed in session '{session_id}'"
                ))
            })?;
        let reason = end
            .data
            .get("reason")
            .and_then(|value| value.as_str())
            .unwrap_or("unknown")
            .to_string();
        let output_event = events
            .iter()
            .filter(|event| {
                event.seq > start_seq
                    && event.seq < end.seq
                    && event.event_type == EventType::ItemAssistant
            })
            .rev()
            .find_map(|event| {
                let item = item_from_event(event).ok()?;
                matches!(item, Item::Message(MessageItem::Output(_))).then_some((event.seq, item))
            });
        let (output_seq, output) = output_event
            .map(|(seq, item)| (Some(seq as i64), item_text_preview(&item)))
            .unwrap_or_else(|| {
                (
                    None,
                    end.data
                        .get("final_text")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string(),
                )
            });

        let transcript = self.reader().transcript_file_blocking(session_id)?;
        let (start_line, end_line) = output_seq
            .map(|seq| {
                let mut lines = transcript
                    .line_index
                    .iter()
                    .filter(|span| span.seq == seq && !span.is_header)
                    .map(|span| span.line);
                let first = lines.next();
                let last = lines.last().or(first);
                (first, last)
            })
            .unwrap_or((None, None));

        Ok(crate::session::model::TurnResult {
            turn_id: turn_id.to_string(),
            reason,
            output,
            transcript_path: transcript.virtual_path,
            start_line,
            end_line,
        })
    }

    pub fn latest_turn_result_blocking(
        &self,
        session_id: &str,
    ) -> Result<Option<crate::session::model::TurnResult>> {
        let Some((turn_id, _)) = self.latest_turn_end_reason_blocking(session_id)? else {
            return Ok(None);
        };
        self.turn_result_blocking(session_id, &turn_id).map(Some)
    }

    /// Last durable `turn/end` id and reason, without reconstructing the turn body.
    pub fn latest_turn_end_reason_blocking(
        &self,
        session_id: &str,
    ) -> Result<Option<(String, String)>> {
        Ok(self
            .latest_turn_end_blocking(session_id)?
            .map(|(turn, reason, _)| (turn, reason)))
    }

    /// WP-098: last durable `turn/end` as `(turn_id, reason, cancelled_by)`.
    /// Logs written before WP-098 have no `cancelled_by` → `None`.
    #[allow(clippy::type_complexity)]
    pub fn latest_turn_end_blocking(
        &self,
        session_id: &str,
    ) -> Result<Option<(String, String, Option<crate::types::StopOrigin>)>> {
        Ok(latest_turn_end_fields(
            self.latest_turn_end_event_blocking(session_id)?,
        ))
    }

    /// The newest durable `turn/end` event itself. One indexed backwards scan,
    /// no whole-log fold: `session/list` needs only this row per session.
    pub fn latest_turn_end_event_blocking(
        &self,
        session_id: &str,
    ) -> Result<Option<crate::session::event::SessionEvent>> {
        match self.read_blocking(SessionRead::LatestTurnEnd {
            session_id: session_id.to_string(),
        })? {
            ReadValue::LatestTurnEnd(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected latest turn end".into(),
            )),
        }
    }

    /// Async twin of [`Self::latest_turn_end_blocking`].
    #[allow(clippy::type_complexity)]
    pub async fn latest_turn_end(
        &self,
        session_id: &str,
    ) -> Result<Option<(String, String, Option<crate::types::StopOrigin>)>> {
        Ok(latest_turn_end_fields(
            self.latest_turn_end_event(session_id).await?,
        ))
    }

    /// Async twin of [`Self::latest_turn_end_event_blocking`].
    pub async fn latest_turn_end_event(
        &self,
        session_id: &str,
    ) -> Result<Option<crate::session::event::SessionEvent>> {
        match self
            .read(SessionRead::LatestTurnEnd {
                session_id: session_id.to_string(),
            })
            .await?
        {
            ReadValue::LatestTurnEnd(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected latest turn end".into(),
            )),
        }
    }

    pub fn list_sessions_blocking(
        &self,
    ) -> Result<Vec<crate::session::data::command::SessionListRow>> {
        match self.read_blocking(SessionRead::ListSessions)? {
            ReadValue::List(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected list".into())),
        }
    }

    /// Whether the session has any `item/user` or `item/assistant` row.
    ///
    /// The sidebar's list visibility uses this only for rows with no preview
    /// text: control rows such as `turn/start` must not count as content.
    pub fn has_conversation_rows_blocking(&self, session_id: &str) -> Result<bool> {
        match self.read_blocking(SessionRead::HasConversationRows {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Count(count) => Ok(count > 0),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected conversation-row count".into(),
            )),
        }
    }

    pub fn list_folders_blocking(&self) -> Result<Vec<SessionFolderRow>> {
        match self.read_blocking(SessionRead::ListFolders)? {
            ReadValue::Folders(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected folders".into())),
        }
    }

    pub fn list_session_ids_blocking(&self) -> Result<Vec<String>> {
        match self.read_blocking(SessionRead::ListSessionIds)? {
            ReadValue::Ids(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected ids".into())),
        }
    }

    pub fn list_gc_blocking(&self) -> Result<Vec<(String, i64)>> {
        match self.read_blocking(SessionRead::ListSessionsForGc)? {
            ReadValue::GcList(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected gc list".into())),
        }
    }

    pub fn checkpoint_seq_blocking(&self, session_id: &str) -> Result<i64> {
        match self.read_blocking(SessionRead::CheckpointSeq {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Count(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected checkpoint".into(),
            )),
        }
    }

    pub fn create_session(
        &self,
        project: &str,
        agent_id: &str,
        model_id: Option<&str>,
    ) -> Result<String> {
        Ok(self
            .mutate_blocking(SessionMutation::Create {
                operation_id: MutationId::new(),
                project: project.to_string(),
                agent_id: agent_id.to_string(),
                model_id: model_id.map(str::to_string),
                parent_session_id: None,
                parent_call_id: None,
                responsibility: String::new(),
            })?
            .session_id)
    }

    /// Display-only title override. Revision-neutral: a rename never invalidates
    /// a running turn's transcript CAS.
    pub async fn set_session_title(
        &self,
        session_id: &str,
        title: Option<&str>,
    ) -> Result<()> {
        self.mutate(SessionMutation::SetTitle {
            session_id: session_id.to_string(),
            operation_id: MutationId::new(),
            title: title.map(str::to_string),
        })
        .await?;
        Ok(())
    }

    /// Display-only title override. Revision-neutral: a rename never invalidates
    /// a running turn's transcript CAS.
    pub fn set_session_title_blocking(&self, session_id: &str, title: Option<&str>) -> Result<()> {
        self.mutate_blocking(SessionMutation::SetTitle {
            session_id: session_id.to_string(),
            operation_id: MutationId::new(),
            title: title.map(str::to_string),
        })?;
        Ok(())
    }

    /// Move a session into a folder, or to the ungrouped bucket when NULL.
    pub async fn set_session_folder(
        &self,
        session_id: &str,
        folder_id: Option<&str>,
    ) -> Result<()> {
        self.mutate(SessionMutation::SetFolder {
            session_id: session_id.to_string(),
            operation_id: MutationId::new(),
            folder_id: folder_id.map(str::to_string),
        })
        .await?;
        Ok(())
    }

    /// Move a session into a folder, or to the ungrouped bucket when NULL.
    pub fn set_session_folder_blocking(
        &self,
        session_id: &str,
        folder_id: Option<&str>,
    ) -> Result<()> {
        self.mutate_blocking(SessionMutation::SetFolder {
            session_id: session_id.to_string(),
            operation_id: MutationId::new(),
            folder_id: folder_id.map(str::to_string),
        })?;
        Ok(())
    }

    pub async fn set_session_trashed_tree(
        &self,
        session_id: &str,
        trashed_at: Option<i64>,
    ) -> Result<()> {
        self.mutate(SessionMutation::SetTrashedTree {
            session_id: session_id.to_string(),
            operation_id: MutationId::new(),
            trashed_at,
        })
        .await?;
        Ok(())
    }

    pub async fn set_session_acp_preset(
        &self,
        session_id: &str,
        acp_preset: Option<String>,
    ) -> Result<()> {
        self.mutate(SessionMutation::SetAcpPreset {
            session_id: session_id.to_string(),
            operation_id: MutationId::new(),
            acp_preset,
        })
        .await?;
        Ok(())
    }

    pub async fn set_session_acp_binding(
        &self,
        session_id: &str,
        acp_session_id: Option<String>,
        last_turn_backend: Option<String>,
        acp_config_json: Option<String>,
    ) -> Result<()> {
        self.mutate(SessionMutation::SetAcpBinding {
            session_id: session_id.to_string(),
            operation_id: MutationId::new(),
            acp_session_id,
            last_turn_backend,
            acp_config_json,
        })
        .await?;
        Ok(())
    }

    pub async fn trashed_root_ids(&self) -> Result<Vec<String>> {
        match self.read(SessionRead::TrashedRootIds).await? {
            ReadValue::Ids(ids) => Ok(ids),
            other => Err(LitecodeError::SessionStorage(format!("unexpected TrashedRootIds read: {other:?}"))),
        }
    }


    pub async fn create_session_folder(&self, name: &str, id_prefix: &str) -> Result<String> {
        let id = format!("{id_prefix}{}", ulid::Ulid::new());
        self.mutate(SessionMutation::CreateFolder {
            id: id.clone(),
            name: name.to_string(),
            operation_id: MutationId::new(),
        })
        .await?;
        Ok(id)
    }

    pub fn create_session_folder_blocking(&self, name: &str, id_prefix: &str) -> Result<String> {
        let id = format!("{id_prefix}{}", ulid::Ulid::new());
        self.mutate_blocking(SessionMutation::CreateFolder {
            id: id.clone(),
            name: name.to_string(),
            operation_id: MutationId::new(),
        })?;
        Ok(id)
    }

    pub async fn rename_session_folder(&self, id: &str, name: &str) -> Result<()> {
        self.mutate(SessionMutation::RenameFolder {
            id: id.to_string(),
            name: name.to_string(),
            operation_id: MutationId::new(),
        })
        .await?;
        Ok(())
    }

    pub fn rename_session_folder_blocking(&self, id: &str, name: &str) -> Result<()> {
        self.mutate_blocking(SessionMutation::RenameFolder {
            id: id.to_string(),
            name: name.to_string(),
            operation_id: MutationId::new(),
        })?;
        Ok(())
    }

    pub async fn delete_session_folder(&self, id: &str) -> Result<()> {
        self.mutate(SessionMutation::DeleteFolder {
            id: id.to_string(),
            operation_id: MutationId::new(),
        })
        .await?;
        Ok(())
    }

    pub fn delete_session_folder_blocking(&self, id: &str) -> Result<()> {
        self.mutate_blocking(SessionMutation::DeleteFolder {
            id: id.to_string(),
            operation_id: MutationId::new(),
        })?;
        Ok(())
    }

    /// Rewrite folder order. Unknown ids are ignored; unlisted folders keep
    /// their relative order at the end.
    pub async fn reorder_session_folders(&self, ids: &[String]) -> Result<()> {
        self.mutate(SessionMutation::ReorderFolders {
            ids: ids.to_vec(),
            operation_id: MutationId::new(),
        })
        .await?;
        Ok(())
    }

    /// Rewrite folder order. Unknown ids are ignored; unlisted folders keep
    /// their relative order at the end.
    pub fn reorder_session_folders_blocking(&self, ids: &[String]) -> Result<()> {
        self.mutate_blocking(SessionMutation::ReorderFolders {
            ids: ids.to_vec(),
            operation_id: MutationId::new(),
        })?;
        Ok(())
    }

    pub fn insert_items(&self, session_id: &str, items: &[crate::types::Item]) -> Result<()> {
        let expected = self.revision_blocking(session_id)?;
        self.mutate_blocking(SessionMutation::InsertDetails {
            session_id: session_id.to_string(),
            expected_revision: expected,
            operation_id: MutationId::new(),
            items: items.to_vec(),
            turn_id: String::new(),
        })?;
        Ok(())
    }

    pub fn compact_from(
        &self,
        session_id: &str,
        summary: &str,
        kept_from: Option<i64>,
        token_estimate: i64,
    ) -> Result<()> {
        let rows = self.working_set_blocking(session_id)?;
        let prior = rows
            .first()
            .and_then(|row| row.checkpoint().and(row.log_seq));
        let from = rows
            .first()
            .and_then(|row| row.log_seq)
            .unwrap_or(self.seq_cursor_blocking(session_id)?.1);
        self.mutate_blocking(SessionMutation::Compact {
            session_id: session_id.to_string(),
            operation_id: MutationId::new(),
            summary: summary.to_string(),
            token_estimate,
            kept_from: kept_from.map(|s| s as crate::session::event::Seq),
            at: None,
            expected_prior_checkpoint: prior,
            expected_from: from,
            usage: None,
            provider_id: None,
        })?;
        Ok(())
    }

    pub fn list_child_ids_blocking(&self, parent_session_id: &str) -> Result<Vec<String>> {
        match self.read_blocking(SessionRead::ListChildIds {
            parent_session_id: parent_session_id.to_string(),
        })? {
            ReadValue::Ids(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected child ids".into())),
        }
    }

    /// Every durable descendant in one recursive query. Callers still merge
    /// in-memory children: a child that has not committed yet is invisible here.
    pub fn descendant_ids_blocking(&self, session_id: &str) -> Result<Vec<String>> {
        match self.read_blocking(SessionRead::DescendantIds {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Ids(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected descendant ids".into(),
            )),
        }
    }

    pub fn list_session_activity_blocking(
        &self,
        since_ms: i64,
    ) -> Result<Vec<(String, Option<String>, i64, String, String)>> {
        match self.read_blocking(SessionRead::ListSessionActivity { since_ms })? {
            ReadValue::SessionActivity(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected session activity".into(),
            )),
        }
    }

    pub fn shutdown(&self) {
        self.writer.shutdown();
        self.reader.clear_idle();
    }
}

impl SessionDataReader {
    pub fn open(db_path: &Path) -> Self {
        let data_root = db_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            reader: SessionReadPool::new(db_path.to_path_buf()),
            data_root,
        }
    }

    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    /// Identity of the owner-provided read database.  Consumers may forward
    /// this to an isolated read-only worker but must not derive it from a
    /// workspace root.
    pub fn path(&self) -> &Path {
        self.reader.path()
    }

    pub fn worker_config(&self) -> SessionDataReaderConfig {
        SessionDataReaderConfig {
            path: self.path().to_path_buf(),
        }
    }

    pub fn from_worker_config(config: SessionDataReaderConfig) -> Self {
        Self::open(&config.path)
    }

    pub async fn read(&self, query: SessionRead) -> Result<ReadValue> {
        self.reader.execute(query).await
    }

    pub fn read_blocking(&self, query: SessionRead) -> Result<ReadValue> {
        self.reader.execute_blocking(query)
    }

    pub fn list_session_ids_blocking(&self) -> Result<Vec<String>> {
        match self.read_blocking(SessionRead::ListSessionIds)? {
            ReadValue::Ids(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected ids".into())),
        }
    }

    pub fn list_folders_blocking(&self) -> Result<Vec<SessionFolderRow>> {
        match self.read_blocking(SessionRead::ListFolders)? {
            ReadValue::Folders(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected folders".into())),
        }
    }

    pub async fn list_folders(&self) -> Result<Vec<SessionFolderRow>> {
        match self.read(SessionRead::ListFolders).await? {
            ReadValue::Folders(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected folders".into())),
        }
    }

    pub fn list_sessions_blocking(
        &self,
    ) -> Result<Vec<crate::session::data::command::SessionListRow>> {
        match self.read_blocking(SessionRead::ListSessions)? {
            ReadValue::List(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected list".into())),
        }
    }

    pub async fn list_sessions(
        &self,
    ) -> Result<Vec<crate::session::data::command::SessionListRow>> {
        match self.read(SessionRead::ListSessions).await? {
            ReadValue::List(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected list".into())),
        }
    }

    pub async fn has_conversation_rows(&self, session_id: &str) -> Result<bool> {
        match self
            .read(SessionRead::HasConversationRows {
                session_id: session_id.to_string(),
            })
            .await?
        {
            ReadValue::Count(v) => Ok(v > 0),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected has_conversation_rows".into(),
            )),
        }
    }

    #[allow(clippy::type_complexity)]
    pub async fn latest_turn_end(
        &self,
        session_id: &str,
    ) -> Result<Option<(String, String, Option<crate::types::StopOrigin>)>> {
        let ev = match self
            .read(SessionRead::LatestTurnEnd {
                session_id: session_id.to_string(),
            })
            .await?
        {
            ReadValue::LatestTurnEnd(v) => v,
            _ => {
                return Err(LitecodeError::SessionStorage(
                    "unexpected latest turn end".into(),
                ));
            }
        };
        Ok(latest_turn_end_fields(ev))
    }

    pub fn meta_blocking(&self, session_id: &str) -> Result<crate::session::model::SessionMeta> {
        match self.read_blocking(SessionRead::Meta {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Meta(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected meta".into())),
        }
    }

    pub fn memory_blocking(
        &self,
        session_id: &str,
    ) -> Result<crate::session::memory::SessionMemory> {
        match self.read_blocking(SessionRead::Memory {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Memory(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected memory".into())),
        }
    }

    pub fn resolve_ref_blocking(&self, refer: &str) -> Result<Option<String>> {
        match self.read_blocking(SessionRead::ResolveRef {
            refer: refer.to_string(),
        })? {
            ReadValue::OptionalId(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected resolve".into())),
        }
    }

    pub fn surface_seqs_blocking(&self, session_id: &str) -> Result<Vec<i64>> {
        match self.read_blocking(SessionRead::SurfaceSeqs {
            session_id: session_id.to_string(),
        })? {
            ReadValue::Seqs(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected seqs".into())),
        }
    }

    /// `(session_id, seq)` of every final searchable row. Integers only: this is
    /// the cheap half of a reconciliation, safe to read in full.
    pub fn searchable_keys_blocking(&self, session_id: Option<&str>) -> Result<Vec<(String, i64)>> {
        match self.read_blocking(SessionRead::SearchableKeys {
            session_id: session_id.map(str::to_string),
        })? {
            ReadValue::SearchableKeys(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected searchable keys".into(),
            )),
        }
    }

    /// Bodies for exactly these rows. The expensive half: only ask for the rows a
    /// reconciliation actually found missing.
    pub fn searchable_rows_for_blocking(
        &self,
        keys: &[(String, i64)],
    ) -> Result<Vec<crate::session::transcript_file::SearchableRow>> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        match self.read_blocking(SessionRead::SearchableRowsFor {
            keys: keys.to_vec(),
        })? {
            ReadValue::Searchable(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected searchable rows".into(),
            )),
        }
    }

    pub fn searchable_rows_blocking(
        &self,
        session_id: Option<&str>,
    ) -> Result<Vec<crate::session::transcript_file::SearchableRow>> {
        match self.read_blocking(SessionRead::SearchableRows {
            session_id: session_id.map(str::to_string),
        })? {
            ReadValue::Searchable(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected searchable".into(),
            )),
        }
    }

    pub fn dirty_sessions_since_blocking(
        &self,
        last_change_id: i64,
    ) -> Result<Vec<crate::session::data::command::DirtySession>> {
        match self.read_blocking(SessionRead::DirtySessionsSince { last_change_id })? {
            ReadValue::DirtySessions(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected dirty sessions".into(),
            )),
        }
    }

    pub fn latest_change_id_blocking(&self) -> Result<i64> {
        match self.read_blocking(SessionRead::LatestChangeId)? {
            ReadValue::Count(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected change id".into())),
        }
    }

    pub fn list_child_ids_blocking(&self, parent_session_id: &str) -> Result<Vec<String>> {
        match self.read_blocking(SessionRead::ListChildIds {
            parent_session_id: parent_session_id.to_string(),
        })? {
            ReadValue::Ids(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage("unexpected child ids".into())),
        }
    }

    pub fn list_session_activity_blocking(
        &self,
        since_ms: i64,
    ) -> Result<Vec<(String, Option<String>, i64, String, String)>> {
        match self.read_blocking(SessionRead::ListSessionActivity { since_ms })? {
            ReadValue::SessionActivity(v) => Ok(v),
            _ => Err(LitecodeError::SessionStorage(
                "unexpected session activity".into(),
            )),
        }
    }

    pub fn transcript_file_blocking(
        &self,
        session_id: &str,
    ) -> Result<crate::session::transcript_file::TranscriptFile> {
        let rows = self.searchable_rows_blocking(Some(session_id))?;
        crate::session::transcript_file::load_transcript_file(session_id, &rows, &self.data_root)
    }
}

impl SessionDataReaderConfig {
    pub fn from_path(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl std::fmt::Debug for SessionDataReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionDataReader")
            .field("path", &self.reader.path())
            .finish()
    }
}

impl Drop for SessionData {
    fn drop(&mut self) {
        self.shutdown();
    }
}
