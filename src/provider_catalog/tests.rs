//! Catalog contract tests: strict parsing, embedded seed, index integrity.

use std::path::Path;

use super::resolve::ProviderCatalog;
use super::store;

fn parse(text: &str) -> crate::types::Result<ProviderCatalog> {
    ProviderCatalog::parse(text, Path::new("test-catalog.toml"))
}

fn seeded() -> ProviderCatalog {
    parse(store::DEFAULT_CATALOG).expect("the embedded catalog must always be valid")
}

fn err(text: &str) -> String {
    parse(text).expect_err("must be refused").to_string()
}

#[test]
fn embedded_catalog_is_valid_and_complete() {
    let catalog = seeded();
    assert!(
        catalog.providers().len() >= 6,
        "the seeded catalog must cover every shipped provider"
    );
    assert!(!catalog.models().is_empty());
    for provider in catalog.providers() {
        assert!(
            !catalog.models_of(&provider.id).is_empty(),
            "provider '{}' has no models",
            provider.id
        );
    }
}

#[test]
fn references_are_provider_slash_model_and_lookup_splits_once() {
    let catalog = seeded();
    for model in catalog.models() {
        assert_eq!(
            model.reference,
            format!("{}/{}", model.provider_id, model.id)
        );
        assert_eq!(
            catalog.model(&model.reference).map(|m| m.id.as_str()),
            Some(model.id.as_str())
        );
    }
    // Model ids may contain '/', provider ids may not: only the first split counts.
    assert_eq!(
        ProviderCatalog::split_reference("commandcode/deepseek/deepseek-v4-flash"),
        Some(("commandcode", "deepseek/deepseek-v4-flash"))
    );
    assert_eq!(ProviderCatalog::split_reference("nolash"), None);
}

#[test]
fn request_url_comes_from_endpoint_type() {
    let catalog = seeded();
    let responses = catalog.model("deepseek/deepseek-flash").unwrap();
    assert_eq!(responses.request_url, "https://api.deepseek.com/responses");
    let chat = catalog.model("opencode-go/deepseek-v4.1-flash").unwrap();
    assert_eq!(
        chat.request_url,
        "https://opencode.ai/inference/go/v1/chat/completions"
    );
}

#[test]
fn commandcode_models_send_the_session_id_header() {
    let catalog = seeded();
    for model in catalog.models_of("commandcode") {
        assert!(
            model
                .headers
                .iter()
                .any(|(name, value)| name == "CommandCode-Session-Id"
                    && value == "{{session_id}}"),
            "{} is missing the CommandCode-Session-Id template",
            model.reference
        );
    }
}

#[test]
fn commandcode_endpoint_selection_matches_verified_capabilities() {
    let catalog = seeded();
    for reference in [
        "commandcode/gpt-5.6-sol",
        "commandcode/deepseek/deepseek-v4.1-flash",
    ] {
        let model = catalog.model(reference).unwrap();
        assert_eq!(model.endpoint_type, super::schema::EndpointKind::Responses);
        assert_eq!(
            model.request_url,
            "https://api.commandcode.ai/provider/v1/responses"
        );
        assert_eq!(
            model.usage_patch,
            super::schema::UsagePatch::MapMaxEffortToXhigh
        );
        assert_eq!(model.reasoning_off.as_deref(), Some("none"));
        assert!(model.supports(super::schema::Modality::Image));
    }
    assert_eq!(
        catalog
            .model("commandcode/deepseek/deepseek-v4.1-flash")
            .unwrap()
            .reasoning_replay,
        super::schema::ReasoningReplay::Text
    );
    for reference in [
        "commandcode/zai-org/GLM-5.3",
        "commandcode/z-ai/glm-5.3-flash",
        "commandcode/moonshotai/Kimi-K3",
    ] {
        let model = catalog.model(reference).unwrap();
        assert_eq!(
            model.endpoint_type,
            super::schema::EndpointKind::ChatCompletions
        );
        assert_eq!(
            model.request_url,
            "https://api.commandcode.ai/provider/v1/chat/completions"
        );
    }
}

