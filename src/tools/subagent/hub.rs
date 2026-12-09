//! Autonomous subagent event provider: translates child lifecycle events directly
//! into `SessionService::deliver_context` one-shot events (zero memory mailbox).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use tokio::sync::broadcast;

use crate::session::SessionService;
use crate::session::context_box::{ContextDelivery, ContextDisplay, ContextEventBody, WakePolicy};
use crate::session::live::LifecycleEvent;
use crate::types::StopOrigin;

use super::jobs::CompletionRef;
use super::status;

pub struct SubagentHub {
    service: Mutex<Option<Weak<SessionService>>>,
    consumed: Arc<Mutex<HashMap<String, String>>>,
}

impl Default for SubagentHub {
    fn default() -> Self {
        Self::new()
    }
}

impl SubagentHub {
    pub fn new() -> Self {
        Self {
            service: Mutex::new(None),
            consumed: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn attach_service(&self, service: Arc<SessionService>) {
        let weak = Arc::downgrade(&service);
        let mut slot = self.service.lock().expect("hub service lock");
        if slot.as_ref().and_then(Weak::upgrade).is_some() {
            return;
        }
        *slot = Some(weak.clone());
        drop(slot);
        let mut router = Router::new(weak, Arc::clone(&self.consumed));
        service.on_lifecycle(move |event| router.handle(event));
    }

    pub fn clear_exit_handler(&self) {
        *self.service.lock().expect("hub service lock") = None;
    }

    /// Clean up hub state when a session is removed. Context boxes are cleared by SessionManager.
    pub fn purge_parent(&self, _parent_session_id: &str) {}

    /// Clean up hub state when a child is removed.
    pub fn forget_child(&self, child_id: &str) {
        self.consumed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(child_id);
    }

    /// Mark a child turn as consumed by `subagent.wait` and retract any pending `ctx/event`.
    pub fn consume_child_turn(
        &self,
        parent_session_id: &str,
        child_session_id: &str,
        turn_id: &str,
    ) {
        if child_session_id.is_empty() || turn_id.is_empty() {
            return;
        }
        self.consumed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(child_session_id.to_string(), turn_id.to_string());
        if let Some(service) = self.service() {
            retract_child_turn_events(&service, parent_session_id, child_session_id, turn_id);
        }
    }

    fn service(&self) -> Option<Arc<SessionService>> {
        self.service
            .lock()
            .expect("hub service lock")
            .as_ref()
            .and_then(Weak::upgrade)
    }

    /// Directly deliver a child-stopped one-shot event to `parent_session_id` (no wake).
    pub fn notify_child_stopped(
        &self,
        parent_session_id: &str,
        child_session_id: &str,
        turn_id: Option<&str>,
        by: StopOrigin,
    ) {
        if parent_session_id.is_empty() || child_session_id.is_empty() {
            return;
        }
        let Some(service) = self.service() else {
            return;
        };
        let (agent, _) = status::session_labels(&service, child_session_id);
        let delivery = format_child_stopped_delivery(
            child_session_id,
            agent.as_deref(),
            turn_id,
            by,
        );
        service.deliver_context(parent_session_id, delivery);
    }

    /// Directly deliver a child-deleted one-shot event to `parent_session_id` (no wake).
    pub fn notify_child_deleted(
        &self,
        parent_session_id: &str,
        child_session_id: &str,
        agent: Option<&str>,
        by: StopOrigin,
    ) {
        if parent_session_id.is_empty() || child_session_id.is_empty() {
            return;
        }
        let Some(service) = self.service() else {
            return;
        };
        let delivery = format_child_deleted_delivery(child_session_id, agent, by);
        service.deliver_context(parent_session_id, delivery);
    }
}

pub fn settled_event_id(child_session_id: &str, turn_id: &str) -> String {
    format!("subagent:settled:{child_session_id}:{turn_id}")
}

pub fn stopped_event_id(child_session_id: &str, turn_id: &str) -> String {
    format!("subagent:stopped:{child_session_id}:{turn_id}")
}

pub fn retract_child_turn_events(
    service: &SessionService,
    parent_session_id: &str,
    child_session_id: &str,
    turn_id: &str,
) {
    if parent_session_id.is_empty() || child_session_id.is_empty() || turn_id.is_empty() {
        return;
    }
    service.retract_pending_context_event(
        parent_session_id,
        &settled_event_id(child_session_id, turn_id),
    );
    service.retract_pending_context_event(
        parent_session_id,
        &stopped_event_id(child_session_id, turn_id),
    );
}

fn child_replace_key(child_session_id: &str) -> String {
    format!("subagent:child:{child_session_id}")
}

fn child_who(child_session_id: &str, agent: Option<&str>) -> String {
    agent
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| child_session_id.chars().take(8).collect())
}

pub fn format_child_settled_delivery(
    service: &SessionService,
    completion: &CompletionRef,
) -> ContextDelivery {
    let (agent, _) = status::session_labels(service, &completion.child_session_id);
    if completion.cancelled {
        let by = completion.cancelled_by.unwrap_or(StopOrigin::User);
        return format_child_stopped_delivery(
            &completion.child_session_id,
            agent.as_deref(),
            Some(&completion.turn_id),
            by,
        );
    }

    let reason = service
        .turn_result(&completion.child_session_id, &completion.turn_id)
        .map(|result| result.reason)
        .unwrap_or_else(|_| "unknown".into());
    let detail = status::format_batch_results(service, std::slice::from_ref(completion));
    let text = format!("source: subagent\n{}", detail.trim());
    let who = child_who(&completion.child_session_id, agent.as_deref());
    let summary = format!("subagent settled · {who} · {reason}");

    ContextDelivery::Event {
        body: ContextEventBody {
            source: "subagent".into(),
            event_id: format!(
                "subagent:settled:{}:{}",
                completion.child_session_id, completion.turn_id
            ),
            text,
            visible: true,
            display: Some(ContextDisplay {
                summary,
                target_session_id: Some(completion.child_session_id.clone()),
            }),
        },
        replace_key: Some(child_replace_key(&completion.child_session_id)),
        wake: WakePolicy::WakeIfWatched,
    }
}

pub fn format_child_stopped_delivery(
    child_session_id: &str,
    agent: Option<&str>,
    turn_id: Option<&str>,
    by: StopOrigin,
) -> ContextDelivery {
    let reason = format!("stopped by {}", by.as_str());
    let mut text = format!(
        "source: subagent\nstatus: stopped\nchild_session_id: {child_session_id}\nreason: {reason}\n"
    );
    if let Some(turn_id) = turn_id.filter(|value| !value.is_empty()) {
        text.push_str(&format!("turn_id: {turn_id}\n"));
    }
    if let Some(agent) = agent.filter(|value| !value.is_empty()) {
        text.push_str(&format!("agent: {agent}\n"));
    }
    let who = child_who(child_session_id, agent);
    let event_id = match turn_id.filter(|value| !value.is_empty()) {
        Some(tid) => format!("subagent:stopped:{child_session_id}:{tid}"),
        None => format!("subagent:stopped:{child_session_id}:{}", by.as_str()),
    };
    ContextDelivery::Event {
        body: ContextEventBody {
            source: "subagent".into(),
            event_id,
            text: text.trim_end().to_string(),
            visible: true,
            display: Some(ContextDisplay {
                summary: format!("subagent stopped · {who} · {reason}"),
                target_session_id: Some(child_session_id.to_string()),
            }),
        },
        replace_key: Some(child_replace_key(child_session_id)),
        wake: WakePolicy::NoWake,
    }
}

pub fn format_child_deleted_delivery(
    child_session_id: &str,
    agent: Option<&str>,
    by: StopOrigin,
) -> ContextDelivery {
    let reason = format!("deleted by {}", by.as_str());
    let mut text = format!(
        "source: subagent\nstatus: deleted\nchild_session_id: {child_session_id}\nreason: {reason}\n"
    );
    if let Some(agent) = agent.filter(|value| !value.is_empty()) {
        text.push_str(&format!("agent: {agent}\n"));
    }
    let who = child_who(child_session_id, agent);
    ContextDelivery::Event {
        body: ContextEventBody {
            source: "subagent".into(),
            event_id: format!("subagent:deleted:{child_session_id}"),
            text: text.trim_end().to_string(),
            visible: true,
            display: Some(ContextDisplay {
                summary: format!("subagent deleted · {who} · {reason}"),
                target_session_id: None,
            }),
        },
        replace_key: Some(child_replace_key(child_session_id)),
        wake: WakePolicy::NoWake,
    }
}

/// Router state. `delivered` tracks the last routed turn per child so `Lagged`
/// rescans redeliver only what was missed.
struct Router {
    service: Weak<SessionService>,
    delivered: HashMap<String, String>,
    consumed: Arc<Mutex<HashMap<String, String>>>,
}

impl Router {
    fn new(service: Weak<SessionService>, consumed: Arc<Mutex<HashMap<String, String>>>) -> Self {
        Self {
            service,
            delivered: HashMap::new(),
            consumed,
        }
    }

