use std::collections::HashMap;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use fs2::FileExt;
use litecode_lsp::{EmbeddedLsp, LspQueryRequest};
use litecode_retrieval::code_search::{
    CodeEngineFacts, code_corpus_progress, probe_embedding_model,
};
use litecode_retrieval::embed_service::EmbedBroker;
use litecode_retrieval::lap::canon_abs_lossy;
use litecode_retrieval::{
    CodeSearchEngine, CodeSearchRequest, CodeSearchResponse, DaemonGlobalStatus, EmbedWorkerView,
    EngineStatusSnapshot, LspEngineDetailView, LspInstallProgressView, LspInstallTaskView,
    MAX_TOP_K, RetrievalEngineDetailView, RetrievalEngineState,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::config::{
    CliOverrides, EffectiveToolsConfig, embedding_model_ready, engine_discovery_path,
    engine_lock_path, is_unsafe_index_root, read_global_tools_config, resolve_tools_config,
};
use crate::daemon::protocol::{
    ENGINE_PROTOCOL_VERSION, ERR_CANCELLED, ERR_INTERNAL, ERR_INVALID_INPUT, ERR_METHOD_NOT_FOUND,
    ERR_UNAUTHORIZED, ERR_UNAVAILABLE, EngineDiscovery, METHOD_AUTH, METHOD_CANCEL,
    METHOD_DAEMON_RECONCILE, METHOD_DAEMON_SHUTDOWN, METHOD_DAEMON_STATUS, METHOD_LSP_INSTALL,
    METHOD_LSP_INSTALL_STATUS, METHOD_LSP_POST_WRITE, METHOD_LSP_QUERY, METHOD_RECONCILE,
    METHOD_RETRIEVAL_NOTIFY_FS, METHOD_RETRIEVAL_REFRESH, METHOD_RETRIEVAL_SEARCH, METHOD_STATUS,
    RpcRequest, const_time_eq, encode_err, encode_ok,
};

const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_IDLE_EXIT_SECS: u64 = 600;
const REAPER_INTERVAL: Duration = Duration::from_secs(5);

fn idle_exit_ttl() -> Duration {
    let secs = std::env::var("LITECODE_ENGINE_IDLE_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_IDLE_EXIT_SECS)
        .max(1);
    Duration::from_secs(secs)
}

#[derive(Debug, Clone)]
struct RetrievalState {
    state: RetrievalEngineState,
    error: Option<String>,
    warming: bool,
}

impl Default for RetrievalState {
    fn default() -> Self {
        Self {
            state: RetrievalEngineState::Idle,
            error: None,
            warming: false,
        }
    }
}

struct WorkspaceSlot {
    root: PathBuf,
    lsp: Arc<EmbeddedLsp>,
    retrieval: Arc<CodeSearchEngine>,
    retrieval_state: Arc<Mutex<RetrievalState>>,
}

impl WorkspaceSlot {
    fn new(root: PathBuf, embed_endpoint: Option<(String, String)>) -> Self {
        let lsp = Arc::new(EmbeddedLsp::new(root.clone()));
        let retrieval = Arc::new(CodeSearchEngine::new());
        retrieval.set_workspace(root.clone());
        if let Some((addr, token)) = embed_endpoint {
            retrieval.set_embed_endpoint(addr, token);
        }
        Self {
            root,
            lsp,
            retrieval,
            retrieval_state: Arc::new(Mutex::new(RetrievalState::default())),
        }
    }

    fn effective_config(&self) -> EffectiveToolsConfig {
        resolve_tools_config(&self.root, &CliOverrides::default())
    }

    fn effective_config_with(&self, overrides: &CliOverrides) -> EffectiveToolsConfig {
        resolve_tools_config(&self.root, overrides)
    }

    fn stop_retrieval(&self) {
        self.retrieval.stop();
        let mut st = self
            .retrieval_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.state = RetrievalEngineState::Idle;
        st.warming = false;
        st.error = None;
    }

    fn ensure_retrieval_warming(&self, embed_endpoint: Option<(String, String)>) {
        let cfg = self.effective_config();
        if is_unsafe_index_root(&self.root) || !cfg.retrieval.enabled || !embedding_model_ready(&cfg) {
            self.retrieval.stop();
            let mut st = self
                .retrieval_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.state = RetrievalEngineState::Idle;
            st.warming = false;
            st.error = None;
            return;
        }
        if let Some((addr, token)) = embed_endpoint {
            self.retrieval.set_embed_endpoint(addr, token);
        }
        {
            let mut st = self
                .retrieval_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if st.warming || (st.state == RetrievalEngineState::Warm && self.retrieval.worker_alive())
            {
                return;
            }
            st.warming = true;
            st.state = RetrievalEngineState::Warming;
            st.error = None;
        }
        let engine = Arc::clone(&self.retrieval);
        let state = Arc::clone(&self.retrieval_state);
        tokio::task::spawn_blocking(move || {
            let res = engine.warmup();
            let warmed = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.warming = false;
                match res {
                    Ok(()) => {
                        st.state = RetrievalEngineState::Warm;
                        st.error = None;
                        true
                    }
                    Err(e) => {
                        st.state = RetrievalEngineState::Failed;
                        st.error = Some(e.to_string());
                        false
                    }
                }
            };
            if warmed {
                engine.request_reconcile();
                let _ = engine.refresh();
            }
        });
    }

    fn trigger_refresh(&self, embed_endpoint: Option<(String, String)>) -> Value {
        let cfg = self.effective_config();
        if is_unsafe_index_root(&self.root) || !cfg.retrieval.enabled || !embedding_model_ready(&cfg) {
            return json!({ "desired": false, "mode": "disabled" });
        }
        let already_warm = {
            let st = self
                .retrieval_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if st.warming {
                return json!({ "desired": true, "mode": "in_progress" });
            }
            st.state == RetrievalEngineState::Warm && self.retrieval.worker_alive()
        };
        if !already_warm {
            self.ensure_retrieval_warming(embed_endpoint);
            return json!({ "desired": true, "mode": "starting" });
        }
        let engine = Arc::clone(&self.retrieval);
        let state = Arc::clone(&self.retrieval_state);
        tokio::task::spawn_blocking(move || {
            if let Err(e) = engine.refresh() {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.error = Some(e.to_string());
            }
        });
        json!({ "desired": true, "mode": "incremental" })
    }

    async fn reconcile(&self, embed_endpoint: Option<(String, String)>) {
        let cfg = self.effective_config();
        if !cfg.lsp.enabled {
            self.lsp.stop().await;
        }
        if !cfg.retrieval.enabled || !embedding_model_ready(&cfg) {
            self.stop_retrieval();
        } else {
            self.ensure_retrieval_warming(embed_endpoint);
        }
    }

    async fn stop(&self) {
        self.stop_retrieval();
        self.lsp.stop().await;
    }
}

type LspInstallProgress = LspInstallProgressView;
type LspInstallTask = LspInstallTaskView;

struct DaemonCore {
    token: String,
    embed_broker: Mutex<Option<Arc<EmbedBroker>>>,
    workspaces: RwLock<HashMap<PathBuf, Arc<WorkspaceSlot>>>,
    lsp_installs: Arc<Mutex<HashMap<String, LspInstallTask>>>,
    active_conns: AtomicUsize,
    last_activity_ms: AtomicU64,
    started_at: Instant,
    shutdown: CancellationToken,
}

impl DaemonCore {
    fn new(token: String, shutdown: CancellationToken) -> Self {
        let embed_broker = EmbedBroker::new().ok();
        if let Some(b) = embed_broker.as_ref() {
            b.set_enabled(read_global_tools_config().retrieval.enabled);
        }
        Self {
            token,
            embed_broker: Mutex::new(embed_broker),
            workspaces: RwLock::new(HashMap::new()),
            lsp_installs: Arc::new(Mutex::new(HashMap::new())),
            active_conns: AtomicUsize::new(0),
            last_activity_ms: AtomicU64::new(0),
            started_at: Instant::now(),
            shutdown,
        }
    }

    fn start_lsp_install(self: &Arc<Self>, server_id: String, command: Option<String>) -> LspInstallTask {
        {
            let mut map = self.lsp_installs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&server_id)
                && existing.status == "installing"
            {
                return existing.clone();
            }
            let task = LspInstallTask {
                task_id: server_id.clone(),
                server_id: server_id.clone(),
                status: "installing".to_string(),
                error: None,
                progress: None,
            };
            map.insert(server_id.clone(), task.clone());
        }

        let core = Arc::clone(self);
        let sid = server_id.clone();
        tokio::spawn(async move {
            let installs_for_prog = Arc::clone(&core.lsp_installs);
            let sid_for_prog = sid.clone();
            let progress = Arc::new(move |downloaded_bytes, total_bytes| {
                if let Ok(mut map) = installs_for_prog.lock()
                    && let Some(t) = map.get_mut(&sid_for_prog)
                {
                    t.progress = Some(LspInstallProgress {
                        downloaded_bytes,
                        total_bytes,
                    });
                }
            });
            let result =
                litecode_lsp::install::install_server_to_lsp_dir(&sid, Some(progress)).await;
            {
                let mut map = core.lsp_installs.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(t) = map.get_mut(&sid) {
                    match &result {
                        Ok(()) => {
                            t.status = "done".to_string();
                            t.error = None;
                        }
                        Err(e) => {
                            t.status = "failed".to_string();
                            t.error = Some(e.to_string());
                        }
                    }
                }
            }
            if result.is_ok() {
                let slots: Vec<Arc<WorkspaceSlot>> = core
                    .workspaces
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .cloned()
                    .collect();
                for slot in slots {
                    if let Some(cmd) = command.as_deref() {
                        slot.lsp.invalidate_command(cmd);
                    } else {
                        slot.lsp.clear_probe_cache();
                    }
                }
            }
        });

        self.lsp_installs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&server_id)
            .cloned()
            .unwrap_or(LspInstallTask {
                task_id: server_id.clone(),
                server_id,
                status: "installing".to_string(),
                error: None,
                progress: None,
            })
    }

    fn lsp_install_state(&self, server_id: &str) -> Option<LspInstallTask> {
        self.lsp_installs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(server_id)
            .cloned()
    }

    fn lsp_installs_snapshot(&self) -> std::collections::BTreeMap<String, LspInstallTaskView> {
        let map = self.lsp_installs.lock().unwrap_or_else(|e| e.into_inner());
        map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    fn touch(&self) {
        let elapsed = self.started_at.elapsed().as_millis() as u64;
        self.last_activity_ms.store(elapsed, Ordering::Release);
    }

    fn idle_duration(&self) -> Duration {
        let now = self.started_at.elapsed().as_millis() as u64;
        let last = self.last_activity_ms.load(Ordering::Acquire);
        Duration::from_millis(now.saturating_sub(last))
    }

    fn embed_endpoint(&self) -> Option<(String, String)> {
        let guard = self.embed_broker.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(|b| b.endpoint())
    }

    fn embed_worker_pid(&self) -> Option<u32> {
        let guard = self.embed_broker.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().and_then(|b| b.worker_pid())
    }

    fn sync_broker_global_gate(&self, global_retrieval_enabled: bool) {
        let broker = self
            .embed_broker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(b) = broker {
            b.set_enabled(global_retrieval_enabled);
            if !global_retrieval_enabled {
                b.stop_worker();
            }
        }
    }

    fn global_status(&self) -> DaemonGlobalStatus {
        let global = read_global_tools_config();
        let embed_pid = self.embed_worker_pid();
        let mut lsp_pids: Vec<u32> = self
            .workspaces
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .flat_map(|slot| slot.lsp.hub().language_server_pids())
            .collect();
        lsp_pids.sort_unstable();
        lsp_pids.dedup();
        DaemonGlobalStatus {
            protocol_version: ENGINE_PROTOCOL_VERSION,
            daemon_pid: std::process::id(),
            embedding_model: probe_embedding_model(),
            embed_worker: EmbedWorkerView {
                alive: embed_pid.is_some(),
                pid: embed_pid,
            },
            retrieval_global_enabled: global.retrieval.enabled,
            lsp_global_enabled: global.lsp.enabled,
            lsp_installs: self.lsp_installs_snapshot(),
            lsp_pids,
        }
    }

    async fn reconcile_global(&self) -> DaemonGlobalStatus {
        let global = read_global_tools_config();
        let slots: Vec<Arc<WorkspaceSlot>> = self
            .workspaces
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        if !global.retrieval.enabled {
            for slot in &slots {
                slot.stop_retrieval();
            }
            self.sync_broker_global_gate(false);
        } else {
            self.sync_broker_global_gate(true);
            let embed = self.embed_endpoint();
            for slot in &slots {
                let cfg = slot.effective_config();
                if cfg.retrieval.enabled && embedding_model_ready(&cfg) {
                    slot.ensure_retrieval_warming(embed.clone());
                } else {
                    slot.stop_retrieval();
                }
            }
        }
        self.global_status()
    }

    fn get_or_create_workspace(&self, root: &Path) -> Arc<WorkspaceSlot> {
        let canon = canon_abs_lossy(root);
        if let Some(slot) = self
            .workspaces
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&canon)
            .cloned()
        {
            return slot;
        }
        let mut map = self.workspaces.write().unwrap_or_else(|e| e.into_inner());
        let embed = self.embed_endpoint();
        Arc::clone(
            map.entry(canon.clone())
                .or_insert_with(|| Arc::new(WorkspaceSlot::new(canon, embed))),
        )
    }

    fn status_for_workspace(&self, root: &Path) -> Value {
        let slot = self.get_or_create_workspace(root);
        let global = read_global_tools_config();
        let cfg = slot.effective_config();
        let model = probe_embedding_model();
        let model_ready = litecode_retrieval::embedding_model_ready(cfg.retrieval.model_dir.as_deref());
        let ret_st = slot
            .retrieval_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let progress = code_corpus_progress(
            &slot.root,
            CodeEngineFacts {
                desired: cfg.retrieval.enabled && model_ready,
                state: Some(ret_st.state),
                model_ready,
            },
        );
        let embed_pid = self.embed_worker_pid();
        let lsp_hub = slot.lsp.hub();
        let lsp_active = lsp_hub.is_active();
        let lsp_pids = lsp_hub.language_server_pids();
        let snapshot = EngineStatusSnapshot {
            protocol_version: ENGINE_PROTOCOL_VERSION,
            daemon_pid: std::process::id(),
            embedding_model: model,
            embed_worker: EmbedWorkerView {
                alive: embed_pid.is_some(),
                pid: embed_pid,
            },
            retrieval: RetrievalEngineDetailView {
                enabled: cfg.retrieval.enabled && !is_unsafe_index_root(&slot.root),
                global_enabled: global.retrieval.enabled,
                model_ready,
                available: cfg.retrieval.enabled && model_ready && !is_unsafe_index_root(&slot.root),
                state: format!("{:?}", ret_st.state).to_lowercase(),
                error: ret_st.error,
                worker_alive: slot.retrieval.worker_alive(),
                worker_pid: slot.retrieval.worker_pid(),
                embed_device: slot.retrieval.embed_device(),
                sync_pct: progress.percent(),
                total: progress.clone(),
                code: progress,
            },
            lsp: LspEngineDetailView {
                enabled: cfg.lsp.enabled,
                auto_install: cfg.lsp.auto_install,
                active: lsp_active,
                pids: lsp_pids,
                installs: self.lsp_installs_snapshot(),
            },
        };
        serde_json::to_value(snapshot).unwrap_or_else(|_| json!({}))
    }

    async fn shutdown_all(&self) {
        let slots: Vec<Arc<WorkspaceSlot>> = self
            .workspaces
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, s)| s)
            .collect();
        for slot in slots {
            slot.stop().await;
        }
        let broker = self
            .embed_broker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(b) = broker {
            b.shutdown();
        }
    }
}

