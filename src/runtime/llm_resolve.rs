//! Resolve the catalog model + credential for one LLM turn.

use std::sync::Arc;

use crate::authority::responses::{
    FunctionCallOutput, InputContent, InputTextContent, MessageItem,
};
use crate::config::resolved::ResolvedConfig;
use crate::llm::LlmProvider;
use crate::platform_knobs::{ContextMode, ThinkingTier, effective_context_window};
use crate::provider_catalog::{Modality, ResolvedModel};
use crate::runtime::provider_registry::{ProviderRegistry, provider_api_key};
use crate::context_pipeline::media::tokens::classify_input_file;
use crate::session::manager::SessionManager;
use crate::types::{Item, LitecodeError, MediaKind, Result};

#[derive(Clone)]
pub struct TurnLlmBinding {
    pub provider_id: String,
    /// Stable catalog reference `{provider_id}/{model_id}`.
    pub model_ref: String,
    pub api_model_id: String,
    pub context_window: usize,
    pub max_tokens: u32,
    pub thinking_tier: ThinkingTier,
    pub context_mode: ContextMode,
    pub provider: Arc<dyn LlmProvider>,
    pub api_key: String,
    pub model: Arc<ResolvedModel>,
}

impl TurnLlmBinding {
    /// Freeze the main request shape for a compaction call mode.
    ///
    /// The caller supplies the instructions and active tools from the same
    /// turn; provider/model/target all come from this binding. `context_window`
    /// keeps the session's active product window (`Standard` / `Max`) so
    /// retention, prune protection, and post-compact checks match the target
    /// session window, while the compaction call's input capacity still uses
    /// `target.context_window_max`. No hidden compaction binding is resolved
    /// here or anywhere downstream.
    pub fn compaction_context(
        &self,
        instructions: String,
        tools: Vec<crate::llm::ToolDef>,
        session_id: String,
    ) -> crate::llm::CompactionRequestContext {
        crate::llm::CompactionRequestContext {
            provider: Arc::clone(&self.provider),
            api_key: self.api_key.clone(),
            model: self.api_model_id.clone(),
            context_window: self.context_window,
            target: Arc::clone(&self.model),
            thinking: crate::platform_knobs::ThinkingSpec::Tier(self.thinking_tier),
            max_output_tokens: self.max_tokens,
            instructions,
            tools,
            session_id,
        }
    }
}

const MISSING_MODEL_HINT: &str = "open Settings → Providers and configure a provider API key, then pick a model for the agent \
     in Settings → Agents";

/// The model a session should start on: the agent's declared model when it is
/// usable, else the first model a user can run right now.
///
/// `None` means no model is selectable at all (no provider holds a credential);
/// the turn then reports the usual pick-a-model error.
pub fn seed_model_ref(resolved: &ResolvedConfig, agent_id: &str) -> Option<String> {
    resolved
        .model_for_agent(agent_id)
        .map(|model| model.reference.clone())
        .or_else(|| resolved.fallback_model_ref())
}

/// Sync a session's stored `model_id` with runnable models, clearing it when none can run.
pub async fn ensure_session_model(
    resolved: &ResolvedConfig,
    sessions: &SessionManager,
    session_id: &str,
    agent_id: &str,
) -> Option<String> {
    let current = sessions.session_model_id(session_id);
    if current
        .as_deref()
        .is_some_and(|reference| resolved.is_model_runnable(reference))
    {
        return current;
    }
    let target = seed_model_ref(resolved, agent_id);
    if current != target {
        match sessions
            .set_session_model_id(session_id, target.clone())
            .await
        {
            Ok(_) => tracing::info!(
                session_id,
                model_ref = target.as_deref().unwrap_or(""),
                "synced session model with runnable models"
            ),
            Err(error) => tracing::warn!(
                session_id,
                model_ref = target.as_deref().unwrap_or(""),
                %error,
                "could not persist synced session model"
            ),
        }
    }
    target
}

/// Resolve the LLM binding for a session turn — primary and child alike.
///
/// Reads **only** the row of the session the turn runs in: `model_id`
/// (a catalog reference), `thinking_tier`, `context_mode`. Empty / missing
/// model → Config error. There is no runtime `?? agent.model_ref` fallback.
pub fn resolve_session_llm(
    resolved: &ResolvedConfig,
    registry: &mut ProviderRegistry,
    sessions: &SessionManager,
    session_id: &str,
) -> Result<TurnLlmBinding> {
    let model_ref = sessions
        .session_model_id(session_id)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            LitecodeError::Config(format!(
                "no model configured for this session: pick one in the model switcher. \
                 {MISSING_MODEL_HINT}"
            ))
        })?;

    binding_from_ref(
        resolved,
        registry,
        &model_ref,
        sessions.thinking_tier(session_id).unwrap_or_default(),
        sessions.context_mode(session_id).unwrap_or_default(),
    )
}

