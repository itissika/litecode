use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::config::global_db::{self, RegisteredWorkspace};
use crate::config::workspace::load_workspace_state;
use crate::config::{ConfigManager, SettingsWriter, TurnGuardRegistry};
use crate::engines::WorkspaceEngines;
use crate::optional::EngineManager;
use crate::serve::roster::{DaemonRoster, DaemonRosterSnapshot, WorkspaceRoster};
use crate::serve::state::ServeState;

/// Process-level workspace & roster events, one broadcast for every mounted instance.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DaemonWorkspaceEvent {
    WorkspacesChanged {
        workspaces: Vec<WorkspaceListEntry>,
    },
    WorkspaceRoster {
        roster: WorkspaceRoster,
    },
    Unmounted {
        workspace_id: String,
        removed: bool,
    },
    SessionLifecycle {
        workspace_id: String,
        payload: serde_json::Value,
    },
    BotChanged {
        workspace_id: String,
        payload: serde_json::Value,
    },
}

/// Registry row merged with the live mount state.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceListEntry {
    pub workspace_id: String,
    pub root: String,
    pub display_name: String,
    pub last_opened_at: i64,
    pub pinned: bool,
    pub sort_index: i64,
    pub mounted: bool,
    pub active_turns: bool,
    /// The daemon's permanent default workspace: never unmountable, never removed.
    pub is_default: bool,
}

/// Hot-index LRU: `workspace_id -> last touch`, cap from env (default 2).
struct IndexResidency {
    cap: std::sync::atomic::AtomicUsize,
    hot: Mutex<HashMap<String, Instant>>,
}

impl IndexResidency {
    fn new() -> Self {
        Self {
            cap: std::sync::atomic::AtomicUsize::new(index_lru_max()),
            hot: Mutex::new(HashMap::new()),
        }
    }

    /// Test hook: residency cap without touching process-global env.
    fn set_cap(&self, cap: usize) {
        self.cap.store(cap.max(1), Ordering::Release);
    }

    fn cap(&self) -> usize {
        self.cap.load(Ordering::Acquire)
    }

    fn hot_map(&self) -> std::sync::MutexGuard<'_, HashMap<String, Instant>> {
        self.hot.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn touch(&self, workspace_id: &str) {
        self.hot_map()
            .insert(workspace_id.to_string(), Instant::now());
    }

    fn forget(&self, workspace_id: &str) {
        self.hot_map().remove(workspace_id);
    }

    /// Promote `keep`; return ids over the cap, oldest first, never `keep`.
    fn overflow(&self, keep: &str) -> Vec<String> {
        self.touch(keep);
        let mut hot = self.hot_map();
        let cap = self.cap();
        if hot.len() <= cap {
            return Vec::new();
        }
        let mut ordered: Vec<(String, Instant)> =
            hot.iter().map(|(id, at)| (id.clone(), *at)).collect();
        ordered.sort_by_key(|(_, at)| *at);
        let excess = ordered.len() - cap;
        let mut victims = Vec::new();
        for (id, _) in ordered {
            if victims.len() >= excess {
                break;
            }
            if id == keep {
                continue;
            }
            hot.remove(&id);
            victims.push(id);
        }
        victims
    }

    fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.hot_map().keys().cloned().collect();
        ids.sort();
        ids
    }
}

fn index_lru_max() -> usize {
    std::env::var("LITECODE_INDEX_LRU_MAX")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .unwrap_or(2)
        .max(1)
}

/// One mounted workspace: the instance plus the tasks that exist only while it
/// is mounted.
pub struct MountedWorkspace {
    pub state: ServeState,
    upkeep_tasks: Mutex<Vec<JoinHandle<()>>>,
    upkeep_started: AtomicBool,
}

impl MountedWorkspace {
    fn new(state: ServeState) -> Self {
        Self {
            state,
            upkeep_tasks: Mutex::new(Vec::new()),
            upkeep_started: AtomicBool::new(false),
        }
    }

    pub fn workspace_id(&self) -> &str {
        &self.state.workspace_id
    }

    pub fn root(&self) -> &Path {
        &self.state.workspace_root
    }

    /// True only for the first caller: upkeep is started exactly once per mount.
    pub fn mark_upkeep_started(&self) -> bool {
        !self.upkeep_started.swap(true, Ordering::AcqRel)
    }

    pub fn upkeep_started(&self) -> bool {
        self.upkeep_started.load(Ordering::Acquire)
    }

    pub fn push_tasks(&self, handles: Vec<JoinHandle<()>>) {
        self.upkeep_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(handles);
    }

