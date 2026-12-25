use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::acp::{
    AcpConfigOption, AcpPermissionRequest, AcpPresetId, AcpSessionUpdate, HANDOFF_SUMMARY_PROMPT,
    HandoffRecord, PermissionHandler, build_fallback_summary, build_injected_mcp_servers,
    format_handoff_prefix, read_acp_config,
};
use crate::agent::TurnOutcome;
use crate::authority::responses::{
    FunctionCallOutput, FunctionCallOutputItemParam, FunctionToolCall, OutputStatus, ReasoningItem,
    ReasoningItemContent, ReasoningTextContent,
};
use crate::permission::{AskOutcome, AskPrompt, PermissionSink};
use crate::runtime::observer::{InternalEvent, TurnPhase};
use crate::session::context_box::{ContextCommitEntry, ContextDisplay, ContextEventBody};
use crate::session::model::SessionLogRow;
use crate::types::{Item, LitecodeError, UserInput, assistant_text};

use super::AgentRuntime;

const ACP_TURN_TIMEOUT: Duration = Duration::from_secs(1800);
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(15);
const STREAM_FLUSH_INTERVAL: Duration = Duration::from_millis(80);

use std::pin::Pin;

use crate::config::resolved::ResolvedConfig;
use crate::llm::{LlmProvider, ModelRequest};
use crate::platform_knobs::{ContextMode, ThinkingTier};
use crate::runtime::TurnLlmBinding;
use crate::types::{Result, StreamEvents};
use tokio_util::sync::CancellationToken;

struct AcpNoopProvider;

impl LlmProvider for AcpNoopProvider {
    fn endpoint(&self) -> &str {
        "acp://local"
    }
    fn box_clone(&self) -> Box<dyn LlmProvider> {
        Box::new(Self)
    }
    fn complete_with_stream_events<'a>(
        &'a self,
        _request: &'a ModelRequest,
        _api_key: &'a str,
        _on_event: Option<Box<dyn FnMut(StreamEvents) + Send + 'a>>,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<Vec<Item>>> + Send + 'a>> {
        Box::pin(async {
            Err(LitecodeError::Config(
                "placeholder provider cannot run native LLM requests".into(),
            ))
        })
    }
}

pub(super) fn acp_placeholder_binding(resolved: &ResolvedConfig) -> Result<TurnLlmBinding> {
    let model = resolved
        .catalog()
        .models()
        .first()
        .cloned()
        .ok_or_else(|| LitecodeError::Config("empty provider catalog".into()))?;
    Ok(TurnLlmBinding {
        provider_id: "acp".to_string(),
        model_ref: "acp/external".to_string(),
        api_model_id: "acp".to_string(),
        context_window: model.context_window,
        max_tokens: model.max_output,
        thinking_tier: ThinkingTier::Medium,
        context_mode: ContextMode::Standard,
        provider: Arc::new(AcpNoopProvider),
        api_key: String::new(),
        model,
    })
}

pub(super) fn backend_key(acp_preset: Option<&str>) -> String {
    match acp_preset.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => format!("acp:{p}"),
        None => "native".to_string(),
    }
}

pub(super) fn backend_display_name(key: &str) -> String {
    if let Some(id) = key.strip_prefix("acp:")
        && let Some(preset) = AcpPresetId::from_str_id(id)
    {
        return preset.spec().display_name.to_string();
    }
    "LiteCode".to_string()
}

