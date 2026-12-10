use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use tokio_util::sync::CancellationToken;

use crate::authority::responses::{
    FunctionCallOutput, FunctionCallOutputItemParam, InputContent, InputFileContent,
    InputImageContent, InputTextContent,
};
use crate::context_pipeline::Context;
use crate::permission::{PermissionEngine, PermissionSink};
use crate::runtime::diagnostics::{AuditEvent, emit_tool_audit};
use crate::context_pipeline::media::MediaPolicy;
use crate::tool::output::ingest_tool_media_parts;
use crate::tool::authorize::{AuthResult, authorize};
use crate::tool::resource_gate::{ToolEffects, process_resource_gate};
use crate::tool::schema_validate::{
    check_tool_input, invalid_input_for, parse_tool_arguments,
};
use crate::tool::trait_::{Tool, ToolExecutionContext};
use crate::tool::write_lock::{ResourceKey, WorkspaceWriteLock};
use crate::types::{
    FunctionToolCall, Item, MediaArtifact, MediaKind, Result, ToolCallResult, ToolErrorKind,
    ToolOutputPart, ToolResultData,
};

/// UI-only `result.data` payload cap. `run_code`'s aggregate is ~1 KB; this
/// bounds a pathological program that calls many distinct tools.
const MAX_UI_RESULT_DATA_BYTES: usize = 16 * 1024;

/// A nested tool's safety net may not outlive the run's hard cap. Built-in
/// tools are already shorter; this bounds configurable MCP/custom timeouts.
const MAX_NESTED_TOOL_TIMEOUT: Duration =
    Duration::from_millis(crate::tools::code::MAX_RUN_TIMEOUT_MS);

#[derive(Debug)]
pub(crate) struct Batch {
    pub is_concurrency_safe: bool,
    pub blocks: Vec<FunctionToolCall>,
}

pub(crate) fn partition_tool_calls(
    tool_uses: &[FunctionToolCall],
    tools: &[Arc<dyn Tool>],
    workspace_root: &Path,
    path_mode_for: impl Fn(&str) -> crate::workspace::ToolPathMode,
) -> Vec<Batch> {
    let mut batches: Vec<Batch> = Vec::new();

    for tu in tool_uses {
        let tu_input = serde_json::from_str(&tu.arguments).unwrap_or(serde_json::Value::Null);
        let tool = tools.iter().find(|t| t.name() == tu.name);
        let (is_safe, effects) = match tool {
            Some(tool) => tool_schedule(
                tool.as_ref(),
                &tu_input,
                path_mode_for(&tu.name),
                workspace_root,
            ),
            None => (false, ToolEffects::default()),
        };

        if is_safe
            && batches.last().is_some_and(|b| {
                b.is_concurrency_safe
                    && !batch_conflicts_with(b, &effects, tools, workspace_root, &path_mode_for)
            })
        {
            batches.last_mut().unwrap().blocks.push(tu.clone());
        } else {
            batches.push(Batch {
                is_concurrency_safe: is_safe,
                blocks: vec![tu.clone()],
            });
        }
    }

    batches
}

fn tool_schedule(
    tool: &dyn Tool,
    input: &serde_json::Value,
    path_mode: crate::workspace::ToolPathMode,
    workspace_root: &Path,
) -> (bool, ToolEffects) {
    let effects = tool.effects(input, path_mode, workspace_root);
    if effects.declares() {
        let safe = effects.writes.is_empty();
        (safe, effects)
    } else {
        (tool.is_concurrency_safe(input), ToolEffects::default())
    }
}

fn batch_conflicts_with(
    batch: &Batch,
    effects: &ToolEffects,
    tools: &[Arc<dyn Tool>],
    workspace_root: &Path,
    path_mode_for: &impl Fn(&str) -> crate::workspace::ToolPathMode,
) -> bool {
    for existing in &batch.blocks {
        let input = serde_json::from_str(&existing.arguments).unwrap_or(serde_json::Value::Null);
        let Some(tool) = tools.iter().find(|t| t.name() == existing.name) else {
            continue;
        };
        let (_, existing_effects) = tool_schedule(
            tool.as_ref(),
            &input,
            path_mode_for(&existing.name),
            workspace_root,
        );
        if effects_conflict(effects, &existing_effects) {
            return true;
        }
    }
    false
}

fn effects_conflict(left: &ToolEffects, right: &ToolEffects) -> bool {
    if involves_workspace(left) || involves_workspace(right) {
        return left.declares() && right.declares();
    }
    overlaps(&left.writes, &right.writes)
        || overlaps(&left.writes, &right.reads)
        || overlaps(&left.reads, &right.writes)
}

fn involves_workspace(effects: &ToolEffects) -> bool {
    effects
        .reads
        .iter()
        .chain(effects.writes.iter())
        .any(|key| matches!(key, ResourceKey::Workspace))
}

fn overlaps(left: &[ResourceKey], right: &[ResourceKey]) -> bool {
    left.iter().any(|key| right.contains(key))
}

fn timeout_budget_label(budget: Duration) -> String {
    if budget.as_millis() % 1000 == 0 {
        format!("{} seconds", budget.as_secs())
    } else {
        format!("{}ms", budget.as_millis())
    }
}

/// Clamp only nested calls: direct tools keep their declared safety net, while
/// a nested tool can never get a longer deadline than the enclosing run cap.
fn effective_tool_timeout(budget: Option<Duration>, nested: bool) -> Option<Duration> {
    budget.map(|budget| {
        if nested {
            budget.min(MAX_NESTED_TOOL_TIMEOUT)
        } else {
            budget
        }
    })
}

fn cancelled_tool_result(name: &str) -> ToolCallResult {
    ToolCallResult::error_with_kind(
        ToolErrorKind::Cancelled,
        format!("tool '{name}' cancelled"),
        false,
    )
}

fn wire_result(result: ToolCallResult) -> ToolCallResult {
    result.finalize_signals()
}

/// Direct callers compose wire text. Code callers keep `data` / diagnostics
/// and skip signal composition, emergency cap, spill, and token truncation.
fn present_for_caller(origin: &ToolCallOrigin, result: ToolCallResult) -> ToolCallResult {
    if matches!(origin.caller, ToolCaller::Code { .. }) {
        result
    } else {
        wire_result(result)
    }
}

fn call_id(fc: &FunctionToolCall) -> String {
    fc.call_id.clone()
}

fn filename_for_artifact(artifact: &MediaArtifact) -> String {
    if let Some(origin) = artifact.origin_path.as_deref().filter(|s| !s.trim().is_empty()) {
        return origin.to_string();
    }
    let ext = match artifact.mime_type.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "application/pdf" => "pdf",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "video/x-matroska" => "mkv",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/wav" => "wav",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        "audio/mp4" => "m4a",
        other if other.contains('/') => other.split('/').nth(1).unwrap_or("bin"),
        _ => "bin",
    };
    format!("{}.{ext}", artifact.kind.as_str())
}

/// Convert one normalized media artifact into a lightweight authority `InputContent` ref.
///
/// Never embeds base64 into the persisted `FunctionCallOutput`; bytes live only in the
/// ephemeral staging pool and expand solely on the single consuming model view.
fn input_content_from_artifact(artifact: &MediaArtifact) -> Result<InputContent> {
    let url = match &artifact.source {
        crate::types::MediaSource::MediaRef { media_ref } => media_ref.clone(),
        crate::types::MediaSource::Url { url } => url.clone(),
        crate::types::MediaSource::LocalFile { path } => {
            return Err(crate::types::LitecodeError::ToolExecution(format!(
                "unnormalized local media path: {path}"
            )));
        }
    };
    match artifact.kind {
        MediaKind::Image => Ok(InputContent::InputImage(InputImageContent {
            detail: Default::default(),
            file_id: None,
            image_url: Some(url),
        })),
        MediaKind::Pdf | MediaKind::Video | MediaKind::Audio => {
            let filename = Some(filename_for_artifact(artifact));
            Ok(InputContent::InputFile(InputFileContent {
                file_data: None,
                file_id: None,
                file_url: Some(url),
                filename,
                detail: None,
            }))
        }
    }
}

