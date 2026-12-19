//! The provider catalog: the embedded seed plus the user's custom providers.
//!
//! The seed is compiled in and never changes. Custom providers are loaded once
//! per process from [CUSTOM_CATALOG_FILE_NAME] beside the global database; after
//! that, memory is the runtime truth and edits to the file are not read back.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use super::ProviderCatalog;
use super::schema::{RawCatalog, SUPPORTED_VERSION};
use crate::types::{LitecodeError, Result};

/// Embedded seed catalog.
pub const DEFAULT_CATALOG: &str = include_str!("default_catalog.toml");
/// Embedded editor schema (Taplo / JSON schema). Kept for the schema contract.
pub const CATALOG_SCHEMA: &str = include_str!("provider-catalog.schema.json");

pub const CATALOG_FILE_NAME: &str = "provider-catalog.toml";
/// Custom providers beside the global database. Older builds left a full
/// `provider-catalog.toml` there, so this file has its own name.
pub const CUSTOM_CATALOG_FILE_NAME: &str = "custom-providers.toml";
/// Every custom provider id carries this prefix; the seed never uses it.
pub const CUSTOM_PROVIDER_PREFIX: &str = "custom-";

/// The seed as raw data, parsed once.
fn seed_raw() -> &'static RawCatalog {
    static SEED: OnceLock<RawCatalog> = OnceLock::new();
    SEED.get_or_init(|| toml::from_str(DEFAULT_CATALOG).expect("embedded provider catalog is TOML"))
}

/// This build's seed catalog. One instance for the process.
///
/// `LITECODE_EVAL_PROVIDER_ENDPOINT` is an evaluation-only override: it points
/// one provider (default `deepseek`) at a recording proxy so a harness run can
/// be accounted and traced without changing the shipped catalog. It has no
/// effect unless set, and it is read once with the embedded catalog.
pub fn embedded() -> Arc<ProviderCatalog> {
    static CATALOG: OnceLock<Arc<ProviderCatalog>> = OnceLock::new();
    Arc::clone(CATALOG.get_or_init(|| {
        let catalog = ProviderCatalog::from_raw(seed_raw().clone(), Path::new(CATALOG_FILE_NAME))
            .expect("embedded provider catalog is valid");
        Arc::new(apply_eval_override(catalog))
    }))
}

fn apply_eval_override(catalog: ProviderCatalog) -> ProviderCatalog {
    let Some(endpoint) = std::env::var("LITECODE_EVAL_PROVIDER_ENDPOINT")
        .ok()
        .filter(|value| !value.trim().is_empty())
    else {
        return catalog;
    };
    let provider =
        std::env::var("LITECODE_EVAL_PROVIDER_ID").unwrap_or_else(|_| "deepseek".to_string());
    let endpoint_type = std::env::var("LITECODE_EVAL_ENDPOINT_TYPE")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            super::schema::EndpointKind::parse(&value).unwrap_or_else(|| {
                panic!(
                    "LITECODE_EVAL_ENDPOINT_TYPE must be responses, chat_completions or messages (got {value:?})"
                )
            })
        });
    catalog
        .with_provider_endpoint_type(&provider, &endpoint, endpoint_type)
        .unwrap_or_else(|error| panic!("LITECODE_EVAL_PROVIDER_ENDPOINT is invalid: {error}"))
}

pub fn is_custom_provider_id(id: &str) -> bool {
    id.len() > CUSTOM_PROVIDER_PREFIX.len() && id.starts_with(CUSTOM_PROVIDER_PREFIX)
}

/// Where the custom providers of `db_path` are stored.
pub fn custom_catalog_path(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(CUSTOM_CATALOG_FILE_NAME)
}

/// A catalog with no providers and no models.
pub fn empty_custom() -> RawCatalog {
    RawCatalog {
        version: SUPPORTED_VERSION,
        providers: Vec::new(),
        models: Vec::new(),
    }
}

fn require_https(what: &str, endpoint: &str) -> Result<()> {
    // A malformed URL is reported by the catalog validator with its own message.
    if let Ok(url) = url::Url::parse(endpoint.trim()) {
        if url.scheme() != "https" {
            return Err(LitecodeError::Config(format!(
                "{what}: endpoint '{}' must use https",
                endpoint.trim()
            )));
        }
    }
    Ok(())
}

/// Rules a custom catalog obeys on top of the seed contract: every provider id
/// carries [CUSTOM_PROVIDER_PREFIX], every endpoint is https, and models only
/// hang under custom providers (validated as a standalone catalog).
pub fn validate_custom(custom: &RawCatalog) -> Result<()> {
    for provider in &custom.providers {
        if !is_custom_provider_id(&provider.id) {
            return Err(LitecodeError::Config(format!(
                "custom provider id '{}' must start with '{CUSTOM_PROVIDER_PREFIX}'",
                provider.id
            )));
        }
        require_https(&format!("provider '{}'", provider.id), &provider.endpoint)?;
    }
    for model in &custom.models {
        if let Some(endpoint) = &model.endpoint {
            require_https(
                &format!("model '{}/{}'", model.provider_id, model.id),
                endpoint,
            )?;
        }
    }
    ProviderCatalog::from_raw(custom.clone(), Path::new(CUSTOM_CATALOG_FILE_NAME))?;
    Ok(())
}

