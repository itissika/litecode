//! Single writer actor. All session mutations enter this queue.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};

use crate::types::{LitecodeError, Result};

use super::command::{
    CommitKind, CommitReceipt, MAX_STREAM_BATCH_ROWS, SessionMutation, StreamItemUpdate,
};
use super::metrics::{WriterAliveGuard, WriterMetrics, WriterState};
use super::sqlite::conn::{
    SharedDb, release_savepoint, rollback_to_savepoint, savepoint,
};
use super::sqlite::folders;
use super::sqlite::ops;
use super::sqlite::read;
use super::sqlite::session::{ApplyOutcome, CommitDeltaOutcome, Session, SessionApply};

pub const WRITER_QUEUE_CAPACITY: usize = 256;

/// How many queued commands one writer transaction may absorb.
///
/// Every command used to pay its own `BEGIN IMMEDIATE` + `COMMIT`, and under
/// `synchronous=FULL` the commit is an fsync. Coalescing a burst turns N fsyncs
/// into one; 16 is big enough to cover a 20-session write burst in two rounds
/// while keeping a single transaction short enough that one failing command
/// only delays its 15 neighbours.
pub const MAX_GROUP_COMMIT: usize = 16;

pub struct WriteRequest {
    pub mutation: SessionMutation,
    pub reply: oneshot::Sender<Result<CommitReceipt>>,
    /// Absolute queue deadline. None preserves the old unbounded wait.
    deadline: Option<Instant>,
    /// When this request entered (or started waiting for) the queue.
    enqueued_at: Instant,
}

/// Opt-in write behavior. The default keeps every existing caller's behavior.
#[derive(Debug, Clone, Copy, Default)]
pub struct WriteOptions {
    /// Total wait budget from the call, covering both queue admission and the
    /// reply. This does not cancel a command that has entered its transaction:
    /// after a timeout the write may still commit. Retry with the same
    /// operation_id to recover the receipt instead of issuing a new write.
    pub timeout: Option<Duration>,
}

impl WriteOptions {
    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            timeout: Some(timeout),
        }
    }
}

pub struct WriterHandle {
    tx: Mutex<Option<mpsc::Sender<WriteRequest>>>,
    lifecycle: Arc<AtomicU8>,
    shutdown_lock: Mutex<()>,
    join: Mutex<Option<JoinHandle<()>>>,
    metrics: Arc<WriterMetrics>,
    pub hooks: Arc<WriterHooks>,
}

pub struct WriterHooks {
    pub paused: Mutex<bool>,
    pub unpause: Condvar,
    parked: Mutex<bool>,
    parked_changed: Condvar,
    pub fault: Mutex<Option<FaultKind>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    BeforeBegin,
    BeforeCommit,
    AfterCommit,
}

impl Default for WriterHooks {
    fn default() -> Self {
        Self {
            paused: Mutex::new(false),
            unpause: Condvar::new(),
            parked: Mutex::new(false),
            parked_changed: Condvar::new(),
            fault: Mutex::new(None),
        }
    }
}

impl WriterHooks {
    pub fn pause(&self) {
        *self.paused.lock().unwrap_or_else(|e| e.into_inner()) = true;
    }

    pub fn resume(&self) {
        let mut g = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        *g = false;
        self.unpause.notify_all();
    }

