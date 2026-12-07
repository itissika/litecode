//! Shared settings writer for REST and CLI (`litecode config set`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::binding_scope::scope_of;
use super::gate::{CommitAck, DocId};
use super::global_db::{self, store, tools};
use super::log_filter;
use super::manager::ConfigManager;
use super::schema::{
    AgentProfile, CustomSuiteDefinition, CustomToolDefinition, GlobalSettings, LogSettings,
    McpServerDefinition, McpTransport, WebSearchSettings,
};
use super::path::canon_abs_lossy;
use super::turn_guard::{TurnGuard, TurnGuardRegistry};
use super::workspace;
use crate::optional::EngineManager;
use crate::provider_catalog::schema::RawCatalog;
use crate::provider_catalog::{
    CustomProviderInput, CustomProviderUpdate, CustomReasoningInput, ProviderCatalog,
};
use crate::tool::agent_bindings::normalize_agent_profile;
use crate::types::{LitecodeError, Result};

/// One toast-ready string covering provider key → model → required agent bindings.
fn setup_guidance(settings: &GlobalSettings, catalog: &ProviderCatalog) -> Option<String> {
    let mut steps = Vec::new();
    let keyed = |provider_id: &str| {
        settings
            .provider_credentials
            .get(provider_id)
            .is_some_and(|key| !key.trim().is_empty())
    };
    if !catalog.providers().iter().any(|p| keyed(&p.id)) {
        steps.push("add a Provider API key in Settings → Providers".to_string());
    }
    let default_ready = settings.agents.get("default").is_some_and(|profile| {
        !profile.model_ref.trim().is_empty()
            && catalog
                .model(&profile.model_ref)
                .is_some_and(|model| keyed(&model.provider_id))
    });
    if !default_ready {
        steps
            .push("assign a model to the default (primary) agent in Settings and Save".to_string());
    }
    if steps.is_empty() {
        None
    } else {
        Some(format!(
            "AI setup incomplete — {}. Agent runs will fail until this is fixed.",
            steps.join("; then ")
        ))
    }
}

/// Sanitized settings view (no secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsSummary {
    pub revision: u64,
    /// Catalog providers that have a credential.
    pub configured_provider_count: usize,
    /// Catalog models that are selectable right now (provider has a credential).
    pub active_model_count: usize,
    pub agent_count: usize,
    pub log_level: Option<String>,
    /// Most settings apply on the next agent turn without restarting serve.
    pub effective_next_turn: bool,
    /// True when the server process must be restarted for a setting to take effect.
    pub restart_required: bool,
    /// When set, AI setup is incomplete — FE toasts this guidance (no hard gate).
    pub setup_guidance: Option<String>,
}

/// One catalog model as the UI sees it.
///
/// The same DTO feeds the nested provider lists and `active_models`: one
/// projection function, one shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogModelView {
    /// Stable reference `{provider_id}/{model_id}`.
    #[serde(rename = "ref")]
    pub reference: String,
    pub id: String,
    pub label: String,
    pub provider_id: String,
    pub provider_name: String,
    pub context_window: usize,
    pub context_window_max: usize,
    pub max_output: u32,
    pub modalities: Vec<String>,
    /// `false` models are marked as unusable for agents in the picker.
    pub tool_call: bool,
    pub json_output: bool,
    /// `false` keeps the model out of every picker; the catalog still lists it.
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<CustomReasoningInput>,
}

impl CatalogModelView {
    pub fn from_model(model: &crate::provider_catalog::ResolvedModel, enabled: bool) -> Self {
        Self {
            reference: model.reference.clone(),
            id: model.id.clone(),
            label: model.display_label().to_string(),
            provider_id: model.provider_id.clone(),
            provider_name: model.provider_name.clone(),
            context_window: model.context_window,
            context_window_max: model.context_window_max,
            max_output: model.max_output,
            modalities: model
                .modalities
                .iter()
                .map(|modality| modality.as_str().to_string())
                .collect(),
            tool_call: model.tool_call,
            json_output: model.json_output,
            enabled,
            reasoning: model.reasoning.as_ref().map(|tiers| CustomReasoningInput {
                low: tiers.low.clone(),
                medium: tiers.medium.clone(),
                high: tiers.high.clone(),
            }),
        }
    }
}

/// One catalog provider with its credential state and models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmProviderView {
    pub id: String,
    pub name: String,
    /// `seed` ships with this build; `custom` was added by the user.
    pub source: String,
    pub visible: bool,
    pub configured: bool,
    pub masked_api_key: Option<String>,
    pub endpoint: String,
    pub endpoint_type: String,
    pub models: Vec<CatalogModelView>,
}

/// Read-only LLM projection for the Settings provider page and every model
/// picker. Provider/model facts are catalog data; only `configured` and
/// `masked_api_key` come from the database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmSettingsView {
    pub catalog_path: String,
    pub revision: u64,
    pub providers: Vec<LlmProviderView>,
    pub active_models: Vec<CatalogModelView>,
    pub custom_catalog: CustomCatalogView,
}

/// Where custom providers are stored, and why the startup load was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomCatalogView {
    pub path: String,
    pub error: Option<String>,
}

impl From<crate::provider_catalog::CustomCatalogStatus> for CustomCatalogView {
    fn from(status: crate::provider_catalog::CustomCatalogStatus) -> Self {
        Self {
            path: status.path.display().to_string(),
            error: status.error,
        }
    }
}

