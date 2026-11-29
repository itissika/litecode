//! Observe-only diagnostics: panic crash logs, last-turn heartbeat, tool audit JSONL.
//!
//! Write failures never change control flow or tool results (warn only).

use std::cell::RefCell;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Tracing target for tool-audit lines (pairs with JSONL on disk).
pub const TOOL_AUDIT_TARGET: &str = "litecode.tool_audit";

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

pub fn diagnostics_root(data_root: &Path) -> PathBuf {
    data_root.join("diagnostics")
}

/// Sanitize like `wire_dump::session_dir_name`: illegal → `_`, empty → `_unknown`.
pub fn sanitize_session_id(session_id: &str) -> String {
    let raw = session_id.trim();
    if raw.is_empty() {
        return "_unknown".to_string();
    }
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.chars().all(|c| c == '_' || c == '.') {
        "_unknown".to_string()
    } else {
        out
    }
}

pub fn session_diag_dir(data_root: &Path, session_id: &str) -> PathBuf {
    diagnostics_root(data_root).join(sanitize_session_id(session_id))
}

fn process_diag_dir(data_root: &Path) -> PathBuf {
    diagnostics_root(data_root).join("_process")
}

fn ensure_dir(path: &Path) -> std::io::Result<()> {
    fs::create_dir_all(path)
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn truncate_err(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

// ---------------------------------------------------------------------------
// last-turn.json
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LastTurnSnapshot {
    pub session_id: String,
    pub turn_id: String,
    pub step: u64,
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_rel: Option<String>,
    pub updated_unix_ms: u64,
}

/// Overwrite `diagnostics/<sid>/last-turn.json`. Failures warn only.
pub fn write_last_turn(data_root: &Path, session_id: &str, snap: &LastTurnSnapshot) {
    let dir = session_diag_dir(data_root, session_id);
    if let Err(e) = ensure_dir(&dir) {
        tracing::warn!(error = %e, "diagnostics: mkdir for last-turn failed");
        return;
    }
    let path = dir.join("last-turn.json");
    match serde_json::to_vec_pretty(snap) {
        Ok(bytes) => {
            if let Err(e) = fs::write(&path, bytes) {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "diagnostics: write last-turn.json failed"
                );
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "diagnostics: serialize last-turn failed");
        }
    }
}

// ---------------------------------------------------------------------------
// tool-audit.jsonl
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuditEvent {
    pub ts_unix_ms: u64,
    pub phase: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<u64>,
    pub tool: String,
    pub call_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_outcome: Option<String>,
    /// `transport` or `code`; absent on older audit rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Outer `run_code` call id for a nested tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_call_id: Option<String>,
    /// Model-facing SDK path (`process.exec_command`) or the tool name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_path: Option<String>,
    /// Top-level input names only; values are never recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_keys: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_bytes: Option<usize>,
    /// Top-level `result.data` names only; values are never recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_fields: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

impl AuditEvent {
    pub fn new(
        phase: impl Into<String>,
        session_id: impl Into<String>,
        tool: impl Into<String>,
        call_id: impl Into<String>,
    ) -> Self {
        let tls = DiagContext::snapshot();
        Self {
            ts_unix_ms: unix_ms(),
            phase: phase.into(),
            session_id: session_id.into(),
            turn_id: tls.as_ref().map(|s| s.turn_id.clone()),
            step: tls.as_ref().map(|s| s.step),
            tool: tool.into(),
            call_id: call_id.into(),
            rule_id: None,
            ok: None,
            error_kind: None,
            error: None,
            auth_outcome: None,
            caller: None,
            parent_call_id: None,
            tool_path: None,
            input_keys: None,
            input_bytes: None,
            output_fields: None,
            content_bytes: None,
            data_bytes: None,
            duration_ms: None,
            error_code: None,
        }
    }
}

/// Append one JSONL line. On failure: warn only — never affects tool results.
pub fn append_tool_audit(data_root: &Path, session_id: &str, event: &AuditEvent) {
    tracing::info!(
        target: TOOL_AUDIT_TARGET,
        phase = %event.phase,
        session_id = %event.session_id,
        turn_id = event.turn_id.as_deref().unwrap_or(""),
        step = event.step.unwrap_or(0),
        tool = %event.tool,
        call_id = %event.call_id,
        ok = ?event.ok,
        error_kind = event.error_kind.as_deref().unwrap_or(""),
        auth_outcome = event.auth_outcome.as_deref().unwrap_or(""),
        "tool_audit"
    );

    let dir = session_diag_dir(data_root, session_id);
    if let Err(e) = ensure_dir(&dir) {
        tracing::warn!(error = %e, "diagnostics: mkdir for tool-audit failed");
        return;
    }
    let path = dir.join("tool-audit.jsonl");
    let line = match serde_json::to_string(event) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "diagnostics: serialize audit event failed");
            return;
        }
    };
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => {
            if let Err(e) = writeln!(f, "{line}") {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "diagnostics: append tool-audit.jsonl failed"
                );
            }
        }
        Err(e) => {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "diagnostics: open tool-audit.jsonl failed"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// wire-note.txt
// ---------------------------------------------------------------------------

/// Resolve `$LITECODE_LLM_WIRE/<sanitized>/` if env is set.
pub fn wire_paths(session_id: &str) -> Option<(PathBuf, String)> {
    let raw = std::env::var("LITECODE_LLM_WIRE").ok()?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let base = PathBuf::from(raw);
    let folder = sanitize_session_id(session_id);
    let abs = base.join(&folder);
    let rel = format!("{folder}/");
    Some((abs, rel))
}

/// Write plain-text wire pointer (no symlink). Failures warn only.
pub fn note_wire_pointer(data_root: &Path, session_id: &str) {
    let dir = session_diag_dir(data_root, session_id);
    if let Err(e) = ensure_dir(&dir) {
        tracing::warn!(error = %e, "diagnostics: mkdir for wire-note failed");
        return;
    }
    let path = dir.join("wire-note.txt");
    let body = match std::env::var("LITECODE_LLM_WIRE") {
        Ok(base) if !base.trim().is_empty() => {
            let folder = sanitize_session_id(session_id);
            let base = base.trim();
            let absolute = PathBuf::from(base).join(&folder);
            format!(
                "LITECODE_LLM_WIRE={base}\nsession_folder={folder}\nabsolute={}\n# copy summary.jsonl + latest *.response.sse.jsonl when filing a bug\n",
                absolute.display()
            )
        }
        _ => "wire: disabled\n".to_string(),
    };
    if let Err(e) = fs::write(&path, body) {
        tracing::warn!(
            path = %path.display(),
            error = %e,
            "diagnostics: write wire-note.txt failed"
        );
    }
}

// ---------------------------------------------------------------------------
// DiagContext TLS
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct DiagSnapshot {
    pub data_root: PathBuf,
    pub session_id: String,
    pub turn_id: String,
    pub step: u64,
    pub last_tool: Option<String>,
    pub last_call_id: Option<String>,
}

struct DiagState {
    data_root: PathBuf,
    session_id: String,
    turn_id: String,
    step: u64,
    last_tool: Option<String>,
    last_call_id: Option<String>,
}

thread_local! {
    static DIAG: RefCell<Option<DiagState>> = const { RefCell::new(None) };
}

/// 进程级全局数据根：仅首次写入生效，避免被后续工作区静默覆盖。
static FALLBACK_DATA_ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);
static PANIC_HOOK_INSTALLED: OnceLock<()> = OnceLock::new();