pub async fn run_engine_daemon() -> anyhow::Result<()> {
    let lock_path = engine_lock_path();
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)?;
    if lock_file.try_lock_exclusive().is_err() {
        return Ok(());
    }

    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?.to_string();
    let shutdown = CancellationToken::new();
    let core = Arc::new(DaemonCore::new(token.clone(), shutdown.clone()));
    let (embed_addr, embed_token) = core
        .embed_endpoint()
        .map(|(a, t)| (Some(a), Some(t)))
        .unwrap_or((None, None));

    let discovery_path = engine_discovery_path();
    let discovery = EngineDiscovery {
        protocol_version: ENGINE_PROTOCOL_VERSION,
        pid: std::process::id(),
        addr: addr.clone(),
        token,
        embed_addr,
        embed_token,
    };
    discovery.write_atomic(&discovery_path)?;

    let idle_ttl = idle_exit_ttl();

    let reaper_core = Arc::clone(&core);
    let reaper_shutdown = shutdown.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(REAPER_INTERVAL);
        loop {
            tokio::select! {
                _ = reaper_shutdown.cancelled() => break,
                _ = interval.tick() => {
                    if reaper_core.active_conns.load(Ordering::Acquire) == 0
                        && reaper_core.idle_duration() >= idle_ttl
                    {
                        reaper_shutdown.cancel();
                        break;
                    }
                }
            }
        }
    });

    let sync_core = Arc::clone(&core);
    let sync_shutdown = shutdown.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;
        loop {
            tokio::select! {
                _ = sync_shutdown.cancelled() => break,
                _ = interval.tick() => {
                    let slots: Vec<Arc<WorkspaceSlot>> = sync_core
                        .workspaces
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .values()
                        .cloned()
                        .collect();
                    for slot in slots {
                        let is_warm = {
                            let st = slot.retrieval_state.lock().unwrap_or_else(|e| e.into_inner());
                            st.state == RetrievalEngineState::Warm && !st.warming && slot.retrieval.worker_alive()
                        };
                        if is_warm {
                            let eng = Arc::clone(&slot.retrieval);
                            let _ = tokio::task::spawn_blocking(move || {
                                eng.request_reconcile();
                                let _ = eng.refresh();
                            })
                            .await;
                        }
                    }
                }
            }
        }
    });

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tokio::signal::ctrl_c() => {
                shutdown.cancel();
                break;
            }
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    continue;
                };
                let _ = stream.set_nodelay(true);
                let core_conn = Arc::clone(&core);
                let conn_shutdown = shutdown.child_token();
                tokio::spawn(async move {
                    serve_connection(stream, core_conn, conn_shutdown).await;
                });
            }
        }
    }

    core.shutdown_all().await;
    let _ = std::fs::remove_file(&discovery_path);
    drop(lock_file);
    Ok(())
}