impl AgentRuntime {
    /// Detect cross-engine switch (`last_turn_backend != target_backend`),
    /// run outgoing summary with deterministic SQLite fallback, persist visible
    /// `ctx/event` handoff card, and return prompt prefix for target ACP turns.
    pub(super) async fn maybe_perform_lazy_handoff(
        &mut self,
        turn_id: &str,
        target_preset: Option<&str>,
    ) -> Option<String> {
        let meta = self.sessions.data().meta(&self.session_id).await.ok()?;
        let target_key = backend_key(target_preset);
        let prev_key = meta.last_turn_backend.as_deref()?;
        if prev_key.is_empty() || prev_key == target_key {
            return None;
        }

        self.emit_internal(InternalEvent::PhaseChanged {
            phase: TurnPhase::Compacting,
            step: 1,
        });

        let transcript_path =
            crate::session::transcript_file::virtual_path_for(&self.session_id);

        let (summary, fallback) = self
            .summarize_outgoing_backend(prev_key, meta.acp_session_id.as_deref())
            .await;

        let record = HandoffRecord {
            from_backend: prev_key.to_string(),
            to_backend: target_key.clone(),
            summary: summary.clone(),
            fallback,
            transcript_path,
        };
        let prefix = format_handoff_prefix(&record, &self.session_id);
        let label = format!(
            "Handoff: {} → {}{}",
            backend_display_name(prev_key),
            backend_display_name(&target_key),
            if fallback { " (fallback)" } else { "" }
        );
        let _ = self
            .sessions
            .commit_context_batch(
                &self.session_id,
                vec![ContextCommitEntry::Event(ContextEventBody {
                    source: "acp_handoff".to_string(),
                    event_id: format!("acp_handoff:{turn_id}"),
                    text: prefix.clone(),
                    visible: true,
                    display: Some(ContextDisplay {
                        summary: label,
                        target_session_id: None,
                    }),
                })],
            )
            .await;
        self.emit_internal(InternalEvent::StepCommitted);

        // Reset stale remote session id so target ACP opens a fresh session.
        let _ = self
            .sessions
            .data()
            .set_session_acp_binding(&self.session_id, None, Some(prev_key.to_string()), None)
            .await;

        Some(prefix)
    }

    async fn summarize_outgoing_backend(
        &self,
        prev_key: &str,
        prev_acp_session_id: Option<&str>,
    ) -> (String, bool) {
        if let Some(prev_preset_str) = prev_key.strip_prefix("acp:")
            && let Some(prev_preset) = AcpPresetId::from_str_id(prev_preset_str)
            && let Some(remote_sid) = prev_acp_session_id
            && !remote_sid.is_empty()
        {
            if let Some(client) = self
                .runtime_handle
                .acp_pool
                .get_live_with_session(
                    &self.runtime_handle.workspace.workspace_root,
                    prev_preset,
                    remote_sid,
                )
                .await
            {
                let (tx, mut rx) = mpsc::unbounded_channel();
                let deny_perm: PermissionHandler = Arc::new(|_| {
                    Box::pin(async { json!({ "outcome": { "outcome": "cancelled" } }) })
                });
                let prompt_blocks = vec![json!({
                    "type": "text",
                    "text": HANDOFF_SUMMARY_PROMPT,
                })];
                let cancel = self.cancel.child_token();
                let res = client
                    .session_prompt(
                        remote_sid,
                        prompt_blocks,
                        HANDOFF_TIMEOUT,
                        cancel,
                        tx,
                        deny_perm,
                    )
                    .await;
                if res.is_ok() {
                    let mut text = String::new();
                    while let Ok(ev) = rx.try_recv() {
                        if let AcpSessionUpdate::AgentMessageChunk(chunk) = ev {
                            text.push_str(&chunk);
                        }
                    }
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        return (trimmed.to_string(), false);
                    }
                }
            }
        }

