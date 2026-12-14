use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::contract::CodeSurface;
use crate::media::{MediaPayload, MediaRegistry};
use crate::ptc::{
    self, BindingContract, BudgetPause, CallInfo, CallState, ExecuteRequest, FailureKind,
    HostBinding, HostError, HostFn, Json, Limits, Namespace,
};
use crate::render;
use crate::utf8::prefix_utf8;

pub const CODE_TOOL_NAME: &str = "run_code";
pub const MAX_RUN_TIMEOUT_MS: u64 = 600_000;
pub const DEFAULT_RUN_TIMEOUT_MS: u64 = MAX_RUN_TIMEOUT_MS;
pub const MAX_RUN_WALL_TIMEOUT_MS: u64 = 1_800_000;
pub const MAX_CODE_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const LEDGER_KEEP: usize = 256;
const PRIORITY_CAP: usize = 64;
const NESTED_CANCEL_GRACE: Duration = Duration::from_secs(3);
const SUMMARY_VALUE_CHARS: usize = 80;
const BRIEF_CAP: usize = 160;
const OWNED_VALUE_DEPTH: usize = 128;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Serialize)]
pub struct NestedDiagnostic {
    pub code: String,
    pub severity: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct NestedOutcome {
    pub is_error: bool,
    pub is_cancelled: bool,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub error_details: Option<Value>,
    pub retryable: bool,
    pub content: String,
    pub data: Option<Value>,
    pub metadata: Option<Value>,
    pub diagnostics: Vec<NestedDiagnostic>,
    pub media: Vec<MediaPayload>,
}

impl NestedOutcome {
    pub fn ok(content: impl Into<String>, data: Value) -> Self {
        Self {
            is_error: false,
            is_cancelled: false,
            error_code: None,
            error_message: None,
            error_details: None,
            retryable: false,
            content: content.into(),
            data: Some(data),
            metadata: None,
            diagnostics: Vec::new(),
            media: Vec::new(),
        }
    }

    pub fn error(code: impl Into<String>, message: impl Into<String>, retryable: bool) -> Self {
        let msg = message.into();
        Self {
            is_error: true,
            is_cancelled: false,
            error_code: Some(code.into()),
            error_message: Some(msg.clone()),
            error_details: None,
            retryable,
            content: msg,
            data: None,
            metadata: None,
            diagnostics: Vec::new(),
            media: Vec::new(),
        }
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        let msg = message.into();
        Self {
            is_error: true,
            is_cancelled: true,
            error_code: Some("cancelled".into()),
            error_message: Some(msg.clone()),
            error_details: None,
            retryable: false,
            content: msg,
            data: None,
            metadata: None,
            diagnostics: Vec::new(),
            media: Vec::new(),
        }
    }
}

pub trait CodeHost: Send + Sync {
    fn has_tool(&self, tool_name: &str) -> bool;

    fn call_tool<'a>(
        &'a self,
        tool_name: &'a str,
        arguments_json: String,
        seq: u64,
        cancel: CancellationToken,
        pause: BudgetPause,
    ) -> BoxFuture<'a, NestedOutcome>;
}

#[derive(Debug, Clone)]
pub struct RunFailureInfo {
    pub code: Option<String>,
    pub kind: FailureKind,
    pub retryable: bool,
}

#[derive(Debug, Clone)]
pub struct RunCodeOutput {
    pub content: String,
    pub data: Option<Value>,
    pub media: Vec<MediaPayload>,
    pub failure: Option<RunFailureInfo>,
}

pub struct CodeModeRunner {
    surface: Arc<CodeSurface>,
    run_timeout_ms: u64,
    wall_timeout_ms: u64,
    spill_workspace: Option<PathBuf>,
    max_output_bytes: usize,
}

impl CodeModeRunner {
    pub fn new(surface: Arc<CodeSurface>) -> Self {
        Self {
            surface,
            run_timeout_ms: DEFAULT_RUN_TIMEOUT_MS,
            wall_timeout_ms: MAX_RUN_WALL_TIMEOUT_MS,
            spill_workspace: None,
            max_output_bytes: render::RUN_CODE_VIEW_MAX_BYTES,
        }
    }

    pub fn with_run_timeout_ms(mut self, ms: u64) -> Self {
        self.run_timeout_ms = ms.clamp(1, MAX_RUN_TIMEOUT_MS);
        self
    }