pub struct DiagContext;

#[cfg(test)]
fn fallback_data_root_for_test() -> Option<PathBuf> {
    FALLBACK_DATA_ROOT.lock().ok().and_then(|g| g.clone())
}

/// RAII guard: clears TLS on drop.
pub struct DiagGuard {
    _private: (),
}

impl Drop for DiagGuard {
    fn drop(&mut self) {
        DIAG.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
}

impl DiagContext {
    /// Enter turn diagnostics scope (call at `run_with_turn` entry).
    pub fn enter(
        data_root: PathBuf,
        session_id: impl Into<String>,
        turn_id: impl Into<String>,
    ) -> DiagGuard {
        let session_id = session_id.into();
        let turn_id = turn_id.into();
        DIAG.with(|cell| {
            *cell.borrow_mut() = Some(DiagState {
                data_root,
                session_id,
                turn_id,
                step: 0,
                last_tool: None,
                last_call_id: None,
            });
        });
        DiagGuard { _private: () }
    }

    pub fn update_step(step: u64) {
        DIAG.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state.step = step;
            }
        });
    }

    pub fn update_last_tool(tool: &str, call_id: &str) {
        DIAG.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state.last_tool = Some(tool.to_string());
                state.last_call_id = Some(call_id.to_string());
            }
        });
    }

    pub fn snapshot() -> Option<DiagSnapshot> {
        DIAG.with(|cell| {
            cell.borrow().as_ref().map(|s| DiagSnapshot {
                data_root: s.data_root.clone(),
                session_id: s.session_id.clone(),
                turn_id: s.turn_id.clone(),
                step: s.step,
                last_tool: s.last_tool.clone(),
                last_call_id: s.last_call_id.clone(),
            })
        })
    }
}