/// Map `ToolCallResult` → `FunctionCallOutput`, ingesting any unnormalized media through `ctx`.
fn function_call_output_from_result(
    result: &ToolCallResult,
    session_id: &str,
    workspace_root: Option<&Path>,
    _data_root: Option<&Path>,
) -> Result<FunctionCallOutput> {
    if result.parts.is_empty() {
        return Ok(FunctionCallOutput::Text(result.content.clone()));
    }

    let parts = ingest_tool_media_parts(
        result.parts.clone(),
        session_id,
        workspace_root,
        &MediaPolicy::default(),
    )?;
    let mut contents: Vec<InputContent> = Vec::new();
    if !result.content.is_empty() {
        contents.push(InputContent::InputText(InputTextContent {
            text: result.content.clone(),
        }));
    }

    for part in &parts {
        match part {
            ToolOutputPart::Text { text } => {
                contents.push(InputContent::InputText(InputTextContent {
                    text: text.clone(),
                }));
            }
            ToolOutputPart::Media { artifact } => {
                contents.push(input_content_from_artifact(artifact)?);
            }
        }
    }

    if contents.is_empty() {
        Ok(FunctionCallOutput::Text(result.content.clone()))
    } else {
        Ok(FunctionCallOutput::Content(contents))
    }
}

fn function_call_output_item(
    call_id: String,
    result: &ToolCallResult,
    session_id: &str,
    workspace_root: Option<&Path>,
    data_root: Option<&Path>,
) -> Item {
    match function_call_output_from_result(result, session_id, workspace_root, data_root) {
        Ok(output) => Item::FunctionCallOutput(FunctionCallOutputItemParam {
            call_id,
            output,
            id: None,
            status: None,
        }),
        // Surface encode failure as a tool error (no placeholder media dialects).
        Err(e) => Item::FunctionCallOutput(FunctionCallOutputItemParam {
            call_id,
            output: FunctionCallOutput::Text(
                wire_result(ToolCallResult::error(e.to_string())).content,
            ),
            id: None,
            status: None,
        }),
    }
}

/// Drop guard that releases only the keys this call acquired.
///
/// It must never release the whole session: nested `run_code` calls share one
/// `session_id` and run concurrently, so a sibling finishing would otherwise
/// free a file another call is still writing.
struct WriteLockGuard {
    lock: Arc<WorkspaceWriteLock>,
    session_id: String,
    keys: Vec<ResourceKey>,
}

impl Drop for WriteLockGuard {
    fn drop(&mut self) {
        self.lock.release_keys(&self.session_id, &self.keys);
    }
}

fn audit_truncate(s: &str) -> String {
    s.chars().take(200).collect()
}