    pub fn task_count(&self) -> usize {
        self.upkeep_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Every per-mount task dies with the mount; no ghost events after unmount.
    fn abort_tasks(&self) {
        let tasks = std::mem::take(
            &mut *self
                .upkeep_tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        for task in tasks {
            task.abort();
        }
    }
}

/// Process-level base for a multi-workspace serve process.
///
/// Holds only what is genuinely shared (engines, settings, guards) plus the
/// instance table. Everything workspace-local lives on [`ServeState`].
#[derive(Clone)]
pub struct DaemonState {
    pub engine_manager: Arc<EngineManager>,
    pub settings_writer: Arc<SettingsWriter>,
    pub turn_guards: Arc<TurnGuardRegistry>,
    pub auth_token: Option<String>,
    pub db_path: PathBuf,
    pub default_workspace_id: Option<String>,
    pub daemon_mode: bool,
    /// Agent the next mounted workspace starts from.
    pub default_agent: String,
    instances: Arc<RwLock<HashMap<String, Arc<MountedWorkspace>>>>,
    roster: Arc<DaemonRoster>,
    index_residency: Arc<IndexResidency>,
    lifecycle_tx: broadcast::Sender<DaemonWorkspaceEvent>,
    /// Process-wide RSS stream: one sampler for daemon + shared worker + mounts.
    stats_tx: Arc<watch::Sender<Option<crate::telemetry::MemorySample>>>,
    stats_sampler_started: Arc<AtomicBool>,
    engine_ipc: Arc<RwLock<Option<Arc<crate::serve::engine_ipc::DaemonEngineIpc>>>>,
}

impl DaemonState {
    pub fn new(
        engine_manager: Arc<EngineManager>,
        settings_writer: Arc<SettingsWriter>,
        turn_guards: Arc<TurnGuardRegistry>,
        auth_token: Option<String>,
        db_path: PathBuf,
        default_workspace_id: Option<String>,
        daemon_mode: bool,
    ) -> Self {
        let (lifecycle_tx, _) = broadcast::channel(256);
        let (stats_tx, _) = watch::channel(None);
        Self {
            engine_manager,
            settings_writer,
            turn_guards,
            auth_token,
            db_path,
            default_workspace_id,
            daemon_mode,
            default_agent: "default".to_string(),
            instances: Arc::new(RwLock::new(HashMap::new())),
            roster: Arc::new(DaemonRoster::new()),
            index_residency: Arc::new(IndexResidency::new()),
            lifecycle_tx,
            stats_tx: Arc::new(stats_tx),
            stats_sampler_started: Arc::new(AtomicBool::new(false)),
            engine_ipc: Arc::new(RwLock::new(None)),
        }
    }

    /// Adopt one already-built workspace instance into a DaemonState (used by tests and CLI serve).
    pub fn from_single_workspace(state: ServeState, turn_guards: Arc<TurnGuardRegistry>) -> Self {
        let (lifecycle_tx, _) = broadcast::channel(256);
        let (stats_tx, _) = watch::channel(None);
        let daemon = Self {
            engine_manager: Arc::clone(&state.engine_manager),
            settings_writer: Arc::clone(&state.settings_writer),
            turn_guards,
            auth_token: state.auth_token.clone(),
            db_path: state.settings_writer.db_path().to_path_buf(),
            default_workspace_id: Some(state.workspace_id.clone()),
            daemon_mode: false,
            default_agent: "default".to_string(),
            instances: Arc::new(RwLock::new(HashMap::new())),
            roster: Arc::new(DaemonRoster::new()),
            index_residency: Arc::new(IndexResidency::new()),
            lifecycle_tx,
            stats_tx: Arc::new(stats_tx),
            stats_sampler_started: Arc::new(AtomicBool::new(false)),
            engine_ipc: Arc::new(RwLock::new(None)),
        };
        // Same residency wiring as a daemon mount: one hook, one broker.
        daemon.wire_workspace_engines(&state.workspace_engines, &state.workspace_id);
        daemon.attach(state);
        daemon
    }

    /// Shared embed broker endpoint + index-LRU touch hook for one workspace.
    fn wire_workspace_engines(
        &self,
        workspace_engines: &Arc<WorkspaceEngines>,
        workspace_id: &str,
    ) {
        // Shared embed broker before reconcile: the worker inherits it at spawn.
        if let Some(broker) = self.engine_manager.embed_broker() {
            let (addr, token) = broker.endpoint();
            workspace_engines.set_embed_endpoint(addr, token);
        }
        // LRU touch hook: any index activity promotes this workspace.
        let daemon = self.clone();
        let hot_id = workspace_id.to_string();
        workspace_engines
            .code_search()
            .set_activity_hook(Arc::new(move || daemon.touch_workspace_index(&hot_id)));
    }

    pub fn get_mounted(&self, workspace_id: &str) -> Option<Arc<MountedWorkspace>> {
        self.instances
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(workspace_id)
            .cloned()
    }

    /// `Some(id)` looks up exactly that workspace. `None` falls back to the
    /// permanent default workspace, then to any live mount.
    pub fn resolve_instance(&self, workspace_id: Option<&str>) -> Option<ServeState> {
        if let Some(id) = workspace_id {
            return self.get_mounted(id).map(|mounted| mounted.state.clone());
        }
        if let Some(mounted) = self
            .default_workspace_id
            .as_deref()
            .and_then(|id| self.get_mounted(id))
        {
            return Some(mounted.state.clone());
        }
        // Fall back to any mounted workspace when default is absent (e.g. test harnesses).
        self.mounted_workspaces()
            .first()
            .map(|mounted| mounted.state.clone())
    }

    /// Every mounted workspace, default first then registry order.
    pub fn mounted_workspaces(&self) -> Vec<Arc<MountedWorkspace>> {
        let ordered: Vec<String> = match self.list_workspaces() {
            Ok(entries) => entries
                .into_iter()
                .filter(|entry| entry.mounted)
                .map(|entry| entry.workspace_id)
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "workspace registry unreadable; using live mounts only");
                let instances = self.instances.read().unwrap_or_else(|e| e.into_inner());
                let mut ids: Vec<String> = instances.keys().cloned().collect();
                ids.sort();
                ids
            }
        };
        ordered
            .into_iter()
            .filter_map(|id| self.get_mounted(&id))
            .collect()
    }

