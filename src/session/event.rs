//! Session log envelope: `seq` is identity and order. Payload remains Responses [`Item`].

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::context_box::{ContextEventBody, ContextStateBody, render_context_item};
use crate::types::{Item, LitecodeError, Result, item_text_preview};

use super::model::{CompactedBody, LogState, SessionKind};
use super::surface::{Surface, SurfaceOp, apply_plan, plan_surface};
use super::working::{CompactionCheckpoint, WorkingPayload};
use crate::authority::responses::MessageItem;

/// Monotonic log position. Never rewritten, never reused.
pub type Seq = u64;

/// Discriminator stored as the mental-model `type` strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventType {
    ItemUser,
    ItemAssistant,
    ItemToolCall,
    ItemToolResult,
    Compacted,
    ContextState,
    ContextEvent,
    LegacyReminder(String),
    PlanExecute,
    TurnStart,
    TurnEnd,
    RequestHeader,
    Unknown(String),
}

impl Serialize for EventType {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for EventType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::from_str_name(&s))
    }
}

impl EventType {
    pub fn from_str_name(s: &str) -> Self {
        match s {
            "item/user" => Self::ItemUser,
            "item/assistant" => Self::ItemAssistant,
            "item/tool_call" => Self::ItemToolCall,
            "item/tool_result" => Self::ItemToolResult,
            "compacted" => Self::Compacted,
            "ctx/state" => Self::ContextState,
            "ctx/event" => Self::ContextEvent,
            "plan/execute" => Self::PlanExecute,
            "turn/start" => Self::TurnStart,
            "turn/end" => Self::TurnEnd,
            "request/header" => Self::RequestHeader,
            other => {
                if other.starts_with("reminder/") {
                    Self::LegacyReminder(other.to_string())
                } else {
                    Self::Unknown(other.to_string())
                }
            }
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::ItemUser => "item/user",
            Self::ItemAssistant => "item/assistant",
            Self::ItemToolCall => "item/tool_call",
            Self::ItemToolResult => "item/tool_result",
            Self::Compacted => "compacted",
            Self::ContextState => "ctx/state",
            Self::ContextEvent => "ctx/event",
            Self::LegacyReminder(kind) => kind.as_str(),
            Self::PlanExecute => "plan/execute",
            Self::TurnStart => "turn/start",
            Self::TurnEnd => "turn/end",
            Self::RequestHeader => "request/header",
            Self::Unknown(s) => s.as_str(),
        }
    }

    pub fn is_surface_eligible(&self) -> bool {
        matches!(
            self,
            Self::ItemUser
                | Self::ItemAssistant
                | Self::ItemToolCall
                | Self::ItemToolResult
                | Self::Compacted
                | Self::ContextState
                | Self::ContextEvent
                | Self::LegacyReminder(_)
                | Self::PlanExecute
        )
    }

    pub fn is_item(&self) -> bool {
        matches!(
            self,
            Self::ItemUser | Self::ItemAssistant | Self::ItemToolCall | Self::ItemToolResult
        )
    }

    pub fn enters_spine(&self) -> bool {
        self.is_item()
            || matches!(
                self,
                Self::Compacted
                    | Self::ContextState
                    | Self::ContextEvent
                    | Self::LegacyReminder(_)
                    | Self::PlanExecute
            )
    }

    /// Control-plane kinds are stored as SessionEvent rows but never enter the spine.
    pub fn is_control_plane(&self) -> bool {
        matches!(self, Self::TurnStart | Self::TurnEnd | Self::RequestHeader)
    }
}

/// One append-only log row. `seq` is required; it is never optional.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionEvent {
    pub seq: Seq,
    pub time: i64,
    #[serde(rename = "type")]
    pub event_type: EventType,
    pub data: Value,
    /// UI-only structured tool result data. Never an `Item` field and never
    /// read by the model view; only `run_code` fills it today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_op: Option<SurfaceOp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_seqs: Option<Vec<Seq>>,
    #[serde(default)]
    pub state: LogState,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignorable: bool,
}

/// Caller-supplied fields for [`EventLog::append`]. `seq` is assigned by the log.
#[derive(Debug, Clone)]
pub struct EventDraft {
    pub time: i64,
    pub event_type: EventType,
    pub data: Value,
    pub surface_op: Option<SurfaceOp>,
    pub source_seqs: Option<Vec<Seq>>,
    pub ignorable: bool,
    pub state: LogState,
}

impl EventDraft {
    /// A surface event whose payload is complete when it is appended.
    ///
    /// Appending is a statement about content, not about the provider: the
    /// caller hands over an item it considers whole (a user turn, a tool result,
    /// or a synthesised assistant message). The row therefore settles on
    /// arrival. A compacted checkpoint has its own role-free body and is built
    /// with [`EventDraft`] directly. Streaming uses [`Self::stream_item`].
    pub fn surface_item(event_type: EventType, item: &Item, surface_op: SurfaceOp) -> Result<Self> {
        Self::item_with_state(event_type, item, surface_op, LogState::Final)
    }