    /// Test synchronization point: the writer has dequeued a command and is
    /// blocked before executing it, so subsequent sends observe queue capacity.
    pub fn wait_until_parked(&self) {
        let mut parked = self.parked.lock().unwrap_or_else(|e| e.into_inner());
        while !*parked {
            parked = self
                .parked_changed
                .wait(parked)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn wait_if_paused(&self) {
        let mut g = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        while *g {
            {
                let mut parked = self.parked.lock().unwrap_or_else(|e| e.into_inner());
                *parked = true;
                self.parked_changed.notify_all();
            }
            g = self.unpause.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        let mut parked = self.parked.lock().unwrap_or_else(|e| e.into_inner());
        *parked = false;
        self.parked_changed.notify_all();
    }

    fn take_fault_if(&self, expected: FaultKind) -> bool {
        let mut fault = self.fault.lock().unwrap_or_else(|e| e.into_inner());
        if *fault == Some(expected) {
            *fault = None;
            true
        } else {
            false
        }
    }

    pub fn inject(&self, kind: FaultKind) {
        *self.fault.lock().unwrap_or_else(|e| e.into_inner()) = Some(kind);
    }

    /// Whether a hook can currently change a command's outcome.
    ///
    /// Group commit only runs when this is false: a paused writer must park on
    /// the first command (so queue-capacity tests observe the same shape), and
    /// an injected fault must fire for exactly one command instead of being
    /// absorbed by a batch.
    pub fn has_active_hooks(&self) -> bool {
        *self.paused.lock().unwrap_or_else(|e| e.into_inner())
            || self
                .fault
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
    }
}

struct WriterRuntime {
    db: Rc<SharedDb>,
    data_root: PathBuf,
    live: HashMap<String, Session>,
    hooks: Arc<WriterHooks>,
    /// Session directories to remove **after** the commit lands.
    /// Deleting them during the transaction would leave a rolled-back session
    /// row pointing at files that are already gone.
    deleted_files: Vec<(String, Option<String>)>,
}

impl WriterHandle {
    pub fn spawn(path: &Path, data_root: PathBuf) -> Result<Self> {
        let path = path.to_path_buf();
        let (tx, rx) = mpsc::channel(WRITER_QUEUE_CAPACITY);
        let lifecycle = Arc::new(AtomicU8::new(WriterState::Starting as u8));
        let metrics = WriterMetrics::new(WRITER_QUEUE_CAPACITY);
        let hooks = Arc::new(WriterHooks::default());
        let hooks_thread = Arc::clone(&hooks);
        let lifecycle_thread = Arc::clone(&lifecycle);
        let metrics_thread = Arc::clone(&metrics);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let join = std::thread::Builder::new()
            .name("session-data-writer".into())
            .spawn(move || {
                writer_loop(
                    path,
                    data_root,
                    rx,
                    hooks_thread,
                    lifecycle_thread,
                    metrics_thread,
                    ready_tx,
                )
            })
            .map_err(|e| LitecodeError::SessionStorage(format!("spawn writer: {e}")))?;
        ready_rx
            .recv()
            .map_err(|_| LitecodeError::SessionStorage("writer died before ready".into()))??;
        Ok(Self {
            tx: Mutex::new(Some(tx)),
            lifecycle,
            shutdown_lock: Mutex::new(()),
            join: Mutex::new(Some(join)),
            metrics,
            hooks,
        })
    }

    pub fn spawn_ephemeral() -> Result<(Self, PathBuf)> {
        let uri = format!(
            "file:session-mem-{}?mode=memory&cache=shared",
            ulid::Ulid::new()
        );
        let (tx, rx) = mpsc::channel(WRITER_QUEUE_CAPACITY);
        let lifecycle = Arc::new(AtomicU8::new(WriterState::Starting as u8));
        let metrics = WriterMetrics::new(WRITER_QUEUE_CAPACITY);
        let hooks = Arc::new(WriterHooks::default());
        let hooks_thread = Arc::clone(&hooks);
        let lifecycle_thread = Arc::clone(&lifecycle);
        let metrics_thread = Arc::clone(&metrics);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let uri_thread = uri.clone();
        let join = std::thread::Builder::new()
            .name("session-data-writer-mem".into())
            .spawn(move || {
                writer_loop_ephemeral(
                    uri_thread,
                    rx,
                    hooks_thread,
                    lifecycle_thread,
                    metrics_thread,
                    ready_tx,
                )
            })
            .map_err(|e| LitecodeError::SessionStorage(format!("spawn writer: {e}")))?;
        ready_rx.recv().map_err(|_| {
            LitecodeError::SessionStorage("ephemeral writer died before ready".into())
        })??;
        Ok((
            Self {
                tx: Mutex::new(Some(tx)),
                lifecycle,
                shutdown_lock: Mutex::new(()),
                join: Mutex::new(Some(join)),
                metrics,
                hooks,
            },
            PathBuf::from(uri),
        ))
    }

    fn sender(&self) -> Result<mpsc::Sender<WriteRequest>> {
        self.tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .cloned()
            .ok_or(LitecodeError::SessionDataClosed)
    }

    pub fn state(&self) -> WriterState {
        WriterState::from_u8(self.lifecycle.load(Ordering::SeqCst))
    }

    pub fn metrics(&self) -> super::metrics::WriterMetricsSnapshot {
        self.metrics.snapshot(self.state())
    }

    fn ensure_ready(&self) -> Result<()> {
        if self.state() == WriterState::Ready {
            Ok(())
        } else {
            self.metrics.record_closed();
            Err(LitecodeError::SessionDataClosed)
        }
    }

    pub async fn submit(&self, mutation: SessionMutation) -> Result<CommitReceipt> {
        self.submit_with(mutation, WriteOptions::default()).await
    }

    pub async fn submit_with(
        &self,
        mutation: SessionMutation,
        options: WriteOptions,
    ) -> Result<CommitReceipt> {
        self.ensure_ready()?;
        let (request, rx) = new_write_request(mutation, options);
        let deadline = request.deadline;
        let sender = self.sender().map_err(|error| {
            self.metrics.record_closed();
            error
        })?;
        if deadline.is_none() {
            let admission = self.metrics.admit();
            if sender.send(request).await.is_err() {
                self.metrics.record_closed();
                return Err(LitecodeError::SessionDataClosed);
            }
            admission.confirm();
            return rx.await.map_err(|_| {
                self.metrics.record_closed();
                LitecodeError::SessionDataClosed
            })?;
        }

        let deadline = deadline.expect("checked above");
        let send_budget = match remaining_until(deadline) {
            Ok(budget) => budget,
            Err(error) => {
                self.metrics.record_timeout();
                return Err(error);
            }
        };
        let admission = self.metrics.admit();
        match tokio::time::timeout(send_budget, sender.send(request)).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => {
                self.metrics.record_closed();
                return Err(LitecodeError::SessionDataClosed);
            }
            Err(_) => {
                self.metrics.record_timeout();
                return Err(LitecodeError::SessionDataTimeout);
            }
        }
        admission.confirm();
        let reply_budget = match remaining_until(deadline) {
            Ok(budget) => budget,
            Err(error) => {
                self.metrics.record_timeout();
                return Err(error);
            }
        };
        match tokio::time::timeout(reply_budget, rx).await {
            Ok(reply) => reply.map_err(|_| {
                self.metrics.record_closed();
                LitecodeError::SessionDataClosed
            })?,
            Err(_) => {
                self.metrics.record_timeout();
                Err(LitecodeError::SessionDataTimeout)
            }
        }
    }

    pub fn submit_blocking(&self, mutation: SessionMutation) -> Result<CommitReceipt> {
        self.submit_blocking_with(mutation, WriteOptions::default())
    }

    pub fn submit_blocking_with(
        &self,
        mutation: SessionMutation,
        options: WriteOptions,
    ) -> Result<CommitReceipt> {
        self.ensure_ready()?;
        let request = new_write_request(mutation, options);
        // No runtime bridge: a blocking submit parks the caller's own thread.
        // Async callers must use `submit`/`submit_with` (or run inside
        // `spawn_blocking`). Spawning a helper OS thread here would hide a
        // blocking write on a Tokio worker instead of surfacing it.
        self.submit_blocking_request(request)
    }

    fn submit_blocking_request(
        &self,
        (request, rx): (WriteRequest, oneshot::Receiver<Result<CommitReceipt>>),
    ) -> Result<CommitReceipt> {
        let sender = self.sender().map_err(|error| {
            self.metrics.record_closed();
            error
        })?;
        if request.deadline.is_none() {
            let admission = self.metrics.admit();
            if sender.blocking_send(request).is_err() {
                self.metrics.record_closed();
                return Err(LitecodeError::SessionDataClosed);
            }
            admission.confirm();
            return rx.blocking_recv().map_err(|_| {
                self.metrics.record_closed();
                LitecodeError::SessionDataClosed
            })?;
        }

        let deadline = request.deadline.expect("checked above");
        let admission = self.metrics.admit();
        if let Err(error) = enqueue_blocking(sender, request, deadline) {
            match error {
                LitecodeError::SessionDataTimeout => self.metrics.record_timeout(),
                LitecodeError::SessionDataClosed => self.metrics.record_closed(),
                _ => {}
            }
            return Err(error);
        }
        admission.confirm();
        match recv_blocking_until(rx, deadline) {
            Ok(receipt) => Ok(receipt),
            Err(error) => {
                match error {
                    LitecodeError::SessionDataTimeout => self.metrics.record_timeout(),
                    LitecodeError::SessionDataClosed => self.metrics.record_closed(),
                    _ => {}
                }
                Err(error)
            }
        }
    }

    pub fn try_submit_nowait(
        &self,
        mutation: SessionMutation,
    ) -> Result<oneshot::Receiver<Result<CommitReceipt>>> {
        self.try_submit_with(mutation, WriteOptions::default())
    }

    pub fn try_submit_with(
        &self,
        mutation: SessionMutation,
        options: WriteOptions,
    ) -> Result<oneshot::Receiver<Result<CommitReceipt>>> {
        self.ensure_ready()?;
        let (request, rx) = new_write_request(mutation, options);
        if let Some(deadline) = request.deadline
            && Instant::now() >= deadline
        {
            self.metrics.record_timeout();
            return Err(LitecodeError::SessionDataTimeout);
        }
        let sender = self.sender().map_err(|error| {
            self.metrics.record_closed();
            error
        })?;
        let admission = self.metrics.admit();
        if let Err(error) = sender.try_send(request) {
            return Err(match error {
                mpsc::error::TrySendError::Full(_) => {
                    self.metrics.record_backpressure();
                    LitecodeError::SessionBackpressure
                }
                mpsc::error::TrySendError::Closed(_) => {
                    self.metrics.record_closed();
                    LitecodeError::SessionDataClosed
                }
            });
        }
        admission.confirm();
        Ok(rx)
    }

    pub fn shutdown(&self) {
        let _shutdown = self.shutdown_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.state() == WriterState::Closed {
            return;
        }
        self.metrics.record_shutdown();
        self.lifecycle
            .store(WriterState::Draining as u8, Ordering::SeqCst);
        self.hooks.resume();
        drop(self.tx.lock().unwrap_or_else(|e| e.into_inner()).take());
        if let Some(join) = self.join.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = join.join();
        }
        self.lifecycle
            .store(WriterState::Closed as u8, Ordering::SeqCst);
        let snapshot = self.metrics();
        tracing::info!(?snapshot, "session writer shut down");
    }
}

struct WriterExitGuard {
    lifecycle: Arc<AtomicU8>,
    metrics: Arc<WriterMetrics>,
}

impl Drop for WriterExitGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.metrics.record_panic();
        }
        self.lifecycle
            .store(WriterState::Closed as u8, Ordering::SeqCst);
    }
}