    /// Sync loaded sessions across every mounted workspace after a global LLM change.
    pub async fn sync_loaded_session_models(&self, docs: &[crate::config::DocId]) {
        if !docs.contains(&crate::config::DocId::Llm) {
            return;
        }
        for mounted in self.mounted_workspaces() {
            let (resolved, default_primary) = {
                let runtime = mounted
                    .state
                    .runtime
                    .read()
                    .unwrap_or_else(|e| e.into_inner());
                (
                    runtime.resolved.clone(),
                    runtime.desired_primary_agent().to_string(),
                )
            };
            mounted
                .state
                .service
                .sync_loaded_session_models(&resolved, &default_primary)
                .await;
        }
    }

    /// True process-wide aggregate RSS: this daemon, the shared embed worker and
    /// every mounted workspace's code-search worker + language servers, taken
    /// with one OS process-table snapshot.
    pub fn memory_sample(&self) -> crate::telemetry::MemorySample {
        let (embed_pids, lsp_pids) = {
            let instances = self.instances.read().unwrap_or_else(|e| e.into_inner());
            collect_daemon_pids(&self.engine_manager, &instances)
        };
        crate::telemetry::sample_memory(&embed_pids, &lsp_pids)
    }

    /// Subscribe to the daemon-wide memory telemetry stream.
    pub fn subscribe_stats(&self) -> watch::Receiver<Option<crate::telemetry::MemorySample>> {
        let rx = self.stats_tx.subscribe();
        self.ensure_stats_sampler();
        rx
    }