/// Seed + `custom`, validated. No custom entries returns the seed instance itself.
pub fn compose(custom: &RawCatalog) -> Result<Arc<ProviderCatalog>> {
    if custom.providers.is_empty() && custom.models.is_empty() {
        return Ok(embedded());
    }
    validate_custom(custom)?;
    let mut merged = seed_raw().clone();
    merged.providers.extend(custom.providers.iter().cloned());
    merged.models.extend(custom.models.iter().cloned());
    let catalog = ProviderCatalog::from_raw(merged, Path::new(CATALOG_FILE_NAME))?;
    Ok(Arc::new(apply_eval_override(catalog)))
}

struct CustomState {
    custom: RawCatalog,
    catalog: Arc<ProviderCatalog>,
    /// Why the file read at startup was not adopted.
    load_error: Option<String>,
}

fn load_state(db_path: &Path) -> CustomState {
    let path = custom_catalog_path(db_path);
    let loaded = match std::fs::read_to_string(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(empty_custom()),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
        Ok(text) => toml::from_str::<RawCatalog>(&text)
            .map_err(|error| format!("{} is not valid TOML:\n{error}", path.display())),
    }
    .and_then(|custom| {
        compose(&custom)
            .map(|catalog| (custom, catalog))
            .map_err(|error| error.to_string())
    });
    match loaded {
        Ok((custom, catalog)) => CustomState {
            custom,
            catalog,
            load_error: None,
        },
        Err(error) => {
            tracing::warn!(%error, "custom providers ignored; running on the seed catalog");
            CustomState {
                custom: empty_custom(),
                catalog: embedded(),
                load_error: Some(error),
            }
        }
    }
}

type StateMap = Mutex<HashMap<PathBuf, CustomState>>;

fn states() -> &'static StateMap {
    static STATES: OnceLock<StateMap> = OnceLock::new();
    STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_state<R>(db_path: &Path, f: impl FnOnce(&mut CustomState) -> R) -> R {
    let mut guard = states().lock().unwrap_or_else(|error| error.into_inner());
    let state = guard
        .entry(db_path.to_path_buf())
        .or_insert_with(|| load_state(db_path));
    f(state)
}

type PinCache = Mutex<HashMap<PathBuf, Arc<ProviderCatalog>>>;

fn pins() -> &'static PinCache {
    static PINS: OnceLock<PinCache> = OnceLock::new();
    PINS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Catalog for `db_path`: the seed plus its custom providers.
///
/// A test that needs a different catalog calls [pin] first.
pub fn shared_for_db(db_path: &Path) -> Result<Arc<ProviderCatalog>> {
    {
        let guard = pins().lock().unwrap_or_else(|error| error.into_inner());
        if let Some(pinned) = guard.get(db_path) {
            return Ok(Arc::clone(pinned));
        }
    }
    Ok(with_state(db_path, |state| Arc::clone(&state.catalog)))
}

/// Custom provider file and whether its startup load was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomCatalogStatus {
    pub path: PathBuf,
    pub error: Option<String>,
}

pub fn custom_status(db_path: &Path) -> CustomCatalogStatus {
    CustomCatalogStatus {
        path: custom_catalog_path(db_path),
        error: with_state(db_path, |state| state.load_error.clone()),
    }
}

/// The custom providers currently in memory.
pub fn custom_catalog(db_path: &Path) -> RawCatalog {
    with_state(db_path, |state| state.custom.clone())
}

const CUSTOM_FILE_HEADER: &str = "\
# Custom providers added in LiteCode Settings.
# LiteCode rewrites this file on every change and reads it only at startup.
# API keys live in Settings, never here.

";

fn write_replacing(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Rewrite the custom file from `custom`; returns the previous bytes for
/// [restore_custom_file]. A file refused at startup is first kept as `.bak`.
pub fn persist_custom(db_path: &Path, custom: &RawCatalog) -> Result<Option<Vec<u8>>> {
    let path = custom_catalog_path(db_path);
    let previous = match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if previous.is_some() && with_state(db_path, |state| state.load_error.is_some()) {
        std::fs::copy(&path, path.with_extension("toml.bak"))?;
    }
    let body = toml::to_string(custom).map_err(|error| {
        LitecodeError::Config(format!("cannot serialize custom providers: {error}"))
    })?;
    write_replacing(&path, format!("{CUSTOM_FILE_HEADER}{body}").as_bytes())?;
    Ok(previous)
}

/// Put back what [persist_custom] replaced.
pub fn restore_custom_file(db_path: &Path, previous: Option<Vec<u8>>) -> Result<()> {
    let path = custom_catalog_path(db_path);
    match previous {
        Some(bytes) => write_replacing(&path, &bytes),
        None => match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        },
    }
}

/// Make `custom` (already composed into `catalog`) the runtime truth.
pub fn adopt_custom(db_path: &Path, custom: RawCatalog, catalog: Arc<ProviderCatalog>) {
    with_state(db_path, |state| {
        state.custom = custom;
        state.catalog = catalog;
        state.load_error = None;
    });
}

/// Use `catalog` for later [shared_for_db] calls on `db_path`.
///
/// Tests plant a fixture this way. The running app does not call it.
pub fn pin(db_path: &Path, catalog: Arc<ProviderCatalog>) {
    pins()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(db_path.to_path_buf(), catalog);
}

/// Drop a pin and the in-memory custom providers, so the next [shared_for_db]
/// reloads `db_path` from disk.
pub fn forget(db_path: &Path) {
    pins()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(db_path);
    states()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(db_path);
}