    pub fn with_wall_timeout_ms(mut self, ms: u64) -> Self {
        self.wall_timeout_ms = ms.clamp(1, MAX_RUN_WALL_TIMEOUT_MS);
        self
    }

    pub fn with_spill_workspace(mut self, root: Option<PathBuf>) -> Self {
        self.spill_workspace = root;
        self
    }

    pub fn with_max_output_bytes(mut self, max_bytes: usize) -> Self {
        self.max_output_bytes = max_bytes.clamp(1024, render::RUN_CODE_VIEW_MAX_BYTES);
        self
    }

    pub fn surface(&self) -> &Arc<CodeSurface> {
        &self.surface
    }

    pub fn input_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "code": {
                    "type": "string",
                    "description": "Async TypeScript/JavaScript body for the bound SDK below. Call inspect(value) to emit outputs."
                }
            },
            "required": ["code"],
            "additionalProperties": false
        })
    }

    pub fn description(&self) -> String {
        if self.surface.sdk.is_empty() {
            "run_code is unavailable because its code surface failed admission".to_string()
        } else {
            self.surface.sdk.clone()
        }
    }

    pub async fn execute(
        &self,
        code: String,
        host: Arc<dyn CodeHost>,
        cancel: CancellationToken,
    ) -> RunCodeOutput {
        if self.surface.sdk.is_empty() || self.surface.bindings.is_empty() {
            return RunCodeOutput {
                content: "run_code is unavailable because its code surface failed admission"
                    .to_string(),
                data: None,
                media: Vec::new(),
                failure: Some(RunFailureInfo {
                    code: Some("internal".into()),
                    kind: FailureKind::Internal,
                    retryable: false,
                }),
            };
        }

        let precheck = ptc::precheck::check(&code, &self.surface);
        let ledger = Arc::new(CallLedger::new());
        let reminders: Arc<Mutex<Vec<render::CallReminder>>> = Arc::new(Mutex::new(Vec::new()));
        let read_paging: Arc<Mutex<Vec<render::ReadPaging>>> = Arc::new(Mutex::new(Vec::new()));
        let media = Arc::new(Mutex::new(MediaRegistry::default()));

        let functions = build_bindings(
            &self.surface,
            &host,
            Arc::clone(&ledger),
            Arc::clone(&reminders),
            Arc::clone(&read_paging),
            Arc::clone(&media),
        );

        let request = ExecuteRequest {
            source: code.clone(),
            namespaces: vec![Namespace {
                name: "tools".to_string(),
                functions,
            }],
            limits: Limits {
                output_bytes: MAX_CODE_OUTPUT_BYTES,
                ..Limits::default()
            },
            budget: Duration::from_millis(self.run_timeout_ms),
            wall_budget: Some(Duration::from_millis(self.wall_timeout_ms)),
            grace: NESTED_CANCEL_GRACE,
            cancel,
        };

        let mut outcome = ptc::execute(request).await;
        if !precheck.is_empty() {
            let mut merged = precheck;
            for warning in outcome.warnings.drain(..) {
                if !merged.contains(&warning) {
                    merged.push(warning);
                }
            }
            outcome
                .field_miss_warnings
                .retain(|warning| !merged.contains(warning));
            outcome.warnings = merged;
        }

        let mut collected = reminders.lock().unwrap_or_else(|p| p.into_inner()).split_off(0);
        collected.sort_by_key(|r| r.seq);
        let collected_paging = read_paging
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .split_off(0);
        let (returned_media, invalid_media) = media
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .collect_inspected(&outcome.entries);
        if outcome.failure.is_none() && !invalid_media.is_empty() {
            outcome.failure = Some(ptc::Failure::illegal(format!(
                "unknown __litecode_media handle(s) ({}) not produced by any bound tool in this run",
                invalid_media.join(", ")
            )));
        }

        render_output(
            &ledger,
            &outcome,
            self.run_timeout_ms,
            self.wall_timeout_ms,
            &code,
            collected,
            collected_paging,
            returned_media,
            self.spill_workspace.as_deref(),
            self.max_output_bytes,
        )
    }
}

