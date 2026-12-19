//! Built-in Friction Capture (Tool + Context dual-dimension telemetry).
//!
//! Persists sanitized friction events to `<workspace_root>/.litecode/friction/events.jsonl`,
//! completely decoupled from session SQLite so deleting a session or emptying trash
//! never erases friction records.
//!
//! Design invariants:
//! - Never panics and never blocks/alters business return values; IO errors warn only.
//! - Never stores tool parameter values or file contents (parameter key names only).
//! - Rotates `events.jsonl` -> `events.1.jsonl` when file size exceeds `MAX_FILE_BYTES` (4 MB).
//! - Bounds in-memory session state to `MAX_TRACKED_SESSIONS` (64) via LRU eviction.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use serde::Serialize;

/// Maximum size of `events.jsonl` before rotating to `events.1.jsonl` (4 MB).
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Maximum characters kept in `error_brief` and `detail` (UTF-8 char boundary safe).
pub const MAX_TEXT_CHARS: usize = 300;

/// Maximum number of `(workspace_root, session_id)` entries kept in the in-process LRU tracker.
const MAX_TRACKED_SESSIONS: usize = 64;

/// Threshold for `fat_output_or_empty_inspect` byte-size check on `run_code`.
pub const FAT_OUTPUT_BYTES_THRESHOLD: usize = 16_384;

/// Number of `read` calls inside a single `run_code` that marks a batch compute scan.
const CODE_BATCH_READ_THRESHOLD: usize = 5;

/// Repeated file threshold within a batch `run_code` scan to emit one `code_batch_reread` event.
const CODE_BATCH_REREAD_MIN_REPEATED: usize = 3;

/// Latency threshold (ms) for `slow_readonly_tool`.
pub const SLOW_READONLY_TOOL_MS: u64 = 3_000;

/// Short sliding window for `ctx_reminder_churn`.
const REMINDER_CHURN_WINDOW: Duration = Duration::from_secs(600);

/// Number of post-compaction `read` calls watched for `ctx_post_compact_reread`.
const POST_COMPACT_WATCH_READS: usize = 3;

/// Step-bloat threshold percentage (`delta_tokens * 100 > window_tokens * 15`).
const STEP_BLOAT_PERCENT: usize = 15;

// Rule names (deterministic rules: tool + ctx).
pub const RULE_TOOL_SURFACE_OR_INPUT: &str = "tool_surface_or_input";
pub const RULE_TOOL_ERROR: &str = "tool_error";
pub const RULE_TOOL_RETRY_LOOP: &str = "tool_retry_loop";
pub const RULE_FAT_OUTPUT_OR_EMPTY_INSPECT: &str = "fat_output_or_empty_inspect";
pub const RULE_CODE_BATCH_REREAD: &str = "code_batch_reread";
pub const RULE_EXEC_BG_HANDOFF: &str = "exec_bg_handoff";
pub const RULE_SLOW_READONLY_TOOL: &str = "slow_readonly_tool";
pub const RULE_CTX_REREAD_SAME_RANGE: &str = "ctx_reread_same_range";
pub const RULE_CTX_POST_COMPACT_REREAD: &str = "ctx_post_compact_reread";
pub const RULE_CTX_REMINDER_CHURN: &str = "ctx_reminder_churn";
pub const RULE_CTX_STEP_BLOAT: &str = "ctx_step_bloat";

/// Summary of the immediately preceding tool call in the same session.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PrevCallSummary {
    pub tool: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// Sanitized friction record written as one JSONL line to `.litecode/friction/events.jsonl`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FrictionEvent {
    pub ts: String,
    pub dim: &'static str,
    pub rule: &'static str,
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub tool_origin: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub input_keys: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_brief: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev_call: Option<PrevCallSummary>,
}

/// Context passed from `execute_tool_call` when a tool call settles.
pub struct ToolOutcomeRecord<'a> {
    pub workspace_root: &'a Path,
    pub session_id: &'a str,
    pub agent: Option<&'a str>,
    pub model: Option<&'a str>,
    pub caller: Option<&'a str>,
    pub tool: &'a str,
    pub is_custom_tool: bool,
    pub input_keys: Vec<String>,
    pub ok: bool,
    pub error_code: Option<String>,
    pub error_brief: Option<String>,
    pub duration_ms: Option<u64>,
    pub output_bytes: usize,
    pub output_content: &'a str,
    pub output_spilled: bool,
    pub read_range: Option<ReadRange>,
    pub written_paths: Vec<String>,
    pub tool_status: Option<&'a str>,
    pub explicit_background: bool,
}

/// Covered inclusive 1-based line range from a successful `read` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRange {
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
}

// ---------------------------------------------------------------------------
// Path, truncation & classification helpers
// ---------------------------------------------------------------------------

/// Path to `<workspace_root>/.litecode/friction/events.jsonl`.
pub fn events_path(workspace_root: &Path) -> PathBuf {
    workspace_root
        .join(".litecode")
        .join("friction")
        .join("events.jsonl")
}

/// Path to the rotated backup `<workspace_root>/.litecode/friction/events.1.jsonl`.
pub fn rotated_events_path(workspace_root: &Path) -> PathBuf {
    workspace_root
        .join(".litecode")
        .join("friction")
        .join("events.1.jsonl")
}

/// Persist only when `workspace_root` is non-empty and already has a `.litecode` directory.
/// This prevents polluting system temp directories or unrelated unit tests.
fn should_persist(workspace_root: &Path) -> bool {
    if workspace_root.as_os_str().is_empty() {
        return false;
    }
    workspace_root.join(".litecode").is_dir()
}

/// UTF-8 safe character truncation to at most `max_chars` Unicode scalar values.
pub fn truncate_utf8(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => s[..byte_idx].to_string(),
        None => s.to_string(),
    }
}

/// Classify `tool_origin`: `"mcp"`, `"builtin"`, or `"ctx"`.
pub fn classify_tool_origin(tool: Option<&str>, _is_custom: bool, is_ctx: bool) -> &'static str {
    if is_ctx {
        return "ctx";
    }
    match tool {
        None => "ctx",
        Some("run_code") => "builtin",
        Some(name) if name.starts_with("subagent.") || name.starts_with("bot.") => "builtin",
        Some(name) if name.contains('.') => "mcp",
        Some(_) => "builtin",
    }
}

fn now_rfc3339_utc() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn normalize_path(path: &str) -> String {
    let replaced = path.trim().replace('\\', "/");
    replaced
        .strip_prefix("./")
        .unwrap_or(&replaced)
        .to_string()
}