fn binding_from_ref(
    resolved: &ResolvedConfig,
    registry: &mut ProviderRegistry,
    model_ref: &str,
    thinking_tier: ThinkingTier,
    context_mode: ContextMode,
) -> Result<TurnLlmBinding> {
    let catalog = resolved.catalog();
    let model = catalog.model(model_ref).cloned().ok_or_else(|| {
        LitecodeError::Config(format!(
            "model '{model_ref}' is not in this build's provider catalog. {MISSING_MODEL_HINT}"
        ))
    })?;
    if resolved.global().disabled_models.contains(&model.reference) {
        return Err(LitecodeError::Config(format!(
            "model '{model_ref}' is disabled in Settings → Models. {MISSING_MODEL_HINT}"
        )));
    }
    let api_key = provider_api_key(resolved, &model.provider_id)?;
    let provider = registry.get(&model)?;

    Ok(TurnLlmBinding {
        provider_id: model.provider_id.clone(),
        model_ref: model.reference.clone(),
        api_model_id: model.id.clone(),
        context_window: effective_context_window(&model, context_mode),
        max_tokens: model.max_output,
        thinking_tier,
        context_mode,
        provider,
        api_key,
        model,
    })
}

/// The seq interval a batch of items spans, or `None` when no item carries a
/// durable seq.
///
/// This is the only window the producer map needs: every item's newest header
/// is either inside its own interval or is the single header just before it.
pub(crate) fn item_seq_window(
    item_seqs: &[Option<crate::session::event::Seq>],
) -> Option<(crate::session::event::Seq, crate::session::event::Seq)> {
    let mut window: Option<(crate::session::event::Seq, crate::session::event::Seq)> = None;
    for seq in item_seqs.iter().flatten() {
        window = Some(match window {
            None => (*seq, *seq),
            Some((lo, hi)) => (lo.min(*seq), hi.max(*seq)),
        });
    }
    window
}