// ---------------------------------------------------------------------------
// Panic hook + crash log
// ---------------------------------------------------------------------------

/// 安装链式 panic hook；fallback 数据根首调生效，重复调用不重装。
pub fn install_panic_hook(fallback_data_root: PathBuf) {
    if let Ok(mut slot) = FALLBACK_DATA_ROOT.lock() {
        if slot.is_none() {
            *slot = Some(fallback_data_root);
        }
    }
    if PANIC_HOOK_INSTALLED.set(()).is_err() {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic".to_string()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let bt = std::backtrace::Backtrace::force_capture();
        let backtrace = format!("{bt}");
        let ctx = DiagContext::snapshot();
        let data_root = ctx
            .as_ref()
            .map(|c| c.data_root.clone())
            .or_else(|| FALLBACK_DATA_ROOT.lock().ok().and_then(|g| g.clone()));
        if let Some(root) = data_root {
            let sid = ctx.as_ref().map(|c| c.session_id.as_str());
            let _ = write_crash_log(
                &root,
                sid,
                &payload,
                &backtrace,
                Some(&location),
                ctx.as_ref(),
            );
        }
        previous(info);
    }));
}

/// 写 `crash-<unix_secs>.log`；可脱离 panic 流程测试。
pub fn write_crash_log(
    data_root: &Path,
    session_id: Option<&str>,
    payload: &str,
    backtrace: &str,
    location: Option<&str>,
    ctx: Option<&DiagSnapshot>,
) -> std::io::Result<PathBuf> {
    let dir = match session_id {
        Some(sid) if !sid.trim().is_empty() => session_diag_dir(data_root, sid),
        _ => process_diag_dir(data_root),
    };
    ensure_dir(&dir)?;
    let path = dir.join(format!("crash-{}.log", unix_secs()));
    let mut body = String::new();
    body.push_str(&format!("panic: {payload}\n"));
    if let Some(loc) = location {
        body.push_str(&format!("location: {loc}\n"));
    }
    if let Some(c) = ctx {
        body.push_str(&format!("session_id: {}\n", c.session_id));
        body.push_str(&format!("turn_id: {}\n", c.turn_id));
        body.push_str(&format!("step: {}\n", c.step));
        if let Some(t) = &c.last_tool {
            body.push_str(&format!("last_tool: {t}\n"));
        }
        if let Some(id) = &c.last_call_id {
            body.push_str(&format!("last_call_id: {id}\n"));
        }
    }
    body.push_str("\nbacktrace:\n");
    body.push_str(backtrace);
    body.push('\n');
    fs::write(&path, body)?;
    Ok(path)
}

// ---------------------------------------------------------------------------
// Helpers used by runtime / tool call sites
// ---------------------------------------------------------------------------

/// Human-readable phase label for last-turn.json (snake-ish; unknown → "unknown").
pub fn turn_phase_label(phase: &crate::runtime::observer::TurnPhase) -> String {
    use crate::runtime::observer::TurnPhase;
    match phase {
        TurnPhase::Idle => "idle".into(),
        TurnPhase::Starting => "starting".into(),
        TurnPhase::Compacting => "compacting".into(),
        TurnPhase::CallingLlm => "calling_llm".into(),
        TurnPhase::Streaming => "streaming".into(),
        TurnPhase::ExecutingTools => "executing_tools".into(),
        TurnPhase::AwaitingPermission { .. } => "awaiting_permission".into(),
        TurnPhase::Cancelling => "cancelling".into(),
        TurnPhase::Finalizing => "finalizing".into(),
        TurnPhase::Failed { .. } => "failed".into(),
    }
}

