//! Durable session-domain types.
//!
//! This module deliberately keeps product semantics outside Responses `Item`.
//! `Item` remains the payload of `item/*` rows and an AgentView output only.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::event::Seq;

/// Durable result of one session turn, reconstructed from the append-only log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnResult {
    pub turn_id: String,
    pub reason: String,
    pub output: String,
    pub transcript_path: String,
    pub start_line: Option<u32>,
    pub end_line: Option<u32>,
}

/// Bumped whenever a reader cannot faithfully reconstruct the durable session
/// model from a prior database shape.
pub const SESSION_LOG_SCHEMA_VERSION: u32 = 3;

/// Stable discriminator for a durable session-log row.
///
/// Unknown values are only safe to retain when `ignorable` is true on the row.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    #[serde(rename = "item/user")]
    ItemUser,
    #[serde(rename = "item/assistant")]
    ItemAssistant,
    #[serde(rename = "item/tool_call")]
    ItemToolCall,
    #[serde(rename = "item/tool_result")]
    ItemToolResult,
    #[serde(rename = "compacted")]
    Compacted,
    #[serde(rename = "handoff")]
    Handoff,
    #[serde(rename = "turn/start")]
    TurnStart,
    #[serde(rename = "turn/end")]
    TurnEnd,
    #[serde(rename = "request/header")]
    RequestHeader,
    #[serde(untagged)]
    Unknown(String),
}

impl SessionKind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::ItemUser => "item/user",
            Self::ItemAssistant => "item/assistant",
            Self::ItemToolCall => "item/tool_call",
            Self::ItemToolResult => "item/tool_result",
            Self::Compacted => "compacted",
            Self::Handoff => "handoff",
            Self::TurnStart => "turn/start",
            Self::TurnEnd => "turn/end",
            Self::RequestHeader => "request/header",
            Self::Unknown(value) => value,
        }
    }

    pub fn enters_spine(&self) -> bool {
        matches!(
            self,
            Self::ItemUser
                | Self::ItemAssistant
                | Self::ItemToolCall
                | Self::ItemToolResult
                | Self::Compacted
                | Self::Handoff
        )
    }

    pub fn is_item(&self) -> bool {
        matches!(
            self,
            Self::ItemUser | Self::ItemAssistant | Self::ItemToolCall | Self::ItemToolResult
        )
    }
}

/// The durable status of a row whose producer can stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogState {
    #[default]
    Final,
    InProgress,
    Aborted,
}

impl LogState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Final => "final",
            Self::InProgress => "in_progress",
            Self::Aborted => "aborted",
        }
    }

    pub fn from_str_name(s: &str) -> Self {
        match s {
            "in_progress" => Self::InProgress,
            "aborted" => Self::Aborted,
            _ => Self::Final,
        }
    }
}

/// The durable, schema-versioned session-log envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionLogRow {
    pub seq: Seq,
    pub time: i64,
    pub kind: SessionKind,
    pub body: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cites: Vec<Seq>,
    #[serde(default)]
    pub state: LogState,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignorable: bool,
}

/// Body for `compacted`. `[from, to)` is a half-open interval **on the spine**,
/// ordered by surface position, never by seq value:
///
/// * `from` is the first replaced surface seq, and a compact always replaces a
///   prefix, so `from` is the spine head;
/// * `to` is the first kept seq, or the compact row's own seq when the keep is
///   empty (`from == to` means "no predecessor range").
///
/// Spine order is not seq order: a checkpoint is prepended with the highest seq
/// of its moment, so a later compact that keeps a row predating that checkpoint
/// has `from > to` (e.g. `from = 336`, `to = 200`). Resolve both through
/// positions; never treat the pair as a numeric range or slice
/// `seq >= from && seq < to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactedBody {
    pub summary: String,
    pub from: Seq,
    pub to: Seq,
    /// Tail seq at the moment the cut froze. Display only: a reader draws this
    /// checkpoint there so the turn's later rows stay below it. Legacy rows
    /// have none and fall back to their own seq; never used for the shadow range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Seq>,
    /// Provider that paid the summarizer request which produced this summary.
    /// Legacy rows have none; they are counted under an unknown provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
}

/// The only persisted SessionMeta fields. Live and catalog projections do not
/// belong in this type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    pub project: String,
    pub created_at: i64,
    pub parent_session_id: Option<String>,
    pub parent_call_id: Option<String>,
    /// Stable responsibility assigned when this child session was created.
    pub responsibility: String,
    pub subagent_depth: u32,
    pub agent_id: String,
    pub model_id: Option<String>,
    pub thinking_tier: String,
    pub context_mode: String,
    pub updated_at: i64,
    pub compacted_seq: Option<Seq>,
    pub spine_from: Seq,
    pub todos: Vec<Value>,
    pub plan_slug: Option<String>,
    /// Content hash the session last saw for `plan_slug`.
    pub plan_revision: Option<String>,
    pub preview: String,
    /// User title override; `None` means "use `preview`".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Sidebar folder placement; `None` means ungrouped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    /// Unix timestamp (ms) when this session was moved to the workspace trash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_config_json: Option<String>,
}
