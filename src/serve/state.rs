use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use axum::extract::FromRef;
use tokio::sync::{Mutex, watch};

use crate::apps::AppService;
use crate::config::settings_writer::SettingsChangedEvent;
use crate::config::{ResolvedConfig, SettingsWriter, TurnGuard, WorkspaceState};
use crate::engines::WorkspaceEngines;
use crate::ide_base::IdeBaseHandle;
use crate::optional::EngineManager;
use crate::runtime::RuntimeHandle;
use crate::session::{SessionManager, SessionService, WorkspaceWriteLease};
use crate::terminal::TerminalHub;
use crate::workspace::{WorkspaceService, WorkspaceWatcher};

#[derive(Clone)]
pub struct ServeState {
    /// Stable workspace identity this instance serves.
    pub workspace_id: String,
    /// Normalized root this instance owns.
    pub workspace_root: std::path::PathBuf,
    /// Shared IDE service graph; the single ownership boundary for IDE services.
    pub ide: Arc<IdeBaseHandle>,
    pub runtime: Arc<RwLock<RuntimeHandle>>,
    pub engine_manager: Arc<EngineManager>,
    pub workspace_engines: Arc<WorkspaceEngines>,
    pub terminal_hub: Arc<TerminalHub>,
    pub session_id: Option<String>,
    pub auth_token: Option<String>,
    pub workspace: Arc<WorkspaceService>,
    pub apps: Arc<AppService>,
    pub turn_guard: Arc<TurnGuard>,
    /// Writer/reader infrastructure only; UI session operations use `service`.
    pub(crate) sessions: Arc<SessionManager>,
    pub service: Arc<SessionService>,
    pub settings_writer: Arc<SettingsWriter>,
    /// Workspace bot directory. The runtime also holds a handle for tool
    /// injection; this field is the websocket/event and RPC entry point.
    pub bots: Arc<crate::bot::BotService>,
    pub watcher: Arc<Mutex<Option<Arc<WorkspaceWatcher>>>>,
    /// Cross-process exclusive write lease; `shutdown` takes it out.
    pub workspace_lock: Arc<std::sync::Mutex<Option<WorkspaceWriteLease>>>,
    /// Process-level shared memory telemetry stream (1 background sampler per
    /// serve process on `spawn_blocking`, fanned out to all WS connections).
    stats_tx: Arc<watch::Sender<Option<crate::telemetry::MemorySample>>>,
    stats_sampler_started: Arc<AtomicBool>,
}

impl ServeState {
    pub fn new(
        resolved: ResolvedConfig,
        agent_name: String,
        workspace_state: WorkspaceState,
        engine_manager: Arc<EngineManager>,
        workspace_engines: Arc<WorkspaceEngines>,
        session_id: Option<String>,
        auth_token: Option<String>,
        turn_guard: Arc<TurnGuard>,
        settings_writer: Arc<SettingsWriter>,
    ) -> anyhow::Result<Self> {
        let project = workspace_state.workspace_root.clone();
        Self::with_project(
            resolved,
            agent_name,
            workspace_state,
            engine_manager,
            workspace_engines,
            session_id,
            auth_token,
            project,
            turn_guard,
            settings_writer,
        )
    }