#[test]
fn eval_endpoint_override_rewrites_the_provider_and_its_models() {
    let catalog = seeded()
        .with_provider_endpoint("deepseek", "http://127.0.0.1:9001/openai/v1")
        .expect("valid endpoint");

    assert_eq!(
        catalog.provider("deepseek").unwrap().endpoint,
        "http://127.0.0.1:9001/openai/v1"
    );
    let responses = catalog.model("deepseek/deepseek-flash").unwrap();
    assert_eq!(responses.endpoint, "http://127.0.0.1:9001/openai/v1");
    assert_eq!(
        responses.request_url,
        "http://127.0.0.1:9001/openai/v1/responses"
    );
    // Another provider keeps its own endpoint.
    assert_eq!(
        catalog
            .model("opencode-go/deepseek-v4.1-flash")
            .unwrap()
            .endpoint,
        "https://opencode.ai/inference/go/v1"
    );
}

#[test]
fn eval_chat_override_switches_url_and_narrows_modalities() {
    let catalog = seeded()
        .with_provider_endpoint_type(
            "deepseek",
            "http://127.0.0.1:9001/openai/v1",
            Some(super::schema::EndpointKind::ChatCompletions),
        )
        .expect("valid endpoint");

    let model = catalog.model("deepseek/deepseek-flash").unwrap();
    assert_eq!(
        model.request_url,
        "http://127.0.0.1:9001/openai/v1/chat/completions"
    );
    assert_eq!(model.endpoint_type, super::schema::EndpointKind::ChatCompletions);
    assert_eq!(model.modalities, vec![super::schema::Modality::Text]);
}

#[test]
fn unknown_field_is_refused() {
    let message = err(
        "version = 1\n\n[[providers]]\nid = \"p\"\nname = \"P\"\nendpoint = \"https://x.example/v1\"\nendpoint_type = \"responses\"\ntypo_field = 1\n",
    );
    assert!(message.contains("typo_field"), "{message}");
}

#[test]
fn codec_capability_mismatch_is_refused_not_trimmed() {
    let message = err(
        "version = 1\n\n[[providers]]\nid = \"p\"\nname = \"P\"\nendpoint = \"https://x.example/v1\"\nendpoint_type = \"chat_completions\"\n\n[[models]]\nid = \"m\"\nprovider_id = \"p\"\nmodalities = [\"text\", \"image\"]\n",
    );
    assert!(message.contains("not implemented"), "{message}");
}

#[test]
fn seed_never_uses_the_custom_prefix() {
    for provider in seeded().providers() {
        assert!(
            !store::is_custom_provider_id(&provider.id),
            "seed provider '{}' collides with the custom namespace",
            provider.id
        );
    }
}

const CUSTOM: &str = "version = 1\n\n[[providers]]\nid = \"custom-gw\"\nname = \"Gateway\"\nendpoint = \"https://gw.example/v1\"\nendpoint_type = \"chat_completions\"\n\n[[models]]\nid = \"m1\"\nprovider_id = \"custom-gw\"\ncontext_window = 128000\nmax_output = 8192\nreasoning = { tiers = { low = \"low\", medium = \"medium\", high = \"high\" } }\n";

struct Home {
    dir: tempfile::TempDir,
    db: std::path::PathBuf,
}

impl Home {
    fn new(custom: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("litecode.db");
        store::forget(&db);
        if let Some(text) = custom {
            std::fs::write(store::custom_catalog_path(&db), text).unwrap();
        }
        Self { dir, db }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        store::forget(&self.db);
    }
}

#[test]
fn no_custom_file_is_the_seed_instance() {
    let home = Home::new(None);
    // A full catalog left by older builds is not the custom file.
    std::fs::write(
        home.dir.path().join("provider-catalog.toml"),
        "version = 1\n",
    )
    .unwrap();
    let catalog = store::shared_for_db(&home.db).unwrap();
    assert!(std::sync::Arc::ptr_eq(&catalog, &store::embedded()));
    assert_eq!(store::custom_status(&home.db).error, None);
}

#[test]
fn custom_providers_append_to_the_seed_and_load_once() {
    let home = Home::new(Some(CUSTOM));
    let catalog = store::shared_for_db(&home.db).unwrap();
    assert!(catalog.provider("openai").is_some(), "the seed stays whole");
    let model = catalog.model("custom-gw/m1").expect("custom model");
    assert_eq!(model.request_url, "https://gw.example/v1/chat/completions");
    assert_eq!(model.label, "");
    assert_eq!(model.display_label(), "m1");
    assert_eq!(store::custom_status(&home.db).error, None);

    // Memory is the truth: a later file edit is not read back.
    std::fs::write(store::custom_catalog_path(&home.db), "version = 1\n").unwrap();
    let again = store::shared_for_db(&home.db).unwrap();
    assert!(std::sync::Arc::ptr_eq(&catalog, &again));
}