/// Extract `(path, start_line, end_line)` from a `read` tool's input and/or `output.data`.
pub fn extract_read_range(
    input: &serde_json::Value,
    output_data: Option<&serde_json::Value>,
) -> Option<ReadRange> {
    if let Some(kind) = output_data
        .and_then(|d| d.get("kind"))
        .and_then(serde_json::Value::as_str)
        && kind != "text"
    {
        return None;
    }
    let path = output_data
        .and_then(|d| d.get("path").and_then(serde_json::Value::as_str))
        .or_else(|| {
            input
                .get("path")
                .or_else(|| input.get("file_path"))
                .and_then(serde_json::Value::as_str)
        })?;
    if path.trim().is_empty() {
        return None;
    }
    let start_line = output_data
        .and_then(|d| {
            d.get("offset")
                .or_else(|| d.get("start_line"))
                .and_then(serde_json::Value::as_u64)
        })
        .or_else(|| {
            input
                .get("offset")
                .or_else(|| input.get("start_line"))
                .and_then(serde_json::Value::as_u64)
        })
        .map(|v| (v as usize).max(1))
        .unwrap_or(1);

    let end_line = output_data
        .and_then(|d| d.get("lines"))
        .and_then(|lines| {
            if let Some(arr) = lines.as_array() {
                if arr.is_empty() {
                    None
                } else {
                    arr.last()
                        .and_then(|entry| entry.get("line").and_then(serde_json::Value::as_u64))
                        .map(|v| v as usize)
                        .or_else(|| Some(start_line.saturating_add(arr.len().saturating_sub(1))))
                }
            } else if let Some(text) = lines.as_str() {
                let count = text.lines().count();
                (count > 0).then(|| start_line.saturating_add(count.saturating_sub(1)))
            } else {
                None
            }
        })
        .or_else(|| {
            input
                .get("limit")
                .and_then(serde_json::Value::as_u64)
                .map(|limit| start_line.saturating_add((limit as usize).saturating_sub(1)))
        })
        .unwrap_or(start_line)
        .max(start_line);

    Some(ReadRange {
        path: normalize_path(path),
        start_line,
        end_line,
    })
}

/// Extract affected file paths from `*.write` or `*.apply_edits` inputs.
pub fn extract_written_paths(tool: &str, input: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    let base = tool.rsplit('.').next().unwrap_or(tool);
    match base {
        "write" => {
            if let Some(p) = input.get("path").and_then(serde_json::Value::as_str)
                && !p.trim().is_empty()
            {
                out.push(normalize_path(p));
            }
        }
        "apply_edits" => {
            if let Some(edits) = input.get("edits").and_then(serde_json::Value::as_array) {
                for item in edits {
                    if let Some(p) = item.get("path").and_then(serde_json::Value::as_str)
                        && !p.trim().is_empty()
                    {
                        out.push(normalize_path(p));
                    }
                }
            }
        }
        _ => {}
    }
    out
}

// ---------------------------------------------------------------------------
// JSONL writer with 4 MB rotation (zero-panic, warn-only on IO error)
// ---------------------------------------------------------------------------

static WRITE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn write_lock() -> &'static Mutex<()> {
    WRITE_LOCK.get_or_init(|| Mutex::new(()))
}

/// Append one `FrictionEvent` line to `<workspace_root>/.litecode/friction/events.jsonl`.
pub fn append_event(workspace_root: &Path, event: &FrictionEvent) {
    append_event_with_limit(workspace_root, event, MAX_FILE_BYTES);
}

fn append_event_with_limit(workspace_root: &Path, event: &FrictionEvent, max_bytes: u64) {
    if !should_persist(workspace_root) {
        return;
    }
    let line = match serde_json::to_string(event) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "friction: serialize event failed");
            return;
        }
    };

    let _guard = write_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = events_path(workspace_root);
    if let Some(parent) = path.parent()
        && let Err(e) = fs::create_dir_all(parent)
    {
        tracing::warn!(
            path = %parent.display(),
            error = %e,
            "friction: create_dir_all failed"
        );
        return;
    }

    if let Ok(meta) = fs::metadata(&path)
        && meta.len() >= max_bytes
    {
        let rotated = rotated_events_path(workspace_root);
        // Overwrite any existing .1 backup.
        if rotated.exists() {
            let _ = fs::remove_file(&rotated);
        }
        if let Err(e) = fs::rename(&path, &rotated) {
            tracing::warn!(
                from = %path.display(),
                to = %rotated.display(),
                error = %e,
                "friction: rotate events.jsonl failed"
            );
        }
    }

    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => {
            if let Err(e) = writeln!(f, "{line}") {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "friction: append events.jsonl failed"
                );
            }
        }
        Err(e) => {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "friction: open events.jsonl failed"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// In-process LRU session state tracker (capped at 64 active sessions)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SessionKey {
    workspace_root: PathBuf,
    session_id: String,
}

#[derive(Debug, Clone)]
struct RecentCall {
    tool: String,
    ok: bool,
}

#[derive(Debug, Clone)]
struct PendingCodeRead {
    range: ReadRange,
    input_keys: Vec<String>,
    duration_ms: Option<u64>,
    output_bytes: usize,
}

#[derive(Debug, Default)]
struct SessionState {
    last_used_tick: u64,
    last_model: Option<String>,
    prev_call: Option<PrevCallSummary>,
    /// Last few tool calls (oldest -> newest) for `tool_retry_loop`.
    recent_calls: VecDeque<RecentCall>,
    /// Merged inclusive `(start_line, end_line)` intervals per normalized path.
    read_ranges: HashMap<String, Vec<(usize, usize)>>,
    /// Nested `tools.read` calls buffered until the enclosing `run_code` settles.
    pending_code_reads: Vec<PendingCodeRead>,
    /// Normalized paths previously read inside large batch `run_code` scans.
    code_batch_read_paths: HashSet<String>,
    /// Highest observed compaction checkpoint seq.
    last_checkpoint_seq: Option<u64>,
    /// Normalized paths read prior to the latest compaction.
    pre_compact_reads: HashSet<String>,
    /// Number of `read` calls observed since the latest compaction.
    reads_since_compact: usize,
    /// Per-source timestamps within the short churn window.
    reminder_hits: HashMap<String, VecDeque<Instant>>,
    /// Last observed prompt token count from `build_view`.
    last_view_tokens: Option<usize>,
}

impl SessionState {
    fn is_range_covered(&self, path: &str, start: usize, end: usize) -> bool {
        let Some(intervals) = self.read_ranges.get(path) else {
            return false;
        };
        intervals.iter().any(|&(s, e)| s <= start && end <= e)
    }

    fn record_read_range(&mut self, path: String, start: usize, end: usize) {
        let intervals = self.read_ranges.entry(path).or_default();
        intervals.push((start, end));
        intervals.sort_unstable_by_key(|&(s, e)| (s, e));
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(intervals.len());
        for (s, e) in intervals.drain(..) {
            if let Some(last) = merged.last_mut()
                && s <= last.1.saturating_add(1)
            {
                last.1 = last.1.max(e);
            } else {
                merged.push((s, e));
            }
        }
        *intervals = merged;
    }

    fn push_recent_call(&mut self, tool: String, ok: bool) {
        if self.recent_calls.len() >= 4 {
            self.recent_calls.pop_front();
        }
        self.recent_calls.push_back(RecentCall { tool, ok });
    }

    /// True if within the immediately preceding ≤2 calls, the same `tool` failed
    /// and had no intervening success.
    fn is_retry_loop_on_failure(&self, tool: &str) -> bool {
        let mut looked = 0usize;
        for call in self.recent_calls.iter().rev() {
            if looked >= 2 {
                break;
            }
            looked += 1;
            if call.tool == tool {
                return !call.ok;
            }
        }
        false
    }
}