/// Top-level input names are telemetry; values never enter the audit file.
fn audit_input_keys(raw: &str) -> (Vec<String>, usize) {
    let mut keys = serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .map(|object| object.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    keys.sort();
    (keys, raw.len())
}

/// Top-level result-data names plus the serialized payload size. No values.
fn audit_output_fields(data: Option<&serde_json::Value>) -> (Vec<String>, usize) {
    let Some(value) = data else {
        return (Vec::new(), 0);
    };
    let mut keys = value
        .as_object()
        .map(|object| object.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    keys.sort();
    let bytes = serde_json::to_vec(value).map_or(0, |bytes| bytes.len());
    (keys, bytes)
}

fn audit_origin(origin: &ToolCallOrigin) -> (String, Option<String>) {
    match &origin.caller {
        ToolCaller::Transport => ("transport".to_string(), None),
        ToolCaller::Code { parent_call_id } => ("code".to_string(), Some(parent_call_id.clone())),
    }
}

fn audit_tool_path(name: &str) -> String {
    crate::tool::code_contract::builtin_sdk_path(name).unwrap_or_else(|| name.to_string())
}

fn audit_duration_ms(started: std::time::Instant) -> u64 {
    let millis = started.elapsed().as_millis();
    millis.min(u128::from(u64::MAX)) as u64
}

fn emit_audit(
    data_root: &std::path::Path,
    phase: &str,
    session_id: &str,
    tool: &str,
    call_id: &str,
    tweak: impl FnOnce(&mut AuditEvent),
) {
    let mut event = AuditEvent::new(phase, session_id, tool, call_id);
    tweak(&mut event);
    emit_tool_audit(data_root, &event);
}

/// Who is invoking the single-call pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolCaller {
    /// Outer transport call (for example `run_code`).
    Transport,
    /// Nested call inside `run_code`. `parent_call_id` is the outer call.
    Code {
        parent_call_id: String,
    },
}

/// Per-call side effect shared by direct and nested callers.
pub type PlanTouch = Arc<dyn Fn(&FunctionToolCall) + Send + Sync>;

/// Facts that differ between a direct call and a nested code call.
/// Both callers enter [`execute_tool_call`].
#[derive(Clone)]
pub struct ToolCallOrigin {
    pub caller: ToolCaller,
    /// Admitted code-surface names, used only to route a direct call.
    pub code_names: Arc<[String]>,
    pub permission_sink: Option<Arc<dyn PermissionSink>>,
    /// Fired once when a callable tool settles, for both callers.
    pub plan_touch: Option<PlanTouch>,
    /// End of the enclosing `run_code` budget (nested calls only).
    pub deadline: Option<tokio::time::Instant>,
}

impl ToolCallOrigin {
    pub fn transport() -> Self {
        Self {
            caller: ToolCaller::Transport,
            code_names: Arc::from([]),
            permission_sink: None,
            plan_touch: None,
            deadline: None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn run_tool(
    tool_use: &FunctionToolCall,
    tools: &[Arc<dyn Tool>],
    permission: &PermissionEngine,
    ctx: &Context,
    session_id: &str,
    agent_name: &str,
    sink: &dyn PermissionSink,
    cancel: CancellationToken,
    data_root: &std::path::Path,
    // Kept in the signature only for the two integration tests that call
    // `run_tool` directly. Spill and turn anchoring live in presentation
    // (`tools/code/render.rs`), not in this pipeline.
    _spill_threshold: usize,
    _turn_anchor_seq: Option<i64>,
    write_lock: Arc<WorkspaceWriteLock>,
    session: Option<crate::session::SessionDataReader>,
) -> ToolCallResult {
    execute_tool_call(
        tool_use,
        tools,
        permission,
        ctx,
        session_id,
        agent_name,
        sink,
        cancel,
        data_root,
        write_lock,
        session,
        ToolCallOrigin::transport(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_tool_call(
    tool_use: &FunctionToolCall,
    tools: &[Arc<dyn Tool>],
    permission: &PermissionEngine,
    ctx: &Context,
    session_id: &str,
    agent_name: &str,
    sink: &dyn PermissionSink,
    cancel: CancellationToken,
    data_root: &std::path::Path,
    write_lock: Arc<WorkspaceWriteLock>,
    session: Option<crate::session::SessionDataReader>,
    origin: ToolCallOrigin,
) -> ToolCallResult {
    let tu_name = tool_use.name.clone();
    let tu_id = call_id(tool_use);
    let audit_started = std::time::Instant::now();
    let (audit_input_keys, audit_input_bytes) = audit_input_keys(&tool_use.arguments);
    let (audit_caller, audit_parent_call_id) = audit_origin(&origin);
    let audit_tool_path = audit_tool_path(&tu_name);

    if cancel.is_cancelled() {
        if let Some(tool) = callable_tool(tools, &tu_name, &origin) {
            note_settled_call(&origin, tool.as_ref(), tool_use, permission, &ctx.cwd);
        }
        return present_for_caller(&origin, cancelled_tool_result(&tu_name));
    }

    let tool = match callable_tool(tools, &tu_name, &origin) {
        Some(tool) => tool,
        None => {
            let res = surface_or_missing(&tu_name, tools, &origin);
            crate::runtime::friction::record_tool_surface_or_input(
                &ctx.cwd,
                session_id,
                Some(agent_name),
                None,
                Some(&audit_caller),
                &tu_name,
                audit_input_keys.clone(),
                "not_found_or_surface_mismatch",
                &res.content,
            );
            return res;
        }
    };
    let _note = ArmedNote {
        arm: true,
        tool: Some(Arc::clone(&tool)),
        origin: &origin,
        call: tool_use,
        permission,
        cwd: &ctx.cwd,
    };

    tool.set_active_session(session_id.to_string());
    if let Some(permission_sink) = &origin.permission_sink {
        tool.set_permission_sink(Arc::clone(permission_sink));
    }
    if let ToolCaller::Code { parent_call_id } = &origin.caller {
        tracing::debug!(%parent_call_id, tool = %tu_name, "nested code tool call");
    }

    let mut tool_use_input = match parse_tool_arguments(&tool_use.arguments) {
        Ok(value) => value,
        Err(detail) => {
            let msg = invalid_input_for(&tu_name, detail);
            crate::runtime::friction::record_tool_surface_or_input(
                &ctx.cwd,
                session_id,
                Some(agent_name),
                None,
                Some(&audit_caller),
                &tu_name,
                audit_input_keys.clone(),
                "invalid_json",
                &msg,
            );
            return present_for_caller(
                &origin,
                ToolCallResult::error_with_kind(ToolErrorKind::InvalidInput, msg, false),
            );
        }
    };
    tool.prepare_input(&mut tool_use_input);
    let schema_input = tool.schema_arguments(&tool_use_input);

    if let Err(msg) = check_tool_input(tool.as_ref(), ctx, &schema_input) {
        let full_msg = invalid_input_for(&tu_name, msg);
        crate::runtime::friction::record_tool_surface_or_input(
            &ctx.cwd,
            session_id,
            Some(agent_name),
            None,
            Some(&audit_caller),
            &tu_name,
            audit_input_keys.clone(),
            "invalid_input",
            &full_msg,
        );
        return present_for_caller(
            &origin,
            ToolCallResult::error_with_kind(ToolErrorKind::InvalidInput, full_msg, false)
                .with_error_code("invalid_input"),
        );
    }

    // WP-188 observe-only: start → auth_ask → authorize → auth_done (no AskOutcome change).
    emit_audit(data_root, "start", session_id, &tu_name, &tu_id, |event| {
        event.caller = Some(audit_caller.clone());
        event.parent_call_id = audit_parent_call_id.clone();
        event.tool_path = Some(audit_tool_path.clone());
        event.input_keys = Some(audit_input_keys.clone());
        event.input_bytes = Some(audit_input_bytes);
    });
    emit_audit(data_root, "auth_ask", session_id, &tu_name, &tu_id, |_| {});

    let auth = authorize(
        tool_use,
        tool.as_ref(),
        permission,
        ctx,
        agent_name,
        sink,
        &cancel,
    )
    .await;

    let auth_outcome = match &auth {
        AuthResult::Proceed { .. } => "proceed",
        AuthResult::Denied(_) => "deny",
        AuthResult::Aborted => "abort",
    };
    emit_audit(data_root, "auth_done", session_id, &tu_name, &tu_id, |e| {
        e.auth_outcome = Some(auth_outcome.to_string());
    });

    if matches!(auth, AuthResult::Aborted) {
        cancel.cancel();
        emit_audit(data_root, "cancel", session_id, &tu_name, &tu_id, |e| {
            e.ok = Some(false);
            e.error_kind = Some("canceled".into());
            e.error = Some("aborted".into());
        });
        return present_for_caller(&origin, cancelled_tool_result(&tu_name));
    }

    if cancel.is_cancelled() {
        emit_audit(data_root, "cancel", session_id, &tu_name, &tu_id, |e| {
            e.ok = Some(false);
            e.error_kind = Some("canceled".into());
        });
        return present_for_caller(&origin, cancelled_tool_result(&tu_name));
    }

    let effective_input = match auth {
        AuthResult::Denied(msg) => {
            emit_audit(data_root, "exec_done", session_id, &tu_name, &tu_id, |e| {
                e.ok = Some(false);
                e.error_kind = Some("denied".into());
                e.error = Some(audit_truncate(&msg));
            });
            crate::runtime::friction::record_tool_outcome(
                crate::runtime::friction::ToolOutcomeRecord {
                    workspace_root: &ctx.cwd,
                    session_id,
                    agent: Some(agent_name),
                    model: None,
                    caller: Some(&audit_caller),
                    tool: &tu_name,
                    is_custom_tool: false,
                    input_keys: audit_input_keys.clone(),
                    ok: false,
                    error_code: Some("permission_denied".into()),
                    error_brief: Some(msg.clone()),
                    duration_ms: Some(audit_duration_ms(audit_started)),
                    output_bytes: msg.len(),
                    output_content: &msg,
                    output_spilled: false,
                    read_range: None,
                    written_paths: Vec::new(),
                },
            );
            return present_for_caller(
                &origin,
                ToolCallResult::error_with_kind(ToolErrorKind::PermissionDenied, msg, false),
            );
        }
        AuthResult::Aborted => {
            emit_audit(data_root, "cancel", session_id, &tu_name, &tu_id, |e| {
                e.ok = Some(false);
                e.error_kind = Some("canceled".into());
            });
            return present_for_caller(&origin, cancelled_tool_result(&tu_name));
        }
        AuthResult::Proceed { effective_input } => effective_input,
    };

    let path_mode = permission.path_mode(&tu_name).to_tool_path_mode();
    let effects = tool.effects(&effective_input, path_mode, &ctx.cwd);
    let effect_guard = match process_resource_gate().acquire(&effects, &cancel).await {
        Ok(guard) => guard,
        Err(()) => {
            emit_audit(data_root, "cancel", session_id, &tu_name, &tu_id, |e| {
                e.ok = Some(false);
                e.error_kind = Some("canceled".into());
            });
            return present_for_caller(&origin, cancelled_tool_result(&tu_name));
        }
    };
    if cancel.is_cancelled() {
        emit_audit(data_root, "cancel", session_id, &tu_name, &tu_id, |e| {
            e.ok = Some(false);
            e.error_kind = Some("canceled".into());
        });
        return present_for_caller(&origin, cancelled_tool_result(&tu_name));
    }
    let resource_keys = effects.writes.clone();
    let lock_guard = if !resource_keys.is_empty() {
        match write_lock.try_acquire(&resource_keys, session_id) {
            Ok(()) => Some(WriteLockGuard {
                lock: Arc::clone(&write_lock),
                session_id: session_id.to_string(),
                keys: resource_keys.clone(),
            }),
            Err(holder) => {
                let code_caller = matches!(origin.caller, ToolCaller::Code { .. });
                let msg = if code_caller {
                    format!("resource busy: held by session {holder}")
                } else {
                    format!(
                        "resource busy: held by session {holder}. Retry after the other session finishes writing"
                    )
                };
                emit_audit(data_root, "exec_done", session_id, &tu_name, &tu_id, |e| {
                    e.ok = Some(false);
                    e.error_kind = Some("other".into());
                    e.error = Some(audit_truncate(&msg));
                });
                crate::runtime::friction::record_tool_outcome(
                    crate::runtime::friction::ToolOutcomeRecord {
                        workspace_root: &ctx.cwd,
                        session_id,
                        agent: Some(agent_name),
                        model: None,
                        caller: Some(&audit_caller),
                        tool: &tu_name,
                        is_custom_tool: false,
                        input_keys: audit_input_keys.clone(),
                        ok: false,
                        error_code: Some("conflict".into()),
                        error_brief: Some(msg.clone()),
                        duration_ms: Some(audit_duration_ms(audit_started)),
                        output_bytes: msg.len(),
                        output_content: &msg,
                        output_spilled: false,
                        read_range: None,
                        written_paths: Vec::new(),
                    },
                );
                let mut result =
                    ToolCallResult::error_with_kind(ToolErrorKind::Conflict, msg, true);
                if code_caller {
                    result = result
                        .with_error_code("conflict")
                        .with_error_details(serde_json::json!({ "holder": holder }));
                }
                return present_for_caller(&origin, result);
            }
        }
    } else {
        None
    };

    if cancel.is_cancelled() {
        emit_audit(data_root, "cancel", session_id, &tu_name, &tu_id, |e| {
            e.ok = Some(false);
            e.error_kind = Some("canceled".into());
        });
        return present_for_caller(&origin, cancelled_tool_result(&tu_name));
    }

    // `run` keeps its locks only until spawn; everyone else holds them for the
    // whole call. Either way the guards live no longer than this function.
    let run_scope = crate::tool::run_scope::RunScope {
        deadline: origin.deadline,
        spawn_locks: Default::default(),
    };
    let _held_guards = if tool.releases_lock_after_spawn() {
        run_scope.spawn_locks.hold(Box::new(effect_guard));
        if let Some(guard) = lock_guard {
            run_scope.spawn_locks.hold(Box::new(guard));
        }
        None
    } else {
        Some((effect_guard, lock_guard))
    };

    let tool_clone = tool.clone();
    let input = effective_input.clone();
    let name = tu_name.clone();
    // A child token lets the tool timeout stop its own work without cancelling
    // the surrounding turn. The parent still propagates into this child.
    let execution_cancel = cancel.child_token();
    let execution = ToolExecutionContext {
        path_mode,
        workspace_root: ctx.cwd.clone(),
        call_id: tu_id.clone(),
        cancel: execution_cancel.clone(),
        output_limit: if matches!(origin.caller, ToolCaller::Code { .. }) {
            usize::MAX
        } else {
            tool.max_result_size()
        },
        session_id: session_id.to_string(),
        session,
    };
    // Build the tool execution future
    let _spawn_locks = run_scope.spawn_locks.clone();
    let tool_fut = crate::tool::run_scope::scope(
        run_scope,
        AssertUnwindSafe(tool_clone.execute(input, execution)).catch_unwind(),
    );
    tokio::pin!(tool_fut);

    // The tool's own budget is a safety net. On expiry, ask the tool to stop
    // and wait for it to settle before returning the timeout result.
    let tool_timeout = effective_tool_timeout(
        tool.timeout(),
        matches!(origin.caller, ToolCaller::Code { .. }),
    );
    let raw_result = if let Some(budget) = tool_timeout {
        let timeout = tokio::time::sleep(budget);
        tokio::pin!(timeout);
        tokio::select! {
            result = &mut tool_fut => result,
            _ = &mut timeout => {
                execution_cancel.cancel();
                let late = tool_fut.await;
                // A result that already committed beats the tool timeout. A
                // cancelled or panicked finish did not commit, so the timeout
                // stands.
                match late {
                    Ok(result)
                        if result.error.as_ref().is_none_or(|error| {
                            error.kind != ToolErrorKind::Cancelled
                        }) =>
                    {
                        tracing::warn!(tool = %name, "completed after timeout");
                        Ok(result)
                    }
                    _ => {
                        let budget_label = timeout_budget_label(budget);
                        let message = if matches!(origin.caller, ToolCaller::Code { .. }) {
                            format!("tool '{name}' timed out after {budget_label}")
                        } else {
                            format!(
                                "tool '{name}' timed out after {budget_label}. Retry with a narrower scope, or use exec_command with background: true for long commands"
                            )
                        };
                        Ok(ToolCallResult::error_with_kind(
                            ToolErrorKind::Timeout,
                            message,
                            true,
                        ))
                    }
                }
            }
        }
    } else {
        tool_fut.await
    };

    // Once a tool future returns, its result is the source of truth. The
    // cancellation token may have fired while a mutating tool was finishing
    // post-write sync/feedback; replacing that result would hide committed
    // side effects and invite an unsafe retry.
    let mut panicked = false;
    let output = match raw_result {
        Ok(r) => r,
        Err(panic_payload) => {
            let msg = panic_payload_to_string(panic_payload);
            tracing::error!(tool = %name, "tool panicked: {}", msg);
            panicked = true;
            emit_audit(data_root, "panic", session_id, &name, &tu_id, |e| {
                e.ok = Some(false);
                e.error_kind = Some("panic".into());
                e.error = Some(audit_truncate(&msg));
            });
            ToolCallResult::error_with_kind(
                ToolErrorKind::Internal,
                format!("tool '{name}' panicked: {msg}"),
                false,
            )
        }
    };
    let output = if matches!(origin.caller, ToolCaller::Code { .. }) {
        output
    } else if tool.is_code_transport() {
        let output = wire_result(output);
        if output.content.len() > crate::tools::code::RUN_CODE_VIEW_MAX_BYTES {
            tracing::warn!(
                bytes = output.content.len(),
                limit = crate::tools::code::RUN_CODE_VIEW_MAX_BYTES,
                "run_code model view exceeded its budget"
            );
        }
        output
    } else {
        wire_result(output)
    };
    let output = if matches!(origin.caller, ToolCaller::Code { .. }) {
        crate::tool::result_projection::project_code_result(&tu_name, output)
    } else {
        output
    };
    tracing::info!(
        tool = %tu_name,
        id = %tu_id,
        output_len = output.content.len(),
        "tool executed"
    );

    // WP-188 observe-only: exec_done (skip if panic already recorded).
    if !panicked {
        let ok = output.level != crate::types::ToolSignalLevel::Error;
        let err_kind = if ok {
            None
        } else if output.content.contains("timed out") {
            Some("timeout".into())
        } else {
            Some("output".into())
        };
        let (output_fields, data_bytes) = audit_output_fields(output.data.as_ref());
        let error_code = output.error_code.clone().or_else(|| {
            output
                .error
                .as_ref()
                .map(|error| crate::tool::outcome::error_kind_code(error.kind))
        });
        emit_audit(data_root, "exec_done", session_id, &tu_name, &tu_id, |e| {
            e.ok = Some(ok);
            e.error_kind = err_kind;
            e.caller = Some(audit_caller.clone());
            e.parent_call_id = audit_parent_call_id.clone();
            e.tool_path = Some(audit_tool_path.clone());
            e.output_fields = Some(output_fields.clone());
            e.content_bytes = Some(output.content.len());
            e.data_bytes = Some(data_bytes);
            e.duration_ms = Some(audit_duration_ms(audit_started));
            e.error_code = error_code.clone();
            if !ok {
                e.error = Some(audit_truncate(&output.content));
            }
        });
    }

    let is_cancelled = output
        .error
        .as_ref()
        .is_some_and(|error| error.kind == ToolErrorKind::Cancelled);
    if !is_cancelled {
        let ok = !panicked && output.level != crate::types::ToolSignalLevel::Error;
        let friction_error_code = if panicked {
            Some("panic".to_string())
        } else if !ok {
            output
                .error_code
                .clone()
                .or_else(|| {
                    output
                        .error
                        .as_ref()
                        .map(|error| crate::tool::outcome::error_kind_code(error.kind))
                })
                .or_else(|| {
                    output
                        .content
                        .contains("timed out")
                        .then(|| "timeout".to_string())
                })
        } else {
            None
        };
        let read_range = if ok && tu_name == "read" {
            crate::runtime::friction::extract_read_range(&effective_input, output.data.as_ref())
        } else {
            None
        };
        let written_paths = if ok {
            crate::runtime::friction::extract_written_paths(&tu_name, &effective_input)
        } else {
            Vec::new()
        };
        crate::runtime::friction::record_tool_outcome(
            crate::runtime::friction::ToolOutcomeRecord {
                workspace_root: &ctx.cwd,
                session_id,
                agent: Some(agent_name),
                model: None,
                caller: Some(&audit_caller),
                tool: &tu_name,
                is_custom_tool: false,
                input_keys: audit_input_keys,
                ok,
                error_code: friction_error_code,
                error_brief: (!ok).then(|| output.content.clone()),
                duration_ms: Some(audit_duration_ms(audit_started)),
                output_bytes: output.content.len(),
                output_content: &output.content,
                output_spilled: output
                    .data
                    .as_ref()
                    .and_then(|d| d.get("spilled"))
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                read_range,
                written_paths,
            },
        );
    }

    output
}

fn callable_tool(
    tools: &[Arc<dyn Tool>],
    name: &str,
    origin: &ToolCallOrigin,
) -> Option<Arc<dyn Tool>> {
    let tool = tools.iter().find(|tool| tool.name() == name)?.clone();
    if surface_mismatch(tool.as_ref(), origin) {
        None
    } else {
        Some(tool)
    }
}

fn surface_mismatch(tool: &dyn Tool, origin: &ToolCallOrigin) -> bool {
    match &origin.caller {
        ToolCaller::Transport => !tool.is_code_transport(),
        ToolCaller::Code { .. } => tool.is_code_transport(),
    }
}

fn surface_or_missing(
    name: &str,
    tools: &[Arc<dyn Tool>],
    origin: &ToolCallOrigin,
) -> ToolCallResult {
    let declared = tools.iter().find(|tool| tool.name() == name);
    let routed = match &origin.caller {
        ToolCaller::Transport if origin.code_names.iter().any(|n| n == name) => {
            Some(code_route_message(name))
        }
        ToolCaller::Transport if declared.is_some_and(|tool| !tool.is_code_transport()) => {
            Some(code_route_message(name))
        }
        ToolCaller::Code { .. }
            if declared.is_some_and(|tool| tool.is_code_transport()) =>
        {
            Some(format!(
                "`{name}` is the outer transport tool and is not available inside run_code"
            ))
        }
        _ => None,
    };
    let message = routed.unwrap_or_else(|| format!("tool '{name}' not found"));
    present_for_caller(
        origin,
        ToolCallResult::error_with_kind(ToolErrorKind::NotFound, message, false),
    )
}

/// The caller should have used the SDK path, not the runtime name: `webfetch`
/// / `read` keeps its name as `tools.<name>`, and `memory.list` is `tools.memory_list`.
fn code_route_message(name: &str) -> String {
    let path =
        crate::tool::code_contract::builtin_sdk_path(name).unwrap_or_else(|| name.to_string());
    if path.split('.').all(is_js_identifier) {
        format!("`{name}` is only available as tools.{path} inside run_code")
    } else {
        let key = serde_json::to_string(&path).unwrap_or_else(|_| "\"\"".to_string());
        format!("`{name}` is only available as tools[{key}] inside run_code")
    }
}

fn is_js_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$')
}

fn note_settled_call(
    origin: &ToolCallOrigin,
    _tool: &dyn Tool,
    call: &FunctionToolCall,
    _permission: &PermissionEngine,
    _cwd: &Path,
) {
    if let Some(hook) = &origin.plan_touch {
        hook(call);
    }
}

struct ArmedNote<'a> {
    arm: bool,
    tool: Option<Arc<dyn Tool>>,
    origin: &'a ToolCallOrigin,
    call: &'a FunctionToolCall,
    permission: &'a PermissionEngine,
    cwd: &'a Path,
}

impl Drop for ArmedNote<'_> {
    fn drop(&mut self) {
        if !self.arm {
            return;
        }
        let Some(tool) = self.tool.as_deref() else {
            return;
        };
        note_settled_call(self.origin, tool, self.call, self.permission, self.cwd);
    }
}

fn panic_payload_to_string(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// Build FunctionCallOutput Items only (FunctionCall already in transcript from model).
///
/// `data_root` is required to resolve `BlobRef` media into data URLs. Encode failures
/// for a single call become tool-error text outputs (fail closed — no stub dialects).
pub fn outputs_and_data_from_tool_results(
    tool_uses: &[FunctionToolCall],
    results_by_id: HashMap<String, ToolCallResult>,
    session_id: &str,
    workspace_root: Option<&Path>,
    data_root: &Path,
) -> (Vec<Item>, Vec<ToolResultData>) {
    let mut items = Vec::new();
    let mut result_data = Vec::new();
    for fc in tool_uses {
        let cid = call_id(fc);
        let result = results_by_id.get(&cid);
        let item = match result {
            Some(r) => function_call_output_item(cid.clone(), r, session_id, workspace_root, Some(data_root)),
            // Reached on cancelled turns (user stopped the loop) and as a
            // fail-closed fallback: the model must never see a dangling tool call.
            None => Item::FunctionCallOutput(FunctionCallOutputItemParam {
                call_id: cid.clone(),
                output: FunctionCallOutput::Text(
                    wire_result(ToolCallResult::error(format!(
                        "tool '{}' was interrupted: the user cancelled the turn before a result arrived",
                        fc.name
                    )))
                    .content,
                ),
                id: None,
                status: None,
            }),
        };
        // Only `run_code` opts into persisted UI data for now. Its aggregate is
        // tiny (`by_tool` has one entry per tool name, not per call) and the
        // frontend consumes it; other tools keep `data` internal.
        if let Some(r) = result
            && fc.name == crate::tools::code::CODE_TOOL_NAME
            && let Some(data) = r.data.as_ref()
        {
            match serde_json::to_vec(data) {
                Ok(raw) if raw.len() <= MAX_UI_RESULT_DATA_BYTES => {
                    result_data.push(ToolResultData {
                        call_id: cid,
                        data: data.clone(),
                    });
                }
                Ok(raw) => tracing::warn!(
                    tool = %fc.name,
                    call_id = %cid,
                    bytes = raw.len(),
                    limit = MAX_UI_RESULT_DATA_BYTES,
                    "tool result data dropped: over the UI persistence cap"
                ),
                Err(e) => tracing::warn!(
                    tool = %fc.name,
                    call_id = %cid,
                    error = %e,
                    "tool result data dropped: not serializable"
                ),
            }
        }
        items.push(item);
    }
    (items, result_data)
}

/// Build FunctionCallOutput Items only (FunctionCall already in transcript from model).
pub fn outputs_from_tool_results(
    tool_uses: &[FunctionToolCall],
    results_by_id: HashMap<String, ToolCallResult>,
    data_root: &Path,
) -> Vec<Item> {
    outputs_and_data_from_tool_results(tool_uses, results_by_id, "test", None, data_root).0
}

/// Alias kept for call sites that still say "items from results" — output-only.
pub fn items_from_tool_results(
    tool_uses: &[FunctionToolCall],
    results_by_id: HashMap<String, ToolCallResult>,
    data_root: &Path,
) -> Vec<Item> {
    outputs_from_tool_results(tool_uses, results_by_id, data_root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_input_keys_are_sorted_and_do_not_include_values() {
        let (keys, bytes) = audit_input_keys(r#"{"path":"secret.txt","cmd":"echo hi"}"#);
        assert_eq!(keys, vec!["cmd".to_string(), "path".to_string()]);
        assert_eq!(bytes, 37);
    }

    #[test]
    fn audit_origin_marks_transport_calls() {
        let (caller, parent) = audit_origin(&ToolCallOrigin::transport());
        assert_eq!(caller, "transport");
        assert_eq!(parent, None);
    }

    #[test]
    fn audit_output_fields_are_sorted_and_size_the_payload() {
        let value = serde_json::json!({"output": "ok", "exit_code": 0});
        let (keys, bytes) = audit_output_fields(Some(&value));
        assert_eq!(keys, vec!["exit_code".to_string(), "output".to_string()]);
        assert!(bytes > 0);
        assert_eq!(audit_output_fields(None), (Vec::new(), 0));
    }

    #[test]
    fn nested_timeout_is_clamped_to_the_run_cap() {
        assert_eq!(
            effective_tool_timeout(Some(Duration::from_secs(601)), true),
            Some(Duration::from_secs(600))
        );
        assert_eq!(
            effective_tool_timeout(Some(Duration::from_secs(30)), true),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            effective_tool_timeout(Some(Duration::from_secs(601)), false),
            Some(Duration::from_secs(601))
        );
        assert_eq!(effective_tool_timeout(None, true), None);
    }

    /// 2.6: a blocking tool whose work runs in `spawn_blocking` (the fixed
    /// custom/webfetch pattern) must be interruptible by the pipeline timeout —
    /// it must not stall the async executor so the timeout never fires.
    #[tokio::test]
    async fn blocking_tool_is_interrupted_by_pipeline_timeout() {
        struct SlowTool;
        impl Tool for SlowTool {
            fn name(&self) -> &str {
                "slow"
            }
            fn is_code_transport(&self) -> bool {
                true
            }
            fn transport_spec(&self, _ctx: &Context) -> Option<crate::tool::TransportToolSpec> {
                Some(crate::tool::TransportToolSpec {
                    description: "blocks for a while".into(),
                    input_schema: serde_json::json!({"type": "object", "properties": {}}),
                })
            }
            fn timeout(&self) -> Option<Duration> {
                Some(Duration::from_secs(1))
            }
            fn execute(
                &self,
                _input: serde_json::Value,
                _execution: ToolExecutionContext,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolCallResult> + Send + '_>>
            {
                let cancel = _execution.cancel.clone();
                Box::pin(async move {
                    // Mirrors the 2.6 fix: blocking work runs off the executor so
                    // the pipeline timeout can interrupt the call.
                    let _ = tokio::task::spawn_blocking(|| {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                    })
                    .await;
                    if cancel.is_cancelled() {
                        return ToolCallResult::error_with_kind(
                            ToolErrorKind::Cancelled,
                            "slow tool cancelled",
                            false,
                        );
                    }
                    ToolCallResult::ok("done")
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let mut global = crate::config::schema::GlobalSettings::default();
        global.agents.insert(
            "default".into(),
            crate::config::schema::AgentProfile {
                role: crate::config::schema::AgentRole::Primary,
                model_ref: "default".into(),
                tools: HashMap::from([(
                    "slow".to_string(),
                    crate::config::schema::AgentToolBinding {
                        enabled: true,
                        preset: None,
                        allowed_tools: None,
                    },
                )]),
                ..Default::default()
            },
        );
        let resolved = crate::config::resolved::resolve_without_catalog(
            global,
            crate::config::resolved::WorkspaceState::new("/tmp/test"),
        );
        let permission = crate::permission::PermissionEngine::resolver(resolved, "default", 0);
        let ctx = Context {
            cwd: dir.path().to_path_buf(),
            workspace_paths: crate::config::WorkspacePaths::for_legacy_root(dir.path()),
            agents_md: None,
            claude_md: None,
        };
        let sink = crate::permission::sinks::RecordingPermissionSink::from_reply(true, true);
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(SlowTool)];
        let tu = FunctionToolCall {
            arguments: "{}".into(),
            call_id: "call_1".into(),
            name: "slow".into(),
            namespace: None,
            id: Some("fc_1".into()),
            status: None,
        };
        let start = std::time::Instant::now();
        let result = run_tool(
            &tu,
            &tools,
            &permission,
            &ctx,
            "sess",
            "default",
            &sink,
            CancellationToken::new(),
            dir.path(),
            4096,
            None,
            Arc::new(WorkspaceWriteLock::new()),
            None,
        )
        .await;
        assert!(
            result.content.contains("timed out after 1 seconds"),
            "expected timeout error, got: {:?}",
            result.content
        );
        assert!(
            start.elapsed() < std::time::Duration::from_secs(3),
            "timeout did not interrupt promptly: {:?}",
            start.elapsed()
        );
    }

    /// E-7: a tool that ignores cancellation and returns a committed result
    /// after the budget wins over the tool timeout.
    #[tokio::test]
    async fn committed_result_wins_over_tool_timeout() {
        struct CommitTool;
        impl Tool for CommitTool {
            fn name(&self) -> &str {
                "commit"
            }
            fn is_code_transport(&self) -> bool {
                true
            }
            fn transport_spec(&self, _ctx: &Context) -> Option<crate::tool::TransportToolSpec> {
                Some(crate::tool::TransportToolSpec {
                    description: "returns after the budget".into(),
                    input_schema: serde_json::json!({"type": "object", "properties": {}}),
                })
            }
            fn timeout(&self) -> Option<Duration> {
                Some(Duration::from_secs(1))
            }
            fn execute(
                &self,
                _input: serde_json::Value,
                _execution: ToolExecutionContext,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolCallResult> + Send + '_>>
            {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    ToolCallResult::ok("committed").with_data(serde_json::json!({"ok": true}))
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let mut global = crate::config::schema::GlobalSettings::default();
        global.agents.insert(
            "default".into(),
            crate::config::schema::AgentProfile {
                role: crate::config::schema::AgentRole::Primary,
                model_ref: "default".into(),
                tools: HashMap::from([(
                    "commit".to_string(),
                    crate::config::schema::AgentToolBinding {
                        enabled: true,
                        preset: None,
                        allowed_tools: None,
                    },
                )]),
                ..Default::default()
            },
        );
        let resolved = crate::config::resolved::resolve_without_catalog(
            global,
            crate::config::resolved::WorkspaceState::new("/tmp/test"),
        );
        let permission = crate::permission::PermissionEngine::resolver(resolved, "default", 0);
        let ctx = Context {
            cwd: dir.path().to_path_buf(),
            workspace_paths: crate::config::WorkspacePaths::for_legacy_root(dir.path()),
            agents_md: None,
            claude_md: None,
        };
        let sink = crate::permission::sinks::RecordingPermissionSink::from_reply(true, true);
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(CommitTool)];
        let tu = FunctionToolCall {
            arguments: "{}".into(),
            call_id: "call_commit".into(),
            name: "commit".into(),
            namespace: None,
            id: Some("fc_commit".into()),
            status: None,
        };
        let result = run_tool(
            &tu,
            &tools,
            &permission,
            &ctx,
            "sess",
            "default",
            &sink,
            CancellationToken::new(),
            dir.path(),
            4096,
            None,
            Arc::new(WorkspaceWriteLock::new()),
            None,
        )
        .await;
        assert!(result.error.is_none(), "{}", result.content);
        assert!(result.content.contains("committed"), "{}", result.content);
        assert!(!result.content.contains("timed out"), "{}", result.content);
    }

    fn fc(call_id: &str, name: &str, args: serde_json::Value) -> FunctionToolCall {
        FunctionToolCall {
            arguments: args.to_string(),
            call_id: call_id.into(),
            name: name.into(),
            namespace: None,
            id: Some(call_id.into()),
            status: None,
        }
    }

    #[test]
    fn partition_splits_same_path_read_and_write() {
        struct MockRead;
        impl Tool for MockRead {
            fn name(&self) -> &str { "coding.read" }
            fn effects(
                &self,
                input: &serde_json::Value,
                mode: crate::workspace::ToolPathMode,
                root: &Path,
            ) -> crate::tool::resource_gate::ToolEffects {
                let path = input.get("path").and_then(|v| v.as_str()).unwrap_or(".");
                crate::tool::resource_gate::ToolEffects::read(
                    crate::tool::resource_gate::lock_key(root, path, mode),
                )
            }
        }
        struct MockWrite;
        impl Tool for MockWrite {
            fn name(&self) -> &str { "coding.write" }
            fn effects(
                &self,
                input: &serde_json::Value,
                mode: crate::workspace::ToolPathMode,
                root: &Path,
            ) -> crate::tool::resource_gate::ToolEffects {
                let path = input.get("path").and_then(|v| v.as_str()).unwrap_or(".");
                crate::tool::resource_gate::ToolEffects::write(
                    crate::tool::resource_gate::lock_key(root, path, mode),
                )
            }
        }
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(MockRead), Arc::new(MockWrite)];
        let root = Path::new("/proj");
        let uses = vec![
            fc("r1", "coding.read", serde_json::json!({"path": "a.txt"})),
            fc(
                "w1",
                "coding.write",
                serde_json::json!({"path": "a.txt", "content": "x"}),
            ),
        ];
        let batches =
            partition_tool_calls(&uses, &tools, root, |_| crate::workspace::ToolPathMode::All);
        assert!(
            batches.len() >= 2,
            "same-path read/write must not share a concurrent batch, got {batches:?}"
        );
        assert!(
            !batches
                .iter()
                .any(|b| b.is_concurrency_safe && b.blocks.len() > 1),
            "overlapping path tools must not run in one concurrent batch"
        );
    }

    async fn run_schema_tool(tool: Arc<dyn Tool>, arguments: &str) -> ToolCallResult {
        let name = tool.name().to_string();
        let dir = tempfile::tempdir().unwrap();
        let mut global = crate::config::schema::GlobalSettings::default();
        global.agents.insert(
            "default".into(),
            crate::config::schema::AgentProfile {
                role: crate::config::schema::AgentRole::Primary,
                model_ref: "default".into(),
                tools: HashMap::from([(
                    name.clone(),
                    crate::config::schema::AgentToolBinding {
                        enabled: true,
                        preset: None,
                        allowed_tools: None,
                    },
                )]),
                ..Default::default()
            },
        );
        let resolved = crate::config::resolved::resolve_without_catalog(
            global,
            crate::config::resolved::WorkspaceState::new("/tmp/test"),
        );
        let permission = crate::permission::PermissionEngine::resolver(resolved, "default", 0);
        let ctx = Context {
            cwd: dir.path().to_path_buf(),
            workspace_paths: crate::config::WorkspacePaths::for_legacy_root(dir.path()),
            agents_md: None,
            claude_md: None,
        };
        let sink = crate::permission::sinks::RecordingPermissionSink::from_reply(true, true);
        let tu = FunctionToolCall {
            arguments: arguments.into(),
            call_id: "call_1".into(),
            name,
            namespace: None,
            id: Some("fc_1".into()),
            status: None,
        };
        let result = run_tool(
            &tu,
            &[tool],
            &permission,
            &ctx,
            "sess",
            "default",
            &sink,
            CancellationToken::new(),
            dir.path(),
            4096,
            None,
            Arc::new(WorkspaceWriteLock::new()),
            None,
        )
        .await;
        result
    }

    #[tokio::test]
    async fn invalid_json_arguments_are_not_swallowed() {
        let result = run_schema_tool(direct_command_shape(), "{not json").await;
        assert!(
            result.content.starts_with(
                "Error: invalid input for 'command_shape': arguments were not valid JSON"
            ),
            "{}",
            result.content
        );
    }

    struct CommandShapeTool;

    impl Tool for CommandShapeTool {
        fn name(&self) -> &str {
            "command_shape"
        }
        fn is_code_transport(&self) -> bool {
            true
        }
        fn transport_spec(&self, _ctx: &Context) -> Option<crate::tool::TransportToolSpec> {
            Some(crate::tool::TransportToolSpec {
                description: "schema probe".into(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {"command": {"type": "string"}},
                    "required": ["command"]
                }),
            })
        }
    }

    fn direct_command_shape() -> Arc<dyn Tool> {
        Arc::new(CommandShapeTool)
    }

    struct SelfCancellingTool;

    impl Tool for SelfCancellingTool {
        fn name(&self) -> &str {
            "self_cancelling"
        }
        fn is_code_transport(&self) -> bool {
            true
        }
        fn transport_spec(&self, _ctx: &Context) -> Option<crate::tool::TransportToolSpec> {
            Some(crate::tool::TransportToolSpec {
                description: "returns a truthful result after cancellation".into(),
                input_schema: serde_json::json!({"type": "object", "properties": {}}),
            })
        }
        fn execute(
            &self,
            _input: serde_json::Value,
            execution: crate::tool::trait_::ToolExecutionContext,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolCallResult> + Send + '_>>
        {
            Box::pin(async move {
                execution.cancel.cancel();
                ToolCallResult::ok("file committed")
            })
        }
    }

    #[tokio::test]
    async fn completed_tool_result_wins_over_late_cancellation() {
        let result = run_schema_tool(Arc::new(SelfCancellingTool), "{}").await;
        assert_eq!(result.content, "file committed");
    }
}

/// Code-caller contract checks (merged from phase1_gate, WP-207).
#[cfg(test)]
#[allow(dead_code, unused_imports)]
mod code_caller_contract_tests {
    use std::path::Path;
    use std::sync::Arc;

    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use crate::config::resolved::{WorkspaceState, resolve_without_catalog};
    use crate::config::schema::GlobalSettings;
    use crate::context_pipeline::Context;
    use crate::permission::{PermissionEngine, deny_permission_sink};
    use crate::tool::executor::{ToolCallOrigin, ToolCaller, execute_tool_call};
    use crate::tool::trait_::{Tool, ToolExecutionContext};
    use crate::tool::write_lock::WorkspaceWriteLock;
    use crate::tools::code::{CodeTool, CodeToolHost};
    use crate::types::{FunctionToolCall, ToolCallResult};

    fn allow_engine(root: &Path) -> PermissionEngine {
        let resolved =
            resolve_without_catalog(GlobalSettings::default(), WorkspaceState::new(root));
        PermissionEngine::resolver(resolved, "default", 0)
    }

    fn context(root: &Path) -> Context {
        Context {
            cwd: root.to_path_buf(),
            workspace_paths: crate::config::WorkspacePaths::for_legacy_root(root),
            agents_md: None,
            claude_md: None,
        }
    }

    fn code_origin() -> ToolCallOrigin {
        ToolCallOrigin {
            caller: ToolCaller::Code {
                parent_call_id: "p1".into(),
            },
            code_names: Arc::from([]),
            permission_sink: None,
            plan_touch: None,
            deadline: None,
        }
    }

    struct MockCodingRead;
    impl Tool for MockCodingRead {
        fn name(&self) -> &str {
            "coding.read"
        }
        fn dynamic_code_spec(&self) -> Option<crate::tool::DynamicCodeSpec> {
            Some(crate::tool::DynamicCodeSpec {
                description: "Read a file".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"],
                    "additionalProperties": false
                }),
                output_schema: None,
            })
        }
        fn execute(
            &self,
            input: Value,
            _execution: ToolExecutionContext,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolCallResult> + Send + '_>>
        {
            Box::pin(async move {
                let path = input["path"].as_str().unwrap_or("");
                ToolCallResult::ok("ok").with_data(json!({
                    "path": path,
                    "lines": [{"line": 1, "text": "hello"}]
                }))
            })
        }
    }

    fn tools() -> Vec<Arc<dyn Tool>> {
        vec![Arc::new(MockCodingRead)]
    }

    async fn call_code(root: &Path, name: &str, args: Value) -> ToolCallResult {
        let permission = allow_engine(root);
        let call = FunctionToolCall {
            arguments: args.to_string(),
            call_id: format!("p1-{name}"),
            name: name.into(),
            namespace: None,
            id: None,
            status: None,
        };
        let sink = deny_permission_sink();
        execute_tool_call(
            &call,
            &tools(),
            &permission,
            &context(root),
            "p1-session",
            "default",
            sink.as_ref(),
            CancellationToken::new(),
            &root.join(".litecode"),
            Arc::new(WorkspaceWriteLock::new()),
            None,
            code_origin(),
        )
        .await
    }

    fn host(root: &Path) -> Arc<CodeToolHost> {
        Arc::new(CodeToolHost::new(
            allow_engine(root),
            context(root),
            "default",
            deny_permission_sink(),
            root.join(".litecode"),
            Arc::new(WorkspaceWriteLock::new()),
            None,
        ))
    }

    async fn run_program(root: &Path, code: &str) -> ToolCallResult {
        let tool = CodeTool::new(tools(), host(root));
        tool.execute(
            json!({ "code": code }),
            ToolExecutionContext {
                path_mode: crate::workspace::ToolPathMode::All,
                workspace_root: root.to_path_buf(),
                call_id: "p1-run".into(),
                cancel: CancellationToken::new(),
                output_limit: usize::MAX,
                session_id: "p1-session".into(),
                session: None,
            },
        )
        .await
    }

    fn has_code(result: &ToolCallResult, code: &str) -> bool {
        result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == code)
    }

    #[tokio::test]
    async fn unknown_parameter_is_invalid_args_through_the_bridge() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hi\n").unwrap();
        let result = run_program(
            dir.path(),
            "inspect(await tools.coding.read({ path: \"a.txt\", nope: true }));",
        )
        .await;
        assert!(
            result.content.contains("invalid_args"),
            "{}",
            result.content
        );
        assert!(result.content.contains("nope"), "{}", result.content);
    }

    #[tokio::test]
    async fn cross_session_write_lock_conflict_is_reported_without_running() {
        struct LockOnlyTool {
            ran: Arc<std::sync::atomic::AtomicBool>,
        }
        impl Tool for LockOnlyTool {
            fn name(&self) -> &str {
                "lockonly"
            }
            fn is_code_transport(&self) -> bool {
                true
            }
            fn transport_spec(&self, _ctx: &Context) -> Option<crate::tool::TransportToolSpec> {
                Some(crate::tool::TransportToolSpec {
                    description: "declares a write".into(),
                    input_schema: serde_json::json!({"type": "object", "properties": {}}),
                })
            }
            fn effects(
                &self,
                _input: &serde_json::Value,
                _path_mode: crate::workspace::ToolPathMode,
                _workspace_root: &std::path::Path,
            ) -> crate::tool::resource_gate::ToolEffects {
                crate::tool::resource_gate::ToolEffects::write(crate::tool::write_lock::ResourceKey::File(
                    "/shared".into(),
                ))
            }
            fn resource_keys(
                &self,
                _input: &serde_json::Value,
                _path_mode: crate::workspace::ToolPathMode,
                _workspace_root: &std::path::Path,
            ) -> Vec<crate::tool::write_lock::ResourceKey> {
                vec![crate::tool::write_lock::ResourceKey::File("/shared".into())]
            }
            fn execute(
                &self,
                _input: serde_json::Value,
                _execution: ToolExecutionContext,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolCallResult> + Send + '_>>
            {
                self.ran
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async move { ToolCallResult::ok("wrote") })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let mut global = crate::config::schema::GlobalSettings::default();
        global.agents.insert(
            "default".into(),
            crate::config::schema::AgentProfile {
                role: crate::config::schema::AgentRole::Primary,
                model_ref: "default".into(),
                tools: std::collections::HashMap::from([(
                    "lockonly".to_string(),
                    crate::config::schema::AgentToolBinding {
                        enabled: true,
                        preset: None,
                        allowed_tools: None,
                    },
                )]),
                ..Default::default()
            },
        );
        let resolved = crate::config::resolved::resolve_without_catalog(
            global,
            crate::config::resolved::WorkspaceState::new("/tmp/test"),
        );
        let permission = crate::permission::PermissionEngine::resolver(resolved, "default", 0);
        let ctx = Context {
            cwd: dir.path().to_path_buf(),
            workspace_paths: crate::config::WorkspacePaths::for_legacy_root(dir.path()),
            agents_md: None,
            claude_md: None,
        };
        let sink = crate::permission::sinks::RecordingPermissionSink::from_reply(true, true);
        let write_lock = Arc::new(WorkspaceWriteLock::new());
        write_lock
            .try_acquire(&[crate::tool::write_lock::ResourceKey::File("/shared".into())], "holder")
            .unwrap();

        let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(LockOnlyTool {
            ran: Arc::clone(&ran),
        })];
        let tu = FunctionToolCall {
            arguments: "{}".into(),
            call_id: "call_1".into(),
            name: "lockonly".into(),
            namespace: None,
            id: None,
            status: None,
        };

        let result = crate::tool::executor::run_tool(
            &tu,
            &tools,
            &permission,
            &ctx,
            "s2",
            "default",
            &sink,
            CancellationToken::new(),
            dir.path(),
            4096,
            None,
            Arc::clone(&write_lock),
            None,
        )
        .await;
        assert!(
            !ran.load(std::sync::atomic::Ordering::SeqCst),
            "a conflicting call must not execute"
        );
        assert_eq!(
            result.error.as_ref().map(|error| error.kind),
            Some(crate::types::ToolErrorKind::Conflict)
        );
        assert!(
            result.content.contains("holder"),
            "{}",
            result.content
        );

        // Releasing the holder lets the next call through.
        write_lock.release_all("holder");
        let result = crate::tool::executor::run_tool(
            &tu,
            &tools,
            &permission,
            &ctx,
            "s2",
            "default",
            &sink,
            CancellationToken::new(),
            dir.path(),
            4096,
            None,
            Arc::clone(&write_lock),
            None,
        )
        .await;
        assert!(
            ran.load(std::sync::atomic::Ordering::SeqCst),
            "the retry must execute"
        );
        assert!(result.error.is_none(), "{}", result.content);
    }

    #[tokio::test]
    async fn code_call_writes_structured_audit_fields() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.txt"), "hello\n").unwrap();
        let result = call_code(dir.path(), "coding.read", json!({"path": "note.txt"})).await;
        assert!(result.error.is_none(), "{}", result.content);

        let audit = dir
            .path()
            .join(".litecode/diagnostics/p1-session/tool-audit.jsonl");
        let text = std::fs::read_to_string(audit).expect("audit file");
        let rows: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("audit json"))
            .collect();
        let start = rows
            .iter()
            .find(|row| row["phase"] == "start" && row["tool"] == "coding.read")
            .expect("coding.read start");
        assert_eq!(start["caller"], "code");
        assert_eq!(start["parent_call_id"], "p1");
        assert_eq!(start["input_keys"][0], "path");
        let done = rows
            .iter()
            .find(|row| row["phase"] == "exec_done" && row["tool"] == "coding.read")
            .expect("coding.read done");
        assert!(done["output_fields"].as_array().is_some_and(|a| !a.is_empty()));
        assert!(done["duration_ms"].as_u64().is_some());
        assert!(done["content_bytes"].as_u64().is_some());
    }
}