    /// One sampler per process: 5s ticks on the blocking pool, only while a WS
    /// subscriber is connected. It dies with the daemon, never with a mount.
    pub fn ensure_stats_sampler(&self) {
        if self
            .stats_sampler_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.stats_sampler_started.store(false, Ordering::SeqCst);
            return;
        };
        let weak_tx = Arc::downgrade(&self.stats_tx);
        let weak_instances = Arc::downgrade(&self.instances);
        let engine_manager = Arc::clone(&self.engine_manager);
        handle.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                let Some(tx) = weak_tx.upgrade() else {
                    break;
                };
                if tx.receiver_count() == 0 {
                    continue;
                }
                let Some(instances) = weak_instances.upgrade() else {
                    break;
                };
                let (embed_pids, lsp_pids) = {
                    let guard = instances.read().unwrap_or_else(|e| e.into_inner());
                    collect_daemon_pids(&engine_manager, &guard)
                };
                let started = Instant::now();
                let Ok(sample) = tokio::task::spawn_blocking(move || {
                    crate::telemetry::sample_memory(&embed_pids, &lsp_pids)
                })
                .await
                else {
                    continue;
                };
                let elapsed = started.elapsed();
                if elapsed > Duration::from_millis(500) {
                    tracing::warn!(
                        elapsed_ms = elapsed.as_millis() as u64,
                        "daemon memory_sample took longer than 500ms"
                    );
                }
                let _ = tx.send(Some(sample));
            }
        });
    }

    pub fn subscribe_workspace_events(&self) -> broadcast::Receiver<DaemonWorkspaceEvent> {
        self.lifecycle_tx.subscribe()
    }

    pub async fn hydrate_roster(&self) -> anyhow::Result<()> {
        self.roster.hydrate_all(self).await
    }

    pub async fn roster_snapshot(&self) -> anyhow::Result<DaemonRosterSnapshot> {
        self.roster.snapshot(self).await
    }

    pub async fn refresh_workspace_roster(
        &self,
        workspace_id: &str,
    ) -> anyhow::Result<Option<WorkspaceRoster>> {
        let roster = self.roster.refresh_mounted(self, workspace_id).await?;
        if let Some(ref roster) = roster {
            let _ = self.lifecycle_tx.send(DaemonWorkspaceEvent::WorkspaceRoster {
                roster: roster.clone(),
            });
        }
        Ok(roster)
    }

    pub fn notify_workspaces_changed(&self) {
        if let Ok(workspaces) = self.list_workspaces() {
            let _ = self
                .lifecycle_tx
                .send(DaemonWorkspaceEvent::WorkspacesChanged { workspaces });
        }
    }

    pub fn mounted_count(&self) -> usize {
        self.instances
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Any index activity promotes a workspace and cools whatever fell out.
    pub fn touch_workspace_index(&self, workspace_id: &str) {
        let victims = self.index_residency.overflow(workspace_id);
        if victims.is_empty() {
            return;
        }
        let daemon = self.clone();
        let run = move || daemon.cool_workspaces(victims);
        match tokio::runtime::Handle::try_current() {
            // Never block the query: cooling runs on a blocking task.
            Ok(handle) => {
                handle.spawn_blocking(run);
            }
            Err(_) => {
                std::thread::spawn(run);
            }
        }
    }

    /// Deterministic form: cool every hot workspace except `keep`, return ids.
    pub fn cool_lru_workspaces(&self, keep_workspace_id: &str) -> Vec<String> {
        let victims = self.index_residency.overflow(keep_workspace_id);
        self.cool_workspaces(victims.clone());
        victims
    }

    /// Currently hot workspace ids (sorted, for deterministic tests).
    pub fn hot_index_workspaces(&self) -> Vec<String> {
        self.index_residency.ids()
    }

    /// Test hook: shrink the hot-index cap without touching global env.
    pub fn set_index_lru_max_for_test(&self, cap: usize) {
        self.index_residency.set_cap(cap);
    }

    /// L2 IndexCold only: workers stay `Warm`, disk artifacts untouched.
    fn cool_workspaces(&self, victims: Vec<String>) {
        for workspace_id in victims {
            let Some(mounted) = self.get_mounted(&workspace_id) else {
                self.index_residency.forget(&workspace_id);
                continue;
            };
            match mounted.state.workspace_engines.cool_index() {
                Ok(true) => tracing::info!(workspace_id = %workspace_id, "index cooled (lru)"),
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(workspace_id = %workspace_id, error = %error, "index cool failed")
                }
            }
            self.index_residency.forget(&workspace_id);
        }
    }

    pub fn find_by_root(&self, root: &Path) -> Option<Arc<MountedWorkspace>> {
        let instances = self.instances.read().unwrap_or_else(|e| e.into_inner());
        instances
            .values()
            .find(|mounted| mounted.state.workspace_root == root)
            .cloned()
    }

    /// Start loopback LSP/Retrieval IPC servers once and wire endpoints into all mounted runtimes.
    pub async fn ensure_engine_ipc(
        &self,
    ) -> anyhow::Result<crate::serve::engine_ipc::EngineIpcEndpoints> {
        if let Some(existing) = self
            .engine_ipc
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|ipc| ipc.endpoints())
        {
            return Ok(existing);
        }
        let ipc = Arc::new(
            crate::serve::engine_ipc::DaemonEngineIpc::start_for_instances(Arc::clone(
                &self.instances,
            ))
            .await?,
        );
        let endpoints = ipc.endpoints();
        *self.engine_ipc.write().unwrap_or_else(|e| e.into_inner()) = Some(ipc);
        let mounted: Vec<Arc<MountedWorkspace>> = self
            .instances
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for m in mounted {
            m.state
                .runtime
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .set_engine_ipc(endpoints.clone());
        }
        Ok(endpoints)
    }

    fn attach(&self, state: ServeState) -> Arc<MountedWorkspace> {
        if let Some(endpoints) = self
            .engine_ipc
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|ipc| ipc.endpoints())
        {
            state
                .runtime
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .set_engine_ipc(endpoints);
        }
        let mounted = Arc::new(MountedWorkspace::new(state));
        let mut forwarders = Vec::with_capacity(3);
        if let Some(forwarder) = self.spawn_lifecycle_forwarder(&mounted) {
            forwarders.push(forwarder);
        }
        if let Some(forwarder) = self.spawn_roster_forwarder(&mounted) {
            forwarders.push(forwarder);
        }
        if let Some(forwarder) = self.spawn_bot_forwarder(&mounted) {
            forwarders.push(forwarder);
        }
        if !forwarders.is_empty() {
            mounted.push_tasks(forwarders);
        }
        let workspace_id = mounted.workspace_id().to_string();
        self.instances
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(workspace_id, Arc::clone(&mounted));
        mounted
    }

    /// Merge this workspace's lifecycle onto the daemon bus, tagged with its id.
    fn spawn_lifecycle_forwarder(
        &self,
        mounted: &Arc<MountedWorkspace>,
    ) -> Option<JoinHandle<()>> {
        let handle = match tokio::runtime::Handle::try_current() {
            Ok(handle) => handle,
            Err(_) => {
                tracing::warn!(
                    workspace_id = %mounted.workspace_id(),
                    "lifecycle forwarder skipped: no active tokio runtime"
                );
                return None;
            }
        };
        let daemon = self.clone();
        let tx = self.lifecycle_tx.clone();
        let service = Arc::clone(&mounted.state.service);
        let workspace_id = mounted.workspace_id().to_string();
        let mut rx = mounted.state.service.subscribe_lifecycle();
        Some(handle.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        let needs_refresh =
                            daemon.roster.apply_lifecycle(&workspace_id, &service, &event);
                        let payload =
                            crate::client_protocol::status_track::project_lifecycle(&service, &event);
                        let _ = tx.send(DaemonWorkspaceEvent::SessionLifecycle {
                            workspace_id: workspace_id.clone(),
                            payload,
                        });
                        if needs_refresh
                            && let Err(error) = daemon.refresh_workspace_roster(&workspace_id).await
                        {
                            tracing::warn!(
                                workspace_id = %workspace_id,
                                %error,
                                "daemon roster refresh after lifecycle failed"
                            );
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let _ = daemon.refresh_workspace_roster(&workspace_id).await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }))
    }

    /// Forward structural session/folder mutations into DaemonRoster and broadcast once.
    fn spawn_roster_forwarder(&self, mounted: &Arc<MountedWorkspace>) -> Option<JoinHandle<()>> {
        let handle = tokio::runtime::Handle::try_current().ok()?;
        let daemon = self.clone();
        let workspace_id = mounted.workspace_id().to_string();
        let mut rx = mounted.state.service.subscribe_roster_changes();
        Some(handle.spawn(async move {
            while rx.changed().await.is_ok() {
                if let Err(error) = daemon.refresh_workspace_roster(&workspace_id).await {
                    tracing::warn!(
                        workspace_id = %workspace_id,
                        %error,
                        "daemon roster refresh failed"
                    );
                }
            }
        }))
    }

    /// Forward bot CRUD across all mounted workspaces on the daemon bus (no WorkspaceLane needed).
    fn spawn_bot_forwarder(&self, mounted: &Arc<MountedWorkspace>) -> Option<JoinHandle<()>> {
        let handle = tokio::runtime::Handle::try_current().ok()?;
        let daemon = self.clone();
        let tx = self.lifecycle_tx.clone();
        let workspace_id = mounted.workspace_id().to_string();
        let mut rx = mounted.state.bots.subscribe();
        Some(handle.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        let needs_refresh = daemon.roster.apply_bot_event(&workspace_id, &event);
                        let payload = crate::client_protocol::project::bot_changed(&event);
                        let _ = tx.send(DaemonWorkspaceEvent::BotChanged {
                            workspace_id: workspace_id.clone(),
                            payload,
                        });
                        if needs_refresh {
                            let _ = daemon.refresh_workspace_roster(&workspace_id).await;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let _ = daemon.refresh_workspace_roster(&workspace_id).await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }))
    }

    /// Mount one workspace. Idempotent: a root already mounted is returned as is.
    pub fn mount_workspace(
        &self,
        root: PathBuf,
        session_id: Option<String>,
    ) -> anyhow::Result<Arc<MountedWorkspace>> {
        let root = normalize_root(&root);
        if let Some(existing) = self.find_by_root(&root) {
            return Ok(existing);
        }

        let global = ConfigManager::load_global_from(&self.db_path)?;
        let catalog = crate::provider_catalog::shared_for_db(&self.db_path)?;
        let workspace_state = load_workspace_state(Some(&root))?;
        let workspace_id = workspace_state.workspace_id.trim().to_string();
        if workspace_id.is_empty() {
            anyhow::bail!("workspace {} has no identity", root.display());
        }
        if let Some(existing) = self.get_mounted(&workspace_id) {
            return Ok(existing);
        }

        let resolved = ConfigManager::resolve(global, workspace_state.clone(), catalog);
        let workspace_engines = Arc::new(WorkspaceEngines::new());
        self.wire_workspace_engines(&workspace_engines, &workspace_id);
        workspace_engines.reconcile(&resolved);
        workspace_engines.path_index().attach(&root);
        let turn_guard = self.turn_guards.for_workspace(&root);
        let state = ServeState::with_project(
            resolved,
            self.default_agent.clone(),
            workspace_state,
            Arc::clone(&self.engine_manager),
            workspace_engines,
            session_id,
            self.auth_token.clone(),
            root.clone(),
            turn_guard,
            Arc::clone(&self.settings_writer),
        )?;

        let mounted = self.attach(state);
        let row = RegisteredWorkspace {
            workspace_id: workspace_id.clone(),
            root: root.to_string_lossy().to_string(),
            display_name: String::new(),
            last_opened_at: now_secs(),
            pinned: false,
            sort_index: 0,
            // Only the boot path promotes a row to default.
            is_default: false,
        };
        if let Err(error) = global_db::upsert_registered_workspace(&self.db_path, row) {
            // Bookkeeping only: a mount that works must not fail over it.
            tracing::warn!(workspace_id = %workspace_id, error = %error, "workspace registry upsert failed");
        }
        self.notify_workspaces_changed();
        Ok(mounted)
    }

    /// Unmount one workspace. Refused while a turn is in progress, and always
    /// refused for the default workspace.
    pub async fn unmount_workspace(
        &self,
        workspace_id: &str,
        remove_from_registry: bool,
    ) -> anyhow::Result<bool> {
        self.unmount_workspace_inner(workspace_id, remove_from_registry, false)
            .await
    }

    /// Unmount even mid-turn: shutdown and lease release must never be blocked.
    pub async fn unmount_workspace_force(
        &self,
        workspace_id: &str,
        remove_from_registry: bool,
    ) -> anyhow::Result<bool> {
        self.unmount_workspace_inner(workspace_id, remove_from_registry, true)
            .await
    }

    /// `remove_from_registry` forgets the row only — the folder is never touched.
    async fn unmount_workspace_inner(
        &self,
        workspace_id: &str,
        remove_from_registry: bool,
        force: bool,
    ) -> anyhow::Result<bool> {
        let Some(mounted) = self.get_mounted(workspace_id) else {
            if remove_from_registry
                && !force
                && self.default_workspace_id.as_deref() != Some(workspace_id)
            {
                let rows = global_db::load_workspace_registry(&self.db_path)?;
                if rows.iter().any(|r| r.workspace_id == workspace_id) {
                    let removed =
                        global_db::remove_registered_workspace(&self.db_path, workspace_id)?;
                    if removed {
                        self.roster.remove_workspace(workspace_id);
                        let _ = self.lifecycle_tx.send(DaemonWorkspaceEvent::Unmounted {
                            workspace_id: workspace_id.to_string(),
                            removed: true,
                        });
                        self.notify_workspaces_changed();
                    }
                    return Ok(removed);
                }
            }
            return Ok(false);
        };
        // The default workspace is the daemon's floor; only a forced teardown
        // (`shutdown_all`) may remove it.
        if !force && self.default_workspace_id.as_deref() == Some(workspace_id) {
            anyhow::bail!(
                "cannot_unmount_default_workspace: the default workspace cannot be unmounted"
            );
        }
        // A live turn owns its workspace: refuse unless forced.
        if !force && mounted.state.turn_guard.is_turn_in_progress() {
            anyhow::bail!("turn_in_progress");
        }
        let removed = self
            .instances
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(workspace_id);
        if removed.is_none() {
            return Ok(false);
        }
        self.index_residency.forget(workspace_id);
        mounted.abort_tasks();
        mounted.state.shutdown().await;
        if !self.turn_guards.remove_workspace(&mounted.state.workspace_root) {
            tracing::warn!(workspace_id = %workspace_id, "turn guard still active during unmount");
        }
        if remove_from_registry {
            global_db::remove_registered_workspace(&self.db_path, workspace_id)?;
            self.roster.remove_workspace(workspace_id);
        }
        let cold_roster = if remove_from_registry {
            None
        } else {
            self.roster.mark_cold(workspace_id)
        };
        let _ = self.lifecycle_tx.send(DaemonWorkspaceEvent::Unmounted {
            workspace_id: workspace_id.to_string(),
            removed: remove_from_registry,
        });
        self.notify_workspaces_changed();
        if let Some(roster) = cold_roster {
            let _ = self
                .lifecycle_tx
                .send(DaemonWorkspaceEvent::WorkspaceRoster { roster });
        }
        Ok(true)
    }

    /// Unmount everything, then stop the process-level engines.
    pub async fn shutdown_all(&self) {
        let ids: Vec<String> = self
            .instances
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        for id in ids {
            if let Err(error) = self.unmount_workspace_force(&id, false).await {
                tracing::warn!(workspace_id = %id, error = %error, "workspace unmount failed");
            }
        }
        if let Some(ipc) = self
            .engine_ipc
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            ipc.shutdown();
        }
        self.engine_manager.stop_all();
    }

    /// Registry ∪ live instances, default workspace first.
    pub fn list_workspaces(&self) -> anyhow::Result<Vec<WorkspaceListEntry>> {
        let rows = global_db::load_workspace_registry(&self.db_path)?;
        let instances = self.instances.read().unwrap_or_else(|e| e.into_inner());
        let default_id = self.default_workspace_id.as_deref();
        let active = |root: &Path| self.turn_guards.is_turn_in_progress(root);
        let mut entries: Vec<WorkspaceListEntry> = rows
            .iter()
            .map(|row| {
                let mounted = instances.get(&row.workspace_id);
                WorkspaceListEntry {
                    workspace_id: row.workspace_id.clone(),
                    root: row.root.clone(),
                    display_name: row.display_name.clone(),
                    last_opened_at: row.last_opened_at,
                    pinned: row.pinned,
                    sort_index: row.sort_index,
                    mounted: mounted.is_some(),
                    active_turns: mounted
                        .map(|mounted| active(&mounted.state.workspace_root))
                        .unwrap_or(false),
                    is_default: row.is_default || default_id == Some(row.workspace_id.as_str()),
                }
            })
            .collect();
        for (workspace_id, mounted) in instances.iter() {
            if rows.iter().any(|row| &row.workspace_id == workspace_id) {
                continue;
            }
            entries.push(WorkspaceListEntry {
                workspace_id: workspace_id.clone(),
                root: mounted.state.workspace_root.to_string_lossy().to_string(),
                display_name: global_db::default_display_name(&mounted.state.workspace_root.to_string_lossy()),
                last_opened_at: 0,
                pinned: false,
                sort_index: i64::MAX,
                mounted: true,
                active_turns: active(&mounted.state.workspace_root),
                is_default: default_id == Some(workspace_id.as_str()),
            });
        }
        // The default workspace is never dropped and always leads the rail.
        entries.sort_by_key(|entry| (!entry.is_default, entry.sort_index));
        Ok(entries)
    }
}