#[derive(Default)]
struct Tracker {
    tick: u64,
    sessions: HashMap<SessionKey, SessionState>,
}

impl Tracker {
    fn get_or_insert(&mut self, workspace_root: &Path, session_id: &str) -> &mut SessionState {
        self.tick = self.tick.saturating_add(1);
        let tick = self.tick;
        let key = SessionKey {
            workspace_root: workspace_root.to_path_buf(),
            session_id: session_id.to_string(),
        };
        if !self.sessions.contains_key(&key) {
            if self.sessions.len() >= MAX_TRACKED_SESSIONS
                && let Some(oldest_key) = self
                    .sessions
                    .iter()
                    .min_by_key(|(_, st)| st.last_used_tick)
                    .map(|(k, _)| k.clone())
            {
                self.sessions.remove(&oldest_key);
            }
            self.sessions.insert(key.clone(), SessionState::default());
        }
        let state = self.sessions.get_mut(&key).expect("inserted session");
        state.last_used_tick = tick;
        state
    }
}

static TRACKER: OnceLock<Mutex<Tracker>> = OnceLock::new();

fn tracker() -> &'static Mutex<Tracker> {
    TRACKER.get_or_init(|| Mutex::new(Tracker::default()))
}

// ---------------------------------------------------------------------------
// Public recording entry points (8 deterministic rules)
// ---------------------------------------------------------------------------

/// Rule 1 (`tool_surface_or_input`): missing tool, surface mismatch, JSON parse error,
/// or schema validation error.
#[allow(clippy::too_many_arguments)]
pub fn record_tool_surface_or_input(
    workspace_root: &Path,
    session_id: &str,
    agent: Option<&str>,
    model: Option<&str>,
    caller: Option<&str>,
    tool: &str,
    input_keys: Vec<String>,
    error_code: &str,
    error_brief: &str,
) {
    let event = {
        let mut guard = tracker().lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.get_or_insert(workspace_root, session_id);
        let resolved_model = model.map(str::to_string).or_else(|| state.last_model.clone());
        let prev_call = state.prev_call.clone();
        let ev = FrictionEvent {
            ts: now_rfc3339_utc(),
            dim: "tool",
            rule: RULE_TOOL_SURFACE_OR_INPUT,
            session_id: session_id.to_string(),
            model: resolved_model,
            agent: agent.map(str::to_string),
            caller: caller.map(str::to_string),
            tool: Some(tool.to_string()),
            tool_origin: classify_tool_origin(Some(tool), false, false),
            input_keys,
            error_code: Some(error_code.to_string()),
            error_brief: Some(truncate_utf8(error_brief, MAX_TEXT_CHARS)),
            detail: None,
            duration_ms: None,
            output_bytes: None,
            prev_call,
        };
        state.push_recent_call(tool.to_string(), false);
        state.prev_call = Some(PrevCallSummary {
            tool: tool.to_string(),
            ok: false,
            error_code: Some(error_code.to_string()),
        });
        ev
    };
    append_event(workspace_root, &event);
}