    /// A durable `ctx/state` row (frozen live-state batch).
    pub fn context_state(body: &ContextStateBody) -> Result<Self> {
        Ok(Self {
            time: 0,
            event_type: EventType::ContextState,
            data: serde_json::to_value(body)?,
            surface_op: Some(SurfaceOp::Append),
            source_seqs: None,
            ignorable: false,
            state: LogState::Final,
        })
    }

    /// A durable `ctx/event` row (frozen one-shot event).
    pub fn context_event(body: &ContextEventBody) -> Result<Self> {
        Ok(Self {
            time: 0,
            event_type: EventType::ContextEvent,
            data: serde_json::to_value(body)?,
            surface_op: Some(SurfaceOp::Append),
            source_seqs: None,
            ignorable: false,
            state: LogState::Final,
        })
    }

    /// A surface event opening (or re-writing) a row that is still streaming.
    ///
    /// The state is passed in rather than inferred from the payload: `Item`
    /// `status` is provider content, and dialects disagree about whether they
    /// send it at all. Only the streaming lifecycle knows whether a row is still
    /// in flight.
    pub fn stream_item(
        event_type: EventType,
        item: &Item,
        surface_op: SurfaceOp,
        state: LogState,
    ) -> Result<Self> {
        Self::item_with_state(event_type, item, surface_op, state)
    }

    fn item_with_state(
        event_type: EventType,
        item: &Item,
        surface_op: SurfaceOp,
        state: LogState,
    ) -> Result<Self> {
        Ok(Self {
            time: 0,
            event_type,
            data: serde_json::to_value(item)?,
            surface_op: Some(surface_op),
            source_seqs: None,
            ignorable: false,
            state,
        })
    }
}

/// In-memory append-only log with an incremental surface.
#[derive(Debug, Clone, Default)]
pub struct EventLog {
    events: Vec<SessionEvent>,
    surface: Surface,
}

impl EventLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_events(events: Vec<SessionEvent>) -> Result<Self> {
        let surface = super::surface::fold_surface(&events)?;
        Ok(Self { events, surface })
    }

    pub fn events(&self) -> &[SessionEvent] {
        &self.events
    }

    pub fn surface(&self) -> &Surface {
        &self.surface
    }

    pub fn next_seq(&self) -> Seq {
        self.events.last().map(|e| e.seq + 1).unwrap_or(0)
    }

    /// Assign `seq`, freeze `data` as JSON, validate surface transfer. Failed drafts do not enter.
    pub fn append(&mut self, draft: EventDraft) -> Result<&SessionEvent> {
        let seq = self.next_seq();
        let event = finalize_draft(seq, draft)?;
        if let Some(plan) = plan_surface(&self.surface, &event)? {
            apply_plan(&mut self.surface, plan);
        }
        self.events.push(event);
        Ok(self.events.last().expect("just pushed"))
    }
}

/// Freeze a draft at `seq` without folding. Does not mutate any log.
pub fn finalize_draft(seq: Seq, draft: EventDraft) -> Result<SessionEvent> {
    if matches!(&draft.event_type, EventType::Unknown(_)) && !draft.ignorable {
        return Err(LitecodeError::InvalidSessionEvent(format!(
            "unknown type `{}` is not ignorable",
            draft.event_type.as_str()
        )));
    }

    let frozen: Value = serde_json::from_str(&draft.data.to_string())?;

    if matches!(draft.event_type, EventType::LegacyReminder(_)) {
        return Err(LitecodeError::InvalidSessionEvent(
            "legacy reminder rows are read-only and cannot be written".into(),
        ));
    } else if matches!(draft.event_type, EventType::ContextState) {
        let body: ContextStateBody = serde_json::from_value(frozen.clone()).map_err(|e| {
            LitecodeError::InvalidSessionEvent(format!("ctx/state body is invalid: {e}"))
        })?;
        if body.entries.is_empty() {
            return Err(LitecodeError::InvalidSessionEvent(
                "ctx/state must contain at least one entry".into(),
            ));
        }
        if draft.surface_op.is_none() {
            return Err(LitecodeError::InvalidSessionEvent(
                "ctx/state event must carry surface_op".into(),
            ));
        }
    } else if matches!(draft.event_type, EventType::ContextEvent) {
        let body: ContextEventBody = serde_json::from_value(frozen.clone()).map_err(|e| {
            LitecodeError::InvalidSessionEvent(format!("ctx/event body is invalid: {e}"))
        })?;
        if body.event_id.is_empty() {
            return Err(LitecodeError::InvalidSessionEvent(
                "ctx/event must carry a non-empty event_id".into(),
            ));
        }
        if draft.surface_op.is_none() {
            return Err(LitecodeError::InvalidSessionEvent(
                "ctx/event event must carry surface_op".into(),
            ));
        }
    } else if matches!(draft.event_type, EventType::Compacted) {
        let _compacted: CompactedBody = serde_json::from_value(frozen.clone()).map_err(|e| {
            LitecodeError::InvalidSessionEvent(format!("compacted body is invalid: {e}"))
        })?;
        if draft.surface_op.is_some() {
            return Err(LitecodeError::InvalidSessionEvent(
                "compacted derives its spine replacement from body".into(),
            ));
        }
    } else if draft.event_type.is_surface_eligible() {
        if draft.surface_op.is_none() {
            return Err(LitecodeError::InvalidSessionEvent(
                "surface-eligible event must carry surface_op".into(),
            ));
        }
        serde_json::from_value::<Item>(frozen.clone()).map_err(|e| {
            LitecodeError::InvalidSessionEvent(format!("surface data is not an Item: {e}"))
        })?;
    } else if draft.surface_op.is_some() {
        return Err(LitecodeError::InvalidSessionEvent(
            "log-only event must not carry surface_op".into(),
        ));
    }

    Ok(SessionEvent {
        seq,
        time: draft.time,
        event_type: draft.event_type,
        data: frozen,
        result_data: None,
        surface_op: draft.surface_op,
        source_seqs: draft.source_seqs,
        ignorable: draft.ignorable,
        state: draft.state,
    })
}

