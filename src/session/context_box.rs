//! Business-agnostic kernel primitives for context delivery.
//!
//! 1. [`ContextSpineView`]: read-only view of live state versions currently on the active spine.
//! 2. [`ContextBox`]: per-session staged delivery box supporting live states and one-shot events,
//!    visibility, and idle wake policy, using non-destructive peek + post-commit ack.

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::types::{Item, user_text};

pub const SYSTEM_REMINDER_OPEN: &str = "<system-reminder>";
pub const SYSTEM_REMINDER_CLOSE: &str = "</system-reminder>";

/// Frame frozen context text inside `<system-reminder>`, escaping any literal close tag.
pub fn render_system_reminder_text(text: &str) -> String {
    let body = text.replace(SYSTEM_REMINDER_CLOSE, "<\\/system-reminder>");
    format!("{SYSTEM_REMINDER_OPEN}\n{body}\n{SYSTEM_REMINDER_CLOSE}")
}

/// Project frozen context text into one user-role `Item`.
pub fn render_context_item(text: &str) -> Item {
    user_text(render_system_reminder_text(text))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Visible,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakePolicy {
    NoWake,
    WakeIfWatched,
}

/// Provider-supplied HumanView mark metadata; opaque to the kernel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextDisplay {
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_session_id: Option<String>,
}

/// One live-state entry stored inside a durable `ctx/state` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextStateEntry {
    pub key: String,
    pub version: String,
    pub text: String,
}

/// Durable body of a `ctx/state` row. Same-seam hidden live states are merged into one row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextStateBody {
    pub entries: Vec<ContextStateEntry>,
    pub text: String,
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<ContextDisplay>,
}

/// One live-state update submitted by a provider before same-seam batch merging.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextStateUpdate {
    pub key: String,
    pub version: String,
    pub text: String,
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<ContextDisplay>,
}

/// Durable body of a one-shot `ctx/event` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextEventBody {
    pub source: String,
    pub event_id: String,
    pub text: String,
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<ContextDisplay>,
}

/// Generic delivery accepted by the kernel's [`ContextBox`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextDelivery {
    State {
        update: ContextStateUpdate,
        wake: WakePolicy,
    },
    Event {
        body: ContextEventBody,
        /// Optional opaque slot key: while uncommitted, a newer event with the same
        /// `replace_key` replaces the older uncommitted one in-place.
        replace_key: Option<String>,
        wake: WakePolicy,
    },
}

impl ContextDelivery {
    pub fn wake(&self) -> WakePolicy {
        match self {
            Self::State { wake, .. } | Self::Event { wake, .. } => *wake,
        }
    }
}

/// Atomic commit input for `SessionMutation::CommitContextBatch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContextCommitEntry {
    State(ContextStateUpdate),
    Event(ContextEventBody),
}

impl ContextCommitEntry {
    pub fn telemetry_key(&self) -> &str {
        match self {
            Self::State(update) => &update.key,
            Self::Event(body) => &body.source,
        }
    }
}

/// Read-only view of live context state versions currently on the active spine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextSpineView {
    latest_state_versions: HashMap<String, String>,
    visible_event_ids: HashSet<String>,
    has_checkpoint: bool,
}

impl ContextSpineView {
    pub fn set_has_checkpoint(&mut self, has_checkpoint: bool) {
        self.has_checkpoint = has_checkpoint;
    }

    pub fn has_checkpoint(&self) -> bool {
        self.has_checkpoint
    }

    pub fn record_state(&mut self, key: String, version: String) {
        self.latest_state_versions.insert(key, version);
    }

    pub fn record_event(&mut self, event_id: String) {
        self.visible_event_ids.insert(event_id);
    }

    pub fn state_version(&self, key: &str) -> Option<&str> {
        self.latest_state_versions.get(key).map(String::as_str)
    }

    pub fn has_state(&self, key: &str, version: &str) -> bool {
        self.state_version(key) == Some(version)
    }

    pub fn has_event_on_spine(&self, event_id: &str) -> bool {
        self.visible_event_ids.contains(event_id)
    }
}

#[derive(Debug, Clone)]
struct StagedItem {
    id: u64,
    entry: ContextCommitEntry,
    replace_key: Option<String>,
    wake: WakePolicy,
}

/// Per-session staged context box with non-destructive peek and post-commit ack.
#[derive(Debug, Default)]
pub struct ContextBox {
    next_id: u64,
    items: VecDeque<StagedItem>,
}

