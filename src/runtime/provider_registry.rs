//! Per-model codec cache.
//!
//! Codecs are built from a resolved catalog model and never hold credentials, so
//! a key change does not invalidate the cache and a cache key can never leak a
//! secret. A codec also holds no connection pool: every request goes through the
//! process-wide [`crate::llm::http_runtime`], which keys its clients on routing
//! identity.

use std::collections::HashMap;
use std::sync::Arc;

use crate::llm::{LlmProvider, provider_from_model};
use crate::provider_catalog::ResolvedModel;
use crate::types::{LitecodeError, Result};

pub struct ProviderRegistry {
    /// Keyed by reference; the model is kept because a custom provider can be
    /// deleted and re-added under the same reference with other facts.
    cache: HashMap<String, (Arc<ResolvedModel>, Arc<dyn LlmProvider>)>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
        }
    }

    pub fn get(&mut self, model: &Arc<ResolvedModel>) -> Result<Arc<dyn LlmProvider>> {
        if let Some((cached, codec)) = self.cache.get(&model.reference) {
            if Arc::ptr_eq(cached, model) || **cached == **model {
                return Ok(Arc::clone(codec));
            }
        }
        let codec: Arc<dyn LlmProvider> = Arc::from(provider_from_model(Arc::clone(model))?);
        self.cache.insert(
            model.reference.clone(),
            (Arc::clone(model), Arc::clone(&codec)),
        );
        Ok(codec)
    }
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Credential for one catalog provider, read from the resolved settings.
pub fn provider_api_key(
    resolved: &crate::config::resolved::ResolvedConfig,
    provider_id: &str,
) -> Result<String> {
    resolved
        .provider_api_key(provider_id)
        .map(str::to_string)
        .ok_or_else(|| {
            LitecodeError::Config(format!(
                "provider '{provider_id}' has no API key yet: add one in Settings → Providers"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_catalog::ProviderCatalog;

    fn model(endpoint: &str) -> Arc<ResolvedModel> {
        let text = format!(
            "version = 1\n[[providers]]\nid = \"custom-a\"\nname = \"A\"\nendpoint = \"{endpoint}\"\n\n[[models]]\nid = \"m\"\nprovider_id = \"custom-a\"\n"
        );
        let catalog = ProviderCatalog::parse(&text, std::path::Path::new("t.toml")).unwrap();
        Arc::clone(catalog.model("custom-a/m").unwrap())
    }

    fn same(a: &Arc<dyn LlmProvider>, b: &Arc<dyn LlmProvider>) -> bool {
        std::ptr::eq(Arc::as_ptr(a) as *const (), Arc::as_ptr(b) as *const ())
    }

    #[test]
    fn a_reference_with_new_facts_gets_a_new_codec() {
        let mut registry = ProviderRegistry::new();
        let first = registry.get(&model("https://a.example/v1")).unwrap();
        let equal = registry.get(&model("https://a.example/v1")).unwrap();
        assert!(same(&first, &equal), "equal facts reuse the codec");
        let moved = registry.get(&model("https://b.example/v1")).unwrap();
        assert!(!same(&first, &moved), "changed facts rebuild the codec");
    }
}