/// Best-effort last-turn heartbeat from runtime (observe-only).
pub fn heartbeat_last_turn(
    data_root: &Path,
    session_id: &str,
    turn_id: &str,
    step: u64,
    phase: &str,
    last_error: Option<&str>,
) {
    let tls = DiagContext::snapshot();
    let wire_rel = wire_paths(session_id).map(|(_, rel)| format!("wire/{rel}"));
    let snap = LastTurnSnapshot {
        session_id: session_id.to_string(),
        turn_id: turn_id.to_string(),
        step,
        phase: phase.to_string(),
        last_tool: tls.as_ref().and_then(|s| s.last_tool.clone()),
        last_call_id: tls.as_ref().and_then(|s| s.last_call_id.clone()),
        last_error: last_error.map(|e| truncate_err(e, 200)),
        wire_rel,
        updated_unix_ms: unix_ms(),
    };
    write_last_turn(data_root, session_id, &snap);
}

/// Emit a tool-audit event + refresh last_tool TLS / last-turn on start.
pub fn emit_tool_audit(data_root: &Path, event: &AuditEvent) {
    if event.phase == "start" {
        DiagContext::update_last_tool(&event.tool, &event.call_id);
        let tls = DiagContext::snapshot();
        let turn_id = event
            .turn_id
            .clone()
            .or_else(|| tls.as_ref().map(|s| s.turn_id.clone()))
            .unwrap_or_default();
        let step = event
            .step
            .or_else(|| tls.as_ref().map(|s| s.step))
            .unwrap_or(0);
        heartbeat_last_turn(
            data_root,
            &event.session_id,
            &turn_id,
            step,
            "executing_tools",
            None,
        );
    }
    append_tool_audit(data_root, &event.session_id, event);
}

/// Log wire capture path for TurnError / GiveUp (observe-only).
pub fn log_turn_error_wire(session_id: &str, turn_id: &str, message: &str) {
    match wire_paths(session_id) {
        Some((abs, rel)) => {
            tracing::error!(
                session_id = %session_id,
                turn_id = %turn_id,
                wire_dir = %abs.display(),
                wire_rel = %rel,
                error = %message,
                "turn error; wire capture path"
            );
        }
        None => {
            tracing::error!(
                session_id = %session_id,
                turn_id = %turn_id,
                wire_dir = ?Option::<&str>::None,
                wire_rel = ?Option::<&str>::None,
                error = %message,
                "turn error; wire capture disabled (LITECODE_LLM_WIRE unset)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_trace_fields_are_optional_and_round_trip() {
        let mut event = AuditEvent::new("exec_done", "s1", "exec_command", "s1:code:1");
        event.caller = Some("code".into());
        event.parent_call_id = Some("outer-1".into());
        event.tool_path = Some("process.exec_command".into());
        event.input_keys = Some(vec!["cmd".into(), "yield_time_ms".into()]);
        event.input_bytes = Some(42);
        event.output_fields = Some(vec!["exit_code".into(), "output".into()]);
        event.content_bytes = Some(7);
        event.data_bytes = Some(11);
        event.duration_ms = Some(9);
        event.error_code = Some("invalid_output".into());

        let encoded = serde_json::to_value(&event).expect("audit event serializes");
        let obj = encoded.as_object().expect("object");
        assert_eq!(obj["caller"], "code");
        assert_eq!(obj["parent_call_id"], "outer-1");
        assert_eq!(obj["tool_path"], "process.exec_command");
        assert_eq!(obj["input_keys"][0], "cmd");
        assert_eq!(obj["output_fields"][1], "output");

        let decoded: AuditEvent = serde_json::from_value(encoded).expect("round trip");
        assert_eq!(decoded, event);
    }

    #[test]
    fn old_audit_rows_without_trace_fields_still_deserialize() {
        let old =
            r#"{"ts_unix_ms":1,"phase":"start","session_id":"s","tool":"read","call_id":"c"}"#;
        let decoded: AuditEvent = serde_json::from_str(old).expect("old row");
        assert_eq!(decoded.caller, None);
        assert_eq!(decoded.input_keys, None);
        assert_eq!(decoded.output_fields, None);
    }

    #[test]
    fn panic_fallback_data_root_is_first_writer_wins() {
        install_panic_hook(PathBuf::from("/tmp/p05-first"));
        let first = fallback_data_root_for_test();
        assert!(first.is_some(), "first install must record the root");
        install_panic_hook(PathBuf::from("/tmp/p05-second"));
        assert_eq!(fallback_data_root_for_test(), first);
    }
}