        // Deterministic fallback from local SQLite transcript rows.
        let events = match self
            .sessions
            .data()
            .read(crate::session::data::command::SessionRead::Events {
                session_id: self.session_id.clone(),
            })
            .await
        {
            Ok(crate::session::data::command::ReadValue::Events(ev)) => ev,
            _ => Vec::new(),
        };
        let rows: Vec<SessionLogRow> = events
            .into_iter()
            .map(|ev| {
                let kind = match ev.event_type {
                    crate::session::EventType::ItemUser => crate::session::model::SessionKind::ItemUser,
                    crate::session::EventType::ItemAssistant => {
                        crate::session::model::SessionKind::ItemAssistant
                    }
                    crate::session::EventType::ItemToolCall => {
                        crate::session::model::SessionKind::ItemToolCall
                    }
                    crate::session::EventType::ItemToolResult => {
                        crate::session::model::SessionKind::ItemToolResult
                    }
                    crate::session::EventType::Compacted => {
                        crate::session::model::SessionKind::Compacted
                    }
                    other => crate::session::model::SessionKind::Unknown(other.as_str().to_string()),
                };
                SessionLogRow {
                    seq: ev.seq,
                    time: ev.time,
                    kind,
                    body: ev.data,
                    cites: Vec::new(),
                    state: ev.state,
                    ignorable: ev.ignorable,
                }
            })
            .collect();
        (build_fallback_summary(&rows, 4000), true)
    }

    pub(super) async fn run_acp_turn(
        &mut self,
        preset: AcpPresetId,
        user_input: &UserInput,
        handoff_prefix: Option<String>,
        turn_id: &str,
    ) -> TurnOutcome {
        let ws_root = self.runtime_handle.workspace.workspace_root.clone();
        let client = match self
            .runtime_handle
            .acp_pool
            .get_or_spawn(&ws_root, preset)
            .await
        {
            Ok(c) => c,
            Err(e) => return TurnOutcome::Error(e),
        };

        let cfg = read_acp_config();
        let mcp_servers = build_injected_mcp_servers(&ws_root, &cfg);
        let meta = match self.sessions.data().meta(&self.session_id).await {
            Ok(m) => m,
            Err(e) => return TurnOutcome::Error(e),
        };

        let mut setup = None;
        if let Some(existing_sid) = meta.acp_session_id.as_deref()
            && !existing_sid.is_empty()
            && handoff_prefix.is_none()
            && meta.last_turn_backend.as_deref() == Some(backend_key(Some(preset.as_str())).as_str())
        {
            if let Ok(restored) = client
                .session_resume_or_load(existing_sid, &ws_root, mcp_servers.clone())
                .await
            {
                setup = Some(restored);
            }
        }
        let setup = match setup {
            Some(s) => s,
            None => match client.session_new(&ws_root, mcp_servers).await {
                Ok(s) => s,
                Err(e) => return TurnOutcome::Error(e),
            },
        };

        let remote_sid = setup.session_id.clone();
        let mut config_options = setup.config_options.clone();
        if let Some(saved_json) = meta.acp_config_json.as_deref()
            && let Ok(saved_opts) = serde_json::from_str::<Vec<AcpConfigOption>>(saved_json)
        {
            for saved in saved_opts {
                if let Some(cur) = config_options.iter().find(|o| o.id == saved.id)
                    && cur.current_value != saved.current_value
                    && !saved.current_value.is_empty()
                {
                    if let Ok(updated) = client
                        .set_config_option(
                            &remote_sid,
                            &saved.id,
                            &saved.current_value,
                            setup.uses_legacy_models,
                        )
                        .await
                        && !updated.is_empty()
                    {
                        config_options = updated;
                    }
                }
            }
        }

        let config_json = serde_json::to_string(&config_options).ok();
        let _ = self
            .sessions
            .data()
            .set_session_acp_binding(
                &self.session_id,
                Some(remote_sid.clone()),
                Some(backend_key(Some(preset.as_str()))),
                config_json,
            )
            .await;

        let mut prompt_text = String::new();
        if let Some(prefix) = handoff_prefix {
            prompt_text.push_str(&prefix);
        }
        prompt_text.push_str(&user_input.text);
        let mut prompt_blocks = vec![json!({
            "type": "text",
            "text": prompt_text,
        })];
        if client.capabilities().prompt_image {
            for raw in &user_input.images {
                if let Some(rest) = raw.strip_prefix("data:")
                    && let Some((mime, data)) = rest.split_once(";base64,")
                    && mime.starts_with("image/")
                {
                    prompt_blocks.push(json!({
                        "type": "image",
                        "mimeType": mime,
                        "data": data,
                    }));
                }
            }
        }

        let (updates_tx, mut updates_rx) = mpsc::unbounded_channel::<AcpSessionUpdate>();
        let perm_sink: Arc<dyn PermissionSink> = self
            .runtime_ctx
            .as_ref()
            .map(|rctx| Arc::clone(&rctx.permission_sink))
            .unwrap_or_else(crate::permission::deny_permission_sink);
        let cancel_for_perm = self.cancel.clone();
        let preset_label = preset.spec().display_name.to_string();
        let permission_handler: PermissionHandler = Arc::new(move |req: AcpPermissionRequest| {
            let sink = Arc::clone(&perm_sink);
            let cancel = cancel_for_perm.clone();
            let label = preset_label.clone();
            Box::pin(async move {
                let tool = format!("acp.{label}");
                let summary = if let Some(input) = &req.raw_input {
                    let s = serde_json::to_string(input).unwrap_or_default();
                    if s.is_empty() || s == "{}" {
                        req.title.clone()
                    } else {
                        let clipped: String = s.chars().take(240).collect();
                        format!("{}\n{}", req.title, clipped)
                    }
                } else {
                    req.title.clone()
                };
                let outcome = tokio::task::spawn_blocking(move || {
                    sink.ask(&AskPrompt::permission(&tool, &req.tool_call_id, &summary), &cancel)
                        .outcome
                })
                .await
                .unwrap_or(AskOutcome::Deny);
                map_ask_outcome_to_acp(outcome, &req.options)
            })
        });

        self.emit_internal(InternalEvent::PhaseChanged {
            phase: TurnPhase::Streaming,
            step: 1,
        });

        let client_for_prompt = Arc::clone(&client);
        let remote_sid_for_prompt = remote_sid.clone();
        let cancel_for_prompt = self.cancel.clone();
        let mut prompt_fut = Box::pin(client_for_prompt.session_prompt(
            &remote_sid_for_prompt,
            prompt_blocks,
            ACP_TURN_TIMEOUT,
            cancel_for_prompt,
            updates_tx,
            permission_handler,
        ));

        let mut thought_buf = String::new();
        let mut thought_seq: Option<u64> = None;
        let mut thought_last_flush = Instant::now();

        let mut text_buf = String::new();
        let mut text_seq: Option<u64> = None;
        let mut text_last_flush = Instant::now();

        let mut tool_calls: HashMap<String, (String, String, Option<u64>)> = HashMap::new();
        let mut latest_config_options: Option<Vec<AcpConfigOption>> = None;

        let prompt_result = loop {
            tokio::select! {
                res = &mut prompt_fut => break res,
                maybe_ev = updates_rx.recv() => {
                    let Some(ev) = maybe_ev else {
                        continue;
                    };
                    self.apply_acp_update(
                        ev,
                        turn_id,
                        &mut thought_buf,
                        &mut thought_seq,
                        &mut thought_last_flush,
                        &mut text_buf,
                        &mut text_seq,
                        &mut text_last_flush,
                        &mut tool_calls,
                        &mut config_options,
                        &mut latest_config_options,
                    ).await;
                }
            }
        };

        // Drain any remaining buffered updates before sealing.
        while let Ok(ev) = updates_rx.try_recv() {
            self.apply_acp_update(
                ev,
                turn_id,
                &mut thought_buf,
                &mut thought_seq,
                &mut thought_last_flush,
                &mut text_buf,
                &mut text_seq,
                &mut text_last_flush,
                &mut tool_calls,
                &mut config_options,
                &mut latest_config_options,
            )
            .await;
        }

        if let Some(seq) = thought_seq.take() {
            let item = make_reasoning_item(&thought_buf);
            let _ = self.sessions.seal_stream_item(&self.session_id, seq, &item).await;
        }
        if let Some(seq) = text_seq.take() {
            let item = assistant_text(text_buf.clone());
            let _ = self.sessions.seal_stream_item(&self.session_id, seq, &item).await;
        }
        if let Some(opts) = latest_config_options {
            let _ = self
                .sessions
                .data()
                .set_session_acp_binding(
                    &self.session_id,
                    Some(remote_sid.clone()),
                    Some(backend_key(Some(preset.as_str()))),
                    serde_json::to_string(&opts).ok(),
                )
                .await;
        }
        self.emit_internal(InternalEvent::StepCommitted);

        match prompt_result {
            Ok(reason) if reason == "cancelled" => TurnOutcome::Cancelled {
                final_text: text_buf,
            },
            Ok(_) => TurnOutcome::Completed {
                final_text: text_buf,
            },
            Err(LitecodeError::Canceled) => TurnOutcome::Cancelled {
                final_text: text_buf,
            },
            Err(e) => TurnOutcome::Error(e),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_acp_update(
        &mut self,
        ev: AcpSessionUpdate,
        turn_id: &str,
        thought_buf: &mut String,
        thought_seq: &mut Option<u64>,
        thought_last_flush: &mut Instant,
        text_buf: &mut String,
        text_seq: &mut Option<u64>,
        text_last_flush: &mut Instant,
        tool_calls: &mut HashMap<String, (String, String, Option<u64>)>,
        config_options: &mut Vec<AcpConfigOption>,
        latest_config_options: &mut Option<Vec<AcpConfigOption>>,
    ) {
        match ev {
            AcpSessionUpdate::AgentThoughtChunk(chunk) => {
                thought_buf.push_str(&chunk);
                let item = make_reasoning_item(thought_buf);
                match *thought_seq {
                    None => {
                        if let Ok(seq) = self
                            .sessions
                            .begin_stream_item(&self.session_id, &item, turn_id)
                            .await
                        {
                            *thought_seq = Some(seq);
                            *thought_last_flush = Instant::now();
                        }
                    }
                    Some(seq) if thought_last_flush.elapsed() >= STREAM_FLUSH_INTERVAL => {
                        let _ = self
                            .sessions
                            .update_stream_item(&self.session_id, seq, &item)
                            .await;
                        *thought_last_flush = Instant::now();
                    }
                    _ => {}
                }
            }
            AcpSessionUpdate::AgentMessageChunk(chunk) => {
                if let Some(seq) = thought_seq.take() {
                    let item = make_reasoning_item(thought_buf);
                    let _ = self.sessions.seal_stream_item(&self.session_id, seq, &item).await;
                    thought_buf.clear();
                }
                text_buf.push_str(&chunk);
                let item = assistant_text(text_buf.clone());
                match *text_seq {
                    None => {
                        if let Ok(seq) = self
                            .sessions
                            .begin_stream_item(&self.session_id, &item, turn_id)
                            .await
                        {
                            *text_seq = Some(seq);
                            *text_last_flush = Instant::now();
                        }
                    }
                    Some(seq) if text_last_flush.elapsed() >= STREAM_FLUSH_INTERVAL => {
                        let _ = self
                            .sessions
                            .update_stream_item(&self.session_id, seq, &item)
                            .await;
                        *text_last_flush = Instant::now();
                    }
                    _ => {}
                }
            }
            AcpSessionUpdate::ToolCall {
                tool_call_id,
                title,
                raw_input,
                ..
            } => {
                if let Some(seq) = text_seq.take() {
                    let item = assistant_text(text_buf.clone());
                    let _ = self.sessions.seal_stream_item(&self.session_id, seq, &item).await;
                    text_buf.clear();
                }
                let args_json = raw_input
                    .and_then(|v| serde_json::to_string(&v).ok())
                    .unwrap_or_else(|| "{}".to_string());
                let call_item = Item::FunctionCall(FunctionToolCall {
                    arguments: args_json.clone(),
                    call_id: tool_call_id.clone(),
                    name: title.clone(),
                    id: Some(tool_call_id.clone()),
                    status: Some(OutputStatus::Completed),
                    namespace: None,
                });
                let seq = self
                    .sessions
                    .begin_stream_item(&self.session_id, &call_item, turn_id)
                    .await
                    .ok();
                if let Some(s) = seq {
                    let _ = self
                        .sessions
                        .seal_stream_item(&self.session_id, s, &call_item)
                        .await;
                }
                tool_calls.insert(tool_call_id, (title, args_json, seq));
            }
            AcpSessionUpdate::ToolCallUpdate {
                tool_call_id,
                status,
                output,
                ..
            } => {
                let done = matches!(
                    status.as_deref(),
                    Some("completed" | "failed" | "cancelled")
                );
                if done {
                    let text = output.unwrap_or_else(|| status.unwrap_or_else(|| "completed".into()));
                    let out_item = Item::FunctionCallOutput(FunctionCallOutputItemParam {
                        call_id: tool_call_id.clone(),
                        output: FunctionCallOutput::Text(text),
                        id: None,
                        status: Some(OutputStatus::Completed),
                    });
                    if let Ok(seq) = self
                        .sessions
                        .begin_stream_item(&self.session_id, &out_item, turn_id)
                        .await
                    {
                        let _ = self
                            .sessions
                            .seal_stream_item(&self.session_id, seq, &out_item)
                            .await;
                    }
                    tool_calls.remove(&tool_call_id);
                }
            }
            AcpSessionUpdate::ConfigOptionsUpdated(opts) => {
                *config_options = opts.clone();
                *latest_config_options = Some(opts);
            }
            AcpSessionUpdate::CurrentModeUpdated(mode_id) => {
                if let Some(opt) = config_options
                    .iter_mut()
                    .find(|o| o.id == "mode" || o.category.as_deref() == Some("mode"))
                {
                    opt.current_value = mode_id;
                    *latest_config_options = Some(config_options.clone());
                }
            }
            AcpSessionUpdate::UsageUpdate {
                input_tokens,
                output_tokens,
                cache_read_tokens,
            } => {
                self.turn_token_stats.prompt_tokens = input_tokens;
                self.turn_token_stats.completion_tokens = output_tokens;
                self.turn_token_stats.cache_hit_tokens = cache_read_tokens;
            }
            AcpSessionUpdate::Notice(_) => {}
        }
    }
}

fn make_reasoning_item(text: &str) -> Item {
    Item::Reasoning(ReasoningItem {
        id: Some(String::new()),
        summary: Vec::new(),
        content: Some(vec![ReasoningItemContent::ReasoningText(
            ReasoningTextContent {
                text: text.to_string(),
            },
        )]),
        encrypted_content: None,
        status: Some(OutputStatus::Completed),
    })
}

fn map_ask_outcome_to_acp(
    outcome: AskOutcome,
    options: &[crate::acp::AcpPermissionOption],
) -> Value {
    let pick = |kinds: &[&str]| -> Option<String> {
        for kind in kinds {
            if let Some(opt) = options.iter().find(|o| o.kind == *kind) {
                return Some(opt.option_id.clone());
            }
        }
        None
    };
    match outcome {
        AskOutcome::Allow { always: true } => {
            if let Some(id) = pick(&["allow_always", "allow_once"]) {
                json!({ "outcome": { "outcome": "selected", "optionId": id } })
            } else {
                json!({ "outcome": { "outcome": "cancelled" } })
            }
        }
        AskOutcome::Allow { always: false } => {
            if let Some(id) = pick(&["allow_once", "allow_always"]) {
                json!({ "outcome": { "outcome": "selected", "optionId": id } })
            } else {
                json!({ "outcome": { "outcome": "cancelled" } })
            }
        }
        AskOutcome::Deny => {
            if let Some(id) = pick(&["reject_once", "reject_always"]) {
                json!({ "outcome": { "outcome": "selected", "optionId": id } })
            } else {
                json!({ "outcome": { "outcome": "cancelled" } })
            }
        }
        AskOutcome::Aborted => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}