fn build_bindings(
    surface: &Arc<CodeSurface>,
    host: &Arc<dyn CodeHost>,
    ledger: Arc<CallLedger>,
    reminders: Arc<Mutex<Vec<render::CallReminder>>>,
    read_paging: Arc<Mutex<Vec<render::ReadPaging>>>,
    media: Arc<Mutex<MediaRegistry>>,
) -> Vec<HostBinding> {
    surface
        .bindings
        .iter()
        .filter_map(|(sdk_path, runtime_name)| {
            if !host.has_tool(runtime_name) {
                return None;
            }
            let sdk_path = sdk_path.clone();
            let runtime_name = runtime_name.clone();
            let contract = surface.tools.get(runtime_name.as_str()).and_then(|spec| {
                let output_schema = spec.output_schema.as_ref()?;
                let properties = output_schema.get("properties").and_then(Value::as_object)?;
                if properties.is_empty()
                    && output_schema
                        .get("additionalProperties")
                        .and_then(Value::as_bool)
                        != Some(false)
                {
                    return None;
                }
                let mut fields: Vec<String> = properties.keys().cloned().collect();
                fields.sort();
                Some(Arc::new(BindingContract {
                    fields: fields.into(),
                }))
            });
            let host = Arc::clone(host);
            let surface = Arc::clone(surface);
            let ledger = Arc::clone(&ledger);
            let reminders = Arc::clone(&reminders);
            let read_paging = Arc::clone(&read_paging);
            let media = Arc::clone(&media);
            Some(HostBinding {
                contract,
                name: sdk_path.clone(),
                function: HostFn::new(move |args, cancel, pause, info: CallInfo| {
                    invoke_binding(
                        runtime_name.clone(),
                        sdk_path.clone(),
                        Arc::clone(&reminders),
                        Arc::clone(&read_paging),
                        Arc::clone(&media),
                        info.seq,
                        args,
                        cancel,
                        pause,
                        Arc::clone(&host),
                        Arc::clone(&surface),
                        Arc::clone(&ledger),
                    )
                }),
            })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
async fn invoke_binding(
    tool_name: String,
    sdk_name: String,
    reminders: Arc<Mutex<Vec<render::CallReminder>>>,
    read_paging: Arc<Mutex<Vec<render::ReadPaging>>>,
    media: Arc<Mutex<MediaRegistry>>,
    seq: u64,
    args: Json,
    cancel: CancellationToken,
    pause: BudgetPause,
    host: Arc<dyn CodeHost>,
    surface: Arc<CodeSurface>,
    ledger: Arc<CallLedger>,
) -> Result<Value, HostError> {
    let decoded = decode_invocation(&args);
    drop(args);
    let (arguments, summary) = match decoded {
        Ok(decoded) => (decoded.arguments, decoded.summary),
        Err(DecodeFail::ExtraArgument { summary, count }) => {
            ledger.begin(seq, &sdk_name, &summary);
            let message = format!("'{sdk_name}' accepts exactly one argument, got {count}");
            return Err(reject_as_error(&ledger, seq, message));
        }
        Err(DecodeFail::Illegal(illegal)) => {
            ledger.begin(seq, &sdk_name, &illegal.summary);
            remind(
                &reminders,
                seq,
                &sdk_name,
                render::ReminderKind::Failure,
                None,
                render::rejected_arguments(&illegal.message, &[]),
            );
            return Err(reject_as_error(&ledger, seq, illegal.message));
        }
    };
    ledger.begin(seq, &sdk_name, &summary);
    let index = seq;

    if !host.has_tool(&tool_name) {
        return Err(contract_reject(
            &ledger,
            index,
            "not_found",
            &sdk_name,
            format!("tool '{sdk_name}' not found"),
        ));
    }
    let input_value: Value = match serde_json::from_str(&arguments) {
        Ok(value) => value,
        Err(error) => {
            let message = format!("tool arguments for '{sdk_name}' are not valid JSON: {error}");
            ledger.record(index, &NestedOutcome::error("invalid_input", &message, false));
            return Err(HostError::type_error(message));
        }
    };
    if let Err(error) = surface.validate_input(&tool_name, &input_value) {
        let message = format!("invalid input for '{sdk_name}': {error}");
        remind(
            &reminders,
            index,
            &sdk_name,
            render::ReminderKind::Failure,
            Some(error.clone()),
            render::rejected_arguments(&error, &legal_parameters(&surface, &tool_name)),
        );
        return Err(reject_as_error(&ledger, index, message));
    }

    let _nested_pause = pause.pause();
    let mut result = host
        .call_tool(&tool_name, arguments, index, cancel.child_token(), pause.clone())
        .await;
    drop(_nested_pause);

    if !result.is_error {
        let val = result.data.as_ref().unwrap_or(&Value::Null);
        if let Err(error) = surface.validate_output(&tool_name, val) {
            return Err(contract_reject(
                &ledger,
                index,
                "invalid_output",
                &sdk_name,
                format!("tool '{sdk_name}' returned data that does not match its JS contract: {error}"),
            ));
        }
    }

    let media_handles: Vec<Value> = if !result.is_error && !result.media.is_empty() {
        let payloads = std::mem::take(&mut result.media);
        let mut reg = media.lock().unwrap_or_else(|p| p.into_inner());
        payloads.into_iter().map(|p| reg.register(p)).collect()
    } else {
        Vec::new()
    };

    ledger.record(index, &result);

    if result.is_error {
        let code = call_error_code(&result).unwrap_or_else(|| "error".to_string());
        let message = result
            .error_message
            .clone()
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| result.content.clone());
        remind(
            &reminders,
            seq,
            &sdk_name,
            render::ReminderKind::Failure,
            None,
            format!("failed({code}); the program may have caught the error"),
        );
        if !result.diagnostics.is_empty() {
            let diag_value = json!({ "diagnostics": result.diagnostics });
            for text in render::lsp_diagnostics_reminders_from_value(&diag_value) {
                remind(
                    &reminders,
                    seq,
                    &sdk_name,
                    render::ReminderKind::Boundary,
                    None,
                    text,
                );
            }
        }
        let retryable = matches!(code.as_str(), "conflict" | "timeout") && result.retryable;
        return Err(HostError::tool(code, message, result.error_details.clone(), retryable));
    }

    let mut value = result.data.clone().unwrap_or(Value::Null);

    if sdk_name == "read" || sdk_name.ends_with(".read") {
        let meta = result.metadata.as_ref().and_then(Value::as_object);
        let has_more = meta
            .and_then(|m| m.get("has_more"))
            .or_else(|| value.get("has_more"))
            .and_then(Value::as_bool);
        let total_lines = meta
            .and_then(|m| m.get("total_lines"))
            .or_else(|| value.get("total_lines"))
            .and_then(Value::as_u64);
        if has_more == Some(true)
            && let Some(total_lines) = total_lines
            && let Some(lines) = value.get("lines").and_then(Value::as_array)
            && let (Some(first), Some(last)) = (lines.first(), lines.last())
            && let (Some(first_line), Some(first_text), Some(end_line), Some(last_text)) = (
                first.get("line").and_then(Value::as_u64),
                first.get("text").and_then(Value::as_str),
                last.get("line").and_then(Value::as_u64),
                last.get("text").and_then(Value::as_str),
            )
            && total_lines > end_line
        {
            read_paging
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(render::ReadPaging {
                    first_line,
                    end_line,
                    total_lines,
                    first_text: first_text.to_string(),
                    last_text: last_text.to_string(),
                });
        }
    }

    if !media_handles.is_empty() {
        let handles = Value::Array(media_handles);
        match &mut value {
            Value::Object(map) => {
                map.insert("media".to_string(), handles);
            }
            Value::Null => {
                value = json!({ "media": handles });
            }
            other => {
                let inner = std::mem::take(other);
                *other = json!({ "value": inner, "media": handles });
            }
        }
    }

    for text in render::reminders_for_call_with_metadata(&sdk_name, &value, result.metadata.as_ref())
    {
        remind(
            &reminders,
            seq,
            &sdk_name,
            render::ReminderKind::Boundary,
            None,
            text,
        );
    }

    Ok(value)
}

#[derive(Clone)]
struct LedgerLine {
    seq: u64,
    tool: String,
    args_summary: String,
    outcome: Option<String>,
    error_code: Option<String>,
    brief: Option<String>,
}

struct PendingCall {
    tool: String,
    summary: String,
}

struct LedgerSnapshot {
    lines: Vec<LedgerLine>,
    omitted: usize,
    by_tool: BTreeMap<String, (usize, usize)>,
    error_counts: BTreeMap<String, usize>,
}

struct CallLedger {
    lines: Mutex<Vec<LedgerLine>>,
    pending: Mutex<HashMap<u64, PendingCall>>,
    omitted: AtomicUsize,
    priority_used: AtomicUsize,
    by_tool: Mutex<BTreeMap<String, (usize, usize)>>,
    per_error: Mutex<BTreeMap<String, usize>>,
}

impl CallLedger {
    fn new() -> Self {
        Self {
            lines: Mutex::new(Vec::new()),
            pending: Mutex::new(HashMap::new()),
            omitted: AtomicUsize::new(0),
            priority_used: AtomicUsize::new(0),
            by_tool: Mutex::new(BTreeMap::new()),
            per_error: Mutex::new(BTreeMap::new()),
        }
    }

    fn note_settled(&self, tool: &str, outcome: &str) {
        let ok = outcome == "ok" || outcome.starts_with("ok(");
        let fail = outcome.starts_with("error");
        if !ok && !fail {
            return;
        }
        let mut counts = self.by_tool.lock().unwrap_or_else(|p| p.into_inner());
        let entry = counts.entry(tool.to_string()).or_insert((0, 0));
        if ok {
            entry.0 += 1;
        } else {
            entry.1 += 1;
        }
    }

    fn begin(&self, seq: u64, tool: &str, summary: &str) {
        let mut lines = self.lines.lock().unwrap_or_else(|p| p.into_inner());
        if lines.len() < LEDGER_KEEP {
            lines.push(LedgerLine {
                seq,
                tool: tool.to_string(),
                args_summary: summary.to_string(),
                outcome: None,
                error_code: None,
                brief: None,
            });
            return;
        }
        drop(lines);
        self.omitted.fetch_add(1, Ordering::Relaxed);
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(
                seq,
                PendingCall {
                    tool: tool.to_string(),
                    summary: summary.to_string(),
                },
            );
    }

    fn record(&self, seq: u64, result: &NestedOutcome) {
        let outcome = call_outcome_label(result);
        let error_code =
            call_error_code(result).or_else(|| outcome.strip_prefix("error:").map(str::to_string));
        if let Some(code) = &error_code {
            let mut counts = self.per_error.lock().unwrap_or_else(|p| p.into_inner());
            *counts.entry(code.clone()).or_default() += 1;
        }
        let brief = call_brief(result);
        let mut lines = self.lines.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(line) = lines.iter_mut().find(|line| line.seq == seq) {
            if line.outcome.is_none() {
                self.note_settled(&line.tool, &outcome);
                line.outcome = Some(outcome);
                line.error_code = error_code;
                line.brief = Some(brief);
            }
            return;
        }
        drop(lines);
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&seq);
        let Some(pending) = pending else {
            return;
        };
        if is_priority_state(&outcome) && self.priority_used.load(Ordering::Relaxed) < PRIORITY_CAP
        {
            self.priority_used.fetch_add(1, Ordering::Relaxed);
            self.omitted.fetch_sub(1, Ordering::Relaxed);
            self.note_settled(&pending.tool, &outcome);
            self.lines
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(LedgerLine {
                    seq,
                    tool: pending.tool,
                    args_summary: pending.summary,
                    outcome: Some(outcome),
                    error_code,
                    brief: Some(brief),
                });
            return;
        }
        self.note_settled(&pending.tool, &outcome);
    }

    fn snapshot(&self) -> LedgerSnapshot {
        let mut lines = self.lines.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let pending: Vec<(u64, PendingCall)> = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain()
            .collect();
        let mut omitted = self.omitted.load(Ordering::Relaxed);
        let mut priority_used = self.priority_used.load(Ordering::Relaxed);
        for (seq, pending) in pending {
            if priority_used < PRIORITY_CAP {
                priority_used += 1;
                omitted = omitted.saturating_sub(1);
                lines.push(LedgerLine {
                    seq,
                    tool: pending.tool,
                    args_summary: pending.summary,
                    outcome: Some("unsettled".to_string()),
                    error_code: None,
                    brief: None,
                });
            }
        }
        lines.sort_by_key(|line| line.seq);
        LedgerSnapshot {
            lines,
            omitted,
            by_tool: self.by_tool.lock().unwrap_or_else(|p| p.into_inner()).clone(),
            error_counts: self
                .per_error
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone(),
        }
    }
}

fn call_brief(result: &NestedOutcome) -> String {
    let text = if let Some(msg) = result.error_message.as_ref().filter(|m| !m.is_empty()) {
        msg.clone()
    } else if let Some(data) = result.data.as_ref() {
        if let Some(message) = data
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty() && data.get("ok") == Some(&Value::Bool(false)))
        {
            message.to_string()
        } else {
            let bytes = ptc::json_bytes(data).unwrap_or_default();
            String::from_utf8_lossy(&bytes[..bytes.len().min(BRIEF_CAP * 4)]).into_owned()
        }
    } else {
        render::compact_json_text(&result.content)
            .unwrap_or_else(|| result.content.lines().next().unwrap_or("").to_string())
    };
    let one_line = text.replace(['\n', '\r'], " ");
    let cut = prefix_utf8(&one_line, BRIEF_CAP);
    if cut.len() < one_line.len() {
        format!("{cut}…")
    } else {
        cut.to_string()
    }
}