fn new_write_request(
    mutation: SessionMutation,
    options: WriteOptions,
) -> (WriteRequest, oneshot::Receiver<Result<CommitReceipt>>) {
    let enqueued_at = Instant::now();
    let (reply, rx) = oneshot::channel();
    (
        WriteRequest {
            mutation,
            reply,
            deadline: options.timeout.map(|timeout| enqueued_at + timeout),
            enqueued_at,
        },
        rx,
    )
}

fn remaining_until(deadline: Instant) -> Result<Duration> {
    let now = Instant::now();
    if now >= deadline {
        Err(LitecodeError::SessionDataTimeout)
    } else {
        Ok(deadline - now)
    }
}

/// The blocking deadline path cannot use tokio's blocking_send: it would park
/// on a full queue with no way to observe the deadline. Polling one slot at a
/// time is intentionally confined to the opt-in path; the default path keeps
/// blocking_send unchanged.
fn enqueue_blocking(
    sender: mpsc::Sender<WriteRequest>,
    mut request: WriteRequest,
    deadline: Instant,
) -> Result<()> {
    loop {
        let remaining = remaining_until(deadline)?;
        match sender.try_send(request) {
            Ok(()) => return Ok(()),
            Err(mpsc::error::TrySendError::Full(returned)) => {
                request = returned;
                std::thread::sleep(remaining.min(Duration::from_millis(1)));
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                return Err(LitecodeError::SessionDataClosed);
            }
        }
    }
}

fn recv_blocking_until(
    mut rx: oneshot::Receiver<Result<CommitReceipt>>,
    deadline: Instant,
) -> Result<CommitReceipt> {
    loop {
        match rx.try_recv() {
            Ok(result) => return result,
            Err(oneshot::error::TryRecvError::Closed) => {
                return Err(LitecodeError::SessionDataClosed);
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                let remaining = remaining_until(deadline)?;
                std::thread::sleep(remaining.min(Duration::from_millis(2)));
            }
        }
    }
}

fn process_request(state: &mut WriterRuntime, request: WriteRequest, metrics: &WriterMetrics) {
    let WriteRequest {
        mutation,
        reply,
        deadline,
        ..
    } = request;
    // Queue depth and queue wait are recorded by the loop at dequeue time, not
    // here: a paused writer has already taken the command off the channel.
    // A caller that dropped its receiver before the writer reached the command
    // has cancelled a queued write. Nothing has entered a transaction yet.
    if reply.is_closed() {
        metrics.record_canceled();
        return;
    }
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        metrics.record_timeout();
        let _ = reply.send(Err(LitecodeError::SessionDataTimeout));
        return;
    }
    let result = execute(state, mutation, metrics);
    let _ = reply.send(result);
}

/// Whether this mutation can leave a `session_blobs` row unreferenced.
///
/// Only a delete, a compaction checkpoint rewrite, or a revert truncation removes
/// the `session_blob_refs` rows that keep a spilled body alive. Everything else
/// is an append or an in-place update, so the O(blobs) `LEFT JOIN` scan below
/// could never find anything — and it ran on every single write.
fn mutation_can_orphan_blobs(mutation: &SessionMutation) -> bool {
    match mutation {
        SessionMutation::Delete { .. } | SessionMutation::Compact { .. } => true,
        SessionMutation::Apply {
            op: SessionApply::Truncate { .. },
            ..
        } => true,
        _ => false,
    }
}

/// Drain everything already queued behind `first`, up to one batch.
///
/// Called only when no hook is active, so a drained command never skips its
/// `wait_if_paused` park. Dequeue and queue-wait metrics are recorded here for
/// exactly the same reason the loop records them for the first command.
fn collect_batch(
    rx: &mut mpsc::Receiver<WriteRequest>,
    first: WriteRequest,
    metrics: &WriterMetrics,
) -> Vec<WriteRequest> {
    let mut batch = Vec::with_capacity(MAX_GROUP_COMMIT);
    batch.push(first);
    while batch.len() < MAX_GROUP_COMMIT {
        match rx.try_recv() {
            Ok(request) => {
                metrics.record_dequeue();
                metrics.record_queue_wait(request.enqueued_at.elapsed());
                batch.push(request);
            }
            // Empty means the burst is over. Disconnected means shutdown: the
            // commands already in hand still deserve to run.
            Err(_) => break,
        }
    }
    batch
}