fn refused(custom: &str) -> String {
    let home = Home::new(Some(custom));
    let catalog = store::shared_for_db(&home.db).unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&catalog, &store::embedded()),
        "a refused file leaves the seed running"
    );
    store::custom_status(&home.db)
        .error
        .expect("the refusal is reported")
}

#[test]
fn a_bad_custom_file_is_refused_and_the_seed_keeps_running() {
    let message = refused("version = 1\n[[providers]\n");
    assert!(message.contains("not valid TOML"), "{message}");

    let message = refused(&CUSTOM.replace("https://gw", "http://gw"));
    assert!(message.contains("must use https"), "{message}");

    let message = refused(&CUSTOM.replace("custom-gw", "gw"));
    assert!(message.contains("must start with 'custom-'"), "{message}");
}

#[test]
fn custom_models_cannot_join_a_seed_provider() {
    let message = refused(
        "version = 1\n\n[[models]]\nid = \"extra\"\nprovider_id = \"openai\"\ncontext_window = 1000\nmax_output = 100\n",
    );
    assert!(message.contains("does not exist"), "{message}");
}

#[test]
fn a_pin_wins_over_the_store() {
    let home = Home::new(None);
    let fixture = parse(
        "version = 1\n\n[[providers]]\nid = \"extra\"\nname = \"Extra\"\nendpoint = \"https://extra.example/v1\"\nendpoint_type = \"responses\"\nauth = \"bearer\"\n\n[[models]]\nid = \"mine\"\nprovider_id = \"extra\"\nlabel = \"Mine\"\ncontext_window = 256000\nmax_output = 128000\nmodalities = [\"text\"]\n",
    )
    .unwrap();
    store::pin(&home.db, std::sync::Arc::new(fixture));
    let pinned = store::shared_for_db(&home.db).unwrap();
    assert!(pinned.provider("extra").is_some());
    assert!(pinned.provider("openai").is_none());
    store::forget(&home.db);
    assert!(
        store::shared_for_db(&home.db)
            .unwrap()
            .provider("openai")
            .is_some()
    );
}

#[test]
fn max_output_must_be_smaller_than_context_window() {
    for (window, output) in [(128000, 128000), (8192, 16384)] {
        let toml = format!(
            "version = 1\n\n[[providers]]\nid = \"custom-gw\"\nname = \"GW\"\nendpoint = \"https://gw.example/v1\"\n\n[[models]]\nid = \"m1\"\nprovider_id = \"custom-gw\"\ncontext_window = {window}\nmax_output = {output}\n"
        );
        let err = parse(&toml).unwrap_err().to_string();
        assert!(err.contains("max_output"), "{err}");
    }
}

#[test]
fn custom_reasoning_sets_protocol_summary_automatically() {
    let input = |endpoint_type| crate::provider_catalog::CustomProviderInput {
        id_suffix: "gw".into(),
        name: "GW".into(),
        endpoint: "https://gw.example/v1".into(),
        endpoint_type,
        api_key: "sk-x".into(),
        models: vec![crate::provider_catalog::CustomModelInput {
            id: "m1".into(),
            context_window: 128000,
            max_output: 8192,
            reasoning: Some(crate::provider_catalog::CustomReasoningInput {
                low: "low".into(),
                medium: "medium".into(),
                high: "high".into(),
            }),
        }],
    };
    let (_, resp_models) = input(super::EndpointKind::Responses).to_raw().unwrap();
    assert_eq!(
        resp_models[0].reasoning.as_ref().unwrap().summary.as_deref(),
        Some("auto")
    );
    let (_, msg_models) = input(super::EndpointKind::Messages).to_raw().unwrap();
    assert_eq!(
        msg_models[0].reasoning.as_ref().unwrap().summary.as_deref(),
        Some("summarized")
    );
    let (_, chat_models) = input(super::EndpointKind::ChatCompletions).to_raw().unwrap();
    assert_eq!(chat_models[0].reasoning.as_ref().unwrap().summary, None);
}
