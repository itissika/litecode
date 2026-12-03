//! Responses codec - the authority shape.
//!
//! One implementation serves every provider whose catalog entry declares
//! `endpoint_type = "responses"`. Vendor differences arrive as catalog data
//! (tiers, headers, extra_body) or as named quirks; there is no provider id
//! branch anywhere in this file.
//!
//! The codec also owns the transcript-to-wire boundary: the session log is free
//! to hold lifecycle markers, and [`normalize_input_items`] reduces it to exactly
//! what the dialect accepts before anything is serialized.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::StreamExt;
use reqwest::Client;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::authority::responses::{
    FunctionCallOutput, InputContent, Item, MessageItem, ResponseStreamEvent,
};
use crate::llm::http_runtime::{self, RouteKey};
use crate::llm::provider::LlmProvider;
use crate::llm::request::ModelRequest;
use crate::platform_knobs::ThinkingSpec;
use crate::context_pipeline::media::tokens::classify_input_file;
use crate::provider_catalog::{ProviderQuirk, ReasoningReplay, ResolvedModel};
use crate::types::{LitecodeError, MediaKind, Result, StreamEvents};

use super::http::{
    EmptyStreamAction, ReconnectBudget, on_broken_stream, preserve_partial, send_cancellable,
};
use super::sse::{SseLineReader, check_event_stream_content_type, sse_data_payload};
use super::stream_contract::{
    StreamContractGate, StreamItemAccumulator, forward_stream_event, resolve_stream_outcome,
};
use super::{apply_auth, error_prefix, render_headers, user_agent};
use super::{http::interrupted_stream_error, replay::ensure_reasoning_replay, responses_harden};

pub(crate) struct ResponsesCodec {
    route: RouteKey,
    model: Arc<ResolvedModel>,
}

impl ResponsesCodec {
    pub(crate) fn new(model: Arc<ResolvedModel>) -> Self {
        Self {
            route: RouteKey::of(&model),
            model,
        }
    }

    /// Vendor effort literal for this platform intent, if the model takes one.
    fn effort(&self, thinking: ThinkingSpec) -> Option<&str> {
        self.model.effort_literal(thinking)
    }

    /// Whether this request makes the vendor think. A tier whose literal is the
    /// model's declared off literal (MiMo's low = "none") does not.
    fn thinking_active(&self, thinking: ThinkingSpec) -> bool {
        match self.effort(thinking) {
            Some(literal) => Some(literal) != self.model.reasoning_off.as_deref(),
            None => false,
        }
    }

    fn build_body(&self, params: &ModelRequest, stream: bool) -> Result<Value> {
        if params.purpose == crate::llm::RequestPurpose::Compaction
            && crate::context_pipeline::media_budget::any_item_has_media(&params.input)
        {
            return Err(LitecodeError::Llm(
                "hard gate: compaction request must never carry media".into(),
            ));
        }
        let model = &self.model;
        let effort = self.effort(params.thinking);
        let thinking_active = self.thinking_active(params.thinking);

        let mut input_items = params.input.clone();
        let summary_replay = model.reasoning_replay == ReasoningReplay::Summary;
        if model.reasoning_replay == ReasoningReplay::Text {
            // Pass back reasoning the model already wrote. A summary with no
            // raw text moves into reasoning_text; a missing turn stays missing.
            input_items =
                ensure_reasoning_replay(&input_items, !params.tools.is_empty(), thinking_active);
        } else if summary_replay {
            // Bailian Responses: own reasoning returns as its id plus summary_text.
            // The request builder has already dropped every other provider's items.
            input_items = project_summary_replay(input_items);
        } else {
            // Undeclared (OpenAI family): the port has already kept only
            // reasoning whose ciphertext this endpoint can read. Input
            // `content` is rejected outright (`array_above_max_length`,
            // maximum length 0), so clearing it is shape, not policy.
            input_items = clear_input_reasoning_content(input_items);
        }
        let input: Vec<Value> = input_items
            .iter()
            .map(serialize_input_item)
            .collect::<std::result::Result<Vec<Value>, _>>()
            .map_err(|error| LitecodeError::Llm(format!("serialize input items: {error}")))?;
        let input = normalize_input_items(input, summary_replay);

        let tools: Vec<Value> = params
            .tools
            .iter()
            .map(|tool| {
                serde_json::json!({
                    "type": "function",
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.input_schema,
                })
            })
            .collect();

        let mut body = serde_json::json!({
            "model": params.model,
            "instructions": params.instructions,
            "input": input,
            "stream": stream,
            "max_output_tokens": params.max_output_tokens,
        });

        if let Some(effort) = effort {
            if model.has_quirk(ProviderQuirk::ThinkingTypeSwitch) {
                // Doubao: a non-thinking control's literal IS the switch value;
                // a thinking control enables the switch and carries its effort.
                if thinking_active {
                    body["thinking"] = serde_json::json!({ "type": "enabled" });
                    body["reasoning"] =
                        reasoning_control(effort, model.reasoning_summary.as_deref());
                } else {
                    body["thinking"] = serde_json::json!({ "type": effort });
                }
            } else {
                body["reasoning"] = reasoning_control(effort, model.reasoning_summary.as_deref());
            }
        }

        // An empty tools array is omitted for every provider: it carries no
        // information and some vendors reject it.
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
        }
        // JSON mode is per-request intent gated by a per-model capability:
        // declaring the capability must never force every turn into JSON.
        if params.json_output && model.json_output {
            body["text"] = serde_json::json!({ "format": { "type": "json_object" } });
        }

