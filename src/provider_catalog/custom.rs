//! Settings form input for one custom provider.
//!
//! The form asks for the minimum a mainstream gateway needs: base URL,
//! protocol, key, and per model its input window, output cap and optional
//! reasoning mapping. Everything else lands on the catalog defaults.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::schema::{
    AuthKind, EndpointKind, Modality, RawModel, RawProvider, RawReasoning, ReasoningKey,
    ReasoningReplay, ReasoningTiers, UsagePatch,
};
use super::store::CUSTOM_PROVIDER_PREFIX;
use crate::types::{LitecodeError, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomProviderInput {
    /// Appended to [CUSTOM_PROVIDER_PREFIX] to form the provider id.
    pub id_suffix: String,
    pub name: String,
    pub endpoint: String,
    pub endpoint_type: EndpointKind,
    pub api_key: String,
    pub models: Vec<CustomModelInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomProviderUpdate {
    pub name: String,
    pub endpoint: String,
    pub endpoint_type: EndpointKind,
    /// Blank or absent keeps the stored API key.
    #[serde(default)]
    pub api_key: Option<String>,
    pub models: Vec<CustomModelInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomModelInput {
    pub id: String,
    pub context_window: usize,
    pub max_output: u32,
    /// Vendor literals for the three thinking tiers; absent sends no control.
    #[serde(default)]
    pub reasoning: Option<CustomReasoningInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CustomReasoningInput {
    pub low: String,
    pub medium: String,
    pub high: String,
}

impl CustomProviderInput {
    pub fn provider_id(&self) -> String {
        format!("{CUSTOM_PROVIDER_PREFIX}{}", self.id_suffix.trim())
    }

    /// Catalog entries for this input; field rules run in the catalog validator.
    pub fn to_raw(&self) -> Result<(RawProvider, Vec<RawModel>)> {
        build_raw(
            self.provider_id(),
            &self.name,
            &self.endpoint,
            self.endpoint_type,
            &self.models,
        )
    }
}

impl CustomProviderUpdate {
    /// Catalog entries for editing an existing custom provider.
    pub fn to_raw(&self, provider_id: &str) -> Result<(RawProvider, Vec<RawModel>)> {
        build_raw(
            provider_id.to_string(),
            &self.name,
            &self.endpoint,
            self.endpoint_type,
            &self.models,
        )
    }
}

fn default_reasoning_summary(endpoint_type: EndpointKind) -> Option<String> {
    match endpoint_type {
        EndpointKind::Responses => Some("auto".to_string()),
        EndpointKind::Messages => Some("summarized".to_string()),
        EndpointKind::ChatCompletions => None,
    }
}

fn build_raw(
    provider_id: String,
    name: &str,
    endpoint: &str,
    endpoint_type: EndpointKind,
    models: &[CustomModelInput],
) -> Result<(RawProvider, Vec<RawModel>)> {
    if models.is_empty() {
        return Err(LitecodeError::Config(
            "a custom provider needs at least one model".into(),
        ));
    }
    let provider = RawProvider {
        id: provider_id.clone(),
        name: name.trim().to_string(),
        visible: true,
        endpoint: endpoint.trim().to_string(),
        endpoint_type,
        auth: AuthKind::Bearer,
        tiers: None,
        quirks: Vec::new(),
        headers: BTreeMap::new(),
    };
    let summary = default_reasoning_summary(endpoint_type);
    let models = models
        .iter()
        .map(|model| RawModel {
            id: model.id.trim().to_string(),
            provider_id: provider_id.clone(),
            label: None,
            endpoint: None,
            endpoint_type: None,
            quirks: None,
            context_window: model.context_window,
            context_window_max: None,
            max_output: model.max_output,
            modalities: vec![Modality::Text],
            tool_call: true,
            json_output: false,
            stream_usage: true,
            usage_patch: UsagePatch::None,
            reasoning: model.reasoning.as_ref().map(|tiers| RawReasoning {
                tiers: Some(ReasoningTiers {
                    off: None,
                    low: tiers.low.trim().to_string(),
                    medium: tiers.medium.trim().to_string(),
                    high: tiers.high.trim().to_string(),
                }),
                summary: summary.clone(),
                key: ReasoningKey::default(),
                replay: ReasoningReplay::default(),
            }),
            extra_body: Default::default(),
        })
        .collect();
    Ok((provider, models))
}