#[derive(Deserialize)]
struct AuthParams {
    token: String,
    #[serde(default)]
    workspace_root: Option<PathBuf>,
    #[serde(default)]
    lsp_auto_install: bool,
}

#[derive(Deserialize)]
struct PostWriteParams {
    path: PathBuf,
    #[serde(default)]
    content: Option<String>,
}

#[derive(Deserialize)]
struct NotifyFsParams {
    paths: Vec<PathBuf>,
    deleted: bool,
}

#[derive(Deserialize)]
struct CancelParams {
    id: u64,
}

struct ConnGuard(Arc<DaemonCore>);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.active_conns.fetch_sub(1, Ordering::AcqRel);
        self.0.touch();
    }
}

async fn serve_connection(stream: TcpStream, core: Arc<DaemonCore>, shutdown: CancellationToken) {
    core.active_conns.fetch_add(1, Ordering::AcqRel);
    core.touch();
    let _guard = ConnGuard(Arc::clone(&core));

    let (read_half, mut write_half) = stream.into_split();
    let mut lines = BufReader::new(read_half).lines();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();

    let writer_task = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if write_half.write_all(frame.as_bytes()).await.is_err()
                || write_half.flush().await.is_err()
            {
                break;
            }
        }
    });

    let auth_line = match tokio::time::timeout(AUTH_TIMEOUT, async {
        tokio::select! {
            _ = shutdown.cancelled() => None,
            line = lines.next_line() => line.ok().flatten(),
        }
    })
    .await
    {
        Ok(Some(line)) => line,
        _ => {
            drop(tx);
            let _ = writer_task.await;
            return;
        }
    };

    let Ok(auth_req) = serde_json::from_str::<RpcRequest>(auth_line.trim()) else {
        drop(tx);
        let _ = writer_task.await;
        return;
    };
    let Some(auth_id) = auth_req.id else {
        drop(tx);
        let _ = writer_task.await;
        return;
    };
    if auth_req.method != METHOD_AUTH {
        let _ = tx.send(encode_err(auth_id, ERR_UNAUTHORIZED, "engine/auth required first"));
        drop(tx);
        let _ = writer_task.await;
        return;
    }
    let Ok(auth_params) = serde_json::from_value::<AuthParams>(auth_req.params) else {
        let _ = tx.send(encode_err(auth_id, ERR_INVALID_INPUT, "invalid auth params"));
        drop(tx);
        let _ = writer_task.await;
        return;
    };
    if !const_time_eq(auth_params.token.as_bytes(), core.token.as_bytes()) {
        let _ = tx.send(encode_err(auth_id, ERR_UNAUTHORIZED, "invalid token"));
        drop(tx);
        let _ = writer_task.await;
        return;
    }

    let ws_root: Option<Arc<PathBuf>> = auth_params
        .workspace_root
        .as_deref()
        .map(|p| Arc::new(canon_abs_lossy(p)));
    let conn_overrides = CliOverrides {
        enable_lsp_auto_install: auth_params.lsp_auto_install,
        ..Default::default()
    };
    let _ = tx.send(encode_ok(
        auth_id,
        json!({ "ok": true, "workspace_root": ws_root.as_deref() }),
    ));

    let in_flight: Arc<Mutex<HashMap<u64, CancellationToken>>> =
        Arc::new(Mutex::new(HashMap::new()));

    loop {
        let next = tokio::select! {
            _ = shutdown.cancelled() => break,
            line = lines.next_line() => match line {
                Ok(Some(l)) => l,
                _ => break,
            }
        };
        let trimmed = next.trim();
        if trimmed.is_empty() {
            continue;
        }
        core.touch();
        let Ok(req) = serde_json::from_str::<RpcRequest>(trimmed) else {
            continue;
        };

        if req.method == METHOD_CANCEL {
            if let Ok(params) = serde_json::from_value::<CancelParams>(req.params)
                && let Ok(map) = in_flight.lock()
                && let Some(tok) = map.get(&params.id)
            {
                tok.cancel();
            }
            continue;
        }

        if req.method == METHOD_RETRIEVAL_NOTIFY_FS {
            if let (Some(ws_ref), Ok(params)) = (ws_root.as_deref(), serde_json::from_value::<NotifyFsParams>(req.params)) {
                let slot = core.get_or_create_workspace(ws_ref);
                let rels: Vec<String> = params
                    .paths
                    .iter()
                    .filter_map(|p| {
                        if p.is_absolute() {
                            litecode_retrieval::filter::cheap_rel_under(&slot.root, p)
                        } else {
                            Some(p.to_string_lossy().replace('\\', "/"))
                        }
                    })
                    .collect();
                slot.retrieval.notify_fs_changes(&rels, params.deleted);
            }
            continue;
        }

        let Some(id) = req.id else { continue };
        let req_cancel = shutdown.child_token();
        in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, req_cancel.clone());

        let tx_call = tx.clone();
        let core_call = Arc::clone(&core);
        let ws_call = ws_root.clone();
        let overrides_call = conn_overrides.clone();
        let flight_call = Arc::clone(&in_flight);

        tokio::spawn(async move {
            let reply = dispatch_rpc(
                &core_call,
                ws_call.as_deref().map(PathBuf::as_path),
                &overrides_call,
                id,
                &req.method,
                req.params,
                &req_cancel,
            )
            .await;
            flight_call
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            let _ = tx_call.send(reply);
            core_call.touch();
        });
    }

    let tokens: Vec<CancellationToken> = in_flight
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    for tok in tokens {
        tok.cancel();
    }
    drop(tx);
    let _ = writer_task.await;
}