        if let Value::Object(map) = &mut body {
            for (key, value) in &model.extra_body {
                map.insert(key.clone(), value.clone());
            }
        }
        Ok(body)
    }

    fn parse_stream_event(&self, data: &str) -> Result<Option<ResponseStreamEvent>> {
        let mut value: Value = serde_json::from_str(data).map_err(|error| {
            LitecodeError::Llm(format!(
                "deserialize ResponseStreamEvent JSON: {error}; payload={data}"
            ))
        })?;
        // Transport heartbeat during long reasoning. Official SDKs drop it;
        // the authority enum does not model it, and treating it as a response
        // event aborts the turn.
        if value.get("type").and_then(Value::as_str) == Some("keepalive") {
            return Ok(None);
        }
        responses_harden::harden(&mut value, self.model.usage_patch);
        serde_json::from_value(value).map(Some).map_err(|error| {
            LitecodeError::Llm(format!(
                "deserialize ResponseStreamEvent: {error}; payload={data}"
            ))
        })
    }

    fn request(
        &self,
        client: &Client,
        body: &Value,
        api_key: &str,
        session_id: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let mut builder = client
            .post(&self.model.request_url)
            .header("accept", "text/event-stream")
            .header("user-agent", user_agent());
        builder = apply_auth(builder, self.model.auth, api_key);
        for (name, value) in render_headers(&self.model.headers, session_id) {
            builder = builder.header(name, value);
        }
        builder.json(body)
    }
}

/// Never send input `content`: this dialect rejects it. Whether an item is
/// admissible at all is the port's decision, not this codec's. The session copy
/// is not this vec.
fn clear_input_reasoning_content(items: Vec<Item>) -> Vec<Item> {
    items
        .into_iter()
        .map(|item| match item {
            Item::Reasoning(mut reasoning) => {
                reasoning.content = None;
                Item::Reasoning(reasoning)
            }
            other => other,
        })
        .collect()
}

/// Bailian Responses input: `{type, id, summary:[{type:summary_text, text}]}`.
/// Text is the item's own chain of thought when present, otherwise its summary.
/// Items with no id, or with no text, are dropped rather than invented.
/// The caller must already have removed other providers' reasoning.
fn project_summary_replay(items: Vec<Item>) -> Vec<Item> {
    use crate::authority::responses::{SummaryPart, SummaryTextContent};

    items
        .into_iter()
        .filter_map(|item| {
            let Item::Reasoning(mut reasoning) = item else {
                return Some(item);
            };
            if reasoning.id.as_deref().unwrap_or("").trim().is_empty() {
                return None;
            }
            let text = reasoning_replay_text(&reasoning);
            if text.trim().is_empty() {
                return None;
            }
            reasoning.content = None;
            reasoning.encrypted_content = None;
            reasoning.summary = vec![SummaryPart::SummaryText(SummaryTextContent { text })];
            Some(Item::Reasoning(reasoning))
        })
        .collect()
}