fn is_priority_state(state: &str) -> bool {
    state == "cancelled"
        || state == "unsettled"
        || state.starts_with("error:")
        || state.starts_with("ok(")
}

fn call_outcome_label(result: &NestedOutcome) -> String {
    if result.is_cancelled {
        return "cancelled".to_string();
    }
    if !result.is_error
        && let Some((applied, total)) = edit_counts(result)
    {
        return format!("ok({applied}/{total})");
    }
    if result.is_error {
        let code = call_error_code(result).unwrap_or_else(|| "error".to_string());
        return format!("error:{code}");
    }
    if let Some(data) = result.data.as_ref()
        && data.get("ok") == Some(&Value::Bool(false))
    {
        let reason = data
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("not_ok");
        return format!("error:{reason}");
    }
    "ok".to_string()
}

fn edit_counts(result: &NestedOutcome) -> Option<(u64, u64)> {
    let data = result.data.as_ref()?;
    let results = data.get("results").and_then(Value::as_array)?;
    let total = results.len() as u64;
    if total == 0 {
        return None;
    }
    let ok = results
        .iter()
        .filter(|item| item.get("ok").and_then(Value::as_bool) == Some(true))
        .count() as u64;
    (ok < total).then_some((ok, total))
}

fn call_error_code(result: &NestedOutcome) -> Option<String> {
    if !result.is_error || result.is_cancelled {
        return None;
    }
    result.error_code.as_deref().map(display_error_code)
}

