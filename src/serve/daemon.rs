use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::config::global_db::{self, RegisteredWorkspace};
use crate::config::workspace::{WarmSnapshot, load_workspace_state_with};
use crate::config::{ConfigManager, SettingsWriter, TurnGuardRegistry};
use crate::engines::WorkspaceEngines;
use crate::optional::EngineManager;
use crate::serve::state::ServeState;

/// Process-level workspace lifecycle, one broadcast for every mounted instance.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DaemonWorkspaceEvent {
    Mounted { workspace_id: String, root: String },
    Unmounted { workspace_id: String },
    SessionLifecycle {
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
    index_residency: Arc<IndexResidency>,
    lifecycle_tx: broadcast::Sender<DaemonWorkspaceEvent>,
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
            index_residency: Arc::new(IndexResidency::new()),
            lifecycle_tx,
        }
    }

    /// Zero-friction adoption of one already-built instance (single-workspace
    /// serve, integration tests).
    pub fn from_single_workspace(state: ServeState, turn_guards: Arc<TurnGuardRegistry>) -> Self {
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
            index_residency: Arc::new(IndexResidency::new()),
            lifecycle_tx: broadcast::channel(256).0,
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
    /// default **only** outside daemon mode: a daemon never guesses.
    pub fn resolve_instance(&self, workspace_id: Option<&str>) -> Option<ServeState> {
        let id = match workspace_id {
            Some(id) => id,
            None if self.daemon_mode => return None,
            None => self.default_workspace_id.as_deref()?,
        };
        self.get_mounted(id).map(|mounted| mounted.state.clone())
    }

    pub fn subscribe_workspace_events(&self) -> broadcast::Receiver<DaemonWorkspaceEvent> {
        self.lifecycle_tx.subscribe()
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

    fn find_by_root(&self, root: &Path) -> Option<Arc<MountedWorkspace>> {
        let instances = self.instances.read().unwrap_or_else(|e| e.into_inner());
        instances
            .values()
            .find(|mounted| mounted.state.workspace_root == root)
            .cloned()
    }

    fn attach(&self, state: ServeState) -> Arc<MountedWorkspace> {
        let mounted = Arc::new(MountedWorkspace::new(state));
        if let Some(forwarder) = self.spawn_lifecycle_forwarder(&mounted) {
            mounted.push_tasks(vec![forwarder]);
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
        let tx = self.lifecycle_tx.clone();
        let service = Arc::clone(&mounted.state.service);
        let workspace_id = mounted.workspace_id().to_string();
        let mut rx = mounted.state.service.subscribe_lifecycle();
        Some(handle.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        let payload =
                            crate::client_protocol::status_track::project_lifecycle(&service, &event);
                        // No subscriber is not an error: the mount outlives them.
                        let _ = tx.send(DaemonWorkspaceEvent::SessionLifecycle {
                            workspace_id: workspace_id.clone(),
                            payload,
                        });
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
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
        let workspace_state = load_workspace_state_with(Some(&root), WarmSnapshot::Deferred)?;
        let workspace_id = workspace_state.workspace_id.trim().to_string();
        if workspace_id.is_empty() {
            anyhow::bail!("workspace {} has no identity", root.display());
        }
        if let Some(existing) = self.get_mounted(&workspace_id) {
            return Ok(existing);
        }

        let resolved = ConfigManager::resolve(global, workspace_state.clone(), catalog);
        // Shared engines (websearch endpoint) need the mount's settings.
        self.engine_manager.defer_reconcile(&resolved);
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
        };
        if let Err(error) = global_db::upsert_registered_workspace(&self.db_path, row) {
            // Bookkeeping only: a mount that works must not fail over it.
            tracing::warn!(workspace_id = %workspace_id, error = %error, "workspace registry upsert failed");
        }
        let _ = self.lifecycle_tx.send(DaemonWorkspaceEvent::Mounted {
            workspace_id,
            root: root.to_string_lossy().to_string(),
        });
        Ok(mounted)
    }

    /// Unmount one workspace. Refused while a turn is in progress.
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
            return Ok(false);
        };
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
        }
        let _ = self.lifecycle_tx.send(DaemonWorkspaceEvent::Unmounted {
            workspace_id: workspace_id.to_string(),
        });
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
        self.engine_manager.stop_all();
    }

    /// Registry ∪ live instances, with the mount state attached.
    pub fn list_workspaces(&self) -> anyhow::Result<Vec<WorkspaceListEntry>> {
        let rows = global_db::load_workspace_registry(&self.db_path)?;
        let instances = self.instances.read().unwrap_or_else(|e| e.into_inner());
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
            });
        }
        Ok(entries)
    }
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

    fn isolate_home() -> crate::session::snapshot_paths::test_home::HomeGuard {
        crate::session::snapshot_paths::test_home::isolate_home()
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

        // A daemon never guesses a default workspace.
        assert!(daemon.resolve_instance(None).is_none());

        let mut events = daemon.subscribe_workspace_events();
        let mounted_a = daemon.mount_workspace(root_a.clone(), None).unwrap();
        let mounted_b = daemon.mount_workspace(root_b.clone(), None).unwrap();
        assert!(matches!(
            events.try_recv().expect("mount event"),
            DaemonWorkspaceEvent::Mounted { .. }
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
            if matches!(&event, DaemonWorkspaceEvent::Unmounted { workspace_id } if workspace_id == &id_a) {
                saw_unmounted = true;
            }
        }
        assert!(saw_unmounted, "unmount is broadcast on the daemon bus");

        daemon.shutdown_all().await;
        assert_eq!(daemon.mounted_count(), 0);
        assert_eq!(turn_guards.active_workspaces(), 0);
    }
}