/// Execute up to [`MAX_GROUP_COMMIT`] commands inside one transaction.
///
/// Each command runs under its own savepoint, so one rejection (a stale CAS
/// revision, a validation failure) rolls back only itself. The batch pays one
/// `BEGIN IMMEDIATE`, one orphan-blob scan, and one `synchronous=FULL` commit —
/// the fsync that used to be the per-write bottleneck.
fn process_batch(state: &mut WriterRuntime, batch: Vec<WriteRequest>, metrics: &WriterMetrics) {
    let mut queue: std::collections::VecDeque<WriteRequest> = std::collections::VecDeque::new();
    for request in batch {
        // Same two pre-transaction refusals `process_request` makes. Dropping
        // them here would let a cancelled or expired command into the batch.
        if request.reply.is_closed() {
            metrics.record_canceled();
            continue;
        }
        if request
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            metrics.record_timeout();
            let _ = request.reply.send(Err(LitecodeError::SessionDataTimeout));
            continue;
        }
        queue.push_back(request);
    }
    // One command is not a batch. Taking the ordinary path keeps the single-write
    // behavior byte-for-byte identical: one transaction, one commit, one reply,
    // and every injected fault firing in the same order as before.
    if queue.len() <= 1 {
        if let Some(request) = queue.pop_front() {
            process_request(state, request, metrics);
        }
        return;
    }
    // A hook that became active after the loop's check must still see the
    // single-command shape.
    if state.hooks.has_active_hooks() {
        while let Some(request) = queue.pop_front() {
            state.hooks.wait_if_paused();
            process_request(state, request, metrics);
        }
        return;
    }

    let (mut settled, mut affected, mut needs_blob_gc, mut real_commits) = (
        Vec::with_capacity(queue.len()),
        Vec::new(),
        false,
        0usize,
    );
    let transaction_started = Instant::now();
    if let Err(error) = ops::begin_immediate(state.db.conn()) {
        let message = error.to_string();
        for request in queue {
            let _ = request
                .reply
                .send(Err(LitecodeError::SessionStorage(message.clone())));
        }
        return;
    }

    // Set when the outer transaction itself must be abandoned. A per-command
    // rejection is not fatal: it rolls back to its own savepoint and the batch
    // continues.
    let mut fatal: Option<String> = None;
    while let Some(request) = queue.pop_front() {
        let WriteRequest {
            mutation,
            reply,
            deadline,
            ..
        } = request;
        // An earlier command in this batch may have consumed the budget.
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            metrics.record_timeout();
            settled.push((reply, Err(LitecodeError::SessionDataTimeout)));
            continue;
        }
        let can_orphan = mutation_can_orphan_blobs(&mutation);
        let session_id = mutation.session_id().map(str::to_owned);
        // Idempotency and the CAS revision are checked inside the open
        // transaction: a command earlier in this batch already bumped its
        // session's revision, and a later command for the same session must see
        // that bump instead of a stale pre-batch value.
        match preflight(state, &mutation, metrics) {
            Ok(Some(receipt)) => {
                settled.push((reply, Ok(receipt)));
                continue;
            }
            Ok(None) => {}
            Err(error) => {
                metrics.record_failed();
                if let Some(session_id) = &session_id {
                    state.live.remove(session_id);
                }
                settled.push((reply, Err(error)));
                continue;
            }
        }
        let name = format!("sp_{}", settled.len());
        if let Err(error) = savepoint(state.db.conn(), &name) {
            fatal = Some(error.to_string());
            settled.push((reply, Err(error)));
            break;
        }
        // A delete appends to `deleted_files` before it can still fail. Remember
        // where that list stood so a rejected command cannot schedule a file
        // removal for a session whose rows were just rolled back.
        let deleted_mark = state.deleted_files.len();
        match dispatch(state, mutation) {
            Ok(receipt) => {
                if let Err(error) = release_savepoint(state.db.conn(), &name) {
                    fatal = Some(error.to_string());
                    settled.push((reply, Err(error)));
                    break;
                }
                needs_blob_gc |= can_orphan;
                real_commits += 1;
                if !receipt.session_id.is_empty()
                    && !affected.iter().any(|id| id == &receipt.session_id)
                {
                    affected.push(receipt.session_id.clone());
                }
                settled.push((reply, Ok(receipt)));
            }
            Err(error) => {
                // Undo just this command. `RELEASE` still runs: SQLite keeps the
                // savepoint on the stack after `ROLLBACK TO`.
                let _ = rollback_to_savepoint(state.db.conn(), &name);
                let _ = release_savepoint(state.db.conn(), &name);
                state.deleted_files.truncate(deleted_mark);
                // The cached live handle may hold the rejected command's
                // projection. Drop it so the next command re-hydrates from disk
                // instead of writing on top of a rolled-back surface.
                if let Some(session_id) = &session_id {
                    state.live.remove(session_id);
                }
                metrics.record_failed();
                settled.push((reply, Err(error)));
            }
        }
    }

    if let Some(message) = fatal {
        // Nothing in the batch can survive an abandoned transaction: the
        // commands that had not run yet, and the ones that did, all lose their
        // rows. Every caller is told so rather than left holding a receipt for
        // a write that was rolled back.
        for request in queue {
            let _ = request
                .reply
                .send(Err(LitecodeError::SessionStorage(message.clone())));
        }
        let _ = ops::rollback(state.db.conn());
        state.deleted_files.clear();
        for session_id in &affected {
            state.live.remove(session_id);
        }
        cleanup_orphan_blob_files(state);
        for (reply, _) in settled {
            let _ = reply.send(Err(LitecodeError::SessionStorage(message.clone())));
        }
        return;
    }

    // One orphan scan for the whole batch, and only when a command in it could
    // actually have orphaned a blob.
    let orphan_ids = if needs_blob_gc {
        let ids = ops::unreferenced_blob_ids(state.db.conn()).unwrap_or_default();
        let _ = ops::delete_blob_rows(state.db.conn(), &ids);
        ids
    } else {
        Vec::new()
    };

    match ops::commit(state.db.conn()) {
        Ok(()) => {
            let elapsed = transaction_started.elapsed();
            // One commit, one fsync: every command that really wrote shares the
            // same commit latency. An idempotent replay wrote nothing, so it is
            // not counted.
            for _ in 0..real_commits {
                metrics.record_commit(elapsed);
            }
            for (reply, result) in settled {
                let _ = reply.send(result);
            }
            for id in orphan_ids {
                let path = state.data_root.join(super::blob::rel_path_for(&id));
                if let Err(error) = std::fs::remove_file(&path)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(path = %path.display(), %error, "orphan blob cleanup failed");
                }
            }
            for (session_id, project) in std::mem::take(&mut state.deleted_files) {
                Session::cleanup_deleted_files(&state.data_root, &session_id, project.as_deref());
            }
        }
        Err(error) => {
            let message = error.to_string();
            let _ = ops::rollback(state.db.conn());
            state.deleted_files.clear();
            for session_id in &affected {
                state.live.remove(session_id);
            }
            cleanup_orphan_blob_files(state);
            for (reply, _) in settled {
                let _ = reply.send(Err(LitecodeError::SessionStorage(message.clone())));
            }
        }
    }
}