/// Rules 2, 3, 4, 5, 6: evaluated when a tool call finishes (or fails due to
/// permission denial / write-lock conflict / timeout / panic).
pub fn record_tool_outcome(record: ToolOutcomeRecord<'_>) {
    let mut events_to_emit: Vec<FrictionEvent> = Vec::new();
    let ts = now_rfc3339_utc();
    let tool_origin = classify_tool_origin(Some(record.tool), record.is_custom_tool, false);

    {
        let mut guard = tracker().lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.get_or_insert(record.workspace_root, record.session_id);
        if let Some(m) = record.model {
            state.last_model = Some(m.to_string());
        }
        let resolved_model = record
            .model
            .map(str::to_string)
            .or_else(|| state.last_model.clone());
        let prev_call = state.prev_call.clone();

        // Rule 2: tool_error
        if !record.ok {
            events_to_emit.push(FrictionEvent {
                ts: ts.clone(),
                dim: "tool",
                rule: RULE_TOOL_ERROR,
                session_id: record.session_id.to_string(),
                model: resolved_model.clone(),
                agent: record.agent.map(str::to_string),
                caller: record.caller.map(str::to_string),
                tool: Some(record.tool.to_string()),
                tool_origin,
                input_keys: record.input_keys.clone(),
                error_code: record.error_code.clone(),
                error_brief: record
                    .error_brief
                    .as_deref()
                    .map(|s| truncate_utf8(s, MAX_TEXT_CHARS)),
                detail: None,
                duration_ms: record.duration_ms,
                output_bytes: Some(record.output_bytes),
                prev_call: prev_call.clone(),
            });

            // Rule 3: tool_retry_loop (consecutive failure of same tool within <=2 adjacent calls)
            if state.is_retry_loop_on_failure(record.tool) {
                events_to_emit.push(FrictionEvent {
                    ts: ts.clone(),
                    dim: "tool",
                    rule: RULE_TOOL_RETRY_LOOP,
                    session_id: record.session_id.to_string(),
                    model: resolved_model.clone(),
                    agent: record.agent.map(str::to_string),
                    caller: record.caller.map(str::to_string),
                    tool: Some(record.tool.to_string()),
                    tool_origin,
                    input_keys: record.input_keys.clone(),
                    error_code: record.error_code.clone(),
                    error_brief: record
                        .error_brief
                        .as_deref()
                        .map(|s| truncate_utf8(s, MAX_TEXT_CHARS)),
                    detail: Some("repeated consecutive failure within <=2 calls".to_string()),
                    duration_ms: record.duration_ms,
                    output_bytes: Some(record.output_bytes),
                    prev_call: prev_call.clone(),
                });
            }
        }

        // Slow readonly tool telemetry
        let base_tool = record.tool.rsplit('.').next().unwrap_or(record.tool);
        if matches!(
            base_tool,
            "read"
                | "glob"
                | "grep"
                | "stat"
                | "knowledge_list"
                | "knowledge_check"
                | "knowledge_refs"
        ) && record.duration_ms.is_some_and(|ms| ms > SLOW_READONLY_TOOL_MS)
        {
            let ms = record.duration_ms.unwrap_or(0);
            events_to_emit.push(FrictionEvent {
                ts: ts.clone(),
                dim: "tool",
                rule: RULE_SLOW_READONLY_TOOL,
                session_id: record.session_id.to_string(),
                model: resolved_model.clone(),
                agent: record.agent.map(str::to_string),
                caller: record.caller.map(str::to_string),
                tool: Some(record.tool.to_string()),
                tool_origin,
                input_keys: record.input_keys.clone(),
                error_code: None,
                error_brief: None,
                detail: Some(truncate_utf8(
                    &format!("slow_readonly: duration_ms={ms}"),
                    MAX_TEXT_CHARS,
                )),
                duration_ms: record.duration_ms,
                output_bytes: Some(record.output_bytes),
                prev_call: prev_call.clone(),
            });
        }

        // Unrequested exec background promotion (timeout handoff)
        if record.ok
            && matches!(base_tool, "exec" | "exec_command")
            && record.tool_status == Some("running")
            && !record.explicit_background
        {
            events_to_emit.push(FrictionEvent {
                ts: ts.clone(),
                dim: "tool",
                rule: RULE_EXEC_BG_HANDOFF,
                session_id: record.session_id.to_string(),
                model: resolved_model.clone(),
                agent: record.agent.map(str::to_string),
                caller: record.caller.map(str::to_string),
                tool: Some(record.tool.to_string()),
                tool_origin,
                input_keys: record.input_keys.clone(),
                error_code: None,
                error_brief: None,
                detail: Some(truncate_utf8(
                    &format!(
                        "bg_handoff: duration_ms={}",
                        record.duration_ms.unwrap_or(0)
                    ),
                    MAX_TEXT_CHARS,
                )),
                duration_ms: record.duration_ms,
                output_bytes: Some(record.output_bytes),
                prev_call: prev_call.clone(),
            });
        }

        // Rule 4: fat_output_or_empty_inspect (for run_code)
        if record.tool == crate::tools::code::CODE_TOOL_NAME {
            let is_fat =
                record.output_bytes > FAT_OUTPUT_BYTES_THRESHOLD || record.output_spilled;
            let is_empty_inspect = record.ok
                && (record.output_content.trim().is_empty()
                    || record
                        .output_content
                        .to_ascii_lowercase()
                        .contains("no inspect() output"));
            if is_fat || is_empty_inspect {
                let reason = if is_fat && is_empty_inspect {
                    "fat_output_and_empty_inspect"
                } else if is_fat {
                    "fat_output"
                } else {
                    "empty_inspect"
                };
                events_to_emit.push(FrictionEvent {
                    ts: ts.clone(),
                    dim: "tool",
                    rule: RULE_FAT_OUTPUT_OR_EMPTY_INSPECT,
                    session_id: record.session_id.to_string(),
                    model: resolved_model.clone(),
                    agent: record.agent.map(str::to_string),
                    caller: record.caller.map(str::to_string),
                    tool: Some(record.tool.to_string()),
                    tool_origin,
                    input_keys: record.input_keys.clone(),
                    error_code: None,
                    error_brief: None,
                    detail: Some(truncate_utf8(
                        &format!("{reason}: output_bytes={}", record.output_bytes),
                        MAX_TEXT_CHARS,
                    )),
                    duration_ms: record.duration_ms,
                    output_bytes: Some(record.output_bytes),
                    prev_call: prev_call.clone(),
                });
            }
            let pending_reads = std::mem::take(&mut state.pending_code_reads);
            if record.ok && !record.output_spilled {
                if pending_reads.len() >= CODE_BATCH_READ_THRESHOLD {
                    let mut unique_batch: HashSet<String> = HashSet::new();
                    let mut repeated = 0usize;
                    for item in &pending_reads {
                        if unique_batch.insert(item.range.path.clone())
                            && state.code_batch_read_paths.contains(&item.range.path)
                        {
                            repeated += 1;
                        }
                    }
                    if repeated >= CODE_BATCH_REREAD_MIN_REPEATED {
                        events_to_emit.push(FrictionEvent {
                            ts: ts.clone(),
                            dim: "tool",
                            rule: RULE_CODE_BATCH_REREAD,
                            session_id: record.session_id.to_string(),
                            model: resolved_model.clone(),
                            agent: record.agent.map(str::to_string),
                            caller: record.caller.map(str::to_string),
                            tool: Some(record.tool.to_string()),
                            tool_origin,
                            input_keys: record.input_keys.clone(),
                            error_code: None,
                            error_brief: None,
                            detail: Some(truncate_utf8(
                                &format!(
                                    "batch_reads={} repeated_paths={repeated}",
                                    pending_reads.len()
                                ),
                                MAX_TEXT_CHARS,
                            )),
                            duration_ms: record.duration_ms,
                            output_bytes: Some(record.output_bytes),
                            prev_call: prev_call.clone(),
                        });
                    }
                    state.code_batch_read_paths.extend(unique_batch);
                } else {
                    for pending in pending_reads {
                        evaluate_and_commit_context_read(
                            state,
                            &mut events_to_emit,
                            &ts,
                            record.session_id,
                            resolved_model.as_ref(),
                            record.agent,
                            Some("code"),
                            pending.input_keys,
                            pending.duration_ms,
                            pending.output_bytes,
                            prev_call.as_ref(),
                            pending.range,
                        );
                    }
                }
            }
        }

        // Invalidate read ranges when a file is written/edited.
        if record.ok && !record.written_paths.is_empty() {
            for path in &record.written_paths {
                let norm = normalize_path(path);
                state.read_ranges.remove(&norm);
                state.code_batch_read_paths.remove(&norm);
                state.pending_code_reads.retain(|r| r.range.path != norm);
            }
        }

        // Rules 5 & 6: ctx_reread_same_range and ctx_post_compact_reread (on successful read)
        if record.ok
            && record.tool.rsplit('.').next() == Some("read")
            && let Some(range) = record.read_range
        {
            let norm_path = normalize_path(&range.path);
            let norm_range = ReadRange {
                path: norm_path,
                start_line: range.start_line,
                end_line: range.end_line,
            };
            if record.caller == Some("code") {
                state.pending_code_reads.push(PendingCodeRead {
                    range: norm_range,
                    input_keys: record.input_keys.clone(),
                    duration_ms: record.duration_ms,
                    output_bytes: record.output_bytes,
                });
            } else {
                evaluate_and_commit_context_read(
                    state,
                    &mut events_to_emit,
                    &ts,
                    record.session_id,
                    resolved_model.as_ref(),
                    record.agent,
                    record.caller,
                    record.input_keys.clone(),
                    record.duration_ms,
                    record.output_bytes,
                    prev_call.as_ref(),
                    norm_range,
                );
            }
        }

        // Update sliding call history & prev_call.
        state.push_recent_call(record.tool.to_string(), record.ok);
        state.prev_call = Some(PrevCallSummary {
            tool: record.tool.to_string(),
            ok: record.ok,
            error_code: if record.ok { None } else { record.error_code },
        });
    }

    for event in &events_to_emit {
        append_event(record.workspace_root, event);
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_and_commit_context_read(
    state: &mut SessionState,
    events_to_emit: &mut Vec<FrictionEvent>,
    ts: &str,
    session_id: &str,
    resolved_model: Option<&String>,
    agent: Option<&str>,
    caller: Option<&str>,
    input_keys: Vec<String>,
    duration_ms: Option<u64>,
    output_bytes: usize,
    prev_call: Option<&PrevCallSummary>,
    range: ReadRange,
) {
    let mut fired_post_compact = false;
    if state.last_checkpoint_seq.is_some()
        && state.reads_since_compact < POST_COMPACT_WATCH_READS
    {
        state.reads_since_compact += 1;
        if state.pre_compact_reads.contains(&range.path) {
            fired_post_compact = true;
            events_to_emit.push(FrictionEvent {
                ts: ts.to_string(),
                dim: "ctx",
                rule: RULE_CTX_POST_COMPACT_REREAD,
                session_id: session_id.to_string(),
                model: resolved_model.cloned(),
                agent: agent.map(str::to_string),
                caller: caller.map(str::to_string),
                tool: Some("read".to_string()),
                tool_origin: "ctx",
                input_keys: input_keys.clone(),
                error_code: None,
                error_brief: None,
                detail: Some(truncate_utf8(
                    &format!(
                        "path={} lines={}..={} read_after_compact={}",
                        range.path, range.start_line, range.end_line, state.reads_since_compact
                    ),
                    MAX_TEXT_CHARS,
                )),
                duration_ms,
                output_bytes: Some(output_bytes),
                prev_call: prev_call.cloned(),
            });
        }
    }

    if !fired_post_compact && state.is_range_covered(&range.path, range.start_line, range.end_line)
    {
        events_to_emit.push(FrictionEvent {
            ts: ts.to_string(),
            dim: "ctx",
            rule: RULE_CTX_REREAD_SAME_RANGE,
            session_id: session_id.to_string(),
            model: resolved_model.cloned(),
            agent: agent.map(str::to_string),
            caller: caller.map(str::to_string),
            tool: Some("read".to_string()),
            tool_origin: "ctx",
            input_keys,
            error_code: None,
            error_brief: None,
            detail: Some(truncate_utf8(
                &format!(
                    "path={} lines={}..={}",
                    range.path, range.start_line, range.end_line
                ),
                MAX_TEXT_CHARS,
            )),
            duration_ms,
            output_bytes: Some(output_bytes),
            prev_call: prev_call.cloned(),
        });
    }

    state.record_read_range(range.path, range.start_line, range.end_line);
}

/// Rule 6 setup: called when `build_view` observes a compaction checkpoint.
/// Only updates state when `checkpoint_seq` advances strictly beyond the last seen seq.
pub fn record_compaction(
    workspace_root: &Path,
    session_id: &str,
    checkpoint_seq: u64,
    model: Option<&str>,
) {
    let mut guard = tracker().lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert(workspace_root, session_id);
    if let Some(m) = model {
        state.last_model = Some(m.to_string());
    }
    if state
        .last_checkpoint_seq
        .is_some_and(|prev| checkpoint_seq <= prev)
    {
        return;
    }
    state.last_checkpoint_seq = Some(checkpoint_seq);
    state.pre_compact_reads = state.read_ranges.keys().cloned().collect();
    state.read_ranges.clear();
    state.pending_code_reads.clear();
    state.code_batch_read_paths.clear();
    state.reads_since_compact = 0;
    state.last_view_tokens = None;
}

/// Rule 7 (`ctx_reminder_churn`): same non-`env` source key triggered >=3 times
/// in a short window (emits on 3rd, 6th, 9th... hit to avoid log spam).
pub fn record_context_delivery(workspace_root: &Path, session_id: &str, source_key: &str) {
    record_context_delivery_at(workspace_root, session_id, source_key, Instant::now());
}

fn record_context_delivery_at(
    workspace_root: &Path,
    session_id: &str,
    source_key: &str,
    now: Instant,
) {
    if source_key == "env" {
        return;
    }
    let event = {
        let mut guard = tracker().lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.get_or_insert(workspace_root, session_id);
        let hits = state.reminder_hits.entry(source_key.to_string()).or_default();
        while let Some(&front) = hits.front() {
            if now.saturating_duration_since(front) > REMINDER_CHURN_WINDOW {
                hits.pop_front();
            } else {
                break;
            }
        }
        hits.push_back(now);
        let count = hits.len();
        if count >= 3 && count % 3 == 0 {
            Some(FrictionEvent {
                ts: now_rfc3339_utc(),
                dim: "ctx",
                rule: RULE_CTX_REMINDER_CHURN,
                session_id: session_id.to_string(),
                model: state.last_model.clone(),
                agent: None,
                caller: None,
                tool: None,
                tool_origin: "ctx",
                input_keys: Vec::new(),
                error_code: None,
                error_brief: None,
                detail: Some(truncate_utf8(
                    &format!("context_source={source_key} hits_in_window={count}"),
                    MAX_TEXT_CHARS,
                )),
                duration_ms: None,
                output_bytes: None,
                prev_call: state.prev_call.clone(),
            })
        } else {
            None
        }
    };
    if let Some(ev) = event {
        append_event(workspace_root, &ev);
    }
}

/// Rule 8 (`ctx_step_bloat`): single-step token increase exceeds 15% of available window
/// (`delta_tokens * 100 > window_tokens * 15`).
pub fn record_step_bloat(
    workspace_root: &Path,
    session_id: &str,
    current_tokens: usize,
    window_tokens: usize,
    model: Option<&str>,
) {
    let event = {
        let mut guard = tracker().lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.get_or_insert(workspace_root, session_id);
        if let Some(m) = model {
            state.last_model = Some(m.to_string());
        }
        let prev = state.last_view_tokens;
        state.last_view_tokens = Some(current_tokens);

        if window_tokens > 0
            && let Some(prev_tokens) = prev
            && current_tokens > prev_tokens
        {
            let delta = current_tokens - prev_tokens;
            if delta.saturating_mul(100) > window_tokens.saturating_mul(STEP_BLOAT_PERCENT) {
                let pct = (delta as f64 / window_tokens as f64) * 100.0;
                Some(FrictionEvent {
                    ts: now_rfc3339_utc(),
                    dim: "ctx",
                    rule: RULE_CTX_STEP_BLOAT,
                    session_id: session_id.to_string(),
                    model: state.last_model.clone(),
                    agent: None,
                    caller: None,
                    tool: None,
                    tool_origin: "ctx",
                    input_keys: Vec::new(),
                    error_code: None,
                    error_brief: None,
                    detail: Some(truncate_utf8(
                        &format!(
                            "delta_tokens={delta} prev={prev_tokens} cur={current_tokens} window={window_tokens} ({pct:.1}%)"
                        ),
                        MAX_TEXT_CHARS,
                    )),
                    duration_ms: None,
                    output_bytes: None,
                    prev_call: state.prev_call.clone(),
                })
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some(ev) = event {
        append_event(workspace_root, &ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn setup_workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join(".litecode")).expect("create .litecode");
        dir
    }

    fn read_events(root: &Path) -> Vec<Value> {
        let path = events_path(root);
        if !path.exists() {
            return Vec::new();
        }
        let raw = fs::read_to_string(&path).expect("read events.jsonl");
        raw.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str::<Value>(l).expect("valid jsonl line"))
            .collect()
    }

    #[test]
    fn persistence_path_and_no_pollute_without_litecode_dir() {
        let bare = tempfile::tempdir().expect("bare tempdir");
        record_tool_surface_or_input(
            bare.path(),
            "s-bare",
            Some("default"),
            None,
            Some("transport"),
            "missing_tool",
            vec!["secret_key".into()],
            "not_found",
            "tool not found",
        );
        assert!(
            !events_path(bare.path()).exists(),
            "should not create .litecode/friction when .litecode does not exist"
        );

        let ws = setup_workspace();
        record_tool_surface_or_input(
            ws.path(),
            "s-ws",
            Some("default"),
            Some("gpt-5"),
            Some("transport"),
            "missing_tool",
            vec!["path".into()],
            "not_found",
            "tool 'missing_tool' not found",
        );
        let path = events_path(ws.path());
        assert!(path.ends_with(".litecode/friction/events.jsonl"));
        assert!(path.exists());
        let events = read_events(ws.path());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["dim"], "tool");
        assert_eq!(events[0]["rule"], RULE_TOOL_SURFACE_OR_INPUT);
        assert_eq!(events[0]["session_id"], "s-ws");
        assert_eq!(events[0]["model"], "gpt-5");
    }

    #[test]
    fn rotation_overwrites_backup_at_limit() {
        let ws = setup_workspace();
        let make_ev = |idx: usize| FrictionEvent {
            ts: now_rfc3339_utc(),
            dim: "tool",
            rule: RULE_TOOL_ERROR,
            session_id: format!("s-rot-{idx}"),
            model: None,
            agent: None,
            caller: Some("transport".into()),
            tool: Some("bash".into()),
            tool_origin: "builtin",
            input_keys: vec!["command".into()],
            error_code: Some("exec_failed".into()),
            error_brief: Some("x".repeat(200)),
            detail: None,
            duration_ms: Some(12),
            output_bytes: Some(200),
            prev_call: None,
        };

        // Small threshold to exercise rotation cleanly in unit tests.
        let small_limit = 300;
        append_event_with_limit(ws.path(), &make_ev(1), small_limit);
        assert!(events_path(ws.path()).exists());
        assert!(!rotated_events_path(ws.path()).exists());

        // Second write sees len >= 300 -> rotates event 1 to events.1.jsonl.
        append_event_with_limit(ws.path(), &make_ev(2), small_limit);
        assert!(rotated_events_path(ws.path()).exists());
        let backup1 = fs::read_to_string(rotated_events_path(ws.path())).unwrap();
        assert!(backup1.contains("s-rot-1"));

        // Third write rotates event 2 into events.1.jsonl, overwriting event 1.
        append_event_with_limit(ws.path(), &make_ev(3), small_limit);
        let backup2 = fs::read_to_string(rotated_events_path(ws.path())).unwrap();
        assert!(backup2.contains("s-rot-2"));
        assert!(!backup2.contains("s-rot-1"));
        let current = fs::read_to_string(events_path(ws.path())).unwrap();
        assert!(current.contains("s-rot-3"));
    }

    #[test]
    fn utf8_safe_truncation_and_no_secret_value_leak() {
        // Multi-byte Chinese + emoji characters.
        let text = "中文测试🚀".repeat(100); // 500 chars
        let truncated = truncate_utf8(&text, MAX_TEXT_CHARS);
        assert_eq!(truncated.chars().count(), MAX_TEXT_CHARS);
        assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());

        let ws = setup_workspace();
        record_tool_surface_or_input(
            ws.path(),
            "s-redact",
            None,
            None,
            Some("code"),
            "custom.deploy",
            vec!["api_key".into(), "payload".into()],
            "invalid_input",
            &text,
        );
        let raw = fs::read_to_string(events_path(ws.path())).unwrap();
        assert!(raw.contains("\"api_key\""));
        assert!(raw.contains("\"payload\""));
        assert!(raw.contains("\"tool_origin\":\"mcp\""));
        let events = read_events(ws.path());
        assert_eq!(
            events[0]["error_brief"].as_str().unwrap().chars().count(),
            MAX_TEXT_CHARS
        );
    }

    #[test]
    fn tool_origin_classification() {
        assert_eq!(classify_tool_origin(Some("coding.read"), false, false), "mcp");
        assert_eq!(classify_tool_origin(Some("mind.todo_write"), false, false), "mcp");
        assert_eq!(classify_tool_origin(Some("github.list"), false, false), "mcp");
        assert_eq!(classify_tool_origin(Some("run_code"), false, false), "builtin");
        assert_eq!(classify_tool_origin(Some("subagent.launch"), false, false), "builtin");
        assert_eq!(classify_tool_origin(Some("bot.send"), false, false), "builtin");
        assert_eq!(classify_tool_origin(Some("coding.read"), false, true), "ctx");
        assert_eq!(classify_tool_origin(None, false, false), "ctx");
    }

    #[test]
    fn rules_tool_error_and_retry_loop_and_prev_call() {
        let ws = setup_workspace();
        let sid = "s-retry";

        // 1st failure of bash -> only tool_error
        record_tool_outcome(ToolOutcomeRecord {
            workspace_root: ws.path(),
            session_id: sid,
            agent: Some("default"),
            model: None,
            caller: Some("code"),
            tool: "bash",
            is_custom_tool: false,
            input_keys: vec!["command".into()],
            ok: false,
            error_code: Some("exit_nonzero".into()),
            error_brief: Some("command failed".into()),
            duration_ms: Some(50),
            output_bytes: 14,
            output_content: "command failed",
            output_spilled: false,
            read_range: None,
            written_paths: Vec::new(),
            tool_status: None,
            explicit_background: false,
        });

        // Intervening success of a different tool (distance stays <=2 for bash)
        record_tool_outcome(ToolOutcomeRecord {
            workspace_root: ws.path(),
            session_id: sid,
            agent: Some("default"),
            model: None,
            caller: Some("code"),
            tool: "grep",
            is_custom_tool: false,
            input_keys: vec!["pattern".into()],
            ok: true,
            error_code: None,
            error_brief: None,
            duration_ms: Some(10),
            output_bytes: 20,
            output_content: "hits",
            output_spilled: false,
            read_range: None,
            written_paths: Vec::new(),
            tool_status: None,
            explicit_background: false,
        });

        // 2nd failure of bash within <=2 adjacent calls -> tool_error + tool_retry_loop
        record_tool_outcome(ToolOutcomeRecord {
            workspace_root: ws.path(),
            session_id: sid,
            agent: Some("default"),
            model: None,
            caller: Some("code"),
            tool: "bash",
            is_custom_tool: false,
            input_keys: vec!["command".into()],
            ok: false,
            error_code: Some("timeout".into()),
            error_brief: Some("timed out".into()),
            duration_ms: Some(5000),
            output_bytes: 9,
            output_content: "timed out",
            output_spilled: false,
            read_range: None,
            written_paths: Vec::new(),
            tool_status: None,
            explicit_background: false,
        });

        let events = read_events(ws.path());
        let rules: Vec<&str> = events
            .iter()
            .map(|e| e["rule"].as_str().unwrap())
            .collect();
        assert_eq!(
            rules,
            vec![RULE_TOOL_ERROR, RULE_TOOL_ERROR, RULE_TOOL_RETRY_LOOP]
        );
        // Check prev_call on the 2nd bash failure reflects the intervening grep success.
        assert_eq!(events[1]["prev_call"]["tool"], "grep");
        assert_eq!(events[1]["prev_call"]["ok"], true);
    }

    #[test]
    fn rule_fat_output_and_empty_inspect() {
        let ws = setup_workspace();
        let sid = "s-runcode";

        // Structured spill signal on run_code
        record_tool_outcome(ToolOutcomeRecord {
            workspace_root: ws.path(),
            session_id: sid,
            agent: None,
            model: None,
            caller: Some("transport"),
            tool: crate::tools::code::CODE_TOOL_NAME,
            is_custom_tool: false,
            input_keys: vec!["code".into()],
            ok: true,
            error_code: None,
            error_brief: None,
            duration_ms: Some(100),
            output_bytes: 120,
            output_content: "truncated; full output: .litecode/run/run_code_1.txt",
            output_spilled: true,
            read_range: None,
            written_paths: Vec::new(),
            tool_status: None,
            explicit_background: false,
        });

        // Background log path in small run_code output must NOT trigger fat_output
        record_tool_outcome(ToolOutcomeRecord {
            workspace_root: ws.path(),
            session_id: sid,
            agent: None,
            model: None,
            caller: Some("transport"),
            tool: crate::tools::code::CODE_TOOL_NAME,
            is_custom_tool: false,
            input_keys: vec!["code".into()],
            ok: true,
            error_code: None,
            error_brief: None,
            duration_ms: Some(40),
            output_bytes: 135,
            output_content: "↳ #1 tools.exec_command: bg job_id=bg_1; log: .litecode/run/bg_1.stdout",
            output_spilled: false,
            read_range: None,
            written_paths: Vec::new(),
            tool_status: None,
            explicit_background: false,
        });

        // Empty inspect output
        record_tool_outcome(ToolOutcomeRecord {
            workspace_root: ws.path(),
            session_id: sid,
            agent: None,
            model: None,
            caller: Some("transport"),
            tool: crate::tools::code::CODE_TOOL_NAME,
            is_custom_tool: false,
            input_keys: vec!["code".into()],
            ok: true,
            error_code: None,
            error_brief: None,
            duration_ms: Some(80),
            output_bytes: 20,
            output_content: "no inspect() output",
            output_spilled: false,
            read_range: None,
            written_paths: Vec::new(),
            tool_status: None,
            explicit_background: false,
        });

        let events = read_events(ws.path());
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["rule"], RULE_FAT_OUTPUT_OR_EMPTY_INSPECT);
        assert!(events[0]["detail"].as_str().unwrap().contains("fat_output"));
        assert_eq!(events[1]["rule"], RULE_FAT_OUTPUT_OR_EMPTY_INSPECT);
        assert!(
            events[1]["detail"]
                .as_str()
                .unwrap()
                .contains("empty_inspect")
        );
    }

    #[test]
    fn rules_ctx_reread_same_range_and_write_invalidation_and_post_compact_reread() {
        let ws = setup_workspace();
        let sid = "s-read";

        let settle_code = |ok: bool, output_spilled: bool| {
            record_tool_outcome(ToolOutcomeRecord {
                workspace_root: ws.path(),
                session_id: sid,
                agent: None,
                model: None,
                caller: Some("transport"),
                tool: crate::tools::code::CODE_TOOL_NAME,
                is_custom_tool: false,
                input_keys: vec!["code".into()],
                ok,
                error_code: (!ok).then(|| "exception".into()),
                error_brief: None,
                duration_ms: Some(10),
                output_bytes: 64,
                output_content: "ok",
                output_spilled,
                read_range: None,
                written_paths: Vec::new(),
                tool_status: None,
                explicit_background: false,
            });
        };

        let do_read = |path: &str, start: usize, end: usize| {
            record_tool_outcome(ToolOutcomeRecord {
                workspace_root: ws.path(),
                session_id: sid,
                agent: None,
                model: None,
                caller: Some("code"),
                tool: "read",
                is_custom_tool: false,
                input_keys: vec!["path".into(), "start_line".into()],
                ok: true,
                error_code: None,
                error_brief: None,
                duration_ms: Some(5),
                output_bytes: 100,
                output_content: "ok",
                output_spilled: false,
                read_range: Some(ReadRange {
                    path: path.into(),
                    start_line: start,
                    end_line: end,
                }),
                written_paths: Vec::new(),
                tool_status: None,
                explicit_background: false,
            });
            settle_code(true, false);
        };

        // 1. Initial read 1..=100 -> no friction
        do_read("src/main.rs", 1, 100);
        // 2. Sub-range reread 20..=50 -> triggers ctx_reread_same_range
        do_read("./src/main.rs", 20, 50);
        // 3. Write invalidates src/main.rs
        record_tool_outcome(ToolOutcomeRecord {
            workspace_root: ws.path(),
            session_id: sid,
            agent: None,
            model: None,
            caller: Some("code"),
            tool: "write",
            is_custom_tool: false,
            input_keys: vec!["content".into(), "path".into()],
            ok: true,
            error_code: None,
            error_brief: None,
            duration_ms: Some(5),
            output_bytes: 10,
            output_content: "written",
            output_spilled: false,
            read_range: None,
            written_paths: vec!["src/main.rs".into()],
            tool_status: None,
            explicit_background: false,
        });
        settle_code(true, false);
        // 3b. Read inside a spilled run_code is NOT committed -> follow-up read is not a reread
        record_tool_outcome(ToolOutcomeRecord {
            workspace_root: ws.path(),
            session_id: sid,
            agent: None,
            model: None,
            caller: Some("code"),
            tool: "read",
            is_custom_tool: false,
            input_keys: vec!["path".into()],
            ok: true,
            error_code: None,
            error_brief: None,
            duration_ms: Some(5),
            output_bytes: 100,
            output_content: "ok",
            output_spilled: false,
            read_range: Some(ReadRange {
                path: "src/spilled.rs".into(),
                start_line: 1,
                end_line: 500,
            }),
            written_paths: Vec::new(),
            tool_status: None,
            explicit_background: false,
        });
        settle_code(true, true);
        do_read("src/spilled.rs", 200, 260);
        // 4. Read after write -> no friction
        do_read("src/main.rs", 1, 100);

        // 5. Compaction occurs at checkpoint seq 10 (clears read_ranges, saves pre_compact_reads)
        record_compaction(ws.path(), sid, 10, Some("claude-sonnet"));
        // Duplicate checkpoint seq 10 is ignored
        record_compaction(ws.path(), sid, 10, Some("claude-sonnet"));

        // 6. Reread within first 3 reads after compaction -> triggers ctx_post_compact_reread (not same_range)
        do_read("src/main.rs", 1, 50);

        // 7. Three more reads of other files exhaust the 3-read post-compact watch window
        do_read("src/a.rs", 1, 10);
        do_read("src/b.rs", 1, 10);
        // 8. 4th read after compact of pre-compact file (different range) -> no post_compact_reread
        do_read("src/main.rs", 51, 100);

        let events = read_events(ws.path());
        let rules: Vec<&str> = events
            .iter()
            .map(|e| e["rule"].as_str().unwrap())
            .collect();
        assert_eq!(
            rules,
            vec![
                RULE_CTX_REREAD_SAME_RANGE,
                RULE_FAT_OUTPUT_OR_EMPTY_INSPECT,
                RULE_CTX_POST_COMPACT_REREAD,
            ]
        );
        assert_eq!(events[0]["tool_origin"], "ctx");
        assert_eq!(events[2]["model"], "claude-sonnet");
    }

    #[test]
    fn rule_ctx_reminder_churn_dedupes_every_third_and_skips_env() {
        let ws = setup_workspace();
        let sid = "s-rem";
        let base = Instant::now();

        // Env never triggers churn
        for i in 0..6 {
            record_context_delivery_at(ws.path(), sid, "env", base + Duration::from_secs(i));
        }
        assert!(read_events(ws.path()).is_empty());

        // Non-env sources trigger on 3rd and 6th only (not 1,2,4,5)
        for i in 1..=6 {
            record_context_delivery_at(ws.path(), sid, "tasks", base + Duration::from_secs(i));
        }
        let events = read_events(ws.path());
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["rule"], RULE_CTX_REMINDER_CHURN);
        assert!(
            events[0]["detail"]
                .as_str()
                .unwrap()
                .contains("hits_in_window=3")
        );
        assert!(
            events[1]["detail"]
                .as_str()
                .unwrap()
                .contains("hits_in_window=6")
        );
    }

    #[test]
    fn rule_ctx_step_bloat_triggers_above_15_percent() {
        let ws = setup_workspace();
        let sid = "s-bloat";
        let window = 100_000;

        // Baseline: 10_000 tokens
        record_step_bloat(ws.path(), sid, 10_000, window, Some("gpt-5"));
        // +15_000 (exactly 15%) -> does not exceed 15%
        record_step_bloat(ws.path(), sid, 25_000, window, Some("gpt-5"));
        // +15_001 (> 15%) -> triggers ctx_step_bloat
        record_step_bloat(ws.path(), sid, 40_001, window, Some("gpt-5"));

        let events = read_events(ws.path());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["dim"], "ctx");
        assert_eq!(events[0]["rule"], RULE_CTX_STEP_BLOAT);
        assert_eq!(events[0]["tool_origin"], "ctx");
        assert!(
            events[0]["detail"]
                .as_str()
                .unwrap()
                .contains("delta_tokens=15001")
        );
    }

    #[test]
    fn tracker_lru_evicts_beyond_64_sessions() {
        let mut t = Tracker::default();
        let root = PathBuf::from("/tmp/fake-ws");
        for i in 0..80 {
            let _ = t.get_or_insert(&root, &format!("sess-{i}"));
        }
        assert_eq!(t.sessions.len(), MAX_TRACKED_SESSIONS);
        assert!(!t.sessions.contains_key(&SessionKey {
            workspace_root: root.clone(),
            session_id: "sess-0".into(),
        }));
        assert!(t.sessions.contains_key(&SessionKey {
            workspace_root: root,
            session_id: "sess-79".into(),
        }));
    }

    #[test]
    fn batch_code_reads_aggregate_instead_of_spamming_ctx_reread() {
        let ws = setup_workspace();
        let sid = "s-batch";

        let run_batch = |files: &[&str]| {
            for p in files {
                record_tool_outcome(ToolOutcomeRecord {
                    workspace_root: ws.path(),
                    session_id: sid,
                    agent: None,
                    model: None,
                    caller: Some("code"),
                    tool: "read",
                    is_custom_tool: false,
                    input_keys: vec!["path".into()],
                    ok: true,
                    error_code: None,
                    error_brief: None,
                    duration_ms: Some(4),
                    output_bytes: 200,
                    output_content: "ok",
                    output_spilled: false,
                    read_range: Some(ReadRange {
                        path: (*p).into(),
                        start_line: 1,
                        end_line: 50,
                    }),
                    written_paths: Vec::new(),
                    tool_status: None,
                    explicit_background: false,
                });
            }
            record_tool_outcome(ToolOutcomeRecord {
                workspace_root: ws.path(),
                session_id: sid,
                agent: None,
                model: None,
                caller: Some("transport"),
                tool: crate::tools::code::CODE_TOOL_NAME,
                is_custom_tool: false,
                input_keys: vec!["code".into()],
                ok: true,
                error_code: None,
                error_brief: None,
                duration_ms: Some(50),
                output_bytes: 400,
                output_content: "summary",
                output_spilled: false,
                read_range: None,
                written_paths: Vec::new(),
                tool_status: None,
                explicit_background: false,
            });
        };

        let docs = ["k/1.md", "k/2.md", "k/3.md", "k/4.md", "k/5.md", "k/6.md"];
        run_batch(&docs);
        run_batch(&docs);

        let events = read_events(ws.path());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["rule"], RULE_CODE_BATCH_REREAD);
        assert_eq!(events[0]["dim"], "tool");
        assert!(events[0]["detail"].as_str().unwrap().contains("repeated_paths=6"));
    }

    #[test]
    fn rules_exec_bg_handoff_and_slow_readonly_and_non_text_read_skip() {
        let ws = setup_workspace();
        let sid = "s-blindspots";

        assert!(
            extract_read_range(
                &serde_json::json!({ "path": "missing.rs" }),
                Some(&serde_json::json!({ "path": "missing.rs", "kind": "unavailable", "reason": "not_found" }))
            )
            .is_none()
        );

        // Unrequested exec background promotion -> triggers exec_bg_handoff
        record_tool_outcome(ToolOutcomeRecord {
            workspace_root: ws.path(),
            session_id: sid,
            agent: None,
            model: None,
            caller: Some("code"),
            tool: "exec",
            is_custom_tool: false,
            input_keys: vec!["cmd".into()],
            ok: true,
            error_code: None,
            error_brief: None,
            duration_ms: Some(60_010),
            output_bytes: 120,
            output_content: "running",
            output_spilled: false,
            read_range: None,
            written_paths: Vec::new(),
            tool_status: Some("running"),
            explicit_background: false,
        });

        // Explicit background: true -> does NOT trigger exec_bg_handoff
        record_tool_outcome(ToolOutcomeRecord {
            workspace_root: ws.path(),
            session_id: sid,
            agent: None,
            model: None,
            caller: Some("code"),
            tool: "exec",
            is_custom_tool: false,
            input_keys: vec!["cmd".into(), "background".into()],
            ok: true,
            error_code: None,
            error_brief: None,
            duration_ms: Some(260),
            output_bytes: 120,
            output_content: "running",
            output_spilled: false,
            read_range: None,
            written_paths: Vec::new(),
            tool_status: Some("running"),
            explicit_background: true,
        });

        // Slow glob (> 3000ms) -> triggers slow_readonly_tool
        record_tool_outcome(ToolOutcomeRecord {
            workspace_root: ws.path(),
            session_id: sid,
            agent: None,
            model: None,
            caller: Some("code"),
            tool: "glob",
            is_custom_tool: false,
            input_keys: vec!["pattern".into()],
            ok: true,
            error_code: None,
            error_brief: None,
            duration_ms: Some(12_500),
            output_bytes: 80,
            output_content: "[]",
            output_spilled: false,
            read_range: None,
            written_paths: Vec::new(),
            tool_status: None,
            explicit_background: false,
        });

        let events = read_events(ws.path());
        let rules: Vec<&str> = events
            .iter()
            .map(|e| e["rule"].as_str().unwrap())
            .collect();
        assert_eq!(rules, vec![RULE_EXEC_BG_HANDOFF, RULE_SLOW_READONLY_TOOL]);
    }
}