    /// Build serve state rooted at an explicit project path (tests).
    pub fn with_project(
        resolved: ResolvedConfig,
        agent_name: String,
        workspace_state: WorkspaceState,
        engine_manager: Arc<EngineManager>,
        workspace_engines: Arc<WorkspaceEngines>,
        session_id: Option<String>,
        auth_token: Option<String>,
        project: std::path::PathBuf,
        turn_guard: Arc<TurnGuard>,
        settings_writer: Arc<SettingsWriter>,
    ) -> anyhow::Result<Self> {
        // Snapshot the sessions DB path up front: `workspace_state` is moved
        // into `RuntimeHandle::new` below, so we cannot borrow it afterwards.
        let workspace_id = workspace_state.workspace_id.clone();
        let workspace_root = workspace_state.workspace_root.clone();
        let sessions_db_path = workspace_state.paths.sessions_db.clone();
        let litecode_dir = sessions_db_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| workspace_state.workspace_root.join(".litecode"));
        let workspace_lock = WorkspaceWriteLease::acquire(&litecode_dir).map_err(|e| {
            anyhow::anyhow!(
                "cannot lock workspace at {} ({e}). Close any other Litecode window using this folder, then retry.",
                litecode_dir.display()
            )
        })?;
        let session_data = crate::session::SessionData::open(&workspace_lock, &sessions_db_path)
            .map_err(|e| {
                anyhow::anyhow!(
                    "cannot open sessions.db at {} ({e})",
                    sessions_db_path.display()
                )
            })?;
        // WP-166: snapshot maintenance (and the snapshot-repo warm) run in the
        // background after bind, under workspace_snapshot_lock — see
        // `serve::router::spawn_snapshot_upkeep`.
        let workspace = WorkspaceService::new(project.clone())?;
        let app_global_data = settings_writer
            .db_path()
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| project.join(".litecode").join("apps-global"));
        let apps = AppService::new(project.clone(), app_global_data);
        let terminal_hub = Arc::new(TerminalHub::new());
        let ide = IdeBaseHandle::new(
            Arc::clone(&workspace),
            Arc::clone(&workspace_engines),
            Arc::clone(&terminal_hub),
        );
        let global_revision = settings_writer.global_revision_handle();
        let workspace_revision = settings_writer.workspace_revision_handle(&project);
        let runtime = RuntimeHandle::new(
            resolved,
            agent_name,
            workspace_state,
            Arc::clone(&engine_manager),
            Arc::clone(&workspace_engines),
            Arc::clone(&ide),
            global_revision,
            settings_writer.db_path().to_path_buf(),
        )
        .with_workspace_revision(workspace_revision);
        runtime.set_apps(Arc::clone(&apps));
        let subagent_hub = Arc::clone(&runtime.subagent_hub);
        let runtime = Arc::new(RwLock::new(runtime));
        settings_writer.register_runtime(&project, Arc::downgrade(&runtime));
        let sessions = Arc::new(SessionManager::from_data(turn_guard.clone(), session_data));
        let service = Arc::new(SessionService::new(Arc::clone(&sessions)));
        // Bot identities are a workspace-local product layer above the session
        // service. The registry lives next to sessions.db; the runtime only
        // receives a handle for tool injection and turn delivery.
        let bot_registry_path = sessions_db_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| project.join(".litecode"))
            .join("bots.json");
        let bots = Arc::new(crate::bot::BotService::new(
            Arc::clone(&service),
            Arc::clone(&settings_writer),
            Some(Arc::downgrade(&runtime)),
            project.to_string_lossy().to_string(),
            bot_registry_path,
        )?);
        runtime
            .write()
            .expect("runtime lock")
            .set_bots(Arc::clone(&bots));
        {
            // Both handles are weak on purpose. RuntimeHandle owns BotService,
            // and BotService owns this runner; a strong handle to either one
            // would keep the whole workspace graph alive after ServeState drops.
            let weak_runtime = Arc::downgrade(&runtime);
            let weak_bots = Arc::downgrade(&bots);
            let runner_root = project.clone();
            bots.set_turn_runner(Arc::new(move |session_id: &str| {
                let Some(runtime) = weak_runtime.upgrade() else {
                    return;
                };
                let Some(bots) = weak_bots.upgrade() else {
                    return;
                };
                let snapshot = runtime.read().expect("runtime lock").clone();
                let service = Arc::clone(bots.service());
                let decision = crate::runtime::pending_auto_turn::try_begin_pending_flush(
                    &snapshot,
                    &service,
                    &runner_root,
                    session_id,
                );
                crate::runtime::pending_auto_turn::spawn_prepared_pending_flush(
                    &snapshot, &service, decision,
                );
            }));
        }
        // WP-091 R8: parent status_changed via Runtime's TurnStatusHook.
        crate::client_protocol::status_track::install_parent_status_hook(&service);
        workspace_engines.set_session_reader(sessions.reader());
        subagent_hub.attach_service(Arc::clone(&service));
        crate::runtime::bash_auto_turn::install_idle_auto_turn(
            Arc::clone(&terminal_hub),
            Arc::clone(&runtime),
            Arc::clone(&service),
            project.clone(),
        );
        crate::runtime::subagent_auto_turn::install_subagent_auto_turn(
            Arc::clone(&subagent_hub),
            Arc::clone(&runtime),
            Arc::clone(&service),
            project.clone(),
        );
        crate::runtime::pending_auto_turn::install_pending_flush(
            Arc::clone(&runtime),
            Arc::clone(&service),
            project.clone(),
        );
        {
            let service = Arc::clone(&service);
            let hub = Arc::clone(&terminal_hub);
            terminal_hub
                .jobs
                .set_jobs_changed_handler(Arc::new(move |session_id: String| {
                    let snapshot = hub.jobs.wire_snapshot(&session_id);
                    let _ = service.publish_internal(
                        &session_id,
                        crate::runtime::observer::InternalEvent::BashJobs { snapshot },
                    );
                }));
        }
        let (stats_tx, _stats_rx) = watch::channel(None);
        Ok(Self {
            workspace_id,
            workspace_root,
            ide,
            runtime,
            engine_manager,
            workspace_engines,
            terminal_hub,
            session_id,
            auth_token,
            workspace,
            apps,
            turn_guard: turn_guard.clone(),
            sessions,
            service,
            settings_writer,
            bots,
            watcher: Arc::new(Mutex::new(None)),
            workspace_lock: Arc::new(std::sync::Mutex::new(Some(workspace_lock))),
            stats_tx: Arc::new(stats_tx),
            stats_sampler_started: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Subscribe to the process-wide shared memory telemetry stream.
    ///
    /// Lazily starts a single background sampler task (offloaded to
    /// `spawn_blocking` every 2s only while at least one WS subscriber is
    /// connected). Exits automatically when `ServeState` is dropped.
    pub fn subscribe_stats(&self) -> watch::Receiver<Option<crate::telemetry::MemorySample>> {
        let rx = self.stats_tx.subscribe();
        self.ensure_stats_sampler();
        rx
    }

    fn ensure_stats_sampler(&self) {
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
        let engines = Arc::clone(&self.workspace_engines);
        handle.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(2));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                let Some(tx) = weak_tx.upgrade() else {
                    break;
                };
                if tx.receiver_count() == 0 {
                    continue;
                }
                let engines = Arc::clone(&engines);
                let started = Instant::now();
                let Ok(sample) =
                    tokio::task::spawn_blocking(move || engines.memory_sample()).await
                else {
                    continue;
                };
                let elapsed = started.elapsed();
                if elapsed > Duration::from_millis(500) {
                    tracing::warn!(
                        elapsed_ms = elapsed.as_millis() as u64,
                        "shared memory_sample took longer than 500ms"
                    );
                }
                let _ = tx.send(Some(sample));
            }
        });
    }

    pub fn settings_revision(&self) -> u64 {
        self.settings_writer.current_revision()
    }

    pub fn subscribe_settings(&self) -> tokio::sync::broadcast::Receiver<SettingsChangedEvent> {
        self.settings_writer.subscribe()
    }

    pub fn runtime_snapshot(&self) -> RuntimeHandle {
        self.runtime.read().expect("runtime lock").clone()
    }

    /// Close every resource this workspace owns, then release the lease.
    pub async fn shutdown(&self) {
        if let Some(watcher) = self.watcher.lock().await.take() {
            drop(watcher);
        }
        self.service.shutdown_cleanup().await;
        let mcp_pool = self.runtime.read().expect("runtime lock").mcp_pool.clone();
        mcp_pool.stop_all().await;
        self.workspace_engines.shutdown_workspace();
        self.apps.stop_all();
        self.settings_writer.unregister_runtime(&self.workspace_root);
        // Lease first: remounting the same folder must not wait for Arc drops.
        if let Ok(mut lease) = self.workspace_lock.lock() {
            let _ = lease.take();
        }
    }
}

impl FromRef<ServeState> for Arc<WorkspaceService> {
    fn from_ref(state: &ServeState) -> Self {
        state.workspace.clone()
    }
}

impl FromRef<ServeState> for Arc<SettingsWriter> {
    fn from_ref(state: &ServeState) -> Self {
        state.settings_writer.clone()
    }
}