pub fn item_from_event(event: &SessionEvent) -> Result<Item> {
    serde_json::from_value(event.data.clone()).map_err(Into::into)
}

/// Durable working-set payload for a spine row. Compacted rows preserve their
/// role-free checkpoint identity; every other row is an explicit Item kind.
pub fn spine_working_payload(event: &SessionEvent) -> Result<WorkingPayload> {
    if matches!(event.event_type, EventType::Compacted) {
        let body: CompactedBody = serde_json::from_value(event.data.clone())?;
        return Ok(WorkingPayload::Checkpoint(CompactionCheckpoint::from(body)));
    }
    let item = match &event.event_type {
        EventType::ContextState => {
            let body: ContextStateBody = serde_json::from_value(event.data.clone())?;
            render_context_item(&body.text)
        }
        EventType::ContextEvent => {
            let body: ContextEventBody = serde_json::from_value(event.data.clone())?;
            render_context_item(&body.text)
        }
        EventType::LegacyReminder(_) => {
            let text = event
                .data
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    LitecodeError::InvalidSessionEvent(format!(
                        "legacy reminder row {} is missing frozen text",
                        event.seq
                    ))
                })?;
            render_context_item(text)
        }
        _ => item_from_event(event)?,
    };
    Ok(working_payload_with_item(event, item))
}

/// Preserve the row's explicit durable kind when an item body was supplied by a
/// live stream/cache rather than parsed back from the event.
pub fn working_payload_with_item(event: &SessionEvent, item: Item) -> WorkingPayload {
    if matches!(event.event_type, EventType::Compacted) {
        // A compacted event has no Item body. This branch exists only to keep
        // the function total; callers with a real compacted event parse its body
        // through `spine_working_payload`.
        if let Ok(body) = serde_json::from_value::<CompactedBody>(event.data.clone()) {
            return WorkingPayload::Checkpoint(CompactionCheckpoint::from(body));
        }
    }
    WorkingPayload::item_with_kind(kind_for_event(&event.event_type, &item), item)
}

fn kind_for_event(event_type: &EventType, item: &Item) -> SessionKind {
    match event_type {
        EventType::ItemUser => SessionKind::ItemUser,
        EventType::ItemAssistant | EventType::PlanExecute => SessionKind::ItemAssistant,
        EventType::ItemToolCall => SessionKind::ItemToolCall,
        EventType::ItemToolResult => SessionKind::ItemToolResult,
        // Reminder bodies have no dedicated SessionKind in the working payload;
        // infer only ordinary item kinds (the helper never returns Compacted).
        _ => WorkingPayload::item(item.clone()).kind(),
    }
}

pub fn skip_empty_assistant_item(item: &Item) -> bool {
    matches!(item, Item::Message(MessageItem::Output(_))) && item_text_preview(item).is_empty()
}

pub fn skip_empty_assistant(event: &SessionEvent, item: &Item) -> bool {
    matches!(event.event_type, EventType::ItemAssistant) && skip_empty_assistant_item(item)
}

/// Unmatched tool output: omit from Surface Item[] like empty assistants. Do not DELETE the row.
pub fn skip_unmatched_tool_output(
    item: &Item,
    valid_call_ids: &std::collections::HashSet<String>,
) -> bool {
    matches!(
        item,
        Item::FunctionCallOutput(out) if !valid_call_ids.contains(&out.call_id)
    )
}