fn reasoning_replay_text(reasoning: &crate::authority::responses::ReasoningItem) -> String {
    use crate::authority::responses::{ReasoningItemContent, SummaryPart};

    let from_content = reasoning
        .content
        .as_ref()
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| match part {
                    ReasoningItemContent::ReasoningText(text) => Some(text.text.as_str()),
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    if !from_content.trim().is_empty() {
        return from_content;
    }
    reasoning
        .summary
        .iter()
        .filter_map(|part| match part {
            SummaryPart::SummaryText(text) => Some(text.text.as_str()),
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The `reasoning` request object: the effort literal always, plus the summary
/// opt-in when the model declares one. A model without the declaration never
/// sees the key - vendors whose dialect does not document `summary` stay clean.
fn reasoning_control(effort: &str, summary: Option<&str>) -> Value {
    match summary {
        Some(summary) => serde_json::json!({ "effort": effort, "summary": summary }),
        None => serde_json::json!({ "effort": effort }),
    }
}

/// Serialize one authority item for the Responses wire.
///
/// Media parts are normalized to the vendor-documented part names: an
/// `input_file` that classifies as image/video/audio becomes
/// `input_image`/`input_video`/`input_audio` with the matching url key. A
/// model that does not declare that modality never receives such a part
/// (catalog validation refuses the declaration), so this stays a codec
/// invariant instead of a per-vendor switch.
fn serialize_input_item(item: &Item) -> serde_json::Result<Value> {
    let mut value = serde_json::to_value(item)?;
    let (parts, key) = match item {
        Item::Message(MessageItem::Input(message)) => (message.content.as_slice(), "content"),
        Item::FunctionCallOutput(output) => match &output.output {
            FunctionCallOutput::Content(parts) => (parts.as_slice(), "output"),
            FunctionCallOutput::Text(_) => return Ok(value),
        },
        _ => return Ok(value),
    };
    let mapped: Vec<Value> = parts
        .iter()
        .map(map_input_content)
        .collect::<std::result::Result<_, _>>()?;
    value[key] = Value::Array(mapped);
    Ok(value)
}

fn map_input_content(content: &InputContent) -> serde_json::Result<Value> {
    let InputContent::InputFile(file) = content else {
        return serde_json::to_value(content);
    };
    let Some(url) = file.file_data.as_deref().or(file.file_url.as_deref()) else {
        return serde_json::to_value(content);
    };
    match classify_input_file(file) {
        Some(MediaKind::Image) => Ok(serde_json::json!({
            "type": "input_image",
            "image_url": url,
        })),
        Some(MediaKind::Video) => Ok(serde_json::json!({
            "type": "input_video",
            "video_url": url,
        })),
        Some(MediaKind::Audio) => {
            if let Some(rest) = url.strip_prefix("data:")
                && let Some((meta, b64)) = rest.split_once(";base64,")
            {
                let mime = meta.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
                let format = match mime.as_str() {
                    "audio/mpeg" | "audio/mp3" => "mp3",
                    "audio/wav" | "audio/x-wav" => "wav",
                    "audio/ogg" => "ogg",
                    "audio/flac" => "flac",
                    "audio/mp4" | "audio/m4a" => "m4a",
                    "audio/webm" => "webm",
                    _ => "mp3",
                };
                Ok(serde_json::json!({
                    "type": "input_audio",
                    "input_audio": { "data": b64.trim(), "format": format },
                }))
            } else {
                Ok(serde_json::json!({
                    "type": "input_audio",
                    "audio_url": url,
                }))
            }
        }
        _ => serde_json::to_value(content),
    }
}

/// Final wire-shape cleanup.
///
/// Item `id`s never go back (replay rule 1), except a summary-replay reasoning
/// item: that host requires the id it minted. `status` comes from API output
/// and is not accepted on input.
fn normalize_input_items(items: Vec<Value>, keep_reasoning_ids: bool) -> Vec<Value> {
    let mut input = Vec::with_capacity(items.len());
    for mut item in items {
        if let Value::Object(map) = &mut item {
            let keep_id =
                keep_reasoning_ids && map.get("type").and_then(Value::as_str) == Some("reasoning");
            map.remove("status");
            if !keep_id {
                map.remove("id");
            }
        }
        input.push(item);
    }
    input
}

impl LlmProvider for ResponsesCodec {
    // The trait names this "endpoint"; the catalog calls the same thing the
    // request URL (base + protocol path).
    #[allow(clippy::misnamed_getters)]
    fn endpoint(&self) -> &str {
        &self.model.request_url
    }

    fn box_clone(&self) -> Box<dyn LlmProvider> {
        Box::new(Self {
            route: self.route.clone(),
            model: Arc::clone(&self.model),
        })
    }

    /// Native Responses SSE (`stream: true`). Final Items come from
    /// `response.completed` / `response.incomplete` output, or a cancel seal of
    /// the Items already opened on the stream.
    fn complete_with_stream_events<'a>(
        &'a self,
        request: &'a ModelRequest,
        api_key: &'a str,
        on_event: Option<Box<dyn FnMut(StreamEvents) + Send + 'a>>,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<Item>>> + Send + 'a>> {
        let codec = Self {
            route: self.route.clone(),
            model: Arc::clone(&self.model),
        };
        let request = request.clone();
        let api_key = api_key.to_string();
        let cancel = cancel.clone();
        Box::pin(async move {
            let runtime = http_runtime::global()?;
            runtime
                .complete(
                    &self.route,
                    on_event,
                    &cancel,
                    move |client, sink, token| async move {
                        codec
                            .stream_body(&client, &request, &api_key, sink, &token)
                            .await
                    },
                )
                .await
        })
    }
}

impl ResponsesCodec {
    /// One whole call: send, headers, and the streamed body. It runs as a task
    /// on the shared HTTP runtime, so the connection outlives the turn.
    async fn stream_body<'a>(
        &'a self,
        client: &Client,
        request: &ModelRequest,
        api_key: &str,
        mut on_event: Option<Box<dyn FnMut(StreamEvents) + Send + 'a>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Item>> {
        let body = self.build_body(request, true)?;
        let dump = super::wire_dump::Capture::start(
            "responses",
            &self.model.request_url,
            request.session_id.as_deref(),
            &body,
        );
        let mut budget = ReconnectBudget::new();
        'open: loop {
            let resp = send_cancellable(
                self.request(client, &body, api_key, request.session_id.as_deref()),
                cancel,
                "opening Responses event stream",
                &mut budget,
            )
            .await?;
            if let Some(dump) = &dump {
                dump.status(resp.status().as_u16());
            }

            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                if let Some(dump) = &dump {
                    dump.error_body(&text);
                }
                return Err(LitecodeError::Llm(format!(
                    "{}: HTTP {status}: {text}",
                    error_prefix(&self.model)
                )));
            }
            let resp = check_event_stream_content_type(resp).await?;

            let mut terminal_items: Option<Vec<Item>> = None;
            let mut reader = SseLineReader::new();
            let mut stream = resp.bytes_stream();
            let mut gate = StreamContractGate::new();
            let mut acc = StreamItemAccumulator::new();
            let mut cancelled = cancel.is_cancelled();

            while !cancelled {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        cancelled = true;
                        break;
                    }
                    chunk = stream.next() => {
                        let Some(chunk) = chunk else { break; };
                        let chunk = match chunk {
                            Ok(chunk) => chunk,
                            Err(error) => {
                                let failure = interrupted_stream_error(
                                    "reading Responses event stream",
                                    &error,
                                    &acc,
                                );
                                match on_broken_stream(&mut budget, cancel, !acc.is_empty())
                                    .await?
                                {
                                    EmptyStreamAction::Retry => continue 'open,
                                    EmptyStreamAction::GiveUp => return Err(preserve_partial(failure, &acc)),
                                }
                            }
                        };
                        let lines = match reader.feed(&chunk) {
                            Ok(lines) => lines,
                            Err(error) => {
                                match on_broken_stream(&mut budget, cancel, !acc.is_empty())
                                    .await?
                                {
                                    EmptyStreamAction::Retry => continue 'open,
                                    EmptyStreamAction::GiveUp => return Err(preserve_partial(error, &acc)),
                                }
                            }
                        };
                        for line in lines {
                            if let Some(dump) = &dump {
                                dump.line(&line);
                            }
                            let Some(data) = sse_data_payload(&line) else {
                                continue;
                            };
                            let Some(event) = (match self.parse_stream_event(data) {
                                Ok(event) => event,
                                Err(error) => {
                                    match on_broken_stream(
                                        &mut budget,
                                        cancel,
                                        !acc.is_empty(),
                                    )
                                    .await?
                                    {
                                        EmptyStreamAction::Retry => continue 'open,
                                        EmptyStreamAction::GiveUp => return Err(preserve_partial(error, &acc)),
                                    }
                                }
                            }) else {
                                continue;
                            };
                            if let Some(items) =
                                forward_stream_event(&mut gate, &mut acc, event, &mut on_event)?
                            {
                                terminal_items = Some(items);
                            }
                            if cancel.is_cancelled() {
                                cancelled = true;
                                break;
                            }
                        }
                    }
                }
            }

            if !cancelled {
                let tail = match reader.finish() {
                    Ok(line) => line,
                    Err(error) => {
                        match on_broken_stream(&mut budget, cancel, !acc.is_empty()).await? {
                            EmptyStreamAction::Retry => continue 'open,
                            EmptyStreamAction::GiveUp => {
                                return Err(preserve_partial(error, &acc));
                            }
                        }
                    }
                };
                if let Some(line) = tail {
                    if let Some(dump) = &dump {
                        dump.line(&line);
                    }
                    if let Some(data) = sse_data_payload(&line) {
                        let event = match self.parse_stream_event(data) {
                            Ok(event) => event,
                            Err(error) => {
                                match on_broken_stream(&mut budget, cancel, !acc.is_empty()).await?
                                {
                                    EmptyStreamAction::Retry => continue 'open,
                                    EmptyStreamAction::GiveUp => {
                                        return Err(preserve_partial(error, &acc));
                                    }
                                }
                            }
                        };
                        if let Some(event) = event
                            && let Some(items) =
                                forward_stream_event(&mut gate, &mut acc, event, &mut on_event)?
                        {
                            terminal_items = Some(items);
                        }
                    }
                }
            }

            if cancelled {
                return resolve_stream_outcome(terminal_items, &acc, true);
            }
            match resolve_stream_outcome(terminal_items, &acc, false) {
                Ok(items) => return Ok(items),
                Err(error) if acc.is_empty() => {
                    match on_broken_stream(&mut budget, cancel, false).await? {
                        EmptyStreamAction::Retry => continue 'open,
                        EmptyStreamAction::GiveUp => return Err(preserve_partial(error, &acc)),
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authority::responses::{
        Item, MessageItem, OutputMessage, OutputStatus, ResponseTextDeltaEvent,
    };

    use crate::provider_catalog::ProviderCatalog;
    use crate::types::{assistant_text, user_text};
    use std::path::Path;
    use std::sync::Mutex;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// `ENDPOINT` is replaced by streaming tests that need a local listener.
    const OPENAI_PROVIDER: &str = r#"
version = 1
[[providers]]
id = "openai"
name = "OpenAI"
endpoint = "ENDPOINT"
endpoint_type = "responses"
tiers = { low = "low", medium = "medium", high = "high" }
"#;

    /// A provider that declares no reasoning tiers at all.
    const PLAIN_PROVIDER: &str = r#"
version = 1
[[providers]]
id = "plain"
name = "Plain"
endpoint = "https://plain.example.com/v1"
endpoint_type = "responses"
"#;

    fn plain(entry: &str) -> Arc<ResolvedModel> {
        let entry = format!("provider_id = \"plain\"\n{entry}");
        model(PLAIN_PROVIDER, &entry, "plain/m")
    }

    fn model(provider: &str, entry: &str, reference: &str) -> Arc<ResolvedModel> {
        let text = format!("{provider}\n[[models]]\nid = \"m\"\n{entry}\n");
        let catalog = ProviderCatalog::parse(&text, Path::new("test-catalog.toml")).unwrap();
        Arc::clone(catalog.model(reference).expect("model"))
    }

    fn openai(entry: &str) -> Arc<ResolvedModel> {
        let entry = format!("provider_id = \"openai\"\n{entry}");
        let provider = OPENAI_PROVIDER.replace("ENDPOINT", "https://api.openai.com/v1");
        model(&provider, &entry, "openai/m")
    }

    fn sample_request() -> ModelRequest {
        ModelRequest {
            model: "m".into(),
            instructions: "test".into(),
            input: vec![],
            tools: vec![],
            max_output_tokens: 64,
            thinking: ModelRequest::sample_thinking(),
            json_output: false,
            session_id: None,
            purpose: crate::llm::RequestPurpose::Main,
        }
    }

    fn request_body(codec: &ResponsesCodec, request: &ModelRequest) -> Value {
        codec.build_body(request, true).unwrap()
    }

    #[test]
    fn plain_model_sends_the_authority_shape() {
        let codec = ResponsesCodec::new(openai(""));
        let body = request_body(&codec, &sample_request());
        assert_eq!(body["model"], "m");
        assert_eq!(body["stream"], true);
        assert_eq!(body["max_output_tokens"], 64);
        assert!(body.get("temperature").is_none(), "{body}");
        assert_eq!(body["reasoning"]["effort"], "medium");
        assert!(body.get("tools").is_none(), "empty tools are omitted");
        assert!(body.get("store").is_none());
    }

    #[test]
    fn checkpoint_serializes_as_a_user_message() {
        let checkpoint = crate::session::working::CompactionCheckpoint {
            summary: "## Primary Request and Intent\n- ship checkpoint identity".into(),
            from: 1,
            to: 2,
        };
        let mut request = sample_request();
        request.input = vec![checkpoint.model_item()];
        let body = request_body(&ResponsesCodec::new(openai("")), &request);
        let input = body["input"].as_array().expect("input array");
        assert_eq!(input[0]["role"], "user", "{body}");
        let text = input[0].to_string();
        assert_eq!(text.matches("<system-reminder>").count(), 1, "{body}");
        assert!(!text.contains("<compacted-summary>"), "{body}");
        assert!(text.contains("ship checkpoint identity"));
    }

    /// A ciphertext-only target keeps only reasoning this endpoint can read
    /// (its own ciphertext); the codec then clears input `content`, which the
    /// dialect rejects. The session copy is unchanged.
    #[test]
    fn undeclared_dialect_replays_only_its_own_ciphertext() {
        use crate::authority::responses::{
            ReasoningItem, ReasoningItemContent, ReasoningTextContent, SummaryPart,
            SummaryTextContent,
        };
        let codec = ResponsesCodec::new(openai(""));
        let mut request = sample_request();
        request.input = vec![
            user_text("earlier"),
            Item::Reasoning(ReasoningItem {
                id: Some("cc_rs_1".into()),
                summary: vec![],
                content: Some(vec![ReasoningItemContent::ReasoningText(
                    ReasoningTextContent {
                        text: "plain text from another dialect".into(),
                    },
                )]),
                encrypted_content: None,
                status: None,
            }),
            Item::Reasoning(ReasoningItem {
                id: Some("rs_foreign".into()),
                summary: vec![SummaryPart::SummaryText(SummaryTextContent {
                    text: "what the other model thought".into(),
                })],
                content: Some(vec![ReasoningItemContent::ReasoningText(
                    ReasoningTextContent {
                        text: "raw text riding along".into(),
                    },
                )]),
                encrypted_content: None,
                status: None,
            }),
            Item::Reasoning(ReasoningItem {
                id: Some("rs_own".into()),
                summary: vec![SummaryPart::SummaryText(SummaryTextContent {
                    text: "own summary rides along".into(),
                })],
                content: Some(vec![ReasoningItemContent::ReasoningText(
                    ReasoningTextContent {
                        text: "raw text stripped from input".into(),
                    },
                )]),
                encrypted_content: Some("gAAAA".into()),
                status: None,
            }),
            assistant_text("answer"),
        ];
        let target = codec.model.as_ref();
        let (instructions_digest, tools_digest) =
            crate::llm::fixed_prefix_digests(&request.instructions, &request.tools);
        let producers: Vec<_> = request
            .input
            .iter()
            .map(|_| {
                Some(crate::llm::ItemProducer {
                    provider_id: target.provider_id.clone(),
                    endpoint_type: "responses".into(),
                    model_ref: target.reference.clone(),
                    instructions_digest: instructions_digest.clone(),
                    tools_digest: tools_digest.clone(),
                })
            })
            .collect();
        let mut producers = producers;
        producers[1] = Some(crate::llm::ItemProducer {
            provider_id: "other".into(),
            endpoint_type: "responses".into(),
            model_ref: "other/model".into(),
            instructions_digest: instructions_digest.clone(),
            tools_digest: tools_digest.clone(),
        });
        producers[2] = producers[1].clone();
        let session_copy = request.input.clone();
        let rebased = vec![false; request.input.len()];
        let report = crate::llm::port::port(
            &mut request.input,
            &producers,
            &rebased,
            target,
            ThinkingSpec::Off,
            false,
            None,
        );
        assert_eq!(report.reasoning_dropped, 2, "{report:?}");
        let body = request_body(&codec, &request);
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 3, "{input:?}");
        assert!(
            input.iter().all(|item| item.get("id").is_none()),
            "{input:?}"
        );
        assert_eq!(input[1]["encrypted_content"], "gAAAA");
        assert!(input[1].get("content").is_none(), "{}", input[1]);
        assert_eq!(input[1]["summary"][0]["text"], "own summary rides along");
        assert_eq!(input[2]["role"], "assistant");
        assert_eq!(
            session_copy.len(),
            5,
            "the ported request copy is not the session copy"
        );
    }

    #[test]
    fn summary_replay_sends_own_id_and_summary_text() {
        use crate::authority::responses::{
            FunctionCallOutputItemParam, FunctionToolCall, ReasoningItem, ReasoningItemContent,
            ReasoningTextContent, SummaryPart, SummaryTextContent,
        };

        let codec = ResponsesCodec::new(plain(
            "reasoning = { replay = \"summary\", tiers = { off = \"none\", low = \"low\", medium = \"medium\", high = \"max\" } }",
        ));
        let mut request = sample_request();
        request.input = vec![
            user_text("hi"),
            Item::Reasoning(ReasoningItem {
                id: Some("rs_bailian".into()),
                summary: vec![SummaryPart::SummaryText(SummaryTextContent {
                    text: "short".into(),
                })],
                content: Some(vec![ReasoningItemContent::ReasoningText(
                    ReasoningTextContent {
                        text: "full thought".into(),
                    },
                )]),
                encrypted_content: Some("cipher".into()),
                status: None,
            }),
            Item::Reasoning(ReasoningItem {
                id: Some("  ".into()),
                summary: vec![],
                content: Some(vec![ReasoningItemContent::ReasoningText(
                    ReasoningTextContent {
                        text: "blank id".into(),
                    },
                )]),
                encrypted_content: None,
                status: None,
            }),
            Item::Reasoning(ReasoningItem {
                id: Some("rs_empty".into()),
                summary: vec![],
                content: None,
                encrypted_content: None,
                status: None,
            }),
            Item::Reasoning(ReasoningItem {
                id: Some("rs_summary_only".into()),
                summary: vec![SummaryPart::SummaryText(SummaryTextContent {
                    text: "only summary".into(),
                })],
                content: Some(vec![ReasoningItemContent::ReasoningText(
                    ReasoningTextContent { text: "   ".into() },
                )]),
                encrypted_content: None,
                status: None,
            }),
            Item::FunctionCall(FunctionToolCall {
                id: Some("fc_foreign".into()),
                call_id: "call_1".into(),
                name: "read".into(),
                arguments: "{}".into(),
                status: None,
                namespace: None,
            }),
            Item::FunctionCallOutput(FunctionCallOutputItemParam {
                id: Some("out_foreign".into()),
                call_id: "call_1".into(),
                output: FunctionCallOutput::Text("ok".into()),
                status: None,
            }),
            assistant_text("answer"),
        ];
        let body = request_body(&codec, &request);
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 6, "{input:?}");
        assert!(input[0].get("id").is_none(), "{}", input[0]);
        assert_eq!(input[1]["id"], "rs_bailian");
        assert_eq!(input[1]["type"], "reasoning");
        assert_eq!(input[1]["summary"][0]["type"], "summary_text");
        assert_eq!(input[1]["summary"][0]["text"], "full thought");
        assert!(input[1].get("content").is_none(), "{}", input[1]);
        assert!(input[1].get("encrypted_content").is_none(), "{}", input[1]);
        assert!(input[1].get("status").is_none(), "{}", input[1]);
        assert_eq!(input[2]["id"], "rs_summary_only");
        assert_eq!(input[2]["summary"][0]["text"], "only summary");
        assert!(input[2].get("content").is_none(), "{}", input[2]);
        assert!(input[3].get("id").is_none(), "{}", input[3]);
        assert_eq!(input[3]["call_id"], "call_1");
        assert!(input[4].get("id").is_none(), "{}", input[4]);
        assert_eq!(input[4]["call_id"], "call_1");
        assert_eq!(input[5]["role"], "assistant");
        assert!(input[5].get("id").is_none(), "{}", input[5]);
        assert_eq!(request.input.len(), 8, "session-owned copy unchanged");
    }

    // ── streaming ────────────────────────────────────────────────────────────

    async fn serve_once(body: String, content_type: &str, declared_len: Option<usize>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("addr");
        let content_type = content_type.to_string();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 8192];
            let _ = socket.read(&mut buf).await;
            let length = declared_len.unwrap_or(body.len());
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        });
        format!("http://{address}/v1")
    }

    async fn serve_times(times: usize, body: String, content_type: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("addr");
        let content_type = content_type.to_string();
        tokio::spawn(async move {
            for _ in 0..times {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 8192];
                let _ = socket.read(&mut buf).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        format!("http://{address}/v1")
    }

    fn completed_response() -> Value {
        serde_json::json!({
            "id": "resp_1",
            "object": "response",
            "created_at": 1,
            "model": "m",
            "status": "completed",
            "output": [
                {"type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
                 "content": [{"type": "output_text", "text": "hi", "annotations": []}]},
                {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "bash",
                 "arguments": "{}", "status": "completed"}
            ],
            "usage": {
                "input_tokens": 3,
                "output_tokens": 2,
                "total_tokens": 5,
                "input_tokens_details": {"cached_tokens": 0},
                "output_tokens_details": {"reasoning_tokens": 0}
            }
        })
    }

    fn sse_fixture() -> String {
        let delta = serde_json::json!({
            "type": "response.output_text.delta",
            "sequence_number": 1,
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "delta": "hi"
        });
        let completed = serde_json::json!({
            "type": "response.completed",
            "sequence_number": 2,
            "response": completed_response()
        });
        format!("data: {delta}\n\ndata: {completed}\n\n")
    }

    #[tokio::test]
    async fn stream_events_are_forwarded_and_items_come_from_the_terminal() {
        let endpoint = serve_once(sse_fixture(), "text/event-stream", None).await;
        let codec = codec_at(OPENAI_PROVIDER, &endpoint);
        let seen: Arc<Mutex<Vec<crate::types::StreamEvents>>> = Arc::new(Mutex::new(Vec::new()));
        let collector = Arc::clone(&seen);
        let on_event: Option<Box<dyn FnMut(StreamEvents) + Send + '_>> =
            Some(Box::new(move |event| collector.lock().unwrap().push(event)));

        let items = codec
            .complete_with_stream_events(
                &sample_request(),
                "sk-test",
                on_event,
                &CancellationToken::new(),
            )
            .await
            .expect("stream ok");

        let events = seen.lock().unwrap().clone();
        assert!(events.iter().any(|event| matches!(
            event,
            ResponseStreamEvent::ResponseOutputTextDelta(ResponseTextDeltaEvent { item_id, .. })
                if item_id == "msg_1"
        )));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ResponseStreamEvent::ResponseCompleted(_)))
        );
        assert!(items.iter().any(|item| matches!(
            item,
            Item::Message(MessageItem::Output(OutputMessage { id, .. })) if id == "msg_1"
        )));
    }

    #[tokio::test]
    async fn keepalive_between_events_does_not_abort_the_stream() {
        let delta = serde_json::json!({
            "type": "response.output_text.delta",
            "sequence_number": 1,
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "delta": "hi"
        });
        let keepalive = serde_json::json!({
            "type": "keepalive",
            "sequence_number": 138
        });
        let completed = serde_json::json!({
            "type": "response.completed",
            "sequence_number": 139,
            "response": completed_response()
        });
        let body = format!("data: {delta}\n\ndata: {keepalive}\n\ndata: {completed}\n\n");
        let endpoint = serve_once(body, "text/event-stream", None).await;
        let codec = codec_at(OPENAI_PROVIDER, &endpoint);
        let seen: Arc<Mutex<Vec<crate::types::StreamEvents>>> = Arc::new(Mutex::new(Vec::new()));
        let collector = Arc::clone(&seen);
        let on_event: Option<Box<dyn FnMut(StreamEvents) + Send + '_>> =
            Some(Box::new(move |event| collector.lock().unwrap().push(event)));

        let items = codec
            .complete_with_stream_events(
                &sample_request(),
                "sk-test",
                on_event,
                &CancellationToken::new(),
            )
            .await
            .expect("keepalive is ignored");

        let events = seen.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert!(items.iter().any(|item| matches!(
            item,
            Item::Message(MessageItem::Output(OutputMessage { id, .. })) if id == "msg_1"
        )));
    }

    /// The request URL comes from the catalog, so a streaming test points a
    /// throwaway catalog at the local listener.
    fn codec_at(provider_toml: &str, endpoint: &str) -> ResponsesCodec {
        let text = format!(
            "{}\n[[models]]\nid = \"m\"\nprovider_id = \"openai\"\n",
            provider_toml.replace("ENDPOINT", endpoint)
        );
        let catalog = ProviderCatalog::parse(&text, Path::new("test-catalog.toml")).unwrap();
        ResponsesCodec::new(Arc::clone(catalog.model("openai/m").unwrap()))
    }

    #[tokio::test]
    async fn cancel_after_a_delta_seals_incomplete() {
        let delta = serde_json::json!({
            "type": "response.output_text.delta",
            "sequence_number": 1,
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "delta": "hello partial"
        });
        let endpoint = serve_once(format!("data: {delta}\n\n"), "text/event-stream", None).await;
        let codec = codec_at(OPENAI_PROVIDER, &endpoint);
        let cancel = CancellationToken::new();
        let cancel_in_callback = cancel.clone();
        let on_event: Option<Box<dyn FnMut(StreamEvents) + Send + '_>> =
            Some(Box::new(move |_| cancel_in_callback.cancel()));
        let items = codec
            .complete_with_stream_events(&sample_request(), "sk-test", on_event, &cancel)
            .await
            .expect("opened stream seals incomplete on cancel");
        assert_eq!(items.len(), 1);
        match &items[0] {
            Item::Message(MessageItem::Output(message)) => {
                assert_eq!(message.status, OutputStatus::Incomplete);
                assert_eq!(crate::types::item_text_preview(&items[0]), "hello partial");
            }
            other => panic!("expected message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn cancel_before_any_event_is_canceled() {
        let endpoint = serve_once(String::new(), "text/event-stream", None).await;
        let codec = codec_at(OPENAI_PROVIDER, &endpoint);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let error = codec
            .complete_with_stream_events(&sample_request(), "sk-test", None, &cancel)
            .await
            .expect_err("no opened items");
        assert!(matches!(error, LitecodeError::Canceled));
    }

    #[tokio::test]
    async fn transport_disconnect_returns_partial_items_with_an_explicit_error() {
        let delta = serde_json::json!({
            "type": "response.output_text.delta",
            "sequence_number": 1,
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "delta": "recover me"
        });
        let endpoint = serve_once(
            format!("data: {delta}\n\n"),
            "text/event-stream",
            Some(4096),
        )
        .await;
        let codec = codec_at(OPENAI_PROVIDER, &endpoint);
        let error = codec
            .complete_with_stream_events(
                &sample_request(),
                "sk-test",
                None,
                &CancellationToken::new(),
            )
            .await
            .expect_err("truncated response is an explicit failure");
        let LitecodeError::LlmStreamInterrupted { partial, .. } = error else {
            panic!("expected interrupted stream error, got {error:?}");
        };
        assert_eq!(partial.len(), 1);
        assert_eq!(crate::types::item_text_preview(&partial[0]), "recover me");
    }

    #[tokio::test]
    async fn truncated_sse_after_items_is_terminal_and_keeps_partials() {
        let delta = serde_json::json!({
            "type": "response.output_text.delta",
            "sequence_number": 1,
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "delta": "recover me"
        });
        let endpoint = serve_once(
            format!("data: {delta}\n\ndata: {{\"type\":"),
            "text/event-stream",
            None,
        )
        .await;
        let notices = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink_notices = std::sync::Arc::clone(&notices);
        let sink: std::sync::Arc<dyn Fn(crate::llm::reconnect::LlmReconnect) + Send + Sync> =
            std::sync::Arc::new(move |notice| sink_notices.lock().unwrap().push(notice));
        let codec = codec_at(OPENAI_PROVIDER, &endpoint);
        let error = crate::llm::reconnect::scope(sink, async move {
            codec
                .complete_with_stream_events(
                    &sample_request(),
                    "sk-test",
                    None,
                    &CancellationToken::new(),
                )
                .await
        })
        .await
        .expect_err("a cut SSE line after items is terminal");
        let LitecodeError::LlmStreamInterrupted { partial, .. } = error else {
            panic!("expected interrupted stream error, got {error:?}");
        };
        assert_eq!(partial.len(), 1);
        assert_eq!(crate::types::item_text_preview(&partial[0]), "recover me");
        let seen = notices.lock().unwrap().clone();
        assert!(
            seen.iter().any(|notice| notice.is_failed()),
            "terminal truncation surfaces Retry, got {seen:?}"
        );
    }

    #[tokio::test]
    async fn non_event_stream_content_type_surfaces_the_proxy_body() {
        let body = r#"{"error":{"message":"upstream exploded"}}"#;
        let endpoint = serve_once(body.to_string(), "application/json", None).await;
        let codec = codec_at(OPENAI_PROVIDER, &endpoint);
        let message = codec
            .complete_with_stream_events(
                &sample_request(),
                "sk-test",
                None,
                &CancellationToken::new(),
            )
            .await
            .expect_err("must fail with the proxy body")
            .to_string();
        assert!(message.contains("text/event-stream"), "{message}");
        assert!(message.contains("upstream exploded"), "{message}");
    }
}