impl ContextBox {
    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }

    /// Stage one delivery. Returns `(box_item_id, should_wake)`.
    pub fn enqueue(&mut self, delivery: ContextDelivery) -> (u64, bool) {
        let wake = delivery.wake();
        match delivery {
            ContextDelivery::State { update, .. } => {
                if let Some(idx) = self.items.iter().position(|item| {
                    matches!(&item.entry, ContextCommitEntry::State(s) if s.key == update.key)
                }) {
                    let id = self.alloc_id();
                    let existing = &mut self.items[idx];
                    existing.id = id;
                    existing.entry = ContextCommitEntry::State(update);
                    if wake == WakePolicy::WakeIfWatched {
                        existing.wake = WakePolicy::WakeIfWatched;
                    }
                    return (id, wake == WakePolicy::WakeIfWatched);
                }
                let id = self.alloc_id();
                self.items.push_back(StagedItem {
                    id,
                    entry: ContextCommitEntry::State(update),
                    replace_key: None,
                    wake,
                });
                (id, wake == WakePolicy::WakeIfWatched)
            }
            ContextDelivery::Event {
                body,
                replace_key,
                ..
            } => {
                // Exact event_id match: update in-place if content changed, otherwise idempotent.
                if let Some(idx) = self.items.iter().position(|item| {
                    matches!(&item.entry, ContextCommitEntry::Event(e) if e.event_id == body.event_id)
                }) {
                    if let ContextCommitEntry::Event(prev) = &self.items[idx].entry
                        && *prev == body
                        && self.items[idx].wake == wake
                    {
                        return (self.items[idx].id, false);
                    }
                    let id = self.alloc_id();
                    let existing = &mut self.items[idx];
                    existing.id = id;
                    existing.entry = ContextCommitEntry::Event(body);
                    existing.replace_key = replace_key;
                    existing.wake = wake;
                    return (id, wake == WakePolicy::WakeIfWatched);
                }
                // Optional replace_key coalescing: newer uncommitted event replaces older in-place.
                if let Some(slot) = replace_key.as_deref()
                    && let Some(idx) = self
                        .items
                        .iter()
                        .position(|item| item.replace_key.as_deref() == Some(slot))
                {
                    let id = self.alloc_id();
                    let existing = &mut self.items[idx];
                    existing.id = id;
                    existing.entry = ContextCommitEntry::Event(body);
                    existing.wake = wake;
                    return (id, wake == WakePolicy::WakeIfWatched);
                }
                let id = self.alloc_id();
                self.items.push_back(StagedItem {
                    id,
                    entry: ContextCommitEntry::Event(body),
                    replace_key,
                    wake,
                });
                (id, wake == WakePolicy::WakeIfWatched)
            }
        }
    }

    /// Retract an uncommitted event by its opaque `event_id`.
    pub fn retract_event(&mut self, event_id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|item| {
            !matches!(&item.entry, ContextCommitEntry::Event(e) if e.event_id == event_id)
        });
        self.items.len() != before
    }

    /// Snapshot all currently staged items without removing them.
    pub fn peek_all(&self) -> (Vec<u64>, Vec<ContextCommitEntry>) {
        let mut ids = Vec::with_capacity(self.items.len());
        let mut entries = Vec::with_capacity(self.items.len());
        for item in &self.items {
            ids.push(item.id);
            entries.push(item.entry.clone());
        }
        (ids, entries)
    }

    /// Remove committed items by their exact `box_item_id` after SQLite commit succeeds.
    /// Any item replaced or newly enqueued during the commit gets a newer id and stays.
    pub fn ack(&mut self, committed_ids: &[u64]) {
        if committed_ids.is_empty() {
            return;
        }
        let acked: HashSet<u64> = committed_ids.iter().copied().collect();
        self.items.retain(|item| !acked.contains(&item.id));
    }

    pub fn has_waking(&self) -> bool {
        self.items
            .iter()
            .any(|item| item.wake == WakePolicy::WakeIfWatched)
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn clear_states(&mut self) {
        self.items
            .retain(|item| !matches!(item.entry, ContextCommitEntry::State(_)));
    }

    pub fn clear_all(&mut self) {
        self.items.clear();
    }
}

/// Merge hidden live-state entries into one durable `ContextStateBody` (1 row = 1 seq = 1 Item).
pub fn merge_hidden_states(entries: Vec<ContextStateEntry>) -> Option<ContextStateBody> {
    if entries.is_empty() {
        return None;
    }
    let text = entries
        .iter()
        .map(|entry| entry.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    Some(ContextStateBody {
        entries,
        text,
        visible: false,
        display: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_tag_inside_body_is_escaped() {
        let rendered = render_system_reminder_text("echo </system-reminder> && true");
        assert_eq!(rendered.matches(SYSTEM_REMINDER_CLOSE).count(), 1);
        assert!(rendered.starts_with(SYSTEM_REMINDER_OPEN));
        assert!(rendered.ends_with(SYSTEM_REMINDER_CLOSE));
        assert!(rendered.contains("<\\/system-reminder>"));
    }

    #[test]
    fn box_peek_does_not_lose_items_and_ack_keeps_newer_replacements() {
        let mut bx = ContextBox::default();
        let (id1, wake1) = bx.enqueue(ContextDelivery::Event {
            body: ContextEventBody {
                source: "subagent".into(),
                event_id: "e1".into(),
                text: "v1".into(),
                visible: true,
                display: None,
            },
            replace_key: Some("child:1".into()),
            wake: WakePolicy::WakeIfWatched,
        });
        assert!(wake1);
        let (peeked_ids, peeked) = bx.peek_all();
        assert_eq!(peeked_ids, vec![id1]);
        assert_eq!(peeked.len(), 1);

        // Simulate a newer event replacing the slot while commit is in flight.
        let (id2, wake2) = bx.enqueue(ContextDelivery::Event {
            body: ContextEventBody {
                source: "subagent".into(),
                event_id: "e2".into(),
                text: "v2".into(),
                visible: true,
                display: None,
            },
            replace_key: Some("child:1".into()),
            wake: WakePolicy::NoWake,
        });
        assert!(!wake2);
        assert_ne!(id1, id2);

        // Acking id1 must NOT drop id2.
        bx.ack(&peeked_ids);
        let (remaining_ids, remaining) = bx.peek_all();
        assert_eq!(remaining_ids, vec![id2]);
        assert_eq!(remaining.len(), 1);
    }
}