fn display_error_code(code: &str) -> String {
    match code {
        "invalid_input" | "invalid_regex" => "invalid_args".to_string(),
        _ => code.to_string(),
    }
}

fn remind(
    reminders: &Mutex<Vec<render::CallReminder>>,
    seq: u64,
    tool: &str,
    kind: render::ReminderKind,
    dedupe: Option<String>,
    text: String,
) {
    reminders
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(render::CallReminder {
            seq,
            tool: tool.to_string(),
            kind,
            dedupe,
            text,
        });
}

fn legal_parameters(surface: &CodeSurface, tool: &str) -> Vec<String> {
    let mut names: Vec<String> = surface
        .tools
        .get(tool)
        .and_then(|spec| spec.input_schema.get("properties"))
        .and_then(Value::as_object)
        .map(|properties| properties.keys().cloned().collect())
        .unwrap_or_default();
    names.sort();
    names
}

fn reject_as_error(ledger: &CallLedger, index: u64, message: String) -> HostError {
    ledger.record(index, &NestedOutcome::error("invalid_args", &message, false));
    HostError::tool("invalid_args", message, None, false)
}

fn contract_reject(
    ledger: &CallLedger,
    index: u64,
    code: &str,
    tool: &str,
    message: String,
) -> HostError {
    ledger.record(index, &NestedOutcome::error(code, &message, false));
    HostError::contract(code, message, tool)
}