    fn deliver(&mut self, service: &SessionService, completion: CompletionRef) {
        if self
            .consumed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&completion.child_session_id)
            == Some(&completion.turn_id)
        {
            return;
        }
        if self.delivered.get(&completion.child_session_id) == Some(&completion.turn_id) {
            return;
        }
        self.delivered.insert(
            completion.child_session_id.clone(),
            completion.turn_id.clone(),
        );
        let delivery = format_child_settled_delivery(service, &completion);
        service.deliver_context(&completion.parent_session_id, delivery);
    }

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
                self.deliver(
                    &service,
                    CompletionRef {
                        parent_session_id,
                        child_session_id: session_id,
                        turn_id: progress.turn_id,
                        cancelled: reason.as_deref() == Some("cancelled"),
                        cancelled_by,
                    },
                );
            }
            Ok(LifecycleEvent::SessionRemoved { session_id, .. }) => {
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

    fn rescan(&mut self) {
        let Some(service) = self.service.upgrade() else {
            return;
        };
        let mut children = service.idle_child_session_ids();
        children.sort();
        for (child, parent) in children {
            let Ok(Some((turn_id, reason, cancelled_by))) = service.latest_turn_end(&child) else {
                continue;
            };
            if self.delivered.get(&child) == Some(&turn_id) {
                continue;
            }
            self.deliver(
                &service,
                CompletionRef {
                    parent_session_id: parent,
                    child_session_id: child,
                    turn_id,
                    cancelled: reason == "cancelled",
                    cancelled_by,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TurnGuard;
    use crate::session::SessionManager;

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
    async fn hub_lagged_rescan_delivers_idempotently_to_context_box() {
        let (_dir, sessions, parent, child) = fixture().await;
        let service = Arc::new(SessionService::new(Arc::clone(&sessions)));
        let mut router = Router::new(
            Arc::downgrade(&service),
            Arc::new(Mutex::new(HashMap::new())),
        );
        append_turn_end(&sessions, &child, "t1").await;
        let router = tokio::task::spawn_blocking(move || {
            assert!(router.handle(Err(broadcast::error::RecvError::Lagged(1))));
            router.delivered.clear();
            assert!(router.handle(Err(broadcast::error::RecvError::Lagged(1))));
            router
        })
        .await
        .unwrap();
        drop(router);
        drop(service);
        let (_, staged) = sessions.peek_context_box(&parent);
        assert_eq!(staged.len(), 1, "same child turn must dedup in context box");
        assert!(sessions.has_waking_context(&parent));
    }
}