fn writer_loop(
    path: PathBuf,
    data_root: PathBuf,
    mut rx: mpsc::Receiver<WriteRequest>,
    hooks: Arc<WriterHooks>,
    lifecycle: Arc<AtomicU8>,
    metrics: Arc<WriterMetrics>,
    ready: std::sync::mpsc::Sender<Result<()>>,
) {
    let _alive = WriterAliveGuard::new(Arc::clone(&metrics));
    let _exit = WriterExitGuard {
        lifecycle: Arc::clone(&lifecycle),
        metrics: Arc::clone(&metrics),
    };
    let db = match SharedDb::open_rw(&path) {
        Ok(db) => Rc::new(db),
        Err(e) => {
            tracing::error!(error = %e, "session writer failed to open db");
            lifecycle.store(WriterState::Closed as u8, Ordering::SeqCst);
            let _ = ready.send(Err(LitecodeError::SessionStorage(e.to_string())));
            while let Some(req) = rx.blocking_recv() {
                let _ = req
                    .reply
                    .send(Err(LitecodeError::SessionStorage(e.to_string())));
            }
            return;
        }
    };
    let mut state = WriterRuntime {
        db,
        data_root,
        live: HashMap::new(),
        hooks,
        deleted_files: Vec::new(),
    };
    cleanup_orphan_blob_files(&state);
    // B: a new process has no live turn, so every pending ask is stale. Clear
    // the live-turn marker before seal repair; otherwise a restarted app
    // rehydrates a card no agent is waiting on.
    match crate::session::data::sqlite::pending::clear_all_pending(state.db.conn()) {
        Ok(rows) if rows > 0 => {
            tracing::info!(rows, "cleared pending permissions left by a previous run")
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(
            error = %error,
            "could not clear pending permissions left by a previous run"
        ),
    }
    if let Err(error) = seal_orphaned_in_progress(&state) {
        // Not fatal: a session that cannot be sealed yet is a session that will
        // be sealed when it is next resumed. Refusing to serve writes over it
        // would turn a cosmetic problem into an outage.
        tracing::warn!(error = %error, "could not seal rows left in flight by a previous run");
    }
    if let Err(error) = seal_tail_unanswered_calls(&state) {
        // Same posture as the in-flight seal: a session we cannot repair now is
        // repaired on the next open. The model view still pads the pair.
        tracing::warn!(
            error = %error,
            "could not seal unanswered tool calls left at the tail by a previous run"
        );
    }
    // Ready only once the startup repair has run: callers treat a successful
    // open as "the store is in a servable state", and the repair is part of
    // that state.
    let _ = lifecycle.compare_exchange(
        WriterState::Starting as u8,
        WriterState::Ready as u8,
        Ordering::SeqCst,
        Ordering::SeqCst,
    );
    let _ = ready.send(Ok(()));
    while let Some(req) = rx.blocking_recv() {
        metrics.record_dequeue();
        metrics.record_queue_wait(req.enqueued_at.elapsed());
        if state.hooks.has_active_hooks() {
            // A paused writer parks on this exact command, and an injected fault
            // fires for exactly one command. Batching either would change what
            // the queue-capacity and fault tests observe, so take the plain path.
            state.hooks.wait_if_paused();
            process_request(&mut state, req, &metrics);
            continue;
        }
        let batch = collect_batch(&mut rx, req, &metrics);
        process_batch(&mut state, batch, &metrics);
    }
    let _ = state.db.checkpoint();
}

/// Seal rows the previous process left in flight.
///
/// The session layer promises that a session which has stopped has no
/// `in_progress` rows: a cancelled or failed turn seals its own rows as
/// `Incomplete` + `Final` (`runtime/mod.rs`). A process that *died* cannot keep
/// that promise, so the promise is restored here, at startup, before a single
/// mutation is served. At this moment nothing can be in flight, so every
/// `in_progress` row in the database is an orphan by definition — no age
/// heuristic, no guessing.
///
/// This is precisely the repair the projection refuses to do. Searching only
/// settles history, so a crashed turn's rows are invisible to search until
/// something seals them; leaving them alone would make them invisible forever.
/// Sealing makes them visible, incomplete, and honest about it.
///
/// The repair bypasses normal mutations, so it marks each affected session dirty
/// before sealing. That makes the index run and compare actual searchable keys;
/// the marker itself is only a wake-up hint.
fn seal_orphaned_in_progress(state: &WriterRuntime) -> Result<usize> {
    let ids = ops::sessions_with_in_progress_items(state.db.conn())?;
    let mut sealed = 0usize;
    for id in ids {
        // The repair below changes which rows are searchable, but it bypasses
        // the normal mutation journal. Mark first: an over-marked session only
        // causes one extra reconcile, while a failed mark after a successful
        // seal would leave the row invisible to the index forever.
        ops::mark_session_dirty(state.db.conn(), &id)?;
        let session = Session::resume_shared(Rc::clone(&state.db), state.data_root.clone(), &id)?;
        let seqs = session.seal_in_progress_items()?;
        if !seqs.is_empty() {
            // "This session was interrupted by something that did not get to
            // clean up" is a fact worth being able to look up later.
            tracing::warn!(
                session_id = %id,
                rows = seqs.len(),
                seqs = ?seqs,
                "sealed rows a previous run left in flight"
            );
        }
        sealed += seqs.len();
    }
    if sealed > 0 {
        tracing::info!(rows = sealed, "sealed orphaned in-progress rows at startup");
    }
    Ok(sealed)
}

/// Append an interrupt result for unanswered tool calls that are still the tail.
///
/// A process that dies while a tool is running leaves a final `function_call`
/// and no `function_call_output`. Nothing is executing at startup, so that call
/// will not receive a real result. The agent loop's abort seal cannot run
/// either. This is that seal, for the one shape an append-only log can close
/// honestly: the unanswered calls are a suffix, so the new rows sit immediately
/// after them.
///
/// A call already followed by later history is left alone. Inserting its result
/// at the tail would place a tool result after a later turn, which providers
/// reject. The ephemeral model view still pads that pair in place.
///
/// Runs after [`seal_orphaned_in_progress`]: a call that was still `in_progress`
/// is final by the time we look, and a session that could not be sealed is
/// skipped until the next open.
fn seal_tail_unanswered_calls(state: &WriterRuntime) -> Result<usize> {
    let ids = ops::sessions_with_unanswered_tail_call(state.db.conn())?;
    let mut sealed = 0usize;
    for id in ids {
        // This path appends final, searchable rows outside a SessionMutation.
        // Mark first for the same reason as `seal_orphaned_in_progress`.
        ops::mark_session_dirty(state.db.conn(), &id)?;
        let session = Session::resume_shared(Rc::clone(&state.db), state.data_root.clone(), &id)?;
        let seqs = session.seal_tail_unanswered_calls()?;
        if !seqs.is_empty() {
            tracing::warn!(
                session_id = %id,
                rows = seqs.len(),
                seqs = ?seqs,
                "sealed unanswered tool calls a previous run left at the tail"
            );
        }
        sealed += seqs.len();
    }
    if sealed > 0 {
        tracing::info!(rows = sealed, "sealed unanswered tool calls at startup");
    }
    Ok(sealed)
}

fn cleanup_orphan_blob_files(state: &WriterRuntime) {
    let live_ids = ops::referenced_blob_ids(state.db.conn()).unwrap_or_default();
    if let Err(error) = super::blob::gc_unreferenced(&state.data_root, &live_ids) {
        tracing::warn!(error = %error, "session blob orphan cleanup failed");
    }
}

fn writer_loop_ephemeral(
    uri: String,
    mut rx: mpsc::Receiver<WriteRequest>,
    hooks: Arc<WriterHooks>,
    lifecycle: Arc<AtomicU8>,
    metrics: Arc<WriterMetrics>,
    ready: std::sync::mpsc::Sender<Result<()>>,
) {
    let _alive = WriterAliveGuard::new(Arc::clone(&metrics));
    let _exit = WriterExitGuard {
        lifecycle: Arc::clone(&lifecycle),
        metrics: Arc::clone(&metrics),
    };
    let db = match SharedDb::open_shared_memory(&uri) {
        Ok(db) => {
            let _ = lifecycle.compare_exchange(
                WriterState::Starting as u8,
                WriterState::Ready as u8,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
            let _ = ready.send(Ok(()));
            Rc::new(db)
        }
        Err(e) => {
            lifecycle.store(WriterState::Closed as u8, Ordering::SeqCst);
            let _ = ready.send(Err(LitecodeError::SessionStorage(e.to_string())));
            while let Some(req) = rx.blocking_recv() {
                let _ = req
                    .reply
                    .send(Err(LitecodeError::SessionStorage(e.to_string())));
            }
            return;
        }
    };
    let mut state = WriterRuntime {
        db,
        data_root: std::env::temp_dir().join("litecode"),
        live: HashMap::new(),
        hooks,
        deleted_files: Vec::new(),
    };
    while let Some(req) = rx.blocking_recv() {
        metrics.record_dequeue();
        metrics.record_queue_wait(req.enqueued_at.elapsed());
        if state.hooks.has_active_hooks() {
            state.hooks.wait_if_paused();
            process_request(&mut state, req, &metrics);
            continue;
        }
        let batch = collect_batch(&mut rx, req, &metrics);
        process_batch(&mut state, batch, &metrics);
    }
}

fn execute(
    state: &mut WriterRuntime,
    mutation: SessionMutation,
    metrics: &WriterMetrics,
) -> Result<CommitReceipt> {
    let result = execute_inner(state, mutation, metrics);
    if result.is_err() {
        metrics.record_failed();
    }
    result
}

/// Guards that must pass before a mutation may enter its transaction.
///
/// `Ok(Some(receipt))` = an idempotent replay that already committed; answer with
/// that receipt and start nothing. `Ok(None)` = the mutation may run. `Err` = it
/// is refused (bad batch shape, or a stale CAS revision).
///
/// Shared by the single-command path and by group commit, which calls it inside
/// the batch's open transaction — so a command sees the revision an earlier
/// command in the same batch just wrote.
fn preflight(
    state: &WriterRuntime,
    mutation: &SessionMutation,
    metrics: &WriterMetrics,
) -> Result<Option<CommitReceipt>> {
    if state.hooks.take_fault_if(FaultKind::BeforeBegin) {
        return Err(LitecodeError::SessionStorage(
            "injected fault before begin".into(),
        ));
    }
    if let SessionMutation::UpdateStreamItems { rows, .. } = mutation {
        validate_stream_updates(rows)?;
    }
    if mutation.session_id().is_none()
        && let Some(receipt) = ops::load_operation_by_id(state.db.conn(), mutation.operation_id())?
    {
        return Ok(Some(receipt));
    }
    if let Some(sid) = mutation.session_id() {
        // Structural mutations carry no global revision, so their operation
        // journal is the only replay check. Keep it ahead of the CAS block.
        if matches!(
            mutation,
            SessionMutation::Compact { .. }
        ) && let Some(receipt) =
            ops::load_operation(state.db.conn(), sid, mutation.operation_id())?
        {
            return Ok(Some(receipt));
        }
        if let Some(expected) = mutation.expected_revision() {
            if let Some(receipt) =
                ops::load_operation(state.db.conn(), sid, mutation.operation_id())?
            {
                return Ok(Some(receipt));
            }
            let actual = read::load_revision(state.db.conn(), sid).unwrap_or(0);
            if actual != expected {
                metrics.record_conflict();
                return Err(LitecodeError::SessionConflict { expected, actual });
            }
        }
    }
    Ok(None)
}

fn execute_inner(
    state: &mut WriterRuntime,
    mutation: SessionMutation,
    metrics: &WriterMetrics,
) -> Result<CommitReceipt> {
    // An idempotent replay finished before this call: answer with the receipt
    // that already committed and start no transaction.
    if let Some(receipt) = preflight(state, &mutation, metrics)? {
        return Ok(receipt);
    }
    let can_orphan_blobs = mutation_can_orphan_blobs(&mutation);
    let affected_session = mutation.session_id().map(str::to_owned);
    let transaction_started = Instant::now();
    ops::begin_immediate(state.db.conn())?;
    let result = dispatch(state, mutation);
    match result {
        Ok(receipt) => {
            if state.hooks.take_fault_if(FaultKind::BeforeCommit) {
                let _ = ops::rollback(state.db.conn());
                state.deleted_files.clear();
                if let Some(session_id) = affected_session {
                    state.live.remove(&session_id);
                }
                cleanup_orphan_blob_files(state);
                return Err(LitecodeError::SessionStorage(
                    "injected fault before commit".into(),
                ));
            }
            // Only a delete, a compaction rewrite, or a revert can drop the
            // `session_blob_refs` rows that keep a spilled body alive. Running
            // the O(blobs) `LEFT JOIN` scan on every append was pure overhead.
            let orphan_ids = if can_orphan_blobs {
                let ids = ops::unreferenced_blob_ids(state.db.conn()).unwrap_or_default();
                let _ = ops::delete_blob_rows(state.db.conn(), &ids);
                ids
            } else {
                Vec::new()
            };
            ops::commit(state.db.conn())?;
            metrics.record_commit(transaction_started.elapsed());
            for id in orphan_ids {
                let path = state.data_root.join(super::blob::rel_path_for(&id));
                if let Err(error) = std::fs::remove_file(&path)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(path = %path.display(), %error, "orphan blob cleanup failed");
                }
            }
            for (session_id, project) in std::mem::take(&mut state.deleted_files) {
                Session::cleanup_deleted_files(&state.data_root, &session_id, project.as_deref());
            }
            if state.hooks.take_fault_if(FaultKind::AfterCommit) {
                return Err(LitecodeError::SessionStorage(
                    "injected fault after commit".into(),
                ));
            }
            Ok(receipt)
        }
        Err(e) => {
            let _ = ops::rollback(state.db.conn());
            state.deleted_files.clear();
            // Invalidate cached live session handle on rollback. A rolled-back
            // command must never leave that projection ahead of disk; lazily
            // hydrate it again on the next accepted command.
            if let Some(session_id) = affected_session {
                state.live.remove(&session_id);
            }
            cleanup_orphan_blob_files(state);
            Err(e)
        }
    }
}

/// Record the selected durable bookkeeping **in the caller's transaction**.
///
/// Whatever this writes commits or rolls back with the mutation it describes;
/// content never lands without the receipt or dirty marker its consumers need.
fn bump_receipt(
    state: &WriterRuntime,
    session_id: &str,
    operation_id: &str,
    previous: u64,
    outcome: CommitKind,
) -> Result<CommitReceipt> {
    bump_receipt_with_journal(
        state,
        session_id,
        operation_id,
        previous,
        outcome,
        ops::JournalWrite::Full,
    )
}

/// Revision-neutral CAS: the mutation does not carry a previous revision, so
/// read the current one *inside* the writer transaction and advance from it.
/// Used by structural guards (compact checkpoint / surface replacement) that
/// allow concurrent tail appends.
fn bump_receipt_current(
    state: &WriterRuntime,
    session_id: &str,
    operation_id: &str,
    outcome: CommitKind,
) -> Result<CommitReceipt> {
    let current = read::load_revision(state.db.conn(), session_id)?;
    bump_receipt_with_journal(
        state,
        session_id,
        operation_id,
        current,
        outcome,
        ops::JournalWrite::Full,
    )
}

fn bump_receipt_receipt_only(
    state: &WriterRuntime,
    session_id: &str,
    operation_id: &str,
    previous: u64,
    outcome: CommitKind,
) -> Result<CommitReceipt> {
    bump_receipt_with_journal(
        state,
        session_id,
        operation_id,
        previous,
        outcome,
        ops::JournalWrite::ReceiptOnly,
    )
}

fn bump_receipt_dirty_only(
    state: &WriterRuntime,
    session_id: &str,
    operation_id: &str,
    previous: u64,
    outcome: CommitKind,
) -> Result<CommitReceipt> {
    bump_receipt_with_journal(
        state,
        session_id,
        operation_id,
        previous,
        outcome,
        ops::JournalWrite::DirtyOnly,
    )
}

/// Physical stream checkpoints are not retryable logical commands and do not
/// change searchable state until they settle. They still advance the CAS
/// revision, but leave no durable operation or dirty marker behind.
fn bump_receipt_revision_only(
    state: &WriterRuntime,
    session_id: &str,
    operation_id: &str,
    previous: u64,
    outcome: CommitKind,
) -> Result<CommitReceipt> {
    bump_receipt_with_journal(
        state,
        session_id,
        operation_id,
        previous,
        outcome,
        ops::JournalWrite::None,
    )
}

fn bump_receipt_with_journal(
    state: &WriterRuntime,
    session_id: &str,
    operation_id: &str,
    previous: u64,
    outcome: CommitKind,
    journal: ops::JournalWrite,
) -> Result<CommitReceipt> {
    let receipt = CommitReceipt {
        session_id: session_id.to_string(),
        operation_id: operation_id.to_string(),
        revision: previous + 1,
        outcome,
        preview: None,
        assistant_preview: None,
        working_set: None,
    };
    ops::record_commit(state.db.conn(), &receipt, journal)?;
    Ok(receipt)
}

/// Revision-neutral layout write: report the current CAS revision, never +1.
fn layout_receipt(state: &WriterRuntime, session_id: &str) -> Result<CommitReceipt> {
    Ok(CommitReceipt {
        session_id: session_id.to_string(),
        operation_id: String::new(),
        revision: read::load_revision(state.db.conn(), session_id)?,
        outcome: CommitKind::MetaUpdated,
        preview: None,
        assistant_preview: None,
        working_set: None,
    })
}

/// Folder CRUD is not session-scoped; the receipt is only a completion signal.
fn folder_receipt() -> CommitReceipt {
    CommitReceipt {
        session_id: String::new(),
        operation_id: String::new(),
        revision: 0,
        outcome: CommitKind::MetaUpdated,
        preview: None,
        assistant_preview: None,
        working_set: None,
    }
}

fn validate_stream_updates(rows: &[StreamItemUpdate]) -> Result<()> {
    if rows.is_empty() {
        return Err(LitecodeError::InvalidSessionEvent(
            "UpdateStreamItems: empty batch".into(),
        ));
    }
    if rows.len() > MAX_STREAM_BATCH_ROWS {
        return Err(LitecodeError::InvalidSessionEvent(format!(
            "UpdateStreamItems: {} rows exceeds the {MAX_STREAM_BATCH_ROWS}-row limit",
            rows.len()
        )));
    }
    let mut previous = None;
    for row in rows {
        if let Some(previous) = previous
            && row.seq <= previous
        {
            return Err(LitecodeError::InvalidSessionEvent(format!(
                "UpdateStreamItems: rows must be strictly ordered by seq; {} follows {previous}",
                row.seq
            )));
        }
        previous = Some(row.seq);
    }
    Ok(())
}

fn ensure_live<'a>(state: &'a mut WriterRuntime, session_id: &str) -> Result<&'a mut Session> {
    if !state.live.contains_key(session_id) {
        let session =
            Session::resume_shared(Rc::clone(&state.db), state.data_root.clone(), session_id)?;
        state.live.insert(session_id.to_string(), session);
    }
    Ok(state.live.get_mut(session_id).expect("just inserted"))
}