/// Read the producer of each item from durable request headers.
///
/// One definition shared by the request builder and the switch preview, so a
/// preview and the next turn cannot disagree about who produced what. The
/// caller passes the window's origins; this function does not care how many
/// headers the session has.
///
/// A header missing any identity field (`provider_id`, `endpoint_type`,
/// `model_ref`, `instructions_digest`, `tools_digest`) is skipped: partial
/// identity is no identity, and the item then replays as an unknown producer.
pub(crate) fn producers_from_origins(
    origins: Vec<(crate::session::event::Seq, serde_json::Value)>,
    item_seqs: &[Option<crate::session::event::Seq>],
) -> Vec<Option<crate::llm::ItemProducer>> {
    let headers = origins
        .into_iter()
        .filter_map(|(seq, body)| {
            let field = |key: &str| {
                body.get(key)
                    .and_then(serde_json::Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            };
            // A header missing any identity field proves no producer: the item
            // then has no owner and its ciphertext is stripped.
            Some((
                seq,
                crate::llm::ItemProducer {
                    provider_id: field("provider_id")?,
                    endpoint_type: field("endpoint_type")?,
                    model_ref: field("model_ref")?,
                    instructions_digest: field("instructions_digest")?,
                    tools_digest: field("tools_digest")?,
                },
            ))
        })
        .collect::<Vec<_>>();
    crate::llm::producers_for_seqs(item_seqs, &headers)
}

/// What a model switch would cost, computed before the switch is persisted.
#[derive(Debug, Clone)]
pub(crate) struct SwitchPreview {
    pub report: crate::llm::port::PortReport,
    /// Highest durable seq at preview time. Later items did not exist when the
    /// user switched and are not part of this report.
    pub at_seq: crate::session::event::Seq,
}

/// Port the current committed view to `model_ref` without sending anything.
///
/// This is the same policy function the next turn runs; only the input is a
/// preview (no turn-specific padding or reminders). A blocked target must not
/// be persisted as the session model.
pub(crate) fn preview_session_model(
    resolved: &ResolvedConfig,
    sessions: &SessionManager,
    session_id: &str,
    model_ref: &str,
) -> Result<SwitchPreview> {
    let target = resolved
        .catalog()
        .model(model_ref)
        .cloned()
        .ok_or_else(|| {
            LitecodeError::Config(format!(
                "model '{model_ref}' is not in this build's provider catalog"
            ))
        })?;
    let rows = sessions.data().working_set_blocking(session_id)?;
    let seqs: Vec<Option<crate::session::event::Seq>> =
        rows.iter().map(|row| row.log_seq).collect();
    let mut items: Vec<Item> = crate::session::working::project_items(&rows);
    let origins = match item_seq_window(&seqs) {
        Some((from_seq, through_seq)) => sessions
            .request_origins(session_id, from_seq, through_seq)
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let producers = producers_from_origins(origins, &seqs);
    let rebased = vec![false; items.len()];
    let projected = project_llm_input_for_model(&mut items, target.as_ref());
    let mut report = crate::llm::port::port(
        &mut items,
        &producers,
        &rebased,
        target.as_ref(),
        crate::platform_knobs::ThinkingSpec::Tier(
            sessions.thinking_tier(session_id).unwrap_or_default(),
        ),
        // The agent loop offers tools; a target that cannot take them cannot
        // be a session model. This is the same predicate the request uses.
        true,
        // A preview has no request prefix to compare against: it estimates the
        // switch cost, and the next turn re-runs this policy with its real
        // instructions and tool list.
        None,
    );
    report.projected_parts = projected;
    Ok(SwitchPreview {
        report,
        at_seq: sessions.entry_wire_seq_cursor(session_id).0.max(0) as u64,
    })
}

fn require_capability(model: &ResolvedModel, modality: Modality, context: &str) -> Result<()> {
    if model.supports(modality) {
        Ok(())
    } else {
        Err(LitecodeError::Llm(format!(
            "model '{}' does not support capability '{}'{context}",
            model.reference,
            modality.as_str()
        )))
    }
}

fn validate_input_content(
    content: &InputContent,
    model: &ResolvedModel,
    context: &str,
) -> Result<()> {
    match content {
        InputContent::InputText(_) => Ok(()),
        InputContent::InputImage(_) => require_capability(model, Modality::Image, context),
        InputContent::InputFile(file) => match classify_input_file(file) {
            Some(MediaKind::Image) => require_capability(model, Modality::Image, context),
            Some(MediaKind::Pdf) => require_capability(model, Modality::Pdf, context),
            Some(MediaKind::Video) => require_capability(model, Modality::Video, context),
            Some(MediaKind::Audio) => require_capability(model, Modality::Audio, context),
            None => require_capability(model, Modality::Text, context),
        },
    }
}

/// Hard-fail when any content in the LLM input uses an unsupported modality.
///
/// Walks user [MessageItem::Input] content and [FunctionCallOutput::Content] parts.
pub fn validate_llm_input_capabilities(items: &[Item], model: &ResolvedModel) -> Result<()> {
    for item in items {
        match item {
            Item::Message(MessageItem::Input(message)) => {
                for content in &message.content {
                    validate_input_content(content, model, "")?;
                }
            }
            Item::FunctionCallOutput(output) => {
                if let FunctionCallOutput::Content(parts) = &output.output {
                    for content in parts {
                        validate_input_content(content, model, " required by tool output")?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Ephemeral LLM-view projection: replace modalities the model cannot consume
/// with actionable text placeholders. Never mutates persisted transcript — call
/// only on a cloned prepare-step view (same contract as media_budget).
///
/// After this, [`validate_llm_input_capabilities`] should succeed for the same
/// `model` (safety net if projection is skipped).
pub fn project_llm_input_for_model(items: &mut [Item], model: &ResolvedModel) -> u32 {
    let mut projected = 0u32;
    for item in items.iter_mut() {
        match item {
            Item::Message(MessageItem::Input(message)) => {
                for part in message.content.iter_mut() {
                    if let Some(text) = omit_unsupported_part(part, model) {
                        *part = InputContent::InputText(InputTextContent { text });
                        projected += 1;
                    }
                }
            }
            Item::FunctionCallOutput(output) => {
                let FunctionCallOutput::Content(parts) = &mut output.output else {
                    continue;
                };
                let mut replaced = false;
                for part in parts.iter_mut() {
                    if let Some(text) = omit_unsupported_part(part, model) {
                        *part = InputContent::InputText(InputTextContent { text });
                        replaced = true;
                        projected += 1;
                    }
                }
                if replaced
                    && parts
                        .iter()
                        .all(|part| matches!(part, InputContent::InputText(_)))
                {
                    let text = parts
                        .iter()
                        .filter_map(|part| match part {
                            InputContent::InputText(text) => Some(text.text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    output.output = FunctionCallOutput::Text(text);
                }
            }
            _ => {}
        }
    }
    projected
}

/// If `part` needs a capability the model lacks, return placeholder text.
fn omit_unsupported_part(part: &InputContent, model: &ResolvedModel) -> Option<String> {
    match part {
        InputContent::InputText(_) => None,
        InputContent::InputImage(image) => {
            if model.supports(Modality::Image) {
                return None;
            }
            let location = image
                .image_url
                .as_deref()
                .or(image.file_id.as_deref())
                .map(truncate_loc)
                .unwrap_or_default();
            Some(omit_note(
                &model.reference,
                "image",
                "image",
                location.as_str(),
            ))
        }
        InputContent::InputFile(file) => {
            let modality = match classify_input_file(file) {
                Some(MediaKind::Image) => Modality::Image,
                Some(MediaKind::Pdf) => Modality::Pdf,
                Some(MediaKind::Video) => Modality::Video,
                Some(MediaKind::Audio) => Modality::Audio,
                None => return None,
            };
            if model.supports(modality) {
                return None;
            }
            let capability = modality.as_str();
            let location = file
                .filename
                .as_deref()
                .or(file.file_url.as_deref())
                .or(file.file_id.as_deref())
                .map(truncate_loc)
                .unwrap_or_default();
            Some(omit_note(
                &model.reference,
                capability,
                capability,
                location.as_str(),
            ))
        }
    }
}

fn omit_note(model_ref: &str, _capability: &str, kind: &str, location: &str) -> String {
    if location.is_empty() {
        format!("[omitted {kind}: unsupported by '{model_ref}']")
    } else {
        format!("[omitted {kind}: unsupported by '{model_ref}' ({location})]")
    }
}

fn truncate_loc(text: &str) -> String {
    const MAX: usize = 120;
    // Prefer showing a short tail for data: URLs / long paths (always UTF-8 char-boundary safe).
    if text.len() <= MAX {
        return text.to_string();
    }
    if text.starts_with("data:") {
        let end = text.floor_char_boundary(MAX.min(text.len()));
        return format!("{}…", &text[..end]);
    }
    let start = text.ceil_char_boundary(text.len().saturating_sub(MAX));
    format!("…{}", &text[start..])
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::path::Path;
    use std::pin::Pin;
    use std::sync::Arc;

    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::llm::{LlmProvider, ModelRequest};
    use crate::provider_catalog::ProviderCatalog;
    use crate::types::{Item, Result, StreamEvents};

    struct NoopProvider;

    impl LlmProvider for NoopProvider {
        fn endpoint(&self) -> &str {
            "https://compact.invalid/v1"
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
        ) -> Pin<Box<dyn Future<Output = Result<Vec<Item>>> + Send + 'a>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    #[test]
    fn compaction_context_uses_physical_window_and_main_max_output() {
        let catalog = ProviderCatalog::parse(
            r#"version = 1

[[providers]]
id = "p"
name = "Provider"
endpoint = "https://compact.invalid/v1"
endpoint_type = "responses"

[[models]]
id = "m"
provider_id = "p"
context_window = 256000
context_window_max = 1000000
max_output = 128000
"#,
            Path::new("<compaction-context-test>"),
        )
        .expect("catalog");
        let model = catalog.model("p/m").expect("model").clone();
        let binding = TurnLlmBinding {
            provider_id: model.provider_id.clone(),
            model_ref: model.reference.clone(),
            api_model_id: model.id.clone(),
            // Session Standard mode deliberately keeps the product cap.
            context_window: 256_000,
            max_tokens: model.max_output,
            thinking_tier: ThinkingTier::default(),
            context_mode: ContextMode::Standard,
            provider: Arc::new(NoopProvider),
            api_key: "sk-test".into(),
            model,
        };

        let compaction = binding.compaction_context("system".into(), Vec::new(), "s1".into());
        assert_eq!(compaction.context_window, 256_000);
        assert_eq!(compaction.target.context_window_max, 1_000_000);
        assert_eq!(compaction.max_output_tokens, 128_000);
        assert_eq!(binding.context_window, 256_000);

        let max_binding = TurnLlmBinding {
            context_window: compaction.target.context_window_max,
            context_mode: ContextMode::Max,
            ..binding
        };
        let max_compaction =
            max_binding.compaction_context("system".into(), Vec::new(), "s1".into());
        assert_eq!(max_compaction.context_window, 1_000_000);
        assert_eq!(max_compaction.target.context_window_max, 1_000_000);
    }

    #[test]
    fn omit_note_formats_with_and_without_location() {
        assert_eq!(
            omit_note("p/m", "image", "image", ""),
            "[omitted image: unsupported by 'p/m']"
        );
        assert_eq!(
            omit_note("p/m", "video", "video", "clip.mp4"),
            "[omitted video: unsupported by 'p/m' (clip.mp4)]"
        );
    }

    #[test]
    fn truncate_loc_handles_multibyte_utf8_without_panicking() {
        let long_cjk = format!("/home/用户/项目/{}.pdf", "中文测试路径".repeat(30));
        let out = truncate_loc(&long_cjk);
        assert!(out.starts_with('…'));
        assert!(out.ends_with(".pdf"));
        let long_data = format!("data:image/png;base64,{}", "中".repeat(80));
        let out2 = truncate_loc(&long_data);
        assert!(out2.ends_with('…'));
    }

    #[tokio::test]
    async fn ensure_session_model_syncs_and_clears_and_resolver_rejects_disabled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let catalog = Arc::new(
            ProviderCatalog::parse(
                r#"version = 1

[[providers]]
id = "p1"
name = "P1"
endpoint = "https://p1.invalid/v1"
endpoint_type = "responses"

[[providers]]
id = "p2"
name = "P2"
endpoint = "https://p2.invalid/v1"
endpoint_type = "responses"

[[models]]
id = "m1"
provider_id = "p1"
context_window = 128000
max_output = 4096

[[models]]
id = "m2"
provider_id = "p2"
context_window = 128000
max_output = 4096
"#,
                Path::new("<ensure-model-test>"),
            )
            .expect("catalog"),
        );

        let build_resolved = |keys: &[(&str, &str)], disabled: &[&str], agent_model: &str| {
            let mut global = crate::config::schema::GlobalSettings::default();
            for (p, k) in keys {
                global
                    .provider_credentials
                    .insert((*p).to_string(), (*k).to_string());
            }
            for m in disabled {
                global.disabled_models.insert((*m).to_string());
            }
            if let Some(agent) = global.agents.get_mut("default") {
                agent.model_ref = agent_model.to_string();
            }
            ResolvedConfig::new(
                global,
                crate::config::resolved::WorkspaceState::new(dir.path()),
                Arc::clone(&catalog),
            )
        };

        let db_path = dir.path().join("sessions.db");
        let sessions = SessionManager::new_for_test(
            Arc::new(crate::config::turn_guard::TurnGuard::new()),
            db_path.to_string_lossy().into_owned(),
        );
        let sid = sessions
            .open_session("/proj", "default", Some("p1/m1"))
            .await
            .expect("open session");

        // Disabled model cannot resolve directly.
        let disabled_m1 = build_resolved(&[("p1", "k1"), ("p2", "k2")], &["p1/m1"], "p2/m2");
        let mut registry = ProviderRegistry::new();
        let err = resolve_session_llm(&disabled_m1, &mut registry, &sessions, &sid)
            .err()
            .expect("disabled model must fail resolution");
        assert!(err.to_string().contains("disabled"), "{err}");

        // ensure_session_model switches away from disabled model to agent's runnable model.
        let synced = ensure_session_model(&disabled_m1, &sessions, &sid, "default").await;
        assert_eq!(synced.as_deref(), Some("p2/m2"));
        assert_eq!(sessions.session_model_id(&sid).as_deref(), Some("p2/m2"));

        // Deleting the last key clears session model_id to None.
        let no_keys = build_resolved(&[], &[], "");
        let cleared = ensure_session_model(&no_keys, &sessions, &sid, "default").await;
        assert_eq!(cleared, None);
        assert_eq!(sessions.session_model_id(&sid), None);

        // Adding a key back fills empty model_id with the runnable model.
        let restored = build_resolved(&[("p1", "k1")], &[], "p1/m1");
        let refilled = ensure_session_model(&restored, &sessions, &sid, "default").await;
        assert_eq!(refilled.as_deref(), Some("p1/m1"));
        assert_eq!(sessions.session_model_id(&sid).as_deref(), Some("p1/m1"));
    }
}
