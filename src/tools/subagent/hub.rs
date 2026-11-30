//! Completion routing client for child Session turns.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use tokio::sync::broadcast;

use crate::session::SessionService;
use crate::session::live::LifecycleEvent;

use super::jobs::{CompletionInbox, CompletionRef, NoticeInbox, ParentNotice};

type ExitHandler = Arc<dyn Fn(CompletionRef) + Send + Sync>;

pub struct SubagentHub {
    pub completions: Arc<CompletionInbox>,
    /// WP-090 K5: non-waking parent notices (separate from completions).
    notices: Arc<NoticeInbox>,
    service: Mutex<Option<Weak<SessionService>>>,
    exit_handler: Arc<Mutex<Option<ExitHandler>>>,
}

impl Default for SubagentHub {
    fn default() -> Self {
        Self::new()
    }
}

impl SubagentHub {
    pub fn new() -> Self {
        Self {
            completions: Arc::new(CompletionInbox::default()),
            notices: Arc::new(NoticeInbox::default()),
            service: Mutex::new(None),
            exit_handler: Arc::new(Mutex::new(None)),
        }
    }

    pub fn attach_service(&self, service: Arc<SessionService>) {
        let rx = service.subscribe_lifecycle();
        let weak = Arc::downgrade(&service);
        let mut slot = self.service.lock().expect("hub service lock");
        let first = slot.is_none();
        *slot = Some(weak.clone());
        drop(slot);
        if first {
            spawn_completion_router(
                rx,
                Router::new(
                    Arc::clone(&self.completions),
                    Arc::clone(&self.notices),
                    weak,
                    Arc::clone(&self.exit_handler),
                ),
            );
        }
    }

    pub fn set_exit_handler(&self, handler: ExitHandler) {
        *self.exit_handler.lock().expect("exit handler lock") = Some(handler);
    }

    pub fn clear_exit_handler(&self) {
        *self.exit_handler.lock().expect("exit handler lock") = None;
        *self.service.lock().expect("hub service lock") = None;
    }

    pub fn purge_parent(&self, parent_session_id: &str) {
        self.completions.purge_parent(parent_session_id);
        self.notices.purge_parent(parent_session_id);
    }

    /// Drops completions for `child_id`. Notices *about* the child are kept so
    /// a ChildDeleted written by the delete flow is not eaten by that flow.
    pub fn forget_child(&self, child_id: &str) {
        self.completions.forget_child(child_id);
    }

    pub fn has_pending(&self, parent_session_id: &str) -> bool {
        self.completions.pending(parent_session_id)
    }

    pub fn take_completions(&self, parent_session_id: &str) -> Vec<CompletionRef> {
        self.completions.take_all(parent_session_id)
    }

    pub fn restore_completions(&self, parent_session_id: &str, completions: Vec<CompletionRef>) {
        self.completions
            .restore_front(parent_session_id, completions);
    }

    /// Write a notice into the parent's notice mailbox. NEVER wakes the parent:
    /// no exit handler, no CompletionInbox, no `has_pending`, no auto-turn.
    /// Identical queued notices are not duplicated. Empty parent id → no-op.
    pub fn notify_parent_no_wake(&self, parent_session_id: &str, notice: ParentNotice) {
        if parent_session_id.is_empty() || notice.child_session_id().is_empty() {
            return;
        }
        self.notices.push(parent_session_id, notice);
    }

    /// Step-seam consumption (Runtime exec only).
    pub fn take_notices(&self, parent_session_id: &str) -> Vec<ParentNotice> {
        self.notices.take_all(parent_session_id)
    }

    pub fn restore_notices(&self, parent_session_id: &str, notices: Vec<ParentNotice>) {
        self.notices.restore_front(parent_session_id, notices);
    }

    /// Observation/tests only; never part of wake decisions.
    pub fn has_notices(&self, parent_session_id: &str) -> bool {
        self.notices.pending(parent_session_id)
    }
}

/// Router state. `delivered` remembers the last routed turn per child so a
/// `Lagged` rescan (R11) redelivers only what was missed.
struct Router {
    completions: Arc<CompletionInbox>,
    notices: Arc<NoticeInbox>,
    service: Weak<SessionService>,
    exit_handler: Arc<Mutex<Option<ExitHandler>>>,
    delivered: HashMap<String, String>,
}

impl Router {
    fn new(
        completions: Arc<CompletionInbox>,
        notices: Arc<NoticeInbox>,
        service: Weak<SessionService>,
        exit_handler: Arc<Mutex<Option<ExitHandler>>>,
    ) -> Self {
        Self {
            completions,
            notices,
            service,
            exit_handler,
            delivered: HashMap::new(),
        }
    }