struct DecodedInvocation {
    arguments: String,
    summary: String,
}

struct IllegalInvocation {
    summary: String,
    message: String,
}

enum DecodeFail {
    ExtraArgument { summary: String, count: usize },
    Illegal(IllegalInvocation),
}

fn decode_invocation(payload: &Json) -> Result<DecodedInvocation, DecodeFail> {
    let value = payload.as_value();
    if value.is_null() || matches!(value, Value::Array(items) if items.is_empty()) {
        return Ok(DecodedInvocation {
            arguments: "{}".to_string(),
            summary: String::new(),
        });
    }
    if let Value::Array(items) = value
        && items.len() >= 2
    {
        let summary = items
            .first()
            .map(key_arg_summary)
            .filter(|summary| !summary.is_empty())
            .unwrap_or_else(|| "extra argument".to_string());
        return Err(DecodeFail::ExtraArgument {
            summary,
            count: items.len(),
        });
    }
    let summary = key_arg_summary(value);
    if exceeds_owned_depth(value) {
        return Err(DecodeFail::Illegal(IllegalInvocation {
            summary,
            message: "tool arguments are nested too deeply to enter the host pipeline".to_string(),
        }));
    }
    let arguments = match encode_json(value) {
        Ok(arguments) => arguments,
        Err(message) => {
            return Err(DecodeFail::Illegal(IllegalInvocation { summary, message }));
        }
    };
    Ok(DecodedInvocation { arguments, summary })
}