/// Collect unique tracked worker/LSP PIDs so OS sampling runs without holding the instances lock.
fn collect_daemon_pids(
    engine_manager: &EngineManager,
    instances: &HashMap<String, Arc<MountedWorkspace>>,
) -> (Vec<u32>, Vec<u32>) {
    let mut embed_pids: Vec<u32> = engine_manager.embed_worker_pid().into_iter().collect();
    let mut lsp_pids: Vec<u32> = Vec::new();
    for mounted in instances.values() {
        let engines = &mounted.state.workspace_engines;
        embed_pids.extend(engines.code_search().worker_pid());
        lsp_pids.extend(engines.lsp_hub().language_server_pids());
    }
    embed_pids.sort_unstable();
    embed_pids.dedup();
    lsp_pids.sort_unstable();
    lsp_pids.dedup();
    (embed_pids, lsp_pids)
}

/// Canonical root without the Windows verbatim prefix, so mounted roots compare
/// equal to the strings the registry stores.
fn normalize_root(root: &Path) -> PathBuf {
    let path = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    match path.to_string_lossy().strip_prefix(r"\\?\") {
        Some(stripped) => PathBuf::from(stripped),
        None => path,
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolate_home() -> crate::config::workspace_identity::test_home::HomeGuard {
        crate::config::workspace_identity::test_home::isolate_home()
    }

    fn daemon_for(db: &Path) -> (DaemonState, Arc<TurnGuardRegistry>) {
        ConfigManager::load_global_from(db).expect("seed");
        let engine_manager = Arc::new(EngineManager::new());
        let turn_guards = Arc::new(TurnGuardRegistry::new());
        let mut writer = SettingsWriter::with_registry(db, Arc::clone(&turn_guards));
        writer.set_engine_manager(Arc::clone(&engine_manager));
        let daemon = DaemonState::new(
            engine_manager,
            Arc::new(writer),
            Arc::clone(&turn_guards),
            None,
            db.to_path_buf(),
            None,
            true,
        );
        (daemon, turn_guards)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_workspaces_stay_isolated_and_unmount_is_per_workspace() {
        let _home = isolate_home();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("litecode.db");
        let (daemon, turn_guards) = daemon_for(&db);

        let root_a = dir.path().join("workspace-a");
        let root_b = dir.path().join("workspace-b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        std::fs::write(root_a.join("keep.txt"), b"user data").unwrap();

        // Nothing is mounted yet, so there is nothing to resolve.
        assert!(daemon.resolve_instance(None).is_none());

        let mut events = daemon.subscribe_workspace_events();
        let mounted_a = daemon.mount_workspace(root_a.clone(), None).unwrap();
        let mounted_b = daemon.mount_workspace(root_b.clone(), None).unwrap();
        assert!(matches!(
            events.try_recv().expect("mount event"),
            DaemonWorkspaceEvent::WorkspacesChanged { .. }
        ));

        let id_a = mounted_a.state.workspace_id.clone();
        let id_b = mounted_b.state.workspace_id.clone();
        assert_ne!(id_a, id_b, "distinct workspaces, distinct ids");
        assert_ne!(
            mounted_a.state.sessions.db_path(),
            mounted_b.state.sessions.db_path(),
            "each workspace owns its own sessions.db"
        );
        assert!(
            !Arc::ptr_eq(&mounted_a.state.turn_guard, &mounted_b.state.turn_guard),
            "a turn in A must not gate B"
        );
        assert_eq!(turn_guards.active_workspaces(), 2);
        assert_eq!(daemon.mounted_count(), 2);
        assert_eq!(
            daemon.mount_workspace(root_a.clone(), None).unwrap().state.workspace_id,
            id_a,
            "mounting the same root twice is idempotent"
        );

        let listed = daemon.list_workspaces().unwrap();
        assert_eq!(listed.len(), 2, "both mounts are registered");
        assert!(listed.iter().all(|entry| entry.mounted));

        drop(mounted_a);
        drop(mounted_b);
        assert!(daemon.unmount_workspace(&id_a, true).await.unwrap());
        assert_eq!(daemon.mounted_count(), 1);
        assert!(daemon.get_mounted(&id_b).is_some(), "B is untouched");

        // A's lease is released, B still holds its own.
        assert!(
            crate::session::WorkspaceWriteLease::acquire(&root_a.join(".litecode")).is_ok(),
            "unmounting A must release its write lease"
        );
        assert!(
            crate::session::WorkspaceWriteLease::acquire(&root_b.join(".litecode")).is_err(),
            "B keeps its lease"
        );
        // Removing the registry row never deletes the folder.
        assert!(root_a.join("keep.txt").is_file());
        assert!(root_a.join(".litecode").is_dir());
        let mut saw_unmounted = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                &event,
                DaemonWorkspaceEvent::Unmounted { workspace_id, removed: true } if workspace_id == &id_a
            ) {
                saw_unmounted = true;
            }
        }
        assert!(saw_unmounted, "unmount is broadcast on the daemon bus");

        daemon.shutdown_all().await;
        assert_eq!(daemon.mounted_count(), 0);
        assert_eq!(turn_guards.active_workspaces(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_default_workspace_leads_the_rail_and_cannot_be_unmounted() {
        let _home = isolate_home();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("litecode.db");
        let (mut daemon, _turn_guards) = daemon_for(&db);

        let root = dir.path().join("default-workspace");
        std::fs::create_dir_all(&root).unwrap();
        let mounted = daemon.mount_workspace(root, None).unwrap();
        let id = mounted.state.workspace_id.clone();
        daemon.default_workspace_id = Some(id.clone());

        // An unnamed request lands on the default workspace.
        assert_eq!(daemon.resolve_instance(None).unwrap().workspace_id, id);
        let listed = daemon.list_workspaces().unwrap();
        assert!(listed[0].is_default, "the default workspace leads the rail");
        assert_eq!(listed[0].workspace_id, id);
        assert_eq!(listed.iter().filter(|entry| entry.is_default).count(), 1);

        let error = daemon.unmount_workspace(&id, true).await.unwrap_err();
        assert!(error.to_string().contains("cannot_unmount_default_workspace"));
        assert!(daemon.get_mounted(&id).is_some(), "still mounted");

        // A forced teardown is the only way out.
        assert!(daemon.unmount_workspace_force(&id, false).await.unwrap());
        assert_eq!(daemon.mounted_count(), 0);
    }
}