async fn dispatch_rpc(
    core: &Arc<DaemonCore>,
    ws_root: Option<&Path>,
    conn_overrides: &CliOverrides,
    id: u64,
    method: &str,
    params: Value,
    cancel: &CancellationToken,
) -> String {
    match method {
        METHOD_DAEMON_STATUS => encode_ok(
            id,
            serde_json::to_value(core.global_status()).unwrap_or(Value::Null),
        ),
        METHOD_DAEMON_RECONCILE => {
            let status = core.reconcile_global().await;
            encode_ok(id, serde_json::to_value(status).unwrap_or(Value::Null))
        }
        METHOD_LSP_INSTALL_STATUS => {
            let Some(task_id) = params
                .get("task_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return encode_err(id, ERR_INVALID_INPUT, "missing task_id");
            };
            match core.lsp_install_state(task_id) {
                Some(task) => encode_ok(id, serde_json::to_value(task).unwrap_or(Value::Null)),
                None => encode_err(id, ERR_UNAVAILABLE, format!("unknown lsp install task: {task_id}")),
            }
        }
        METHOD_STATUS => {
            let Some(ws) = ws_root else {
                return encode_err(id, ERR_INVALID_INPUT, "engine/status requires workspace_root");
            };
            encode_ok(id, core.status_for_workspace(ws))
        }
        METHOD_RECONCILE => {
            let Some(ws) = ws_root else {
                return encode_err(id, ERR_INVALID_INPUT, "engine/reconcile requires workspace_root");
            };
            let global = read_global_tools_config();
            core.sync_broker_global_gate(global.retrieval.enabled);
            let slot = core.get_or_create_workspace(ws);
            slot.reconcile(core.embed_endpoint()).await;
            encode_ok(id, core.status_for_workspace(ws))
        }
        METHOD_RETRIEVAL_REFRESH => {
            let Some(ws) = ws_root else {
                return encode_err(id, ERR_INVALID_INPUT, "retrieval/refresh requires workspace_root");
            };
            let global = read_global_tools_config();
            core.sync_broker_global_gate(global.retrieval.enabled);
            let slot = core.get_or_create_workspace(ws);
            encode_ok(id, slot.trigger_refresh(core.embed_endpoint()))
        }
        METHOD_LSP_POST_WRITE => match serde_json::from_value::<PostWriteParams>(params) {
            Ok(p) => {
                let Some(ws) = ws_root else {
                    return encode_err(id, ERR_INVALID_INPUT, "lsp/post_write requires workspace_root");
                };
                let slot = core.get_or_create_workspace(ws);
                if !slot.effective_config_with(conn_overrides).lsp.enabled {
                    return encode_ok(id, json!([]));
                }
                let diags = slot
                    .lsp
                    .post_write(&p.path, p.content.as_deref(), cancel)
                    .await;
                encode_ok(id, serde_json::to_value(diags).unwrap_or_else(|_| json!([])))
            }
            Err(e) => encode_err(id, ERR_INVALID_INPUT, format!("invalid post_write: {e}")),
        },
        METHOD_LSP_QUERY => match serde_json::from_value::<LspQueryRequest>(params) {
            Ok(q) => {
                let Some(ws) = ws_root else {
                    return encode_err(id, ERR_INVALID_INPUT, "lsp/query requires workspace_root");
                };
                let slot = core.get_or_create_workspace(ws);
                let cfg = slot.effective_config_with(conn_overrides);
                if !cfg.lsp.enabled {
                    return encode_err(id, ERR_UNAVAILABLE, "LSP is disabled by config");
                }
                match slot.lsp.query(q.clone(), cancel).await {
                    Ok(resp) => encode_ok(id, serde_json::to_value(resp).unwrap_or(Value::Null)),
                    Err(litecode_lsp::Error::ServerMissing {
                        command: cmd,
                        server_id,
                        reason,
                    }) => {
                        if cfg.lsp.auto_install
                            && litecode_lsp::deps::auto_installable_server_id(&server_id).is_some()
                        {
                            let prev_failed = core
                                .lsp_install_state(&server_id)
                                .is_some_and(|t| t.status == "failed");
                            if !prev_failed {
                                core.start_lsp_install(server_id, Some(cmd));
                                let resp = EmbeddedLsp::installing_response(&q);
                                return encode_ok(
                                    id,
                                    serde_json::to_value(resp).unwrap_or(Value::Null),
                                );
                            }
                        }
                        encode_err(id, ERR_UNAVAILABLE, reason)
                    }
                    Err(litecode_lsp::Error::Unavailable(msg)) => {
                        encode_err(id, ERR_UNAVAILABLE, msg)
                    }
                    Err(e) => encode_lsp_err(id, e),
                }
            }
            Err(e) => encode_err(id, ERR_INVALID_INPUT, format!("invalid lsp query: {e}")),
        },
        METHOD_LSP_INSTALL => {
            let Some(server_id) = params
                .get("server_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
            else {
                return encode_err(id, ERR_INVALID_INPUT, "missing server_id");
            };
            let task = core.start_lsp_install(server_id, None);
            encode_ok(id, serde_json::to_value(task).unwrap_or(Value::Null))
        }
        METHOD_DAEMON_SHUTDOWN => {
            let shutdown = core.shutdown.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                shutdown.cancel();
            });
            encode_ok(id, json!({ "stopping": true, "pid": std::process::id() }))
        }
        METHOD_RETRIEVAL_SEARCH => match serde_json::from_value::<CodeSearchRequest>(params) {
            Ok(req) => {
                let Some(ws) = ws_root else {
                    return encode_err(id, ERR_INVALID_INPUT, "retrieval/search requires workspace_root");
                };
                handle_retrieval_search(core, ws, id, req, cancel).await
            }
            Err(e) => encode_err(id, ERR_INVALID_INPUT, format!("invalid search params: {e}")),
        },
        _ => encode_err(id, ERR_METHOD_NOT_FOUND, format!("unknown method: {method}")),
    }
}