fn exceeds_owned_depth(value: &Value) -> bool {
    let mut stack = vec![(value, 0usize)];
    while let Some((value, depth)) = stack.pop() {
        if depth > OWNED_VALUE_DEPTH {
            return true;
        }
        match value {
            Value::Array(items) => {
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            Value::Object(map) => {
                for child in map.values() {
                    stack.push((child, depth + 1));
                }
            }
            _ => {}
        }
    }
    false
}

fn encode_json(value: &Value) -> Result<String, String> {
    let bytes = ptc::json_bytes(value)?;
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

fn key_arg_summary(args: &Value) -> String {
    let Some(object) = args.as_object() else {
        return scalar_text(args)
            .map(|text| truncate_chars(&text, SUMMARY_VALUE_CHARS))
            .unwrap_or_default();
    };
    const PREFERRED: &[&str] = &["path", "pattern", "glob", "query", "cmd", "job_id", "url"];
    let mut parts = Vec::new();
    for key in PREFERRED {
        if let Some(text) = object.get(*key).and_then(scalar_text) {
            parts.push(format!("{key}={}", truncate_chars(&text, SUMMARY_VALUE_CHARS)));
        }
    }
    if parts.is_empty()
        && let Some(text) = object
            .get("edits")
            .and_then(Value::as_array)
            .and_then(|edits| edits.first())
            .and_then(Value::as_object)
            .and_then(|first| first.get("path"))
            .and_then(scalar_text)
    {
        parts.push(format!("path={}", truncate_chars(&text, SUMMARY_VALUE_CHARS)));
    }
    if parts.is_empty() {
        for (key, value) in object.iter().take(3) {
            if let Some(text) = scalar_text(value) {
                parts.push(format!("{key}={}", truncate_chars(&text, SUMMARY_VALUE_CHARS)));
            }
        }
    }
    parts.join(" ")
}

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn render_output(
    ledger: &CallLedger,
    outcome: &ptc::Outcome,
    run_timeout_ms: u64,
    wall_timeout_ms: u64,
    source: &str,
    reminders: Vec<render::CallReminder>,
    read_paging: Vec<render::ReadPaging>,
    media: Vec<MediaPayload>,
    spill_workspace: Option<&std::path::Path>,
    max_output_bytes: usize,
) -> RunCodeOutput {
    let effective_timeout_ms = outcome
        .failure
        .as_ref()
        .filter(|failure| {
            failure.kind == FailureKind::Timeout && failure.message == "wall budget exceeded"
        })
        .map_or(run_timeout_ms, |_| wall_timeout_ms);
    let failure_text = outcome.failure.as_ref().map(|failure| match failure.kind {
        FailureKind::Timeout => format!("run_code timed out after {effective_timeout_ms}ms"),
        FailureKind::Cancelled => "code execution cancelled".to_string(),
        FailureKind::OutputLimit => failure.message.clone(),
        FailureKind::IllegalOutput => {
            if failure.message.starts_with("unknown __litecode_media") {
                failure.message.clone()
            } else {
                format!("inspected output is not presentable: {}", failure.message)
            }
        }
        _ => failure.message.clone(),
    });
    let failure_kind = outcome.failure.as_ref().map(|failure| failure.kind);
    let resource = outcome.failure.as_ref().and_then(|failure| failure.resource);
    let (entries, illegal_output) = match entry_views(&outcome.entries) {
        Ok(entries) => (entries, None),
        Err(message) => (Vec::new(), Some(message)),
    };
    let (failure_text, failure_kind) = match &illegal_output {
        Some(message) => (Some(message.clone()), Some(FailureKind::IllegalOutput)),
        None => (failure_text, failure_kind),
    };

    let snapshot = ledger.snapshot();
    let mut calls = Vec::with_capacity(snapshot.lines.len());
    for line in &snapshot.lines {
        let record = outcome.calls.iter().find(|call| call.seq == line.seq);
        calls.push(render::LedgerSnap {
            seq: line.seq,
            tool: line.tool.clone(),
            summary: line.args_summary.clone(),
            state: merge_call_outcome(line.outcome.as_deref(), record.map(|call| call.state)),
            error_code: line.error_code.clone(),
            brief: line.brief.clone(),
        });
    }
    let report = render::RunReport {
        reminders,
        warnings: outcome.warnings.clone(),
        field_miss_warnings: outcome.field_miss_warnings.clone(),
        dropped_undefined: outcome.dropped_undefined.head_line(),
        entries,
        read_paging,
        failure_text,
        failure_kind,
        resource,
        timeout_ms: effective_timeout_ms,
        duration_ms: outcome.duration_ms,
        calls,
        calls_omitted: snapshot.omitted,
        by_tool: snapshot.by_tool.clone(),
        error_counts: snapshot.error_counts.clone(),
        call_total: Some(outcome.calls.len()),
        unsettled_total: Some(
            outcome
                .calls
                .iter()
                .filter(|call| call.state == CallState::CancelledUnfinished)
                .count(),
        ),
        failure_location: outcome.failure.as_ref().and_then(|f| f.location),
        failure_at_end: outcome.failure.as_ref().is_some_and(|f| f.at_end_of_input),
        failure_stack: outcome.failure.as_ref().and_then(|f| f.stack.clone()),
        source: source.to_string(),
        tool_error: outcome.failure.as_ref().and_then(|failure| {
            let info = failure.tool_error.as_ref()?;
            let summary = snapshot
                .lines
                .iter()
                .find(|line| line.seq == info.seq)
                .map(|line| line.args_summary.clone())
                .unwrap_or_default();
            Some(render::UncaughtToolError {
                seq: info.seq,
                tool: if info.tool.is_empty() {
                    snapshot
                        .lines
                        .iter()
                        .find(|line| line.seq == info.seq)
                        .map(|line| line.tool.clone())
                        .unwrap_or_default()
                } else {
                    info.tool.clone()
                },
                code: info.code.clone(),
                message: failure.message.clone(),
                summary,
                details: info.details.clone(),
            })
        }),
        uncaught_type_error: outcome
            .failure
            .as_ref()
            .is_some_and(|f| f.uncaught_type_error),
    };

    let rendered =
        render::render_model_view_with_budget(&report, spill_workspace, max_output_bytes);
    let data = render::human_data(&report, rendered.spilled);

    if illegal_output.is_some() {
        return RunCodeOutput {
            content: rendered.content,
            data,
            media: Vec::new(),
            failure: Some(RunFailureInfo {
                code: Some("invalid_output".into()),
                kind: FailureKind::IllegalOutput,
                retryable: false,
            }),
        };
    }

    let failure = outcome.failure.as_ref().map(|f| {
        if let Some(info) = &f.tool_error {
            RunFailureInfo {
                code: Some(info.code.clone()),
                kind: f.kind,
                retryable: false,
            }
        } else {
            let (code, retryable) = match f.kind {
                FailureKind::Exception => (Some("exception".to_string()), false),
                FailureKind::Timeout | FailureKind::OutputLimit => (None, true),
                _ => (None, false),
            };
            RunFailureInfo {
                code,
                kind: f.kind,
                retryable,
            }
        }
    });

    RunCodeOutput {
        content: rendered.content,
        data,
        media: if failure.is_none() { media } else { Vec::new() },
        failure,
    }
}

fn merge_call_outcome(host: Option<&str>, state: Option<CallState>) -> String {
    if matches!(state, Some(CallState::CancelledUnfinished)) {
        return "unsettled".to_string();
    }
    match host {
        Some(outcome) if !outcome.is_empty() => outcome.to_string(),
        _ => "unsettled".to_string(),
    }
}

fn entry_views(entries: &[ptc::Entry]) -> Result<Vec<render::EntryView>, String> {
    let mut views = Vec::with_capacity(entries.len());
    for entry in entries {
        let mut values = Vec::with_capacity(entry.values.len());
        for value in &entry.values {
            values.push(present_inspected_value(value)?);
        }
        views.push(render::EntryView { values });
    }
    Ok(views)
}

fn present_inspected_value(value: &Json) -> Result<Value, String> {
    let raw = value.as_value();
    if let Value::String(text) = raw {
        return Ok(Value::String(text.clone()));
    }
    if exceeds_owned_depth(raw) {
        return Ok(Value::String(encode_json(raw)?));
    }
    serde_json::to_string(raw).map_err(|error| error.to_string())?;
    Ok(raw.clone())
}
