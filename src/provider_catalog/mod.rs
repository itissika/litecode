//! Declarative provider catalog - the single source of truth for LLM providers
//! and models.
//!
//! `default_catalog.toml` states endpoints, protocols, auth modes, context
//! windows, modalities and reasoning mappings. Rust owns exactly two things:
//! the catalog contract (this module) and one codec per
//! [EndpointKind](schema::EndpointKind). Shipped providers are an edit to this
//! build's seed; users append their own through [store] (custom providers).

pub mod custom;
pub mod resolve;
pub mod schema;
pub mod store;

pub use custom::{
    CustomModelInput, CustomProviderInput, CustomProviderUpdate, CustomReasoningInput,
};
pub use resolve::{ProviderCatalog, ResolvedModel, ResolvedProvider, is_valid_provider_id};
pub use schema::{
    AuthKind, EndpointKind, Modality, ProviderQuirk, ReasoningKey, ReasoningReplay, ReasoningTiers,
    UsagePatch,
};
pub use store::{
    CATALOG_FILE_NAME, CATALOG_SCHEMA, CUSTOM_CATALOG_FILE_NAME, CUSTOM_PROVIDER_PREFIX,
    CustomCatalogStatus, DEFAULT_CATALOG, custom_status, embedded, forget, is_custom_provider_id,
    pin, shared_for_db,
};

#[cfg(test)]
mod tests;