    /// WP-098 R-W: a cancelled turn lands in the mailbox (overwriting any
    /// unread older result) but never runs the exit handler / wakes the parent.
    fn deliver(&mut self, completion: CompletionRef) {
        self.delivered.insert(
            completion.child_session_id.clone(),
            completion.turn_id.clone(),
        );
        let cancelled = completion.cancelled;
        self.completions.push(completion.clone());
        if cancelled {
            return;
        }
        if let Some(handler) = self.exit_handler.lock().expect("exit handler lock").clone() {
            handler(completion);
        }
    }

    /// Returns false when the channel is closed.
    fn handle(&mut self, received: Result<LifecycleEvent, broadcast::error::RecvError>) -> bool {
        match received {
            Ok(LifecycleEvent::TurnFinished {
                session_id,
                progress,
                reason,
                cancelled_by,
            }) => {
                let Some(service) = self.service.upgrade() else {
                    return false;
                };
                let Ok(meta) = service.meta(&session_id) else {
                    return true;
                };
                let Some(parent_session_id) = meta.parent_session_id else {
                    return true;
                };
                self.deliver(CompletionRef {
                    parent_session_id,
                    child_session_id: session_id,
                    turn_id: progress.turn_id,
                    cancelled: reason.as_deref() == Some("cancelled"),
                    cancelled_by,
                });
            }
            Ok(LifecycleEvent::SessionRemoved { session_id, .. }) => {
                self.completions.purge_parent(&session_id);
                self.completions.forget_child(&session_id);
                self.notices.purge_parent(&session_id);
                self.delivered.remove(&session_id);
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::warn!(skipped, "subagent completion router lagged; rescanning");
                self.rescan();
            }
            Err(broadcast::error::RecvError::Closed) => return false,
        }
        true
    }

    /// R11: redeliver the latest durable turn of every idle in-memory child
    /// whose turn id differs from the last routed one. CompletionInbox dedups
    /// (child, turn), and `delivered` prevents repeat wakes.
    fn rescan(&mut self) {
        let Some(service) = self.service.upgrade() else {
            return;
        };
        let mut children = service.idle_child_session_ids();
        children.sort();
        for (child, parent) in children {
            let Ok(Some((turn_id, reason, cancelled_by))) = service.latest_turn_end(&child)
            else {
                continue;
            };
            if self.delivered.get(&child) == Some(&turn_id) {
                continue;
            }
            self.deliver(CompletionRef {
                parent_session_id: parent,
                child_session_id: child,
                turn_id,
                cancelled: reason == "cancelled",
                cancelled_by,
            });
        }
    }
}

fn spawn_completion_router(mut rx: broadcast::Receiver<LifecycleEvent>, mut router: Router) {
    if let Err(error) = std::thread::Builder::new()
        .name("subagent-completion-router".into())
        .spawn(move || while router.handle(rx.blocking_recv()) {})
    {
        tracing::error!(%error, "failed to spawn subagent completion router");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TurnGuard;
    use crate::session::SessionManager;

    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn fixture() -> (tempfile::TempDir, Arc<SessionManager>, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let sessions = Arc::new(SessionManager::new_for_test(
            Arc::new(TurnGuard::new()),
            dir.path().join("sessions.db").to_str().unwrap().to_string(),
        ));
        let parent = sessions
            .open_session("/proj", "default", None)
            .await
            .unwrap();
        let child = sessions
            .open_child_session("/proj", "reviewer", None, &parent, "call-1")
            .await
            .unwrap();
        (dir, sessions, parent, child)
    }

    fn counting_router(service: Arc<SessionService>) -> (Router, Arc<AtomicUsize>) {
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let handler: ExitHandler = Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        let router = Router::new(
            Arc::new(CompletionInbox::default()),
            Arc::new(NoticeInbox::default()),
            Arc::downgrade(&service),
            Arc::new(Mutex::new(Some(handler))),
        );
        (router, wakes)
    }

    async fn append_turn_end(sessions: &SessionManager, sid: &str, turn: &str) {
        sessions
            .apply(
                sid,
                crate::session::store::SessionApply::Append(crate::session::EventDraft {
                    time: 1,
                    event_type: crate::session::EventType::TurnEnd,
                    data: serde_json::json!({"turn": turn, "reason": "completed", "final_text": "ok"}),
                    surface_op: None,
                    source_seqs: None,
                    ignorable: false,
                    state: crate::session::LogState::Final,
                }),
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn hub_lagged_rescan_dedups_per_child() {
        let (_dir, sessions, parent, child) = fixture().await;
        let (mut router, wakes) =
            counting_router(Arc::new(SessionService::new(Arc::clone(&sessions))));
        append_turn_end(&sessions, &child, "t1").await;
        assert!(router.handle(Err(broadcast::error::RecvError::Lagged(1))));
        // Simulate a restart that lost `delivered` while the result is unread.
        router.delivered.clear();
        assert!(router.handle(Err(broadcast::error::RecvError::Lagged(1))));
        assert_eq!(
            router.completions.take_all(&parent).len(),
            1,
            "unread same turn is not duplicated"
        );
        // Wake count still rises on the replay (ISSUE-054 remains partial).
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }
}