async fn handle_retrieval_search(
    core: &DaemonCore,
    ws_root: &Path,
    id: u64,
    req: CodeSearchRequest,
    cancel: &CancellationToken,
) -> String {
    let query = req.query.trim().to_string();
    if query.is_empty() {
        return encode_err(id, ERR_INVALID_INPUT, "query must not be empty");
    }
    if is_unsafe_index_root(ws_root) {
        return encode_err(
            id,
            ERR_UNAVAILABLE,
            "code_search refuses to index home or filesystem root directory; switch to a project workspace first",
        );
    }
    let slot = core.get_or_create_workspace(ws_root);
    let cfg = slot.effective_config();
    if !cfg.retrieval.enabled || !embedding_model_ready(&cfg) {
        return encode_err(
            id,
            ERR_UNAVAILABLE,
            "code_search is unavailable: embedding model not ready or retrieval disabled",
        );
    }

    slot.ensure_retrieval_warming(core.embed_endpoint());

    // Wait briefly for initial warmup if this is the first search.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if cancel.is_cancelled() {
            return encode_err(id, ERR_CANCELLED, "code_search cancelled");
        }
        let st = slot
            .retrieval_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match st.state {
            RetrievalEngineState::Warm if slot.retrieval.worker_alive() => break,
            RetrievalEngineState::Failed => {
                return encode_err(
                    id,
                    ERR_UNAVAILABLE,
                    st.error.unwrap_or_else(|| "code_search engine failed".into()),
                );
            }
            _ => {
                if Instant::now() >= deadline {
                    return encode_err(id, ERR_UNAVAILABLE, "code_search engine is still warming");
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }

    let top_k = req.top_k.clamp(1, MAX_TOP_K);
    let min_score = req.min_score;
    let include_pattern = req.include_pattern;
    let root = slot.root.clone();
    let engine = Arc::clone(&slot.retrieval);
    let cancel_clone = cancel.clone();

    let sync_pct = code_corpus_progress(
        &root,
        CodeEngineFacts {
            desired: true,
            state: Some(RetrievalEngineState::Warm),
            model_ready: true,
        },
    )
    .percent();

    let join = tokio::task::spawn_blocking(move || {
        let raw = engine.search_cancellable(
            &query,
            include_pattern.as_deref(),
            top_k,
            &cancel_clone,
        )?;
        let filtered: Vec<_> = match min_score.filter(|s| *s > 0.0) {
            Some(floor) => raw
                .into_iter()
                .filter(|h| h.lexical_match || h.dense_similarity >= floor)
                .collect(),
            None => raw,
        };
        let (verified, stale_dropped) =
            litecode_retrieval::shaping::verify_hits_against_disk(&root, filtered);
        if stale_dropped > 0 {
            engine.request_reconcile();
            let _ = engine.refresh();
        }
        let hits = litecode_retrieval::shaping::shape_search_hits(Some(&root), &query, &verified);
        let status = if stale_dropped > 0 || sync_pct.is_some_and(|p| p < 100) {
            Some("refreshing".to_string())
        } else {
            None
        };
        Ok::<CodeSearchResponse, litecode_retrieval::Error>(CodeSearchResponse {
            hits,
            sync_pct,
            status,
        })
    })
    .await;

    match join {
        Ok(Ok(resp)) => encode_ok(id, serde_json::to_value(resp).unwrap_or(Value::Null)),
        Ok(Err(litecode_retrieval::Error::Cancelled(m))) => encode_err(id, ERR_CANCELLED, m),
        Ok(Err(litecode_retrieval::Error::InvalidInput(m))) => encode_err(id, ERR_INVALID_INPUT, m),
        Ok(Err(litecode_retrieval::Error::Unavailable(m))) => encode_err(id, ERR_UNAVAILABLE, m),
        Ok(Err(e)) => encode_err(id, ERR_INTERNAL, e.to_string()),
        Err(e) => encode_err(id, ERR_INTERNAL, format!("code_search task failed: {e}")),
    }
}

fn encode_lsp_err(id: u64, err: litecode_lsp::Error) -> String {
    match err {
        litecode_lsp::Error::InvalidInput(m) => encode_err(id, ERR_INVALID_INPUT, m),
        litecode_lsp::Error::Unavailable(m) => encode_err(id, ERR_UNAVAILABLE, m),
        litecode_lsp::Error::Cancelled(m) => encode_err(id, ERR_CANCELLED, m),
        other => encode_err(id, ERR_INTERNAL, other.to_string()),
    }
}