impl LlmSettingsView {
    pub fn project(
        catalog: &ProviderCatalog,
        credentials: &HashMap<String, String>,
        disabled: &HashSet<String>,
        revision: u64,
        custom_catalog: CustomCatalogView,
    ) -> Self {
        let key_for = |provider_id: &str| {
            credentials
                .get(provider_id)
                .map(String::as_str)
                .filter(|key| !key.trim().is_empty())
        };
        // Enablement is the exception: a ref that is not named is on.
        let enabled_for = |reference: &str| !disabled.contains(reference);
        let providers: Vec<LlmProviderView> = catalog
            .providers()
            .iter()
            .map(|provider| {
                let key = key_for(&provider.id);
                LlmProviderView {
                    id: provider.id.clone(),
                    name: provider.name.clone(),
                    source: if crate::provider_catalog::is_custom_provider_id(&provider.id) {
                        "custom"
                    } else {
                        "seed"
                    }
                    .to_string(),
                    visible: provider.visible,
                    configured: key.is_some(),
                    masked_api_key: SettingsWriter::mask_api_key(key),
                    endpoint: provider.endpoint.clone(),
                    endpoint_type: provider.endpoint_type.as_str().to_string(),
                    models: catalog
                        .models_of(&provider.id)
                        .iter()
                        .map(|model| {
                            CatalogModelView::from_model(model, enabled_for(&model.reference))
                        })
                        .collect(),
                }
            })
            .collect();
        let active_models = catalog
            .models()
            .iter()
            .filter(|model| key_for(&model.provider_id).is_some())
            .filter(|model| enabled_for(&model.reference))
            .map(|model| CatalogModelView::from_model(model, true))
            .collect();
        Self {
            catalog_path: catalog.path().display().to_string(),
            revision,
            providers,
            active_models,
            custom_catalog,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchView {
    /// Masked Exa API key (same shape as provider keys).
    #[serde(default)]
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsChangedEvent {
    /// Process-wide commit sequence: strictly monotonic across both domains, and
    /// the same number `CommitAck.generation` returns for the same commit.
    pub revision: u64,
    /// Global write domain cursor (`global_db`).
    pub global_revision: u64,
    /// Workspace write domain cursor; `None` for a global commit.
    #[serde(default)]
    pub workspace_revision: Option<u64>,
    /// Normalized root of the committed workspace; `None` for a global commit.
    #[serde(default)]
    pub workspace_root: Option<PathBuf>,
    pub docs: Vec<DocId>,
    pub summary: SettingsSummary,
}

impl SettingsChangedEvent {
    pub fn is_workspace(&self) -> bool {
        self.workspace_root.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsWriteError {
    TurnInProgress,
}

impl std::fmt::Display for SettingsWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TurnInProgress => write!(f, "turn_in_progress"),
        }
    }
}

impl std::error::Error for SettingsWriteError {}

pub struct SettingsWriter {
    db_path: PathBuf,
    /// One guard per workspace root: A's turn gates A's workspace writes only.
    turn_guards: Arc<TurnGuardRegistry>,
    /// Global write domain (`global_db`): never gated by any workspace turn.
    global_revision: Arc<AtomicU64>,
    /// One sequence for every commit of either domain: the number clients dedupe on.
    event_revision: Arc<AtomicU64>,
    /// Workspace write domain (`<ws>/.litecode/*.json`): one cursor per workspace.
    ws_revisions: Mutex<HashMap<PathBuf, Arc<AtomicU64>>>,
    broadcast: broadcast::Sender<SettingsChangedEvent>,
    engine_manager: Option<Arc<EngineManager>>,
    /// One live runtime per workspace root; each entry is weak so a dropped
    /// workspace graph is not kept alive by the writer.
    runtimes: Mutex<HashMap<PathBuf, Weak<RwLock<crate::runtime::RuntimeHandle>>>>,
}

impl SettingsWriter {
    pub fn new(turn_guard: Arc<TurnGuard>) -> Self {
        Self::with_path(global_db::default_db_path(), turn_guard)
    }

    /// CLI single-process form: one guard gates every workspace write here.
    pub fn with_path(db_path: impl Into<PathBuf>, turn_guard: Arc<TurnGuard>) -> Self {
        Self::with_registry(db_path, Arc::new(TurnGuardRegistry::single(turn_guard)))
    }

    /// Serve form: workspace-scoped guards, one per root.
    pub fn new_with_registry(turn_guards: Arc<TurnGuardRegistry>) -> Self {
        Self::with_registry(global_db::default_db_path(), turn_guards)
    }

    pub fn with_registry(
        db_path: impl Into<PathBuf>,
        turn_guards: Arc<TurnGuardRegistry>,
    ) -> Self {
        let (broadcast, _) = broadcast::channel(32);
        Self {
            db_path: db_path.into(),
            turn_guards,
            global_revision: Arc::new(AtomicU64::new(0)),
            event_revision: Arc::new(AtomicU64::new(0)),
            ws_revisions: Mutex::new(HashMap::new()),
            broadcast,
            engine_manager: None,
            runtimes: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_engine_manager(&mut self, engine_manager: Arc<EngineManager>) {
        self.engine_manager = Some(engine_manager);
    }

    /// Register one workspace's live runtime. Second and later workspaces do not
    /// overwrite the first; dead entries are pruned on every write.
    pub fn register_runtime(
        &self,
        workspace_root: &Path,
        runtime: Weak<RwLock<crate::runtime::RuntimeHandle>>,
    ) {
        let key = canon_abs_lossy(workspace_root);
        let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        runtimes.retain(|_, weak| weak.strong_count() > 0);
        runtimes.insert(key, runtime);
    }

    pub fn unregister_runtime(&self, workspace_root: &Path) {
        let key = canon_abs_lossy(workspace_root);
        self.runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }

    pub fn runtime_for(
        &self,
        workspace_root: &Path,
    ) -> Option<Arc<RwLock<crate::runtime::RuntimeHandle>>> {
        let key = canon_abs_lossy(workspace_root);
        let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        match runtimes.get(&key).and_then(Weak::upgrade) {
            Some(runtime) => Some(runtime),
            None => {
                runtimes.remove(&key);
                None
            }
        }
    }

    /// Every runtime still alive in this process (dead weak entries pruned).
    fn live_runtimes(&self) -> Vec<Arc<RwLock<crate::runtime::RuntimeHandle>>> {
        let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        let mut live = Vec::with_capacity(runtimes.len());
        runtimes.retain(|_, weak| match weak.upgrade() {
            Some(runtime) => {
                live.push(runtime);
                true
            }
            None => false,
        });
        live
    }

    /// Global commit fan-out: one global write lands on **every** mounted
    /// workspace, because a global doc is not owned by any single root.
    /// Workspace docs are ignored here (their own runtime answers them).
    pub fn reload_all_global(&self, docs: &[DocId]) {
        let plan = DocId::apply_plan(docs);
        let log_dirty = docs.contains(&DocId::Log);
        if !plan.reload_global && !log_dirty {
            return;
        }
        let engine_manager = self.engine_manager.as_ref().map(Arc::clone);
        for runtime in self.live_runtimes() {
            let mut runtime = runtime.write().unwrap_or_else(|e| e.into_inner());
            if let Err(error) = runtime.apply_global(docs) {
                tracing::warn!(%error, "global settings write: runtime apply failed");
            }
            if let Some(engine_manager) = &engine_manager {
                engine_manager.reconcile(&runtime.resolved);
            }
        }
    }

    pub fn global_revision_handle(&self) -> Arc<AtomicU64> {
        self.global_revision.clone()
    }

    /// Revision cursor returned alongside workspace settings updates.
    pub fn revision_handle(&self) -> Arc<AtomicU64> {
        self.global_revision.clone()
    }

    pub fn current_revision(&self) -> u64 {
        self.global_revision.load(Ordering::Acquire)
    }

    pub fn workspace_revision_handle(&self, workspace_root: &Path) -> Arc<AtomicU64> {
        self.ws_revision(workspace_root)
    }

    pub fn current_workspace_revision(&self, workspace_root: &Path) -> u64 {
        self.ws_revision(workspace_root).load(Ordering::Acquire)
    }

    /// Strictly monotonic commit sequence shared by both write domains.
    fn next_event_revision(&self) -> u64 {
        self.event_revision.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn ws_revision(&self, workspace_root: &Path) -> Arc<AtomicU64> {
        let key = canon_abs_lossy(workspace_root);
        let mut revisions = self.ws_revisions.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            revisions
                .entry(key)
                .or_insert_with(|| Arc::new(AtomicU64::new(0))),
        )
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SettingsChangedEvent> {
        self.broadcast.subscribe()
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Seed + custom provider catalog for this database.
    pub fn catalog(&self) -> Result<Arc<ProviderCatalog>> {
        crate::provider_catalog::shared_for_db(&self.db_path)
    }

    pub fn turn_guards(&self) -> &Arc<TurnGuardRegistry> {
        &self.turn_guards
    }

    /// The guard this workspace's turns must begin / end on.
    pub fn turn_guard_for(&self, workspace_root: &Path) -> Arc<TurnGuard> {
        self.turn_guards.for_workspace(workspace_root)
    }

    /// The workspace domain is gated by that workspace's own turn only.
    fn ensure_workspace_writable(
        &self,
        workspace_root: &Path,
    ) -> std::result::Result<(), SettingsWriteError> {
        if self.turn_guards.is_turn_in_progress(workspace_root) {
            return Err(SettingsWriteError::TurnInProgress);
        }
        Ok(())
    }

    fn load(&self) -> Result<GlobalSettings> {
        global_db::load_global_from_path(&self.db_path)
    }

    pub fn load_settings(&self) -> Result<GlobalSettings> {
        let mut settings = self.load()?;
        let defs = settings.custom_tools.clone();
        for profile in settings.agents.values_mut() {
            let notes =
                super::suite_bindings::collapse_custom_suite_bindings(&mut profile.tools, &defs);
            for note in notes {
                tracing::warn!("{note}");
            }
        }
        Ok(settings)
    }

    fn lock_static(slot: &'static OnceLock<Mutex<()>>) -> std::sync::MutexGuard<'static, ()> {
        slot.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Global domain lock. Always taken before [`Self::ws_lock`] (`global -> ws`).
    fn global_lock() -> std::sync::MutexGuard<'static, ()> {
        static GLOBAL_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        Self::lock_static(&GLOBAL_LOCK)
    }

    /// Workspace domain lock: serializes `.litecode` file commits across workspaces.
    fn ws_lock() -> std::sync::MutexGuard<'static, ()> {
        static WS_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        Self::lock_static(&WS_LOCK)
    }

    fn commit_partial<F>(&self, docs: &[DocId], mutate: F) -> Result<CommitAck>
    where
        F: FnOnce(&mut GlobalSettings) -> Result<bool>,
    {
        let _guard = Self::global_lock();
        let catalog = self.catalog()?;
        self.commit_partial_locked(docs, &catalog, mutate, || {})
    }

    /// Global commit against `catalog`, with the global lock already held.
    /// `publish` runs after the database write and before the broadcast.
    fn commit_partial_locked<F, P>(
        &self,
        docs: &[DocId],
        catalog: &Arc<ProviderCatalog>,
        mutate: F,
        publish: P,
    ) -> Result<CommitAck>
    where
        F: FnOnce(&mut GlobalSettings) -> Result<bool>,
        P: FnOnce(),
    {
        let mut settings = self.load()?;
        let restart_required = mutate(&mut settings)?;
        // Sync agent model refs with runnable models inside the same commit.
        let mut docs = docs.to_vec();
        let repaired = crate::config::bridge::repair_agent_models(&mut settings, catalog);
        if !repaired.is_empty() {
            tracing::info!(
                agents = ?repaired,
                "auto-assigned a runnable model to agents whose model_ref could not run"
            );
            if !docs.contains(&DocId::Agents) {
                docs.push(DocId::Agents);
            }
        }
        ConfigManager::validate(&settings)?;
        let conn = global_db::open(&self.db_path)?;
        store::replace_all(&conn, &settings)?;
        publish();
        let generation = self.global_revision.fetch_add(1, Ordering::AcqRel) + 1;
        let revision = self.next_event_revision();
        let summary = Self::summary_from(&settings, catalog, generation, restart_required);
        let _ = self.broadcast.send(SettingsChangedEvent {
            revision,
            global_revision: generation,
            workspace_revision: None,
            workspace_root: None,
            docs: docs.clone(),
            summary,
        });
        Ok(CommitAck {
            generation: revision,
            docs,
            restart_required,
        })
    }

    /// Workspace-file commit: write the file, then advance this workspace's cursor.
    ///
    /// Gated by this workspace's turn only; the global cursor is untouched.
    fn commit_workspace_file<F>(
        &self,
        doc: DocId,
        workspace_root: &Path,
        write: F,
    ) -> Result<CommitAck>
    where
        F: FnOnce() -> Result<()>,
    {
        let _guard = Self::ws_lock();
        self.ensure_workspace_writable(workspace_root)
            .map_err(|e| LitecodeError::Config(e.to_string()))?;
        write()?;
        let workspace_generation =
            self.ws_revision(workspace_root).fetch_add(1, Ordering::AcqRel) + 1;
        let revision = self.next_event_revision();
        let settings = self.load()?;
        let docs = vec![doc];
        let catalog = self.catalog()?;
        let global_revision = self.current_revision();
        let summary = Self::summary_from(&settings, &catalog, global_revision, false);
        let _ = self.broadcast.send(SettingsChangedEvent {
            revision,
            global_revision,
            workspace_revision: Some(workspace_generation),
            workspace_root: Some(canon_abs_lossy(workspace_root)),
            docs: docs.clone(),
            summary,
        });
        Ok(CommitAck {
            generation: revision,
            docs,
            restart_required: false,
        })
    }

    /// Workspace file + DB under one commit, in fixed lock order (`global -> ws`).
    ///
    /// The DB side is skipped when `mutate` leaves the settings unchanged, so a
    /// private workspace edit never wakes another workspace's global reload.
    /// Snapshots `file_path` before `write`; if validate / DB fails after a
    /// successful write, restores the snapshot best-effort and returns the
    /// error. Each domain advances its own cursor only after its side succeeded.
    fn commit_mixed<W, G>(
        &self,
        docs: &[DocId],
        workspace_root: &Path,
        file_path: &Path,
        write: W,
        mutate: G,
    ) -> Result<CommitAck>
    where
        W: FnOnce() -> Result<()>,
        G: FnOnce(&mut GlobalSettings) -> Result<bool>,
    {
        let _global_guard = Self::global_lock();
        let _ws_guard = Self::ws_lock();
        self.ensure_workspace_writable(workspace_root)
            .map_err(|e| LitecodeError::Config(e.to_string()))?;
        let previous = snapshot_workspace_file(file_path)?;
        write()?;
        let after_write = (|| -> Result<(GlobalSettings, bool, bool)> {
            let base = self.load()?;
            let mut settings = base.clone();
            let restart_required = mutate(&mut settings)?;
            let global_changed = settings != base;
            if global_changed {
                ConfigManager::validate(&settings)?;
                let conn = global_db::open(&self.db_path)?;
                store::replace_all(&conn, &settings)?;
            }
            Ok((settings, restart_required, global_changed))
        })();
        let (settings, restart_required, global_changed) = match after_write {
            Ok(ok) => ok,
            Err(e) => {
                if let Err(restore_err) = restore_workspace_file(file_path, previous.as_deref()) {
                    tracing::error!(
                        error = %restore_err,
                        path = %file_path.display(),
                        "commit_mixed: failed to restore workspace file after DB-side error"
                    );
                }
                return Err(e);
            }
        };
        let workspace_generation =
            self.ws_revision(workspace_root).fetch_add(1, Ordering::AcqRel) + 1;
        let global_revision = if global_changed {
            self.global_revision.fetch_add(1, Ordering::AcqRel) + 1
        } else {
            self.current_revision()
        };
        let revision = self.next_event_revision();
        let mut docs = docs.to_vec();
        if !global_changed {
            docs.retain(|doc| !doc.reloads_global());
        }
        let catalog = self.catalog()?;
        let summary =
            Self::summary_from(&settings, &catalog, global_revision, restart_required);
        let _ = self.broadcast.send(SettingsChangedEvent {
            revision,
            global_revision,
            workspace_revision: Some(workspace_generation),
            workspace_root: Some(canon_abs_lossy(workspace_root)),
            docs: docs.clone(),
            summary,
        });
        Ok(CommitAck {
            generation: revision,
            docs,
            restart_required,
        })
    }

    pub fn summary(&self) -> Result<SettingsSummary> {
        let settings = self.load()?;
        let catalog = self.catalog()?;
        Ok(Self::summary_from(
            &settings,
            &catalog,
            self.current_revision(),
            false,
        ))
    }

    pub fn summary_from(
        settings: &GlobalSettings,
        catalog: &ProviderCatalog,
        revision: u64,
        restart_required: bool,
    ) -> SettingsSummary {
        let keyed = |provider_id: &str| {
            settings
                .provider_credentials
                .get(provider_id)
                .is_some_and(|key| !key.trim().is_empty())
        };
        let configured_provider_count = catalog
            .providers()
            .iter()
            .filter(|provider| keyed(&provider.id))
            .count();
        let active_model_count = catalog
            .models()
            .iter()
            .filter(|model| keyed(&model.provider_id))
            .filter(|model| !settings.disabled_models.contains(&model.reference))
            .count();
        SettingsSummary {
            revision,
            configured_provider_count,
            active_model_count,
            agent_count: settings.agents.len(),
            log_level: settings.log.level.clone(),
            effective_next_turn: !restart_required,
            restart_required,
            setup_guidance: setup_guidance(settings, catalog),
        }
    }

    pub fn mask_api_key(key: Option<&str>) -> Option<String> {
        key.filter(|k| !k.is_empty()).map(|k| {
            if k.len() <= 8 {
                "*".repeat(k.len())
            } else {
                format!("{}***{}", &k[..3], &k[k.len().saturating_sub(4)..])
            }
        })
    }

    /// The single LLM projection: catalog facts + credential state.
    pub fn llm_view(&self) -> Result<LlmSettingsView> {
        let settings = self.load()?;
        let catalog = self.catalog()?;
        Ok(LlmSettingsView::project(
            &catalog,
            &settings.provider_credentials,
            &settings.disabled_models,
            self.current_revision(),
            crate::provider_catalog::custom_status(&self.db_path).into(),
        ))
    }

    /// Store or replace the API key of a catalog provider.
    pub fn write_provider_key(&self, provider_id: &str, api_key: &str) -> Result<CommitAck> {
        let catalog = self.catalog()?;
        if catalog.provider(provider_id).is_none() {
            return Err(LitecodeError::Config(format!(
                "provider '{provider_id}' is not declared in the provider catalog"
            )));
        }
        let key = api_key.trim();
        if key.is_empty() {
            return Err(LitecodeError::Config(
                "api_key must not be empty (use DELETE to remove a credential)".into(),
            ));
        }
        let provider_id = provider_id.to_string();
        let key = key.to_string();
        self.commit_partial(&[DocId::Llm], move |settings| {
            settings
                .provider_credentials
                .insert(provider_id.clone(), key.clone());
            Ok(false)
        })
    }

    /// Remove a provider credential. The catalog provider itself never goes away.
    pub fn delete_provider_key(&self, provider_id: &str) -> Result<CommitAck> {
        let catalog = self.catalog()?;
        if catalog.provider(provider_id).is_none() {
            return Err(LitecodeError::Config(format!(
                "provider '{provider_id}' is not declared in the provider catalog"
            )));
        }
        let provider_id = provider_id.to_string();
        self.commit_partial(&[DocId::Llm], move |settings| {
            settings.provider_credentials.remove(&provider_id);
            Ok(false)
        })
    }

    /// Append a custom provider with its models and key.
    ///
    /// The file, the key and the agent repair land in one commit; the in-memory
    /// catalog switches only once the database write succeeded.
    pub fn add_custom_provider(&self, input: &CustomProviderInput) -> Result<CommitAck> {
        let api_key = input.api_key.trim().to_string();
        if api_key.is_empty() {
            return Err(LitecodeError::Config("api_key must not be empty".into()));
        }
        let (provider, models) = input.to_raw()?;
        let provider_id = provider.id.clone();
        let prefix = format!("{provider_id}/");
        self.commit_custom(
            |custom| {
                if custom.providers.iter().any(|p| p.id == provider_id) {
                    return Err(LitecodeError::Config(format!(
                        "custom provider '{provider_id}' already exists"
                    )));
                }
                custom.providers.push(provider);
                custom.models.extend(models);
                Ok(())
            },
            |settings| {
                settings
                    .provider_credentials
                    .insert(provider_id.clone(), api_key);
                settings
                    .disabled_models
                    .retain(|reference| !reference.starts_with(&prefix));
                Ok(false)
            },
        )
    }

    /// Replace an existing custom provider's facts and models; an absent or
    /// blank `api_key` preserves the stored credential.
    pub fn update_custom_provider(
        &self,
        provider_id: &str,
        input: &CustomProviderUpdate,
    ) -> Result<CommitAck> {
        if !crate::provider_catalog::is_custom_provider_id(provider_id) {
            return Err(LitecodeError::Config(format!(
                "custom provider '{provider_id}' does not exist"
            )));
        }
        let (provider, models) = input.to_raw(provider_id)?;
        let api_key = input
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(str::to_string);
        let prefix = format!("{provider_id}/");
        let kept_refs: HashSet<String> = models
            .iter()
            .map(|m| ProviderCatalog::reference_of(provider_id, &m.id))
            .collect();
        let provider_id = provider_id.to_string();
        self.commit_custom(
            |custom| {
                let Some(slot) = custom.providers.iter_mut().find(|p| p.id == provider_id) else {
                    return Err(LitecodeError::Config(format!(
                        "custom provider '{provider_id}' does not exist"
                    )));
                };
                *slot = provider;
                let first = custom.models.iter().position(|m| m.provider_id == provider_id);
                custom.models.retain(|m| m.provider_id != provider_id);
                let insert_at = first.unwrap_or(custom.models.len()).min(custom.models.len());
                custom.models.splice(insert_at..insert_at, models);
                Ok(())
            },
            |settings| {
                if let Some(key) = api_key {
                    settings
                        .provider_credentials
                        .insert(provider_id.clone(), key);
                }
                settings.disabled_models.retain(|reference| {
                    !reference.starts_with(&prefix) || kept_refs.contains(reference)
                });
                Ok(false)
            },
        )
    }

    /// Remove a custom provider, its models, key and disabled-model rows.
    pub fn delete_custom_provider(&self, provider_id: &str) -> Result<CommitAck> {
        let prefix = format!("{provider_id}/");
        self.commit_custom(
            |custom| {
                if !custom.providers.iter().any(|p| p.id == provider_id) {
                    return Err(LitecodeError::Config(format!(
                        "custom provider '{provider_id}' does not exist"
                    )));
                }
                custom.providers.retain(|p| p.id != provider_id);
                custom.models.retain(|m| m.provider_id != provider_id);
                Ok(())
            },
            |settings| {
                settings.provider_credentials.remove(provider_id);
                settings
                    .disabled_models
                    .retain(|reference| !reference.starts_with(&prefix));
                Ok(false)
            },
        )
    }

    fn commit_custom<E, F>(&self, edit: E, mutate: F) -> Result<CommitAck>
    where
        E: FnOnce(&mut RawCatalog) -> Result<()>,
        F: FnOnce(&mut GlobalSettings) -> Result<bool>,
    {
        use crate::provider_catalog::store as catalog_store;
        let _guard = Self::global_lock();
        let mut custom = catalog_store::custom_catalog(&self.db_path);
        edit(&mut custom)?;
        let catalog = catalog_store::compose(&custom)?;
        let previous = catalog_store::persist_custom(&self.db_path, &custom)?;
        let db_path = self.db_path.clone();
        let adopted = Arc::clone(&catalog);
        let committed = self.commit_partial_locked(&[DocId::Llm], &catalog, mutate, move || {
            catalog_store::adopt_custom(&db_path, custom, adopted)
        });
        if committed.is_err() {
            if let Err(error) = catalog_store::restore_custom_file(&self.db_path, previous) {
                tracing::error!(%error, "custom providers: failed to restore the file after a failed commit");
            }
        }
        committed
    }

    /// Switch one catalog model on or off (visible equals runnable).
    pub fn set_model_enabled(&self, model_ref: &str, enabled: bool) -> Result<CommitAck> {
        let catalog = self.catalog()?;
        if catalog.model(model_ref).is_none() {
            return Err(LitecodeError::Config(format!(
                "model '{model_ref}' is not declared in the provider catalog"
            )));
        }
        let model_ref = model_ref.to_string();
        self.commit_partial(&[DocId::Llm], move |settings| {
            if enabled {
                settings.disabled_models.remove(&model_ref);
            } else {
                settings.disabled_models.insert(model_ref.clone());
            }
            Ok(false)
        })
    }

    /// PUT patch for `api_key`: omit keeps current; empty clears; masked echo keeps.
    pub fn apply_api_key_patch(current: Option<String>, incoming: Option<&str>) -> Option<String> {
        let Some(raw) = incoming else {
            return current;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if Self::mask_api_key(current.as_deref()).as_deref() == Some(trimmed) {
            return current;
        }
        Some(trimmed.to_string())
    }

    /// Masked websearch key view.
    pub fn websearch_view(&self) -> Result<WebSearchView> {
        let settings = self.load()?;
        Ok(WebSearchView {
            api_key: Self::mask_api_key(settings.websearch.api_key.as_deref()),
        })
    }

    pub fn write_websearch(&self, websearch: WebSearchSettings) -> Result<CommitAck> {
        self.commit_partial(&[DocId::Websearch], |settings| {
            settings.websearch = websearch;
            Ok(false)
        })
    }

    pub fn write_global_retrieval(
        &self,
        retrieval: crate::config::schema::GlobalRetrievalSettings,
    ) -> Result<CommitAck> {
        self.commit_partial(&[DocId::Retrieval], |settings| {
            settings.retrieval = retrieval;
            Ok(false)
        })
    }

    /// Replace the evaluator's scored surface for one built-in agent.
    ///
    /// This is the system channel of I6 / D7, not a setting: it is not exposed
    /// on any settings route, and `write_agent` never reads or clears it. It
    /// writes `meta.eval_surface` wholesale (see
    /// [`global_db::store::write_eval_surface`]), so the caller's map is the
    /// entire surface — a card left out is off.
    ///
    /// Takes the process-wide commit lock so it cannot interleave with a
    /// settings save, and refuses an id that is not a built-in agent or a
    /// database that was never initialized.
    pub fn write_eval_surface(
        &self,
        surface: &global_db::EvalSurfaceOverride,
    ) -> Result<()> {
        if global_db::builtin_agent(&surface.agent_id).is_none() {
            return Err(LitecodeError::Config(format!(
                "eval surface: '{}' is not a built-in agent",
                surface.agent_id
            )));
        }
        let _guard = Self::global_lock();
        if !self.db_path.is_file() {
            return Err(LitecodeError::Config(format!(
                "eval surface: database {} is not initialized (run litecode once first)",
                self.db_path.display()
            )));
        }
        global_db::with_conn(&self.db_path, |conn| {
            store::write_eval_surface(conn, surface)
        })?;
        self.global_revision.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    /// Delete `meta.eval_surface`, restoring the locked built-in surface and the
    /// user's own non-core toggles. `true` when an override was actually
    /// removed.
    pub fn clear_eval_surface(&self) -> Result<bool> {
        let _guard = Self::global_lock();
        // No database, no override: do not create one just to delete a row.
        if !self.db_path.is_file() {
            return Ok(false);
        }
        let cleared = global_db::with_conn(&self.db_path, store::clear_eval_surface)?;
        if cleared {
            self.global_revision.fetch_add(1, Ordering::AcqRel);
        }
        Ok(cleared)
    }

    /// Persist one built-in agent.
    ///
    /// I2: the agent set is closed — an id outside the spec is rejected instead
    /// of creating a new agent. For a built-in id, only `model_ref` and the
    /// **non-core** tool bindings are taken from the request; identity, prompt,
    /// description, allowed subagents and every core binding are overwritten
    /// with the spec values. Locked fields are silently dropped (with one
    /// warning) rather than rejected, so an old UI draft cannot wedge saving.
    pub fn write_agent(&self, id: &str, profile: AgentProfile) -> Result<CommitAck> {
        validate_agent_id(id)?;
        let spec = super::global_db::builtin_agent(id).ok_or_else(|| {
            LitecodeError::Config(format!(
                "agent '{id}' cannot be created: LiteCode ships a fixed set of built-in agents"
            ))
        })?;

        let mut next = AgentProfile {
            role: spec.role,
            model_ref: profile.model_ref.clone(),
            system_prompt: spec.prompt_marker(),
            description: spec.description.to_string(),
            tools: HashMap::new(),
            allowed_subagents: spec
                .allowed_subagents
                .iter()
                .map(|subagent| (*subagent).to_string())
                .collect(),
        };
        if next.role != profile.role
            || next.system_prompt != profile.system_prompt
            || next.description != profile.description
            || next.allowed_subagents != profile.allowed_subagents
        {
            tracing::warn!(
                agent = %id,
                "ignoring a write that tried to change a built-in agent's locked identity or prompt"
            );
        }

        let loaded = self.load()?;
        let defs = loaded.custom_tools.clone();
        let mut bindings = profile.tools;
        let requested = bindings.len();
        bindings.retain(|tool_id, _| {
            !tools::is_core_tool(tool_id) && scope_of(tool_id).allows_role(spec.role)
        });
        if bindings.len() != requested {
            tracing::warn!(
                agent = %id,
                dropped = requested - bindings.len(),
                "dropped core or role-invalid tool bindings from a built-in agent write"
            );
        }
        for note in super::suite_bindings::collapse_custom_suite_bindings(&mut bindings, &defs) {
            tracing::warn!("{note}");
        }
        for (tool_id, binding) in bindings.iter_mut() {
            if tools::is_optional_builtin(tool_id)
                && !crate::permission::has_permission_preset(tool_id)
            {
                binding.preset = None;
            }
        }
        next.tools = bindings;
        normalize_agent_profile(&mut next);

        let id = id.to_string();
        self.commit_partial(&[DocId::Agents], |settings| {
            settings.agents.insert(id, next);
            Ok(false)
        })
    }

    /// The built-in agent set is closed: every agent is protected, so no delete
    /// succeeds. Retained as a hard error instead of a silent no-op so callers
    /// (legacy bot cleanup) learn the contract from the message.
    pub fn delete_agent(&self, id: &str) -> Result<CommitAck> {
        Err(LitecodeError::Config(format!(
            "agent '{id}' cannot be deleted: LiteCode ships a fixed set of built-in agents"
        )))
    }

    pub fn list_custom_tools(&self) -> Result<Vec<CustomToolDefinition>> {
        let settings = self.load()?;
        let mut tools = settings.custom_tools;
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(tools)
    }

    pub fn get_custom_tool(&self, id: &str) -> Result<Option<CustomToolDefinition>> {
        let settings = self.load()?;
        Ok(settings.custom_tools.into_iter().find(|t| t.name == id))
    }

    pub fn write_custom_tool(&self, id: &str, mut def: CustomToolDefinition) -> Result<CommitAck> {
        let suites = self.load()?.custom_suites;
        validate_custom_definition_with_suites(id, &mut def, &suites)?;

        self.commit_partial(&[DocId::CustomToolsGlobal], |settings| {
            if let Some(existing) = settings.custom_tools.iter_mut().find(|t| t.name == id) {
                *existing = def.clone();
            } else {
                settings.custom_tools.push(def.clone());
            }
            Ok(false)
        })
    }

    pub fn delete_custom_tool(
        &self,
        id: &str,
        workspace: &super::resolved::WorkspaceState,
    ) -> Result<CommitAck> {
        let keep_binding = workspace.workspace_custom_tools.contains_key(id);
        let docs = if keep_binding {
            vec![DocId::CustomToolsGlobal]
        } else {
            vec![DocId::CustomToolsGlobal, DocId::Agents]
        };
        self.commit_partial(&docs, |settings| {
            let removed_suite = settings
                .custom_tools
                .iter()
                .find(|tool| tool.name == id)
                .and_then(|tool| tool.suite.clone());
            let before = settings.custom_tools.len();
            settings.custom_tools.retain(|t| t.name != id);
            if settings.custom_tools.len() == before {
                return Err(LitecodeError::Config(format!(
                    "custom tool not found: {id}"
                )));
            }
            if !keep_binding {
                for profile in settings.agents.values_mut() {
                    match removed_suite.as_deref() {
                        Some(suite) => {
                            let still_declared = settings
                                .custom_tools
                                .iter()
                                .any(|tool| tool.suite.as_deref() == Some(suite))
                                || workspace
                                    .workspace_custom_tools
                                    .values()
                                    .any(|tool| tool.suite.as_deref() == Some(suite));
                            if !still_declared {
                                profile
                                    .tools
                                    .remove(&super::suite_bindings::suite_id(suite));
                            }
                        }
                        None => {
                            profile.tools.remove(id);
                        }
                    }
                }
            }
            Ok(false)
        })
    }

    pub fn list_custom_suites(&self) -> Result<Vec<(String, CustomSuiteDefinition)>> {
        let settings = self.load()?;
        let mut suites: Vec<_> = settings.custom_suites.into_iter().collect();
        suites.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(suites)
    }

    pub fn get_custom_suite(&self, id: &str) -> Result<Option<CustomSuiteDefinition>> {
        Ok(self.load()?.custom_suites.get(id).cloned())
    }

    pub fn write_custom_suite(
        &self,
        id: &str,
        mut def: CustomSuiteDefinition,
    ) -> Result<CommitAck> {
        let settings = self.load()?;
        validate_custom_suite(id, &mut def)?;
        if settings.custom_tools.iter().any(|tool| tool.name == id) {
            return Err(LitecodeError::Config(format!(
                "custom suite id '{id}' collides with a custom tool name"
            )));
        }
        self.commit_partial(&[DocId::CustomToolsGlobal], move |settings| {
            settings.custom_suites.insert(id.to_string(), def.clone());
            Ok(false)
        })
    }

    pub fn delete_custom_suite(
        &self,
        id: &str,
        _workspace: &super::resolved::WorkspaceState,
    ) -> Result<CommitAck> {
        let members = self
            .load()?
            .custom_tools
            .iter()
            .filter(|tool| tool.suite.as_deref() == Some(id))
            .count();
        if members > 0 {
            return Err(LitecodeError::Config(format!(
                "custom suite '{id}' still has {members} member(s); move or delete them first"
            )));
        }
        self.commit_partial(&[DocId::CustomToolsGlobal, DocId::Agents], |settings| {
            if settings.custom_suites.remove(id).is_none() {
                return Err(LitecodeError::Config(format!(
                    "custom suite not found: {id}"
                )));
            }
            for profile in settings.agents.values_mut() {
                profile.tools.remove(&super::suite_bindings::suite_id(id));
            }
            Ok(false)
        })
    }

    pub fn list_workspace_custom_suites(
        &self,
        workspace_root: &Path,
    ) -> Result<Vec<(String, CustomSuiteDefinition)>> {
        let mut suites: Vec<_> = workspace::read_workspace_custom_tools(workspace_root)?
            .suites
            .into_iter()
            .collect();
        suites.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(suites)
    }

    pub fn get_workspace_custom_suite(
        &self,
        workspace_root: &Path,
        id: &str,
    ) -> Result<Option<CustomSuiteDefinition>> {
        Ok(workspace::read_workspace_custom_tools(workspace_root)?
            .suites
            .get(id)
            .cloned())
    }

    pub fn write_workspace_custom_suite(
        &self,
        workspace_root: &Path,
        id: &str,
        mut def: CustomSuiteDefinition,
    ) -> Result<CommitAck> {
        let file = workspace::read_workspace_custom_tools(workspace_root)?;
        validate_custom_suite(id, &mut def)?;
        if file.tools.values().any(|tool| tool.name == id) {
            return Err(LitecodeError::Config(format!(
                "custom suite id '{id}' collides with a custom tool name"
            )));
        }
        let root = workspace_root.to_path_buf();
        self.commit_workspace_file(DocId::CustomToolsWorkspace, workspace_root, move || {
            workspace::upsert_workspace_custom_suite(&root, id, def)
        })
    }

    pub fn delete_workspace_custom_suite(
        &self,
        workspace_root: &Path,
        id: &str,
    ) -> Result<CommitAck> {
        let file = workspace::read_workspace_custom_tools(workspace_root)?;
        let members = file
            .tools
            .values()
            .filter(|tool| tool.suite.as_deref() == Some(id))
            .count();
        if members > 0 {
            return Err(LitecodeError::Config(format!(
                "custom suite '{id}' still has {members} member(s); move or delete them first"
            )));
        }
        let root = workspace_root.to_path_buf();
        self.commit_workspace_file(DocId::CustomToolsWorkspace, workspace_root, move || {
            workspace::delete_workspace_custom_suite(&root, id).map(|_| ())
        })
    }

    pub fn list_mcp_servers(&self) -> Result<Vec<(String, McpServerDefinition)>> {
        let settings = self.load()?;
        let mut servers: Vec<_> = settings.mcp_servers.into_iter().collect();
        servers.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(servers)
    }

    pub fn get_mcp_server(&self, id: &str) -> Result<Option<McpServerDefinition>> {
        let settings = self.load()?;
        Ok(settings.mcp_servers.get(id).cloned())
    }

    pub fn write_mcp_server(&self, id: &str, mut def: McpServerDefinition) -> Result<CommitAck> {
        validate_mcp_definition(id, &mut def)?;
        self.commit_partial(&[DocId::McpGlobal], move |settings| {
            settings.mcp_servers.insert(id.to_string(), def.clone());
            Ok(false)
        })
    }

    pub fn delete_mcp_server(
        &self,
        id: &str,
        workspace: &super::resolved::WorkspaceState,
    ) -> Result<CommitAck> {
        let catalog_id = tools::mcp_catalog_id(id);
        let keep_binding = workspace.workspace_mcp_servers.contains_key(id);
        let docs = if keep_binding {
            vec![DocId::McpGlobal]
        } else {
            vec![DocId::McpGlobal, DocId::Agents]
        };
        self.commit_partial(&docs, |settings| {
            if settings.mcp_servers.remove(id).is_none() {
                return Err(LitecodeError::Config(format!("MCP server not found: {id}")));
            }
            if !keep_binding {
                for profile in settings.agents.values_mut() {
                    profile.tools.remove(&catalog_id);
                }
            }
            Ok(false)
        })
    }

    pub fn list_workspace_custom_tools(
        &self,
        workspace_root: &Path,
    ) -> Result<Vec<CustomToolDefinition>> {
        let mut tools: Vec<_> = workspace::read_workspace_custom_tools(workspace_root)?
            .tools
            .into_values()
            .collect();
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(tools)
    }

    pub fn get_workspace_custom_tool(
        &self,
        workspace_root: &Path,
        id: &str,
    ) -> Result<Option<CustomToolDefinition>> {
        Ok(workspace::read_workspace_custom_tools(workspace_root)?
            .tools
            .get(id)
            .cloned())
    }

    pub fn write_workspace_custom_tool(
        &self,
        workspace_root: &Path,
        id: &str,
        mut def: CustomToolDefinition,
    ) -> Result<CommitAck> {
        let suites = workspace::read_workspace_custom_tools(workspace_root)?.suites;
        validate_custom_definition_with_suites(id, &mut def, &suites)?;
        let root = workspace_root.to_path_buf();
        self.commit_workspace_file(DocId::CustomToolsWorkspace, workspace_root, move || {
            workspace::upsert_workspace_custom_tool(&root, def)
        })
    }

    pub fn delete_workspace_custom_tool(
        &self,
        workspace_root: &Path,
        id: &str,
    ) -> Result<CommitAck> {
        let file = workspace::read_workspace_custom_tools(workspace_root)?;
        if !file.tools.contains_key(id) {
            return Err(LitecodeError::Config(format!(
                "custom tool not found: {id}"
            )));
        }
        let loaded = self.load()?;
        let keep_binding = loaded.custom_tools.iter().any(|t| t.name == id);
        let removed_suite = file.tools.get(id).and_then(|tool| tool.suite.clone());
        let root = workspace_root.to_path_buf();
        let id_owned = id.to_string();
        if keep_binding {
            return self.commit_workspace_file(DocId::CustomToolsWorkspace, workspace_root, move || {
                workspace::delete_workspace_custom_tool(&root, &id_owned).map(|_| ())
            });
        }
        let strip_id = id.to_string();
        let suite_still_declared = removed_suite.as_deref().is_some_and(|suite| {
            let in_workspace = file
                .tools
                .values()
                .any(|tool| tool.name != id && tool.suite.as_deref() == Some(suite));
            let in_global = loaded
                .custom_tools
                .iter()
                .any(|tool| tool.suite.as_deref() == Some(suite));
            in_workspace || in_global
        });
        let file_path = workspace::workspace_custom_tools_path(&root);
        self.commit_mixed(
            &[DocId::CustomToolsWorkspace, DocId::Agents],
            workspace_root,
            &file_path,
            move || workspace::delete_workspace_custom_tool(&root, &id_owned).map(|_| ()),
            move |settings| {
                for profile in settings.agents.values_mut() {
                    match removed_suite.as_deref() {
                        Some(suite) if !suite_still_declared => {
                            profile
                                .tools
                                .remove(&super::suite_bindings::suite_id(suite));
                        }
                        Some(_) => {}
                        None => {
                            profile.tools.remove(&strip_id);
                        }
                    }
                }
                Ok(false)
            },
        )
    }

    pub fn list_workspace_mcp_servers(
        &self,
        workspace_root: &Path,
    ) -> Result<Vec<(String, McpServerDefinition)>> {
        let mut servers: Vec<_> = workspace::read_workspace_mcp(workspace_root)?
            .servers
            .into_iter()
            .collect();
        servers.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(servers)
    }

    pub fn get_workspace_mcp_server(
        &self,
        workspace_root: &Path,
        id: &str,
    ) -> Result<Option<McpServerDefinition>> {
        Ok(workspace::read_workspace_mcp(workspace_root)?
            .servers
            .get(id)
            .cloned())
    }

    pub fn write_workspace_mcp_server(
        &self,
        workspace_root: &Path,
        id: &str,
        mut def: McpServerDefinition,
    ) -> Result<CommitAck> {
        validate_mcp_definition(id, &mut def)?;
        let root = workspace_root.to_path_buf();
        let id_owned = id.to_string();
        self.commit_workspace_file(DocId::McpWorkspace, workspace_root, move || {
            workspace::upsert_workspace_mcp(&root, &id_owned, def)
        })
    }

    pub fn delete_workspace_mcp_server(
        &self,
        workspace_root: &Path,
        id: &str,
    ) -> Result<CommitAck> {
        let file = workspace::read_workspace_mcp(workspace_root)?;
        if !file.servers.contains_key(id) {
            return Err(LitecodeError::Config(format!("MCP server not found: {id}")));
        }
        let keep_binding = self.load()?.mcp_servers.contains_key(id);
        let root = workspace_root.to_path_buf();
        let id_owned = id.to_string();
        if keep_binding {
            return self.commit_workspace_file(DocId::McpWorkspace, workspace_root, move || {
                workspace::delete_workspace_mcp(&root, &id_owned).map(|_| ())
            });
        }
        let catalog_id = tools::mcp_catalog_id(id);
        let file_path = workspace::workspace_mcp_path(&root);
        self.commit_mixed(
            &[DocId::McpWorkspace, DocId::Agents],
            workspace_root,
            &file_path,
            move || workspace::delete_workspace_mcp(&root, &id_owned).map(|_| ()),
            move |settings| {
                for profile in settings.agents.values_mut() {
                    profile.tools.remove(&catalog_id);
                }
                Ok(false)
            },
        )
    }

    pub fn get_engines(&self, workspace_root: &Path) -> Result<workspace::WorkspaceEnginesFile> {
        workspace::read_workspace_engines(workspace_root)
    }

    pub fn write_engines(
        &self,
        workspace_root: &Path,
        file: workspace::WorkspaceEnginesFile,
    ) -> Result<CommitAck> {
        if file.lsp.desired && file.lsp.servers.is_empty() {
            return Err(LitecodeError::Config(
                "lsp engine requires at least one language server".into(),
            ));
        }
        let root = workspace_root.to_path_buf();
        self.commit_workspace_file(DocId::Engines, workspace_root, move || {
            workspace::write_workspace_engines(&root, &file)
        })
    }

    pub fn get_excludes(
        &self,
        workspace_root: &Path,
    ) -> Result<crate::workspace::filter::WorkspaceExcludesFile> {
        crate::workspace::filter::ensure_workspace_excludes(workspace_root)
    }

    pub fn write_excludes(
        &self,
        workspace_root: &Path,
        file: crate::workspace::filter::WorkspaceExcludesFile,
    ) -> Result<CommitAck> {
        let root = workspace_root.to_path_buf();
        self.commit_workspace_file(DocId::Excludes, workspace_root, move || {
            crate::workspace::filter::write_workspace_excludes(&root, file).map(|_| ())
        })
    }

    pub fn write_log(&self, log: LogSettings) -> Result<CommitAck> {
        let ack = self.commit_partial(&[DocId::Log], |settings| {
            settings.log = log;
            Ok(false)
        })?;
        log_filter::reload_from_path(&self.db_path);
        Ok(ack)
    }

    /// CLI `config set <key> <value>` — keys mirror REST resources.
    pub fn set_key(&self, key: &str, value: &str) -> Result<(u64, bool)> {
        match key {
            "provider.endpoint" | "provider.api_key" | "providers" | "models" => {
                Err(LitecodeError::Config(
                    "provider and model facts are not settings keys; set a key or add a custom provider in Settings → Providers (PUT /api/settings/providers/{provider_id}/key, POST /api/settings/custom-providers)"
                        .into(),
                ))
            }
            "log.level" => self
                .write_log(LogSettings {
                    level: Some(value.to_string()),
                })
                .map(|ack| (ack.generation, false)),
            "websearch.search_endpoint" => Err(LitecodeError::Config(
                "websearch.search_endpoint removed; set the Exa API key via Settings → Advanced or websearch.api_key".into(),
            )),
            "websearch.api_key" => {
                let mut websearch = self.load()?.websearch;
                websearch.api_key = Self::apply_api_key_patch(websearch.api_key, Some(value));
                self.write_websearch(websearch)
                    .map(|ack| (ack.generation, false))
            }
            "auth.token" => Err(LitecodeError::Config(
                "auth.token removed: serve auth is host-injected via LITECODE_TOKEN only".into(),
            )),
            other => Err(LitecodeError::Config(format!(
                "unknown settings key: {other}"
            ))),
        }
    }
}

fn validate_agent_id(id: &str) -> Result<()> {
    let valid = !id.is_empty()
        && id
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !valid {
        return Err(LitecodeError::Config(format!(
            "invalid agent id '{id}': use lowercase letters, digits, and underscores"
        )));
    }
    Ok(())
}

pub(crate) fn validate_mcp_definition(id: &str, def: &mut McpServerDefinition) -> Result<()> {
    validate_tool_id(id)?;
    if tools::is_core_tool(id) || tools::is_optional_builtin(id) {
        return Err(LitecodeError::Config(format!(
            "MCP server id '{id}' conflicts with a builtin tool"
        )));
    }
    def.command = def.command.trim().to_string();
    def.timeout = def.call_timeout_secs();
    match &def.transport {
        McpTransport::Stdio => {
            if def.command.is_empty() {
                return Err(LitecodeError::Config(
                    "MCP stdio server command must not be empty".into(),
                ));
            }
        }
        McpTransport::Remote { url, .. } => {
            if url.trim().is_empty() {
                return Err(LitecodeError::Config(
                    "MCP remote server url must not be empty".into(),
                ));
            }
        }
        McpTransport::App { app_id, path, .. } => {
            if app_id.trim().is_empty() {
                return Err(LitecodeError::Config(
                    "MCP app server app_id must not be empty".into(),
                ));
            }
            if !path.starts_with('/') {
                return Err(LitecodeError::Config(
                    "MCP app server path must start with '/'".into(),
                ));
            }
        }
    }
    Ok(())
}

/// Capture current bytes of a workspace settings file (or `None` if missing).
fn snapshot_workspace_file(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(LitecodeError::Config(format!(
            "snapshot {}: {e}",
            path.display()
        ))),
    }
}

/// Restore a workspace settings file from [`snapshot_workspace_file`].
fn restore_workspace_file(path: &Path, previous: Option<&[u8]>) -> Result<()> {
    match previous {
        Some(bytes) => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| LitecodeError::Config(e.to_string()))?;
            }
            std::fs::write(path, bytes).map_err(|e| LitecodeError::Config(e.to_string()))
        }
        None => match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(LitecodeError::Config(format!(
                "restore remove {}: {e}",
                path.display()
            ))),
        },
    }
}

/// Custom tool rules shared by the settings page and `litecode_workspace refresh`.
///
/// Normalizes the body in place (empty name → id, empty schema type → object,
/// `timeout: 0` → 120) and rejects ids the runtime could not bind.
#[cfg(test)]
pub(crate) fn validate_custom_definition(id: &str, def: &mut CustomToolDefinition) -> Result<()> {
    validate_custom_definition_with_suites(id, def, &HashMap::new())
}

pub(crate) fn normalize_custom_definition(id: &str, def: &mut CustomToolDefinition) {
    if def.name.is_empty() {
        def.name = id.to_string();
    }
    if def.schema.schema_type.trim().is_empty() {
        def.schema.schema_type = "object".into();
    }
    if def.timeout == 0 {
        def.timeout = 120;
    }
    for rule in &mut def.rules {
        rule.id = rule.id.trim().to_string();
    }
}

pub(crate) fn validate_custom_definition_with_suites(
    id: &str,
    def: &mut CustomToolDefinition,
    suites: &HashMap<String, CustomSuiteDefinition>,
) -> Result<()> {
    normalize_custom_definition(id, def);
    if let Some(diagnostic) = custom_definition_diagnostic(id, def, suites, "settings", None) {
        return Err(LitecodeError::Config(diagnostic.message));
    }
    Ok(())
}

pub(crate) fn validate_custom_suite(id: &str, def: &mut CustomSuiteDefinition) -> Result<()> {
    validate_tool_id(id)?;
    if let Some(reason) = tools::non_transport_name_rejection(id)
        .or_else(|| tools::reserved_command_name_rejection(id))
    {
        return Err(LitecodeError::Config(reason.to_string()));
    }
    if tools::is_core_tool(id)
        || tools::is_optional_builtin(id)
        || crate::tools::lsp::LSP_CODE_TOOL_NAMES.contains(&id)
        || crate::tool::code_contract::is_builtin_code_binding(id)
        || matches!(
            id,
            "file" | "search" | "process" | "web" | "workspace" | "subagent" | "bot"
        )
    {
        return Err(LitecodeError::Config(format!(
            "custom suite id '{id}' conflicts with a builtin tool or namespace"
        )));
    }
    if let Some(error) = crate::permission::policy::custom_rule_ids_error(&def.rules) {
        return Err(LitecodeError::Config(format!(
            "custom suite '{id}' has invalid rules: {error}"
        )));
    }
    if def.label.trim().is_empty() {
        def.label = id.to_string();
    }
    Ok(())
}

/// One first diagnostic for a custom definition. Validation, settings projection
/// and refresh all consume this so the field and fix stay identical.
pub(crate) fn custom_definition_diagnostic(
    id: &str,
    def: &CustomToolDefinition,
    suites: &HashMap<String, CustomSuiteDefinition>,
    source: &str,
    file: Option<String>,
) -> Option<crate::config::schema::CustomToolDiagnostic> {
    use crate::config::schema::CustomToolDiagnostic;

    let tool = if def.name.trim().is_empty() {
        id.to_string()
    } else {
        def.name.clone()
    };
    let suite = def
        .suite
        .as_deref()
        .map(str::trim)
        .filter(|suite| !suite.is_empty())
        .map(str::to_string);
    let diag = |field: &str, actual: Option<String>, expected: &str, fix: &str| {
        let mut message =
            format!("{source}: custom tool `{tool}` field `{field}`: expected {expected}");
        if let Some(actual) = actual.as_deref() {
            message.push_str(&format!("; actual `{actual}`"));
        }
        message.push_str(&format!("; fix: {fix}"));
        CustomToolDiagnostic {
            source: source.to_string(),
            file: file.clone(),
            tool: Some(tool.clone()),
            suite: suite.clone(),
            field: field.to_string(),
            actual,
            expected: expected.to_string(),
            fix: fix.to_string(),
            message,
        }
    };

    if validate_tool_id(id).is_err() {
        return Some(diag(
            "name",
            Some(id.to_string()),
            "[a-z][a-z0-9_]*",
            "rename the tool id; this is the binding key",
        ));
    }
    if let Some(reason) = tools::non_transport_name_rejection(id)
        .or_else(|| tools::reserved_command_name_rejection(id))
    {
        return Some(diag(
            "name",
            Some(id.to_string()),
            "a non-reserved tool name",
            &reason,
        ));
    }
    if let Some(prefix) = ["mcp_", "lsp_", "subagent_"]
        .into_iter()
        .find(|prefix| id.starts_with(prefix))
    {
        return Some(diag(
            "name",
            Some(id.to_string()),
            "a name outside the mcp_ / lsp_ / subagent_ namespaces",
            &format!("rename the tool without the '{prefix}' prefix"),
        ));
    }
    if tools::is_core_tool(id)
        || tools::is_optional_builtin(id)
        || crate::tools::lsp::LSP_CODE_TOOL_NAMES.contains(&id)
        || crate::tool::code_contract::is_builtin_code_binding(id)
    {
        return Some(diag(
            "name",
            Some(id.to_string()),
            "a name that is not a builtin tool",
            "choose a different custom tool id",
        ));
    }
    if def.name != id {
        return Some(diag(
            "name",
            Some(def.name.clone()),
            &format!("`{id}` (the map/path key)"),
            "set name to the same value as the key",
        ));
    }
    if suites.contains_key(id) {
        return Some(diag(
            "name",
            Some(id.to_string()),
            "a name not used by a custom suite",
            "rename the tool; suite names and tool names share one namespace",
        ));
    }
    if def.command.trim().is_empty() {
        return Some(diag(
            "command",
            Some(def.command.clone()),
            "a non-empty executable command",
            "set command to the program to run",
        ));
    }
    if def.schema.schema_type != "object" {
        return Some(diag(
            "schema.type",
            Some(def.schema.schema_type.clone()),
            "object",
            "make the input schema an object schema",
        ));
    }

    match suite.as_deref() {
        Some(suite_name) => {
            if !def.rules.is_empty() {
                return Some(diag(
                    "rules",
                    Some(format!("{} rule(s)", def.rules.len())),
                    "empty on a suite member",
                    &format!("move rules to suites.{suite_name}.rules"),
                ));
            }
            if validate_tool_id(suite_name).is_err() {
                return Some(diag(
                    "suite",
                    Some(suite_name.to_string()),
                    "[a-z][a-z0-9_]*",
                    "rename the suite",
                ));
            }
            let Some(suite_def) = suites.get(suite_name) else {
                return Some(diag(
                    "suite",
                    Some(suite_name.to_string()),
                    "an existing suites entry",
                    &format!(
                        "add suites.{suite_name} with label and rules, or remove suite from the tool"
                    ),
                ));
            };
            if let Some(error) = crate::permission::policy::custom_rule_ids_error(&suite_def.rules)
            {
                return Some(diag(
                    &format!("suites.{suite_name}.rules"),
                    Some(error),
                    "rules with unique non-empty ids",
                    "fix the suite rule ids",
                ));
            }
        }
        None => {
            if let Some(error) = crate::permission::policy::custom_rule_ids_error(&def.rules) {
                return Some(diag(
                    "rules",
                    Some(error),
                    "rules with unique non-empty ids",
                    "fix the rule ids",
                ));
            }
        }
    }

    let mut effective = def.clone();
    if let Some(suite_name) = suite.as_deref() {
        if let Some(suite_def) = suites.get(suite_name) {
            effective.rules = suite_def.rules.clone();
        }
    }
    if let Err(error) = crate::tools::custom::validate_custom_code_contract(&effective) {
        return Some(diag(
            "schema",
            Some(error),
            "an object input schema",
            "ensure the custom tool input schema describes an object",
        ));
    }
    None
}

pub(crate) fn validate_tool_id(id: &str) -> Result<()> {
    let valid = !id.is_empty()
        && id.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !valid {
        return Err(LitecodeError::Config(format!(
            "invalid id '{id}': use [a-z][a-z0-9_]*"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::config::schema::{AgentToolBinding, ToolPreset};

    use tempfile::TempDir;
    const TEST_CATALOG: &str = r#"version = 1

[[providers]]
id = "main"
name = "Main"
endpoint = "https://api.example.com/v1"
endpoint_type = "responses"
tiers = { low = "low", medium = "medium", high = "high" }

[[providers]]
id = "other"
name = "Other"
endpoint = "https://other.example.com/v1"
endpoint_type = "chat_completions"

[[models]]
id = "default"
provider_id = "main"
context_window = 128000
max_output = 4096
modalities = ["text", "image"]

[[models]]
id = "compact"
provider_id = "main"
context_window = 200000
max_output = 4096

[[models]]
id = "small"
provider_id = "other"
context_window = 32000
max_output = 1024
"#;

    /// Settings writer bound to a temp DB that already owns the test catalog.
    fn writer_with_catalog() -> (TempDir, std::path::PathBuf, SettingsWriter) {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("litecode.db");
        crate::provider_catalog::store::forget(&db);
        let catalog = std::sync::Arc::new(
            crate::provider_catalog::ProviderCatalog::parse(
                TEST_CATALOG,
                std::path::Path::new("provider-catalog.toml"),
            )
            .expect("test catalog"),
        );
        crate::provider_catalog::pin(&db, catalog);
        crate::config::global_db::open(&db).unwrap();
        let writer = SettingsWriter::with_path(&db, Arc::new(TurnGuard::new()));
        (dir, db, writer)
    }

    fn custom_input(suffix: &str, endpoint: &str) -> CustomProviderInput {
        CustomProviderInput {
            id_suffix: suffix.into(),
            name: "Gateway".into(),
            endpoint: endpoint.into(),
            endpoint_type: crate::provider_catalog::EndpointKind::ChatCompletions,
            api_key: "sk-gw".into(),
            models: vec![
                crate::provider_catalog::CustomModelInput {
                    id: "m1".into(),
                    context_window: 128000,
                    max_output: 8192,
                    reasoning: Some(crate::provider_catalog::CustomReasoningInput {
                        low: "low".into(),
                        medium: "medium".into(),
                        high: "high".into(),
                    }),
                },
                crate::provider_catalog::CustomModelInput {
                    id: "m2".into(),
                    context_window: 64000,
                    max_output: 4096,
                    reasoning: None,
                },
            ],
        }
    }

    /// Writer on the real seed (no pin), so custom providers compose for real.
    fn writer_on_seed() -> (TempDir, std::path::PathBuf, SettingsWriter) {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("litecode.db");
        crate::provider_catalog::store::forget(&db);
        crate::config::global_db::open(&db).unwrap();
        let writer = SettingsWriter::with_path(&db, Arc::new(TurnGuard::new()));
        (dir, db, writer)
    }

    #[test]
    fn custom_provider_add_and_delete_round_trip() {
        let (_dir, db, writer) = writer_on_seed();
        let file = crate::provider_catalog::store::custom_catalog_path(&db);

        let ack = writer
            .add_custom_provider(&custom_input("gw", "https://gw.example/v1"))
            .unwrap();
        assert!(ack.docs.contains(&DocId::Llm));
        assert!(!ack.restart_required);
        let catalog = writer.catalog().unwrap();
        assert!(catalog.provider("openai").is_some());
        let m1 = catalog.model("custom-gw/m1").expect("custom model is live");
        assert_eq!(
            m1.effort_literal(crate::platform_knobs::ThinkingSpec::Tier(
                crate::platform_knobs::ThinkingTier::High
            )),
            Some("high")
        );
        let settings = writer.load_settings().unwrap();
        assert_eq!(settings.provider_credentials["custom-gw"], "sk-gw");
        assert_eq!(settings.agents["default"].model_ref, "custom-gw/m1");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("custom-gw"), "{text}");
        assert!(!text.contains("sk-gw"), "keys never reach the file");
        let view = writer.llm_view().unwrap();
        let gw = view.providers.iter().find(|p| p.id == "custom-gw").unwrap();
        assert_eq!(gw.source, "custom");
        assert!(view.providers.iter().any(|p| p.source == "seed"));

        // Refused edits leave file and memory alone.
        let duplicate = writer
            .add_custom_provider(&custom_input("gw", "https://other.example/v1"))
            .unwrap_err();
        assert!(
            duplicate.to_string().contains("already exists"),
            "{duplicate}"
        );
        let plain = writer
            .add_custom_provider(&custom_input("plain", "http://gw.example/v1"))
            .unwrap_err();
        assert!(plain.to_string().contains("https"), "{plain}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        assert!(writer.catalog().unwrap().provider("custom-plain").is_none());

        // A restart reads the file back.
        crate::provider_catalog::store::forget(&db);
        assert!(writer.catalog().unwrap().model("custom-gw/m2").is_some());

        writer.set_model_enabled("custom-gw/m2", false).unwrap();
        let edited = writer
            .update_custom_provider(
                "custom-gw",
                &CustomProviderUpdate {
                    name: "Gateway Two".into(),
                    endpoint: "https://gw2.example/v1".into(),
                    endpoint_type: crate::provider_catalog::EndpointKind::Responses,
                    api_key: None,
                    models: vec![
                        crate::provider_catalog::CustomModelInput {
                            id: "m2".into(),
                            context_window: 64000,
                            max_output: 4096,
                            reasoning: None,
                        },
                        crate::provider_catalog::CustomModelInput {
                            id: "m3".into(),
                            context_window: 128000,
                            max_output: 8192,
                            reasoning: Some(CustomReasoningInput {
                                low: "low".into(),
                                medium: "medium".into(),
                                high: "high".into(),
                            }),
                        },
                    ],
                },
            )
            .unwrap();
        assert!(edited.docs.contains(&DocId::Agents));
        let catalog = writer.catalog().unwrap();
        assert_eq!(catalog.provider("custom-gw").unwrap().name, "Gateway Two");
        assert!(catalog.model("custom-gw/m1").is_none());
        let m3 = catalog.model("custom-gw/m3").expect("added model");
        assert_eq!(m3.reasoning_summary.as_deref(), Some("auto"));
        let settings = writer.load_settings().unwrap();
        assert_eq!(settings.provider_credentials["custom-gw"], "sk-gw");
        assert!(settings.disabled_models.contains("custom-gw/m2"));
        assert_eq!(settings.agents["default"].model_ref, "custom-gw/m3");

        let ack = writer.delete_custom_provider("custom-gw").unwrap();
        assert!(ack.docs.contains(&DocId::Agents));
        assert!(writer.catalog().unwrap().provider("custom-gw").is_none());
        let settings = writer.load_settings().unwrap();
        assert!(!settings.provider_credentials.contains_key("custom-gw"));
        assert!(settings.disabled_models.is_empty());
        assert_eq!(settings.agents["default"].model_ref, "");
        assert!(
            !std::fs::read_to_string(&file)
                .unwrap()
                .contains("custom-gw")
        );

        let missing = writer.delete_custom_provider("custom-gw").unwrap_err();
        assert!(missing.to_string().contains("does not exist"), "{missing}");
        crate::provider_catalog::store::forget(&db);
    }

    #[test]
    fn readding_a_custom_provider_after_file_loss_clears_stale_disabled_models() {
        let (_dir, db, writer) = writer_on_seed();
        let file = crate::provider_catalog::store::custom_catalog_path(&db);
        writer
            .add_custom_provider(&custom_input("gw", "https://gw.example/v1"))
            .unwrap();
        writer.set_model_enabled("custom-gw/m1", false).unwrap();
        std::fs::remove_file(&file).unwrap();
        crate::provider_catalog::store::forget(&db);

        writer
            .add_custom_provider(&custom_input("gw", "https://gw.example/v1"))
            .unwrap();
        let settings = writer.load_settings().unwrap();
        assert!(!settings.disabled_models.contains("custom-gw/m1"));
        crate::provider_catalog::store::forget(&db);
    }

    #[test]
    fn a_failed_custom_commit_restores_the_file_and_keeps_memory() {
        let (_dir, db, writer) = writer_on_seed();
        let file = crate::provider_catalog::store::custom_catalog_path(&db);
        // Break the database after the writer exists: the commit fails after
        // the custom file was written.
        std::fs::remove_file(&db).unwrap();
        std::fs::create_dir(&db).unwrap();
        assert!(
            writer
                .add_custom_provider(&custom_input("gw", "https://gw.example/v1"))
                .is_err()
        );
        assert!(!file.exists(), "the file is rolled back");
        assert!(writer.catalog().unwrap().provider("custom-gw").is_none());
        crate::provider_catalog::store::forget(&db);
    }

    #[test]
    fn a_custom_file_refused_at_startup_is_kept_as_bak() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("litecode.db");
        crate::provider_catalog::store::forget(&db);
        let file = crate::provider_catalog::store::custom_catalog_path(&db);
        std::fs::write(&file, "not = [valid").unwrap();
        crate::config::global_db::open(&db).unwrap();
        let writer = SettingsWriter::with_path(&db, Arc::new(TurnGuard::new()));
        assert!(writer.llm_view().unwrap().custom_catalog.error.is_some());

        writer
            .add_custom_provider(&custom_input("gw", "https://gw.example/v1"))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(file.with_extension("toml.bak")).unwrap(),
            "not = [valid"
        );
        assert_eq!(writer.llm_view().unwrap().custom_catalog.error, None);
        crate::provider_catalog::store::forget(&db);
    }

    #[test]
    fn model_switch_rejects_a_reference_the_catalog_does_not_declare() {
        let (_dir, _db, writer) = writer_with_catalog();
        let unknown = writer.set_model_enabled("main/ghost", false).unwrap_err();
        assert!(unknown.to_string().contains("main/ghost"), "{unknown}");
    }

    #[test]
    fn disabling_or_removing_provider_reconciles_and_clears_agent_models() {
        let (_dir, _db, writer) = writer_with_catalog();
        writer.write_provider_key("main", "sk-main").unwrap();
        writer.write_provider_key("other", "sk-other").unwrap();
        let mut settings = writer.load_settings().unwrap();
        assert_eq!(settings.agents["default"].model_ref, "main/default");

        // Disabling the agent's model switches it to the next runnable model and emits DocId::Agents.
        let ack = writer.set_model_enabled("main/default", false).unwrap();
        assert!(ack.docs.contains(&DocId::Agents));
        settings = writer.load_settings().unwrap();
        assert_eq!(settings.agents["default"].model_ref, "main/compact");

        // Removing the key for `main` moves the agent to `other/small`.
        let ack = writer.delete_provider_key("main").unwrap();
        assert!(ack.docs.contains(&DocId::Agents));
        settings = writer.load_settings().unwrap();
        assert_eq!(settings.agents["default"].model_ref, "other/small");

        // Removing the last key clears agent model_ref to empty (no stale model left behind).
        let ack = writer.delete_provider_key("other").unwrap();
        assert!(ack.docs.contains(&DocId::Agents));
        settings = writer.load_settings().unwrap();
        assert_eq!(settings.agents["default"].model_ref, "");

        // Adding a key back assigns the runnable fallback again.
        let ack = writer.write_provider_key("other", "sk-other-2").unwrap();
        assert!(ack.docs.contains(&DocId::Agents));
        settings = writer.load_settings().unwrap();
        assert_eq!(settings.agents["default"].model_ref, "other/small");

        // Disabling the last enabled model also clears agent model_ref.
        let ack = writer.set_model_enabled("other/small", false).unwrap();
        assert!(ack.docs.contains(&DocId::Agents));
        settings = writer.load_settings().unwrap();
        assert_eq!(settings.agents["default"].model_ref, "");
    }

    fn declared_rules() -> Vec<crate::permission::PolicyRule> {
        use crate::permission::{ArgMatcher, PermissionAction, PolicyRule};
        vec![PolicyRule {
            id: "outside_workspace".into(),
            when: ArgMatcher::PathOutsideWorkspace {
                name: "path".into(),
            },
            action: PermissionAction::Deny,
        }]
    }

    #[test]
    fn complex_json_schema_keywords_are_admitted_in_code_only_custom_tools() {
        let mut def = custom_def("code_probe", Vec::new());
        def.schema.properties = serde_json::json!({
            "item": { "$ref": "#/Item" }
        });
        validate_custom_definition("code_probe", &mut def)
            .expect("tolerant lowering admits complex JSON schema keywords");
    }

    fn custom_def(name: &str, rules: Vec<crate::permission::PolicyRule>) -> CustomToolDefinition {
        use crate::config::schema::ToolSchema;
        CustomToolDefinition {
            name: name.into(),
            description: String::new(),
            schema: ToolSchema {
                schema_type: "object".into(),
                properties: serde_json::json!({}),
                required: Vec::new(),
            },
            command: "demo".into(),
            args: Vec::new(),
            timeout: 120,
            rules,
            suite: None,
        }
    }

    fn dial_binding(preset: Option<ToolPreset>) -> AgentToolBinding {
        AgentToolBinding {
            enabled: true,
            preset: preset,
            allowed_tools: None,
        }
    }

    fn diagnostic(
        command: &str,
        suite: Option<&str>,
        rules: Vec<crate::permission::PolicyRule>,
    ) -> crate::config::schema::CustomToolDiagnostic {
        let def = CustomToolDefinition {
            name: "probe".into(),
            description: String::new(),
            schema: crate::config::schema::ToolSchema {
                schema_type: "object".into(),
                properties: serde_json::json!({}),
                required: Vec::new(),
            },
            command: command.into(),
            args: Vec::new(),
            timeout: 120,
            rules,
            suite: suite.map(str::to_string),
        };
        custom_definition_diagnostic("probe", &def, &HashMap::new(), "test", None)
            .expect("probe must be invalid")
    }

    #[test]
    fn custom_definition_diagnostics_name_the_field_and_fix() {
        let empty_cmd = diagnostic("", None, Vec::new());
        assert_eq!(empty_cmd.field, "command");

        let missing_suite = diagnostic("echo", Some("deck"), Vec::new());
        assert_eq!(missing_suite.field, "suite");

        let member_rules = diagnostic("echo", Some("deck"), declared_rules());
        assert_eq!(member_rules.field, "rules");
    }

    #[test]
    fn one_bad_definition_keeps_the_same_field_and_fix_across_sources() {
        let mut def = custom_def("probe", Vec::new());
        def.command.clear();
        let suites = HashMap::new();
        let settings = crate::config::settings_writer::custom_definition_diagnostic(
            "probe", &def, &suites, "settings", None,
        )
        .expect("empty command");
        let refresh = crate::config::settings_writer::custom_definition_diagnostic(
            "probe",
            &def,
            &suites,
            "refresh",
            Some(".litecode/custom_tools.json".into()),
        )
        .expect("empty command");
        assert_eq!(settings.field, refresh.field);
        assert_eq!(settings.expected, refresh.expected);
        assert_eq!(settings.fix, refresh.fix);
        assert_eq!(settings.actual, refresh.actual);
    }

    #[test]
    fn suite_member_validates_against_declared_suite() {
        let mut suites = HashMap::new();
        suites.insert(
            "deck".into(),
            CustomSuiteDefinition {
                label: "Deck".into(),
                rules: Vec::new(),
            },
        );
        let mut def = CustomToolDefinition {
            name: "probe".into(),
            description: String::new(),
            schema: crate::config::schema::ToolSchema {
                schema_type: "object".into(),
                properties: serde_json::json!({}),
                required: Vec::new(),
            },
            command: "echo".into(),
            args: Vec::new(),
            timeout: 120,
            rules: Vec::new(),
            suite: Some("deck".into()),
        };
        validate_custom_definition_with_suites("probe", &mut def, &suites)
            .expect("suite member without output_schema must validate");
    }

    #[test]
    fn custom_tool_name_cannot_equal_a_suite_name() {
        let mut suites = HashMap::new();
        suites.insert(
            "deck".into(),
            CustomSuiteDefinition {
                label: "Deck".into(),
                rules: Vec::new(),
            },
        );
        let mut def = custom_def("deck", Vec::new());
        let error = validate_custom_definition_with_suites("deck", &mut def, &suites)
            .expect_err("suite and tool names share one namespace");
        assert!(error.to_string().contains("custom suite"), "{error}");
    }

    #[test]
    fn custom_tool_cannot_claim_a_reserved_namespace() {
        for name in ["mcp_probe", "lsp_probe", "subagent_probe"] {
            let mut def = custom_def(name, Vec::new());
            let error = validate_custom_definition(name, &mut def)
                .expect_err("reserved namespace must be rejected");
            assert!(error.to_string().contains("namespaces"), "{error}");
        }
    }

    #[test]
    fn custom_tool_cannot_shadow_an_lsp_member() {
        let mut def = custom_def("hover", Vec::new());
        let error = validate_custom_definition("hover", &mut def)
            .expect_err("lsp member names are reserved");
        assert!(error.to_string().contains("builtin tool"), "{error}");
    }

    #[test]
    fn workspace_custom_tool_roundtrips_through_json() {
        let ws = TempDir::new().unwrap();
        let root = ws.path().to_path_buf();
        let mut def = custom_def("code_probe", Vec::new());
        validate_custom_definition("code_probe", &mut def).expect("valid custom tool");
        workspace::upsert_workspace_custom_tool(&root, def).unwrap();

        let loaded = workspace::read_workspace_custom_tools(&root).unwrap();
        assert_eq!(loaded.tools["code_probe"].command, "demo");
    }

    /// ISSUE-017 / WP-008: after a successful file write, a DB-side failure
    /// must restore the prior file bytes (no durable half-write).
    #[test]
    fn commit_mixed_restores_file_when_db_step_fails() {
        let (_dir, _db, writer) = writer_with_catalog();
        let ws = TempDir::new().unwrap();
        let root = ws.path().to_path_buf();
        let path = workspace::workspace_custom_tools_path(&root);
        workspace::upsert_workspace_custom_tool(&root, custom_def("demo", Vec::new())).unwrap();
        let before = std::fs::read(&path).expect("snapshot before write");

        let err = writer
            .commit_mixed(
                &[DocId::CustomToolsWorkspace, DocId::Agents],
                &root,
                &path,
                {
                    let root = root.clone();
                    move || workspace::delete_workspace_custom_tool(&root, "demo").map(|_| ())
                },
                |_settings| Err(LitecodeError::Config("injected replace_all failure".into())),
            )
            .expect_err("DB-side failure must surface");
        assert!(
            err.to_string().contains("injected replace_all failure"),
            "got: {err}"
        );
        let after = std::fs::read(&path).expect("file must still exist after restore");
        assert_eq!(
            after, before,
            "workspace file must be restored to pre-write bytes"
        );
        let restored = workspace::read_workspace_custom_tools(&root).unwrap();
        assert!(
            restored.tools.contains_key("demo"),
            "demo tool must be present again after restore"
        );
    }

    /// Same restore path when validate rejects the mutated settings.
    #[test]
    fn commit_mixed_restores_file_when_validate_fails() {
        let (_dir, _db, writer) = writer_with_catalog();
        let ws = TempDir::new().unwrap();
        let root = ws.path().to_path_buf();
        let path = workspace::workspace_mcp_path(&root);
        let def = McpServerDefinition {
            command: "echo".into(),
            ..Default::default()
        };
        workspace::upsert_workspace_mcp(&root, "demo_mcp", def).unwrap();
        let before = std::fs::read(&path).unwrap();

        let err = writer
            .commit_mixed(
                &[DocId::McpWorkspace, DocId::Agents],
                &root,
                &path,
                {
                    let root = root.clone();
                    move || workspace::delete_workspace_mcp(&root, "demo_mcp").map(|_| ())
                },
                |settings| {
                    // Empty tool id fails ConfigManager::validate.
                    if let Some(profile) = settings.agents.values_mut().next() {
                        profile.tools.insert(String::new(), dial_binding(None));
                    }
                    Ok(false)
                },
            )
            .expect_err("validate failure must surface");
        assert!(err.to_string().contains("empty tool binding"), "got: {err}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(
            workspace::read_workspace_mcp(&root)
                .unwrap()
                .servers
                .contains_key("demo_mcp")
        );
    }

    // ---- lockdown: the built-in agent set is closed ----

    fn agent_tool_rows(
        db: &std::path::Path,
        agent_id: &str,
    ) -> Vec<(String, bool, Option<String>)> {
        let conn = crate::config::global_db::open(db).expect("db");
        let mut stmt = conn
            .prepare(
                "SELECT tool_id, enabled, preset FROM agent_tools WHERE agent_id = ?1 ORDER BY tool_id",
            )
            .expect("stmt");
        stmt.query_map([agent_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)? != 0,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .expect("rows")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("collect")
    }

    #[test]
    fn write_agent_rejects_an_id_outside_the_spec() {
        let (_dir, _db, writer) = writer_with_catalog();
        let err = writer
            .write_agent(
                "brand_new",
                AgentProfile {
                    role: crate::config::schema::AgentRole::Primary,
                    ..AgentProfile::default()
                },
            )
            .expect_err("new agents are not accepted");
        assert!(err.to_string().contains("cannot be created"), "got: {err}");
        assert!(
            !writer
                .load_settings()
                .unwrap()
                .agents
                .contains_key("brand_new")
        );
    }

    #[test]
    fn delete_agent_is_always_refused() {
        let (_dir, _db, writer) = writer_with_catalog();
        for id in ["default", "anything"] {
            let err = writer.delete_agent(id).expect_err("deletes are refused");
            assert!(err.to_string().contains("cannot be deleted"), "got: {err}");
        }
        assert!(
            writer
                .load_settings()
                .unwrap()
                .agents
                .contains_key("default")
        );
    }

    #[test]
    fn write_agent_keeps_the_locked_spec_fields_and_the_users_non_core_intent() {
        let (_dir, db, writer) = writer_with_catalog();
        writer
            .write_provider_key("main", "sk-test")
            .expect("provider key");
        let spec = crate::config::global_db::builtin_agent("default").expect("spec");
        let binding = |enabled: bool, preset: Option<ToolPreset>| AgentToolBinding {
            enabled,
            preset,
            allowed_tools: None,
        };
        let mut tools: HashMap<String, AgentToolBinding> = HashMap::new();
        // Attempts to tamper with the locked surface.
        tools.insert("read".into(), binding(false, None));
        tools.insert("exec".into(), binding(true, Some(ToolPreset::Safe)));
        tools.insert("write".into(), binding(false, None));
        // Legitimate user intent: optional builtins and a custom/MCP binding.
        tools.insert("webfetch".into(), binding(false, None));
        tools.insert("lsp".into(), binding(true, None));
        tools.insert("mcp_probe".into(), binding(true, Some(ToolPreset::All)));

        writer
            .write_agent(
                "default",
                AgentProfile {
                    role: crate::config::schema::AgentRole::Subagent,
                    model_ref: "main/default".into(),
                    system_prompt: "HACKED".into(),
                    description: "x".into(),
                    tools,
                    allowed_subagents: vec!["general".into()],
                },
            )
            .expect("a built-in write is accepted");

        let loaded = writer.load_settings().expect("reload");
        let profile = &loaded.agents["default"];

        // Locked identity: straight from the spec.
        assert_eq!(profile.role, spec.role);
        assert_eq!(profile.system_prompt, spec.prompt_marker());
        assert_eq!(profile.description, spec.description);
        assert_eq!(profile.allowed_subagents, vec!["explore".to_string()]);
        // User state that the DB owns.
        assert_eq!(
            profile.model_ref, "main/default",
            "the model choice is user state"
        );

        // Locked core bindings survive a tampered request.
        assert!(profile.tools["read"].enabled, "core off must not stick");
        assert_eq!(profile.tools["read"].preset, Some(ToolPreset::All));
        assert_eq!(
            profile.tools["exec"].preset,
            Some(ToolPreset::All),
            "SAFE must not stick"
        );
        assert!(profile.tools["write"].enabled);

        // Non-core intent survives.
        assert!(
            !profile.tools["webfetch"].enabled,
            "an explicit optional builtin off sticks"
        );
        assert!(profile.tools["lsp"].enabled);
        assert!(profile.tools["mcp_probe"].enabled);

        // Only non-core rows reach the DB; the spec's core keys are dropped.
        let row_ids: Vec<String> = agent_tool_rows(&db, "default")
            .into_iter()
            .map(|(tool_id, _, _)| tool_id)
            .collect();
        assert_eq!(
            row_ids,
            vec![
                "mcp_probe".to_string(),
                "webfetch".to_string()
            ],
            "core bindings must not be persisted for a built-in agent"
        );
    }

    // ---- dual write domain + per-workspace runtime registry ----

    fn writer_with_registry() -> (TempDir, std::path::PathBuf, Arc<TurnGuardRegistry>, SettingsWriter) {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("litecode.db");
        crate::provider_catalog::store::forget(&db);
        let catalog = Arc::new(
            crate::provider_catalog::ProviderCatalog::parse(
                TEST_CATALOG,
                std::path::Path::new("provider-catalog.toml"),
            )
            .expect("test catalog"),
        );
        crate::provider_catalog::pin(&db, catalog);
        crate::config::global_db::open(&db).unwrap();
        let guards = Arc::new(TurnGuardRegistry::new());
        let writer = SettingsWriter::with_registry(&db, Arc::clone(&guards));
        (dir, db, guards, writer)
    }

    /// A busy workspace must not block the global domain.
    #[test]
    fn global_write_succeeds_while_workspace_turn_is_running() {
        let (_dir, _db, guards, writer) = writer_with_registry();
        let busy = PathBuf::from("E:/tmp/litecode-busy-ws");
        let guard = guards.for_workspace(&busy);
        guard.begin_turn();

        let mut events = writer.subscribe();
        let before = writer.current_revision();
        let ack = writer
            .commit_partial(&[DocId::Log], |settings| {
                settings.log.level = Some("info".into());
                Ok(false)
            })
            .expect("a workspace turn must not block a global write");
        assert_eq!(ack.generation, before + 1);
        assert_eq!(writer.current_revision(), before + 1);
        assert_eq!(
            writer.current_workspace_revision(&busy),
            0,
            "a global commit must not move a workspace cursor"
        );

        let event = events.try_recv().expect("a global commit broadcasts");
        assert_eq!(event.global_revision, before + 1);
        assert_eq!(event.workspace_revision, None);
        assert_eq!(event.workspace_root, None);
        assert!(!event.is_workspace());

        guard.end_turn();
    }

    /// Only the busy workspace is gated; a sibling workspace writes freely.
    #[test]
    fn workspace_write_blocks_only_busy_workspace() {
        let (_dir, _db, guards, writer) = writer_with_registry();
        let ws_a = TempDir::new().unwrap();
        let ws_b = TempDir::new().unwrap();
        let root_a = ws_a.path().to_path_buf();
        let root_b = ws_b.path().to_path_buf();

        let guard_a = guards.for_workspace(&root_a);
        guard_a.begin_turn();

        let blocked = writer
            .write_workspace_custom_tool(&root_a, "probe_a", custom_def("probe_a", Vec::new()))
            .expect_err("a busy workspace must refuse its own workspace write");
        assert!(
            blocked.to_string().contains("turn_in_progress"),
            "got: {blocked}"
        );

        let global_before = writer.current_revision();
        let ack = writer
            .write_workspace_custom_tool(&root_b, "probe_b", custom_def("probe_b", Vec::new()))
            .expect("a sibling workspace is not gated by A's turn");
        assert_eq!(ack.generation, 1);
        assert_eq!(writer.current_workspace_revision(&root_b), 1);
        assert_eq!(writer.current_workspace_revision(&root_a), 0);
        assert_eq!(
            writer.current_revision(),
            global_before,
            "a workspace commit must not move the global cursor"
        );

        guard_a.end_turn();
        writer
            .write_workspace_custom_tool(&root_a, "probe_a", custom_def("probe_a", Vec::new()))
            .expect("an idle workspace accepts its own write");
        assert_eq!(writer.current_workspace_revision(&root_a), 1);
        assert_eq!(writer.current_workspace_revision(&root_b), 1);
    }

    fn runtime_handle_at(
        root: &std::path::Path,
        db: &std::path::Path,
    ) -> crate::runtime::RuntimeHandle {
        use crate::config::resolved::{WorkspaceState, resolve_without_catalog};
        use crate::config::schema::{AgentProfile, AgentRole, GlobalSettings};

        let mut global = GlobalSettings::default();
        global.agents.insert(
            "default".into(),
            AgentProfile {
                role: AgentRole::Primary,
                model_ref: "default".into(),
                ..Default::default()
            },
        );
        let workspace_state = WorkspaceState::new(root);
        let resolved = resolve_without_catalog(global, workspace_state.clone());
        let workspace = crate::workspace::WorkspaceService::new(root.to_path_buf()).unwrap();
        let engines = Arc::new(crate::engines::WorkspaceEngines::new());
        let ide = crate::ide_base::IdeBaseHandle::new(
            workspace,
            Arc::clone(&engines),
            Arc::new(crate::terminal::TerminalHub::new()),
        );
        crate::runtime::RuntimeHandle::new(
            resolved,
            "default".into(),
            workspace_state,
            Arc::new(EngineManager::new()),
            engines,
            ide,
            Arc::new(AtomicU64::new(0)),
            db.join("global.db"),
        )
    }

    /// One runtime per workspace: the second registration must not displace the first.
    #[test]
    fn register_multiple_runtimes_without_overwriting() {
        let (_dir, db, _guards, writer) = writer_with_registry();
        let ws_a = TempDir::new().unwrap();
        let ws_b = TempDir::new().unwrap();
        let runtime_a = Arc::new(RwLock::new(runtime_handle_at(ws_a.path(), &db)));
        let runtime_b = Arc::new(RwLock::new(runtime_handle_at(ws_b.path(), &db)));

        writer.register_runtime(ws_a.path(), Arc::downgrade(&runtime_a));
        writer.register_runtime(ws_b.path(), Arc::downgrade(&runtime_b));

        let found_a = writer
            .runtime_for(ws_a.path())
            .expect("workspace A keeps its runtime");
        let found_b = writer
            .runtime_for(ws_b.path())
            .expect("workspace B keeps its runtime");
        assert!(Arc::ptr_eq(&found_a, &runtime_a));
        assert!(Arc::ptr_eq(&found_b, &runtime_b));
        assert!(!Arc::ptr_eq(&found_a, &found_b));

        writer.unregister_runtime(ws_b.path());
        assert!(writer.runtime_for(ws_b.path()).is_none());
        assert!(writer.runtime_for(ws_a.path()).is_some());
    }

    /// One commit sequence for both domains: the client revision never regresses.
    #[test]
    fn commit_revision_is_one_monotonic_sequence_across_domains() {
        let (_dir, _db, _guards, writer) = writer_with_registry();
        let ws = TempDir::new().unwrap();
        let root = ws.path().to_path_buf();
        let mut events = writer.subscribe();

        let ws_ack = writer
            .write_workspace_custom_tool(&root, "probe_a", custom_def("probe_a", Vec::new()))
            .expect("workspace write");
        let ws_event = events.try_recv().expect("a workspace commit broadcasts");
        assert_eq!(
            ws_ack.generation, ws_event.revision,
            "ack and event must carry one commit number"
        );
        assert_eq!(
            ws_event.global_revision, 0,
            "a workspace commit moves no global cursor"
        );

        let global_ack = writer
            .commit_partial(&[DocId::Log], |settings| {
                settings.log.level = Some("info".into());
                Ok(false)
            })
            .expect("global write");
        let global_event = events.try_recv().expect("a global commit broadcasts");
        assert_eq!(global_ack.generation, global_event.revision);
        assert!(
            global_event.revision > ws_event.revision,
            "revision must never regress"
        );

        let second = writer
            .write_workspace_custom_tool(&root, "probe_b", custom_def("probe_b", Vec::new()))
            .expect("second workspace write");
        let second_event = events.try_recv().expect("second workspace commit broadcasts");
        assert_eq!(second.generation, second_event.revision);
        assert!(second_event.revision > global_event.revision);
        assert_eq!(
            second_event.global_revision, global_event.global_revision,
            "a workspace commit after a global one still moves no global cursor"
        );
    }

    /// A private workspace edit must not write the DB or move the global cursor,
    /// so sibling workspaces never reload `global_db` because of it.
    #[test]
    fn private_workspace_commit_skips_the_global_domain() {
        let (_dir, db, _guards, writer) = writer_with_registry();
        let ws = TempDir::new().unwrap();
        let root = ws.path().to_path_buf();
        writer
            .write_workspace_custom_tool(&root, "probe_a", custom_def("probe_a", Vec::new()))
            .expect("workspace tool");
        let mut events = writer.subscribe();
        let global_before = writer.current_revision();
        let db_before = crate::config::global_db::load_global_from_path(&db).expect("settings");

        let ack = writer
            .delete_workspace_custom_tool(&root, "probe_a")
            .expect("delete a workspace-only tool");

        assert_eq!(
            writer.current_revision(),
            global_before,
            "a no-op DB side must not move the global cursor"
        );
        let event = events.try_recv().expect("the commit still broadcasts");
        assert_eq!(event.revision, ack.generation);
        assert_eq!(event.global_revision, global_before);
        assert!(
            !ack.docs.contains(&DocId::Agents) && !event.docs.contains(&DocId::Agents),
            "a no-op DB side ships no global doc"
        );
        assert_eq!(event.workspace_revision, Some(2));
        assert_eq!(
            crate::config::global_db::load_global_from_path(&db).expect("settings"),
            db_before,
            "the DB side was skipped"
        );
    }
}