fn dispatch(state: &mut WriterRuntime, mutation: SessionMutation) -> Result<CommitReceipt> {
    match mutation {
        SessionMutation::Create {
            operation_id,
            project,
            agent_id,
            model_id,
            parent_session_id,
            parent_call_id,
            responsibility,
        } => {
            let session = Session::open_shared(
                Rc::clone(&state.db),
                state.data_root.clone(),
                &project,
                &agent_id,
                model_id.as_deref(),
                parent_session_id.as_deref(),
                parent_call_id.as_deref(),
                &responsibility,
            )?;
            let id = session.id.clone();
            state.live.insert(id.clone(), session);
            bump_receipt(state, &id, &operation_id.0, 0, CommitKind::Created)
        }
        SessionMutation::Apply {
            session_id,
            expected_revision,
            operation_id,
            op,
        } => {
            let commit_kind = {
                let session = ensure_live(state, &session_id)?;
                match session.apply(op)? {
                    ApplyOutcome::Appended(seq) => CommitKind::Appended { seq },
                    ApplyOutcome::Sealed { seq } => CommitKind::Sealed { seqs: vec![seq] },
                    ApplyOutcome::Truncated { anchor } => {
                        CommitKind::Truncated { from_seq: anchor }
                    }
                }
            };
            bump_receipt(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                commit_kind,
            )
        }
        SessionMutation::InsertDetails {
            session_id,
            expected_revision,
            operation_id,
            items,
            turn_id,
        } => {
            {
                let session = ensure_live(state, &session_id)?;
                session.insert_detail_rows_with_turn(&items, &turn_id)?;
            }
            bump_receipt(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::MetaUpdated,
            )
        }
        SessionMutation::PersistItem {
            session_id,
            expected_revision,
            operation_id,
            item,
        } => {
            let seq = {
                let session = ensure_live(state, &session_id)?;
                session.persist_item(&item)?
            };
            bump_receipt(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::Appended { seq },
            )
        }
        SessionMutation::BeginStreamItem {
            session_id,
            expected_revision,
            operation_id,
            item,
            turn_id,
        } => {
            let seq = {
                let session = ensure_live(state, &session_id)?;
                session.begin_stream_item(&item, &turn_id)?
            };
            bump_receipt_revision_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::Appended { seq },
            )
        }
        SessionMutation::UpdateStreamItem {
            session_id,
            expected_revision,
            operation_id,
            seq,
            item,
        } => {
            {
                let session = ensure_live(state, &session_id)?;
                session.update_stream_item(seq, &item)?;
            }
            bump_receipt_revision_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::MetaUpdated,
            )
        }
        SessionMutation::UpdateStreamItems {
            session_id,
            expected_revision,
            operation_id,
            rows,
        } => {
            {
                let session = ensure_live(state, &session_id)?;
                session.update_stream_items(rows)?;
            }
            bump_receipt_revision_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::MetaUpdated,
            )
        }
        SessionMutation::SealStreamItem {
            session_id,
            expected_revision,
            operation_id,
            seq,
            item,
        } => {
            {
                let session = ensure_live(state, &session_id)?;
                session.seal_stream_item(seq, &item)?;
            }
            bump_receipt_dirty_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::Sealed { seqs: vec![seq] },
            )
        }
        SessionMutation::CommitContextBatch {
            session_id,
            expected_revision,
            operation_id,
            entries,
        } => {
            let seqs = {
                let session = ensure_live(state, &session_id)?;
                session.commit_context_batch(&entries)?
            };
            let kind = if seqs.is_empty() {
                CommitKind::Idempotent
            } else {
                CommitKind::AppendedBatch { seqs }
            };
            bump_receipt(state, &session_id, &operation_id.0, expected_revision, kind)
        }
        SessionMutation::AppendPlanExecute {
            session_id,
            expected_revision,
            operation_id,
            item,
        } => {
            let seq = {
                let session = ensure_live(state, &session_id)?;
                session.append_plan_execute(&item)?
            };
            bump_receipt(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::Appended { seq },
            )
        }
        SessionMutation::SealInProgress {
            session_id,
            expected_revision,
            operation_id,
        } => {
            let seqs = {
                let session = ensure_live(state, &session_id)?;
                session.seal_in_progress_items()?
            };
            bump_receipt_dirty_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::Sealed { seqs },
            )
        }
        SessionMutation::CommitTurnDelta {
            session_id,
            expected_revision,
            operation_id,
            mut rows,
            expected_max_seq,
            turn_id,
            result_data,
        } => {
            let (kind, preview, working) = {
                let session = ensure_live(state, &session_id)?;
                let outcome = session.commit_turn_delta_with_orphan_cleanup(
                    &mut rows,
                    &[],
                    expected_max_seq,
                    &turn_id,
                    &result_data,
                )?;
                let working = session.load_working_set()?;
                match outcome {
                    CommitDeltaOutcome::Discarded => (CommitKind::Idempotent, None, working),
                    CommitDeltaOutcome::Applied {
                        sealed_seqs,
                        preview,
                        ..
                    } => {
                        let kind = if sealed_seqs.is_empty() {
                            CommitKind::MetaUpdated
                        } else {
                            CommitKind::Sealed { seqs: sealed_seqs }
                        };
                        (kind, preview, working)
                    }
                }
            };
            let mut receipt =
                bump_receipt(state, &session_id, &operation_id.0, expected_revision, kind)?;
            receipt.preview = preview
                .as_ref()
                .and_then(|patch| patch.user.clone().map(|user| (user, patch.updated_at)));
            receipt.assistant_preview = preview.as_ref().and_then(|patch| {
                patch
                    .assistant
                    .clone()
                    .map(|assistant| (assistant, patch.updated_at))
            });
            receipt.working_set = Some(working);
            Ok(receipt)
        }
        SessionMutation::Compact {
            session_id,
            operation_id,
            summary,
            token_estimate,
            kept_from,
            at,
            expected_prior_checkpoint,
            expected_from,
            usage,
            provider_id,
        } => {
            let seq = {
                let session = ensure_live(state, &session_id)?;
                session.apply_compact_checkpoint_checked(
                    &summary,
                    kept_from.map(|s| s as i64),
                    token_estimate,
                    expected_prior_checkpoint,
                    expected_from,
                    usage.as_ref(),
                    provider_id.as_deref(),
                    at,
                )?
            };
            bump_receipt_current(
                state,
                &session_id,
                &operation_id.0,
                CommitKind::Compacted { seq: seq as u64 },
            )
        }
        SessionMutation::SaveTaskState {
            session_id,
            expected_revision,
            operation_id,
            state: task_state,
        } => {
            {
                let session = ensure_live(state, &session_id)?;
                session.save_task_state(&task_state)?;
            }
            bump_receipt_receipt_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::MetaUpdated,
            )
        }
        SessionMutation::SaveMemory {
            session_id,
            expected_revision,
            operation_id,
            memory,
        } => {
            {
                let session = ensure_live(state, &session_id)?;
                session.save_memory(&memory)?;
            }
            bump_receipt_receipt_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::MetaUpdated,
            )
        }
        SessionMutation::SaveContextMeter {
            session_id,
            expected_revision,
            operation_id,
            meter,
        } => {
            {
                let session = ensure_live(state, &session_id)?;
                session.save_context_meter(&meter)?;
            }
            bump_receipt_receipt_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::MetaUpdated,
            )
        }
        SessionMutation::RecordProviderUsage {
            session_id,
            operation_id: _,
            seq,
            usage_json,
        } => {
            // Side column only. The header body stays final, and this write
            // must not bump the CAS revision or mark the session search-dirty.
            {
                let session = ensure_live(state, &session_id)?;
                session.record_provider_usage(seq, &usage_json)?;
            }
            let revision = read::load_revision(state.db.conn(), &session_id)?;
            Ok(CommitReceipt {
                session_id,
                operation_id: String::new(),
                revision,
                outcome: CommitKind::Idempotent,
                preview: None,
                assistant_preview: None,
                working_set: None,
            })
        }
        SessionMutation::SavePendingPermissions {
            session_id,
            expected_revision,
            operation_id,
            pending,
        } => {
            {
                let _session = ensure_live(state, &session_id)?;
                let conn = state.db.conn();
                crate::session::data::sqlite::pending::clear_pending(conn, &session_id)?;
                for rec in &pending {
                    crate::session::data::sqlite::pending::upsert_pending(conn, rec)?;
                }
            }
            bump_receipt_receipt_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::MetaUpdated,
            )
        }
        SessionMutation::SetAgent {
            session_id,
            expected_revision,
            operation_id,
            agent_id,
        } => {
            {
                let session = ensure_live(state, &session_id)?;
                session.set_agent_id(&agent_id)?;
            }
            bump_receipt_receipt_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::MetaUpdated,
            )
        }
        SessionMutation::SetModel {
            session_id,
            expected_revision,
            operation_id,
            model_id,
        } => {
            {
                let session = ensure_live(state, &session_id)?;
                session.set_model_id(model_id.as_deref())?;
            }
            bump_receipt_receipt_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::MetaUpdated,
            )
        }
        SessionMutation::SetThinkingTier {
            session_id,
            expected_revision,
            operation_id,
            tier,
        } => {
            {
                let session = ensure_live(state, &session_id)?;
                session.set_thinking_tier(tier)?;
            }
            bump_receipt_receipt_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::MetaUpdated,
            )
        }
        SessionMutation::SetContextMode {
            session_id,
            expected_revision,
            operation_id,
            mode,
        } => {
            {
                let session = ensure_live(state, &session_id)?;
                session.set_context_mode(mode)?;
            }
            bump_receipt_receipt_only(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::MetaUpdated,
            )
        }
        SessionMutation::SetTitle {
            session_id,
            operation_id: _,
            title,
        } => {
            folders::set_title(state.db.conn(), &session_id, title.as_deref())?;
            layout_receipt(state, &session_id)
        }
        SessionMutation::SetFolder {
            session_id,
            operation_id: _,
            folder_id,
        } => {
            folders::set_folder(state.db.conn(), &session_id, folder_id.as_deref())?;
            layout_receipt(state, &session_id)
        }
        SessionMutation::SetTrashedTree {
            session_id,
            operation_id: _,
            trashed_at,
        } => {
            folders::set_trashed_tree(state.db.conn(), &session_id, trashed_at)?;
            layout_receipt(state, &session_id)
        }
        SessionMutation::CreateFolder {
            id,
            name,
            operation_id: _,
        } => {
            folders::create_folder(state.db.conn(), &id, &name)?;
            Ok(folder_receipt())
        }
        SessionMutation::RenameFolder {
            id,
            name,
            operation_id: _,
        } => {
            folders::rename_folder(state.db.conn(), &id, &name)?;
            Ok(folder_receipt())
        }
        SessionMutation::DeleteFolder {
            id,
            operation_id: _,
        } => {
            folders::delete_folder(state.db.conn(), &id)?;
            Ok(folder_receipt())
        }
        SessionMutation::ReorderFolders {
            ids,
            operation_id: _,
        } => {
            folders::reorder_folders(state.db.conn(), &ids)?;
            Ok(folder_receipt())
        }
        SessionMutation::Delete {
            session_id,
            expected_revision,
            operation_id,
        } => {
            let parent_link = Session::parent_link_on(state.db.conn(), &session_id)?;
            let deleted = Session::delete_on(state.db.conn(), &session_id)?;
            // WP-091 R7: the surviving parent keeps a tombstone for this child.
            if let Some((parent_id, call_id)) = parent_link {
                Session::record_deleted_child_on(
                    state.db.conn(),
                    &parent_id,
                    &call_id,
                    &session_id,
                )?;
            }
            state.live.remove(&session_id);
            // The files go after the commit, not during it.
            state.deleted_files.extend(deleted);
            bump_receipt(
                state,
                &session_id,
                &operation_id.0,
                expected_revision,
                CommitKind::Deleted,
            )
        }
    }
}
