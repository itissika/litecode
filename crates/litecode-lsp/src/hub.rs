//! LSP Hub: process pool, routing, document sync orchestration.
//!
//! Language-server stdin/stdout is multiplexed in [`crate::conn`]. Callers
//! `.await` a oneshot; they must never `block_on` the hub Runtime (Agent
//! `current_thread` deadlock). Spawn of LS processes hops onto [`Self::handle`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

use serde_json::Value;
use tokio::runtime::{Handle, Runtime};
use tokio::sync::{broadcast, Notify};
use tokio::time::Duration;
use tokio_util::sync::CancellationToken;

use crate::conn::LspDiagnosticEvent;
use crate::deps;
use crate::format::{
    DiagnosticItem, MAX_DIAGNOSTIC_ITEMS, extract_diagnostic_items, format_action_result,
    format_error_diagnostics_block,
};
use crate::server::{IndexReadiness, LspServer, MAX_AUTO_RESTARTS, RESTART_COOLDOWN};

/// Restart budget after an LSP server exit: a server that survived at least
/// `RESTART_COOLDOWN` and then *exited on its own* resets the budget. Watchdog
/// kills (write/RPC timeout) always count — otherwise a process that lived
/// >60s before we killed it would respawn forever.
fn effective_restart_count(prior_restarts: u32, lifetime: Duration, watchdog_kill: bool) -> u32 {
    if !watchdog_kill && lifetime >= RESTART_COOLDOWN {
        0
    } else {
        prior_restarts
    }
}
use crate::conn::LspReply;
use crate::server_map::{program_from_command, server_command_for_ext};
use crate::status::{LspInstanceStatus, LspLifecycle};
use crate::sweep_gate::SweepGate;
use crate::uri::{canonical_project_root, file_to_uri, uri_to_path};
use crate::error::{Error as LitecodeError, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LspDiagFeedback {
    /// No Error diagnostics within budget, or hub inactive / timed out waiting.
    Silence,
    /// At least one Error-severity diagnostic for the file.
    Errors(String),
    /// Hard failure (path scope, missing LS, spawn) — caller may surface a short notice.
    Unavailable(String),
}

/// The liveness check ran just after the process died; another pass may find
/// the instance gone and start a fresh one.
const NOT_READY_TEXT: &str = "language server is not ready";

/// A transport failure means the instance died mid-call, not that the query was
/// answered. Both strings come from the IO layer and the liveness check; no
/// other error reuses them.
fn transport_failure(error: &LitecodeError) -> bool {
    matches!(
        error,
        LitecodeError::ToolExecution(message)
            if message == crate::conn::IO_FAILED_TEXT || message == NOT_READY_TEXT
    )
}

pub(crate) fn short_feedback_reason(err: &str) -> String {
    let trimmed = err.trim();
    const MAX: usize = 160;
    if trimmed.len() <= MAX {
        trimmed.to_string()
    } else {
        format!("{}…", &trimmed[..MAX])
    }
}

/// Tool action result plus the ContentModified signal (ISSUE-047).
#[derive(Debug, Clone, PartialEq)]
pub struct LspToolOutput {
    /// Formatted result (the empty-result text when `content_modified`).
    pub text: String,
    /// Raw LSP JSON used to build structured Code-surface `data`.
    pub raw: Value,
    /// The server answered `-32801 ContentModified` for at least one request:
    /// it is updating and the result may be incomplete. Retry later.
    pub content_modified: bool,
    /// What the server last told us about its index; never inferred from time.
    pub readiness: IndexReadiness,
    /// The server's own words when it reported a load failure (degraded).
    pub degraded_reason: Option<String>,
}

impl LspToolOutput {
    /// Attach the server's own words when it reported a load failure.
    pub fn with_degraded(mut self, reason: Option<String>) -> Self {
        self.degraded_reason = reason;
        self
    }

    pub fn new(
        text: String,
        raw: Value,
        content_modified: bool,
        readiness: IndexReadiness,
    ) -> Self {
        Self {
            text,
            raw,
            content_modified,
            degraded_reason: None,
            readiness,
        }
    }
}

#[derive(Hash, Eq, PartialEq, Clone, Debug)]
pub(crate) struct ServerKey {
    command: String,
    project_root: PathBuf,
}

struct LspHubInner {
    workspace_root: Option<PathBuf>,
    servers: HashMap<ServerKey, Arc<LspServer>>,
    configured_commands: HashSet<String>,
    active: bool,
    last_used: HashMap<ServerKey, Instant>,
    idle_timeout: Duration,
}

/// Shared LSP backend: lazy-spawned LS processes keyed by (command, project_root).
pub struct LspHub {
    inner: Arc<Mutex<LspHubInner>>,
    // `ManuallyDrop` so `Drop` can leak the runtime instead of dropping it from
    // within an async context (which panics tokio). See `Drop for LspHub`.
    handle: Handle,
    diag_tx: broadcast::Sender<LspDiagnosticEvent>,
    /// Stops the idle reaper (drop / final shutdown).
    shutdown: Mutex<CancellationToken>,
    /// Cuts the current reaper sleep short after an interval change or stop.
    reaper_wake: Arc<Notify>,
    reaper_interval_ms: Arc<AtomicU64>,
    reaper_alive: Arc<AtomicBool>,
    /// WP-167: every spawn waits for the orphan sweep (see [`crate::sweep_gate`]).
    sweep_gate: Arc<SweepGate>,
    /// WP-167: deferred availability probe for the configured commands. A
    /// fresh cell per `activate_deferred` / `stop`, so a probe runs at most
    /// once per activation.
    probe: Mutex<Arc<OnceLock<std::result::Result<(), String>>>>,
    /// Commands in their configured order (the eager probe's order).
    probe_order: Mutex<Vec<String>>,
    /// Receives the original probe error so the owning engine can record
    /// `Failed` with the same text the eager probe used to produce.
    probe_failure_sink: Mutex<Option<ProbeFailureSink>>,
}

pub type ProbeFailureSink = Arc<dyn Fn(String) + Send + Sync>;

#[derive(Clone)]
struct ProbeInput {
    cell: Arc<OnceLock<std::result::Result<(), String>>>,
    commands: Vec<String>,
    cwd: Option<PathBuf>,
}

/// Returns the cached or fresh result, and whether this call ran the probe.
fn run_probe(input: &ProbeInput) -> (std::result::Result<(), String>, bool) {
    let mut first_run = false;
    let result = input
        .cell
        .get_or_init(|| {
            first_run = true;
            probe_commands(&input.commands, input.cwd.as_deref())
        })
        .clone();
    (result, first_run)
}

/// The former eager `activate` loop, unchanged: every configured command,
/// probed from the workspace root (proxies pick its toolchain), first failure
/// wins with the same message.
fn probe_commands(
    commands: &[String],
    probe_cwd: Option<&Path>,
) -> std::result::Result<(), String> {
    for cmd in commands {
        let program = program_from_command(cmd);
        deps::command_runnable_command_in(cmd, probe_cwd)
            .map_err(|e| format!("language server '{program}' not runnable: {e}"))?;
    }
    Ok(())
}

/// Default 30s; `LITECODE_LSP_REAPER_INTERVAL_SECS` overrides (tests use short).
fn reaper_interval_millis() -> u64 {
    std::env::var("LITECODE_LSP_REAPER_INTERVAL_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .unwrap_or(30)
        * 1000
}

/// Detach entries past `idle_timeout`; callers shut them down outside the lock.
fn take_idle_servers(inner: &Mutex<LspHubInner>) -> Vec<Arc<LspServer>> {
    let Ok(mut guard) = inner.lock() else {
        return Vec::new();
    };
    if guard.idle_timeout.is_zero() {
        return Vec::new();
    }
    let expired: Vec<ServerKey> = guard
        .last_used
        .iter()
        .filter(|(_, used)| used.elapsed() > guard.idle_timeout)
        .map(|(key, _)| key.clone())
        .collect();
    let mut idle = Vec::new();
    for key in expired {
        guard.last_used.remove(&key);
        if let Some(server) = guard.servers.remove(&key) {
            idle.push(server);
        }
    }
    idle
}

/// Idle reaper: reclaims idle servers even without further requests.
fn spawn_idle_reaper(
    handle: Handle,
    inner: Weak<Mutex<LspHubInner>>,
    shutdown: CancellationToken,
    interval_ms: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
    wake: Arc<Notify>,
) {
    handle.spawn(async move {
        loop {
            let wait = Duration::from_millis(interval_ms.load(Ordering::Relaxed).max(1));
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = wake.notified() => continue,
                _ = tokio::time::sleep(wait) => {}
            }
            let Some(inner) = inner.upgrade() else {
                break;
            };
            for server in take_idle_servers(&inner) {
                server.shutdown().await;
            }
        }
        alive.store(false, Ordering::SeqCst);
    });
}

static SHARED_LSP_RUNTIME: std::sync::LazyLock<Runtime> = std::sync::LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("litecode-lsp")
        .enable_all()
        .build()
        .expect("shared lsp runtime")
});

impl LspHub {
    pub fn new() -> Self {
        let handle = SHARED_LSP_RUNTIME.handle().clone();
        let (diag_tx, _) = broadcast::channel(256);
        let inner = Arc::new(Mutex::new(LspHubInner {
            workspace_root: None,
            servers: HashMap::new(),
            configured_commands: HashSet::new(),
            active: false,
            last_used: HashMap::new(),
            idle_timeout: Duration::from_secs(
                std::env::var("LITECODE_LSP_IDLE_TIMEOUT_SECS")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(600),
            ),
        }));
        let shutdown = Mutex::new(CancellationToken::new());
        let reaper_wake = Arc::new(Notify::new());
        let reaper_interval_ms = Arc::new(AtomicU64::new(reaper_interval_millis()));
        let reaper_alive = Arc::new(AtomicBool::new(true));
        spawn_idle_reaper(
            handle.clone(),
            Arc::downgrade(&inner),
            shutdown
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            Arc::clone(&reaper_interval_ms),
            Arc::clone(&reaper_alive),
            Arc::clone(&reaper_wake),
        );
        Self {
            inner,
            handle,
            diag_tx,
            shutdown,
            reaper_wake,
            reaper_interval_ms,
            reaper_alive,
            sweep_gate: Arc::clone(crate::sweep_gate::global()),
            probe: Mutex::new(Arc::new(OnceLock::new())),
            probe_order: Mutex::new(Vec::new()),
            probe_failure_sink: Mutex::new(None),
        }
    }

    /// Stop the background reaper (idempotent); servers keep running.
    pub fn shutdown_reaper(&self) {
        self.shutdown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel();
        self.reaper_wake.notify_one();
    }

    /// Respawn the reaper after a `stop` cancelled it.
    fn ensure_reaper(&self) {
        if self.reaper_alive.swap(true, Ordering::SeqCst) {
            return;
        }
        let token = CancellationToken::new();
        *self.shutdown.lock().unwrap_or_else(|e| e.into_inner()) = token.clone();
        spawn_idle_reaper(
            self.handle.clone(),
            Arc::downgrade(&self.inner),
            token,
            Arc::clone(&self.reaper_interval_ms),
            Arc::clone(&self.reaper_alive),
            Arc::clone(&self.reaper_wake),
        );
    }

    #[cfg(test)]
    pub(crate) fn set_reaper_interval_for_test(&self, interval: Duration) {
        self.reaper_interval_ms
            .store(interval.as_millis().max(1) as u64, Ordering::SeqCst);
        self.reaper_wake.notify_one();
    }

    #[cfg(test)]
    pub(crate) fn reaper_alive_for_test(&self) -> bool {
        self.reaper_alive.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn with_sweep_gate_for_test(mut self, gate: Arc<SweepGate>) -> Self {
        self.sweep_gate = gate;
        self
    }

    pub fn set_probe_failure_sink(&self, sink: ProbeFailureSink) {
        *self
            .probe_failure_sink
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(sink);
    }

    pub fn subscribe_diagnostics(&self) -> broadcast::Receiver<LspDiagnosticEvent> {
        self.diag_tx.subscribe()
    }

    async fn spawn_ls(
        &self,
        binary: crate::install::LanguageServerBinary,
        root: PathBuf,
    ) -> Result<LspServer> {
        // WP-167: the orphan sweep must finish before any language server starts.
        self.sweep_gate.wait().await;
        let diag_tx = self.diag_tx.clone();
        self.handle
            .spawn(async move { LspServer::spawn(&binary, &root, Some(diag_tx)).await })
            .await
            .map_err(|e| LitecodeError::ToolExecution(format!("lsp spawn join: {e}")))?
    }

    pub fn set_workspace(&self, root: PathBuf) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.workspace_root = Some(crate::lap::strip_verbatim(&root));
        }
    }

    /// Current workspace root in LAP form (if set).
    pub fn workspace_root(&self) -> Option<PathBuf> {
        self.inner
            .lock()
            .ok()
            .and_then(|inner| inner.workspace_root.clone())
    }

    pub fn is_active(&self) -> bool {
        self.inner.lock().map(|g| g.active).unwrap_or(false)
    }

    /// True when `abs_path`'s extension maps to a language server configured for this workspace.
    /// Does not check engine Warm — callers gate on `EngineState` separately.
    pub fn file_has_lsp_coverage(&self, abs_path: &Path) -> bool {
        let ext = abs_path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let Some(cmd) = server_command_for_ext(ext) else {
            return false;
        };
        self.inner
            .lock()
            .ok()
            .is_some_and(|inner| inner.active && inner.configured_commands.contains(&cmd))
    }

    /// Per-instance status snapshots (Running / Failed / indexing, …).
    pub fn instance_statuses(&self) -> Vec<LspInstanceStatus> {
        let servers: Vec<(ServerKey, Arc<LspServer>)> = {
            let Ok(inner) = self.inner.lock() else {
                return Vec::new();
            };
            inner
                .servers
                .iter()
                .map(|(k, s)| (k.clone(), Arc::clone(s)))
                .collect()
        };
        servers
            .iter()
            .map(|(key, server)| server.status_snapshot(&key.project_root))
            .collect()
    }

    #[cfg(test)]
    pub fn set_configured_commands_for_test(&self, commands: &[String]) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.configured_commands = commands.iter().cloned().collect();
            inner.active = true;
        }
        // Tests that only configure commands keep their pre-WP-167 meaning:
        // no availability probe.
        let _ = self
            .probe
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set(Ok(()));
    }

    /// Add one already-verified command without disturbing running servers.
    /// Used by standalone lazy Embed mode when a language is first touched.
    pub fn add_configured_command(&self, command: String) -> Result<()> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
        inner.configured_commands.insert(command);
        inner.active = true;
        drop(inner);
        let _ = self
            .probe
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set(Ok(()));
        self.ensure_reaper();
        Ok(())
    }

    /// Record the configured commands and mark the hub active. Metadata only:
    /// no subprocess. The availability probe runs on first need
    /// ([`Self::ensure_probed`]), like Zed resolving a server binary only when
    /// a buffer first needs that server.
    pub fn activate_deferred(&self, commands: &[String]) -> Result<()> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
        inner.configured_commands = commands.iter().cloned().collect();
        inner.active = true;
        drop(inner);
        *self.probe_order.lock().unwrap_or_else(|e| e.into_inner()) = commands.to_vec();
        self.reset_probe();
        self.ensure_reaper();
        Ok(())
    }

    /// Eager form (probe now, then activate), kept for callers that want the
    /// old contract. Startup uses [`Self::activate_deferred`].
    pub fn activate(&self, commands: &[String]) -> Result<()> {
        let probe_cwd = self.workspace_root();
        probe_commands(commands, probe_cwd.as_deref()).map_err(LitecodeError::Config)?;
        self.activate_deferred(commands)?;
        let _ = self
            .probe
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set(Ok(()));
        Ok(())
    }

    fn reset_probe(&self) {
        *self.probe.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(OnceLock::new());
    }

    /// Probe every configured command once per activation (same check, same
    /// order and same error text as the former eager `activate`). On failure
    /// the hub goes inactive, as it stayed inactive when the eager probe
    /// failed, and the original error goes to the failure sink.
    pub fn ensure_probed_blocking(&self) -> std::result::Result<(), String> {
        let Some(input) = self.probe_input() else {
            return Ok(());
        };
        let outcome = run_probe(&input);
        self.finish_probe(&input, outcome)
    }

    /// Async form of [`Self::ensure_probed_blocking`]; the probe subprocesses
    /// run on the blocking pool.
    pub async fn ensure_probed(&self) -> std::result::Result<(), String> {
        let Some(input) = self.probe_input() else {
            return Ok(());
        };
        if let Some(cached) = input.cell.get() {
            return cached.clone();
        }
        let worker_input = input.clone();
        let outcome = tokio::task::spawn_blocking(move || run_probe(&worker_input))
            .await
            .unwrap_or_else(|e| (Err(format!("lsp probe task failed: {e}")), false));
        self.finish_probe(&input, outcome)
    }

    /// `None` when the hub is inactive (nothing to probe).
    fn probe_input(&self) -> Option<ProbeInput> {
        let cell = Arc::clone(&*self.probe.lock().unwrap_or_else(|e| e.into_inner()));
        let inner = self.inner.lock().ok()?;
        if !inner.active {
            return None;
        }
        let commands = self
            .probe_order
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Some(ProbeInput {
            cell,
            commands,
            cwd: inner.workspace_root.clone(),
        })
    }

    fn finish_probe(
        &self,
        input: &ProbeInput,
        (result, first_run): (std::result::Result<(), String>, bool),
    ) -> std::result::Result<(), String> {
        if let Err(error) = &result
            && first_run
        {
            let still_current = Arc::ptr_eq(
                &input.cell,
                &*self.probe.lock().unwrap_or_else(|e| e.into_inner()),
            );
            if still_current {
                if let Ok(mut inner) = self.inner.lock() {
                    inner.active = false;
                }
                let sink = self
                    .probe_failure_sink
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(sink) = sink {
                    sink(error.clone());
                }
            }
        }
        result
    }

    async fn resolve_server_key(&self, abs_path: &Path) -> Result<ServerKey> {
        let abs_path = crate::lap::strip_verbatim(abs_path);
        // ---- Phase 7b: lazy idle check + workspace/active validation ----
        let workspace_root = {
            let inner = self
                .inner
                .lock()
                .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
            if !inner.active {
                return Err(LitecodeError::ToolExecution("LSP hub not active".into()));
            }
            let root = inner
                .workspace_root
                .clone()
                .ok_or_else(|| LitecodeError::Config("lsp: workspace not set".into()))?;
            let root = crate::lap::canon_abs_lossy(&root);
            if !crate::lap::is_under(&abs_path, &root) {
                return Err(LitecodeError::ToolExecution(format!(
                    "path outside LSP workspace (root={}, path={}). \
                     Pass a workspace-relative path (e.g. src/main.rs) or an absolute path under that root.",
                    root.display(),
                    abs_path.display()
                )));
            }
            root
        };

        // WP-167: availability probe on first need. On failure the hub is now
        // inactive and the caller sees the same text as before the deferral.
        if self.ensure_probed().await.is_err() {
            return Err(LitecodeError::ToolExecution("LSP hub not active".into()));
        }

        let ext = abs_path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let cmd = server_command_for_ext(ext)
            .ok_or_else(|| LitecodeError::ToolExecution(format!("no LS for .{ext}")))?;

        let program = program_from_command(&cmd);
        let project_root = crate::project_root::project_root_for_file(
            &abs_path,
            &program,
            Some(&workspace_root),
        )?;
        let key = ServerKey {
            command: cmd.clone(),
            project_root: canonical_project_root(&project_root),
        };

        // Reap *other* idle instances. Never shut down the server this request
        // needs — that was kill-then-spawn on the same key.
        let need_shutdown: Vec<Arc<LspServer>> = {
            let mut inner = self
                .inner
                .lock()
                .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
            if inner.idle_timeout.is_zero() {
                Vec::new()
            } else {
                let mut to_remove: Vec<ServerKey> = Vec::new();
                for (idle_key, last_used) in &inner.last_used {
                    if idle_key != &key && last_used.elapsed() > inner.idle_timeout {
                        to_remove.push(idle_key.clone());
                    }
                }
                let removed: Vec<_> = to_remove
                    .iter()
                    .filter_map(|k| inner.servers.remove(k))
                    .collect();
                for k in &to_remove {
                    inner.last_used.remove(k);
                }
                removed
            }
        };
        for server in need_shutdown {
            server.shutdown().await;
        }

        let existing = {
            let inner = self
                .inner
                .lock()
                .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
            if !inner.configured_commands.contains(&cmd) {
                return Err(LitecodeError::ToolExecution(format!(
                    "language server '{cmd}' not configured for this workspace"
                )));
            }
            inner.servers.get(&key).cloned()
        };

        if let Some(existing) = existing {
            if existing.is_process_alive()
                && !matches!(
                    existing.lifecycle(),
                    LspLifecycle::Failed | LspLifecycle::Stopped
                )
            {
                let mut inner = self
                    .inner
                    .lock()
                    .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
                inner.last_used.insert(key.clone(), Instant::now());
                return Ok(key);
            }
            let prior_restarts = existing.restart_count;
            let last_err = existing
                .last_error()
                .unwrap_or_else(|| "language server not running".into());
            let watchdog_kill = existing.watchdog_kill();
            let lifetime = existing.spawned_at.elapsed();
            // Remove dead instance; auto-restart below if under budget.
            {
                let mut inner = self
                    .inner
                    .lock()
                    .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
                inner.servers.remove(&key);
                inner.last_used.remove(&key);
            }
            let effective_prior = effective_restart_count(prior_restarts, lifetime, watchdog_kill);
            if effective_prior >= MAX_AUTO_RESTARTS {
                return Err(LitecodeError::ToolExecution(format!(
                    "language server '{cmd}' failed and exhausted auto-restarts ({effective_prior}): {last_err}"
                )));
            }
            let binary = deps::resolve_server_binary(&cmd).map_err(|e| {
                LitecodeError::Config(format!(
                    "language server '{program}' could not be resolved: {e}"
                ))
            })?;
            match self.spawn_ls(binary, key.project_root.clone()).await {
                Ok(mut server) => {
                    server.restart_count = effective_prior + 1;
                    let mut inner = self
                        .inner
                        .lock()
                        .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
                    inner.servers.insert(key.clone(), Arc::new(server));
                    inner.last_used.insert(key.clone(), Instant::now());
                    return Ok(key);
                }
                Err(e) => return Err(e),
            }
        }

        let binary = deps::resolve_server_binary(&cmd).map_err(|e| {
            LitecodeError::Config(format!(
                "language server '{program}' could not be resolved: {e}"
            ))
        })?;

        match self.spawn_ls(binary, key.project_root.clone()).await {
            Ok(server) => {
                let mut inner = self
                    .inner
                    .lock()
                    .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
                inner
                    .servers
                    .entry(key.clone())
                    .or_insert_with(|| Arc::new(server));
                inner.last_used.insert(key.clone(), Instant::now());
                Ok(key)
            }
            Err(e) => Err(e),
        }
    }

    /// Explicit restart of one server instance (resets auto-restart budget).
    pub async fn restart_server(
        self: &Arc<Self>,
        command: &str,
        project_root: &Path,
    ) -> Result<()> {
        let key = ServerKey {
            command: command.to_string(),
            project_root: canonical_project_root(project_root),
        };
        let old = {
            let mut inner = self
                .inner
                .lock()
                .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
            if !inner.active {
                return Err(LitecodeError::ToolExecution("LSP hub not active".into()));
            }
            if !inner.configured_commands.contains(command) {
                return Err(LitecodeError::ToolExecution(format!(
                    "language server '{command}' not configured for this workspace"
                )));
            }
            inner.servers.remove(&key)
        };
        // WP-167: deferred probe; a failure leaves the hub inactive, which is
        // what the eager probe used to leave behind.
        if self.ensure_probed().await.is_err() {
            if let Some(old) = old {
                old.shutdown().await;
            }
            return Err(LitecodeError::ToolExecution("LSP hub not active".into()));
        }
        if let Some(old) = old {
            old.set_lifecycle(LspLifecycle::Restarting);
            old.shutdown().await;
        }
        let program = program_from_command(command);
        let binary = deps::resolve_server_binary(command).map_err(|e| {
            LitecodeError::Config(format!(
                "language server '{program}' could not be resolved: {e}"
            ))
        })?;
        let server = self.spawn_ls(binary, key.project_root.clone()).await?;
        let mut inner = self
            .inner
            .lock()
            .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
        inner.servers.insert(key.clone(), Arc::new(server));
        inner.last_used.insert(key, Instant::now());
        Ok(())
    }

    /// Explicit restart of every running instance.
    pub async fn restart_all(self: &Arc<Self>) -> Result<()> {
        let keys: Vec<ServerKey> = {
            let inner = self
                .inner
                .lock()
                .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
            inner.servers.keys().cloned().collect()
        };
        for key in keys {
            self.restart_server(&key.command, &key.project_root).await?;
        }
        Ok(())
    }

    pub async fn stop(self: &Arc<Self>) {
        let servers: Vec<Arc<LspServer>> = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            inner.active = false;
            inner.configured_commands.clear();
            inner.last_used.clear();
            inner.workspace_root = None;
            inner.servers.drain().map(|(_, s)| s).collect()
        };
        self.reset_probe();
        self.shutdown_reaper();
        for server in servers {
            server.shutdown().await;
        }
    }

    /// PIDs of spawned language-server child processes (for memory telemetry).
    pub fn language_server_pids(&self) -> Vec<u32> {
        let Ok(inner) = self.inner.lock() else {
            return Vec::new();
        };
        inner
            .servers
            .values()
            .filter_map(|s| s.child_id())
            .collect()
    }

    /// Apply canonical document text (editor buffer or just-written bytes).
    /// Returns the hub revision, or `None` when the hub is inactive.
    pub async fn apply_document(
        self: &Arc<Self>,
        abs_path: &Path,
        text: &str,
    ) -> Result<Option<i32>> {
        if !self.is_active() {
            return Ok(None);
        }
        let abs_path = crate::lap::strip_verbatim(abs_path);
        let key = self.resolve_server_key(&abs_path).await?;
        let uri = file_to_uri(&abs_path);
        let server = self.server_arc(&key)?;
        if !server.is_running() {
            return Ok(None);
        }
        let rev = server
            .sync_document_from_text(&abs_path, &uri, text)
            .await?;
        Ok(Some(rev))
    }

    /// Bootstrap from disk if the document is not open; close if missing.
    /// Never overwrites an already-open document from disk (that was the dual-writer).
    pub async fn sync_document(self: &Arc<Self>, abs_path: &Path) -> Result<()> {
        self.sync_document_work(abs_path).await
    }

    async fn sync_document_work(&self, abs_path: &Path) -> Result<()> {
        if !self.is_active() {
            return Ok(());
        }

        let abs_path = crate::lap::strip_verbatim(abs_path);

        if !abs_path.exists() {
            let key = match self.resolve_server_key(&abs_path).await {
                Ok(k) => k,
                Err(_) => return Ok(()),
            };
            let uri = file_to_uri(&abs_path);
            let server = {
                let inner = self
                    .inner
                    .lock()
                    .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
                inner.servers.get(&key).cloned()
            };
            if let Some(server) = server {
                if let Err(e) = server.close_doc(&uri).await {
                    tracing::warn!(
                        error = %e,
                        path = %abs_path.display(),
                        "LSP didClose after file deletion failed"
                    );
                }
            }
            return Ok(());
        }

        let key = self.resolve_server_key(&abs_path).await?;
        let uri = file_to_uri(&abs_path);
        let server = self.server_arc(&key)?;
        if server.is_doc_open(&uri).await {
            return Ok(());
        }
        server.sync_document_from_disk(&abs_path, &uri).await?;
        Ok(())
    }

    /// Execute a file-scoped LSP request bound to an optional hub revision.
    async fn request_synced_document(
        &self,
        method: &str,
        params: Value,
        abs_path: &Path,
        rpc_id: Option<u64>,
    ) -> Result<Value> {
        let abs_path = crate::lap::strip_verbatim(abs_path);
        let (params, want_rev) = split_want_rev(params);
        let key = self.resolve_server_key(&abs_path).await?;
        let uri = file_to_uri(&abs_path);
        let server = self.server_arc(&key)?;
        if !server.is_running() {
            return Ok(Value::Null);
        }
        if !server.is_doc_open(&uri).await {
            server.sync_document_from_disk(&abs_path, &uri).await?;
        }
        server
            .send_request_at_rev(&uri, want_rev, method, params, rpc_id)
            .await
    }

    fn server_arc(&self, key: &ServerKey) -> Result<Arc<LspServer>> {
        let inner = self
            .inner
            .lock()
            .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
        inner.servers.get(key).cloned().ok_or_else(|| {
            LitecodeError::ToolExecution(format!("language server '{}' not running", key.command))
        })
    }

    pub async fn request(self: &Arc<Self>, method: &str, params: Value) -> Result<Value> {
        self.request_ex(method, params, None).await
    }

    pub async fn request_ex(
        self: &Arc<Self>,
        method: &str,
        params: Value,
        rpc_id: Option<u64>,
    ) -> Result<Value> {
        if method == "$/cancelRequest" {
            let id = params.get("id").and_then(|v| v.as_u64()).ok_or_else(|| {
                LitecodeError::ToolExecution("$/cancelRequest requires id".into())
            })?;
            let servers: Vec<Arc<LspServer>> = {
                let inner = self
                    .inner
                    .lock()
                    .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
                inner.servers.values().cloned().collect()
            };
            for server in servers {
                server.io.cancel(id);
            }
            return Ok(Value::Null);
        }

        if method == "litecode/getDiagnostics" {
            let uri = params.get("uri").and_then(|u| u.as_str()).ok_or_else(|| {
                LitecodeError::ToolExecution("litecode/getDiagnostics requires uri".into())
            })?;
            let path = uri_to_path(uri)
                .ok_or_else(|| LitecodeError::ToolExecution(format!("invalid uri: {uri}")))?;
            let key = self.resolve_server_key(&path).await?;
            let server = self.server_arc(&key)?;
            if !server.is_running() {
                return Ok(diagnostics_silence_snapshot());
            }
            if !server.is_doc_open(uri).await {
                server.sync_document_from_disk(&path, uri).await?;
            }
            return Ok(server.diagnostics_snapshot(uri).await);
        }

        if method == "litecode/didChange" {
            let uri = params.get("uri").and_then(|u| u.as_str()).ok_or_else(|| {
                LitecodeError::ToolExecution("litecode/didChange requires uri".into())
            })?;
            let text = params.get("text").and_then(|t| t.as_str()).ok_or_else(|| {
                LitecodeError::ToolExecution("litecode/didChange requires text".into())
            })?;
            let path = uri_to_path(uri)
                .ok_or_else(|| LitecodeError::ToolExecution(format!("invalid uri: {uri}")))?;
            let key = self.resolve_server_key(&path).await?;
            let server = self.server_arc(&key)?;
            if !server.is_running() {
                return Ok(editor_sync_ack(None, None, false));
            }
            let (rev, version) = server
                .sync_document_edit(&path, uri, text, params.get("contentChanges"))
                .await?;
            return Ok(editor_sync_ack(Some(rev), Some(version), true));
        }

        if method == "litecode/serverCapabilities" {
            let uri = params.get("uri").and_then(|u| u.as_str()).ok_or_else(|| {
                LitecodeError::ToolExecution("litecode/serverCapabilities requires uri".into())
            })?;
            let path = uri_to_path(uri)
                .ok_or_else(|| LitecodeError::ToolExecution(format!("invalid uri: {uri}")))?;
            let key = self.resolve_server_key(&path).await?;
            let server = self.server_arc(&key)?;
            return Ok(server.editor_client_caps());
        }

        if method.starts_with("textDocument/")
            && let Some(path) = uri_path_from_params(&params)
        {
            return self
                .request_synced_document(method, params, &path, rpc_id)
                .await;
        }

        if method == "shutdown" || method == "exit" {
            let server = {
                let inner = self
                    .inner
                    .lock()
                    .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
                let key =
                    inner.servers.keys().next().cloned().ok_or_else(|| {
                        LitecodeError::ToolExecution("no language servers".into())
                    })?;
                inner.servers.get(&key).cloned().expect("key from pool")
            };
            return server.send_request(method, params).await;
        }

        Err(LitecodeError::ToolExecution(
            "cannot route LSP request: missing textDocument.uri".into(),
        ))
    }

    pub async fn tool_action(
        self: &Arc<Self>,
        action: &str,
        file_path: &Path,
        line: Option<u64>,
        character: Option<u64>,
    ) -> Result<String> {
        self.tool_action_with_query(action, file_path, line, character, None)
            .await
    }

    pub async fn tool_action_with_query(
        self: &Arc<Self>,
        action: &str,
        file_path: &Path,
        line: Option<u64>,
        character: Option<u64>,
        query: Option<&str>,
    ) -> Result<String> {
        self.tool_action_async(action, file_path, line, character, query)
            .await
            .map(|out| out.text)
    }

    /// Like [`Self::tool_action_with_query`] but also reports whether the
    /// server answered `-32801 ContentModified` (result is the empty default;
    /// "server is updating, result may be incomplete"). ISSUE-047.
    pub async fn tool_action_outcome(
        self: &Arc<Self>,
        action: &str,
        file_path: &Path,
        line: Option<u64>,
        character: Option<u64>,
        query: Option<&str>,
    ) -> Result<LspToolOutput> {
        self.tool_action_async(action, file_path, line, character, query)
            .await
    }

    /// `workspace/symbol`. Without a path, exactly one Running server must
    /// exist; with a path, that file selects/starts its server through the same
    /// document path as every other navigation call.
    pub async fn workspace_symbol_outcome(
        self: &Arc<Self>,
        query: &str,
        file_path: Option<&Path>,
    ) -> Result<LspToolOutput> {
        if let Some(path) = file_path {
            return self
                .tool_action_async("workspaceSymbol", path, None, None, Some(query))
                .await;
        }

        let _ = self.ensure_probed().await;
        if !self.is_active() {
            return Err(LitecodeError::ToolExecution("LSP hub not active".into()));
        }
        let servers: Vec<Arc<LspServer>> = {
            let inner = self
                .inner
                .lock()
                .map_err(|e| LitecodeError::Config(format!("lsp hub lock: {e}")))?;
            inner
                .servers
                .values()
                .filter(|s| s.is_running())
                .cloned()
                .collect()
        };
        let server = match servers.as_slice() {
            [server] => Arc::clone(server),
            [] => {
                return Err(LitecodeError::ToolExecution(
                    "no language server is running for workspace symbol search; open a source file or pass a path to start one. If no LSP engine is configured, the user has to enable one in Settings → Engines → LSP"
                        .into(),
                ));
            }
            _ => {
                return Err(LitecodeError::ToolExecution(format!(
                    "{} language servers are running; pass a source file path to choose the project",
                    servers.len()
                )));
            }
        };
        let mut modified = false;
        let deadline = server.index_wait_deadline();
        let (reply, readiness) = server
            .request_nav_with_retry(
                "workspace/symbol",
                serde_json::json!({ "query": query }),
                deadline,
            )
            .await?;
        let result = take_reply(reply, &mut modified);
        let root = self.workspace_root();
        let roots: Vec<&Path> = root.as_deref().into_iter().collect();
        Ok(LspToolOutput::new(
            format_action_result("workspaceSymbol", &result, &roots),
            result,
            modified,
            readiness,
        )
        .with_degraded(server.index_health_message()))
    }

    /// Post-write/edit feedback: **only** file-local Error diagnostics, and only when
    /// the hub is already active and the language server returns at least one Error.
    ///
    /// Prefer [`Self::file_error_diagnostics_feedback_ex`] when the caller needs to
    /// distinguish hard failures from clean silence.
    pub async fn file_error_diagnostics_feedback(
        self: &Arc<Self>,
        file_path: &Path,
    ) -> Option<String> {
        match self.file_error_diagnostics_feedback_ex(file_path).await {
            LspDiagFeedback::Errors(text) => Some(text),
            LspDiagFeedback::Silence | LspDiagFeedback::Unavailable(_) => None,
        }
    }

    /// Structured diagnostics feedback for write/edit.
    ///
    /// - [`LspDiagFeedback::Errors`] — actionable Error-severity diagnostics
    /// - [`LspDiagFeedback::Unavailable`] — path/spawn/hub hard failure (caller may notice)
    /// - [`LspDiagFeedback::Silence`] — inactive hub, timeout, or no Error diagnostics
    pub async fn file_error_diagnostics_feedback_ex(
        self: &Arc<Self>,
        file_path: &Path,
    ) -> LspDiagFeedback {
        if !self.is_active() {
            return LspDiagFeedback::Silence;
        }
        const BUDGET: Duration = Duration::from_millis(750);
        match tokio::time::timeout(BUDGET, self.collect_file_error_diagnostics(file_path)).await {
            Ok(Ok(Some(text))) if !text.is_empty() => LspDiagFeedback::Errors(text),
            Ok(Ok(_)) => LspDiagFeedback::Silence,
            Ok(Err(e)) => LspDiagFeedback::Unavailable(short_feedback_reason(&e.to_string())),
            Err(_) => LspDiagFeedback::Silence,
        }
    }

    /// Structured Error-only diagnostics for post-write feedback (Warm hub only).
    pub async fn file_error_diagnostics_items(
        self: &Arc<Self>,
        file_path: &Path,
        display_path: &str,
    ) -> Vec<DiagnosticItem> {
        if !self.is_active() {
            return Vec::new();
        }
        const BUDGET: Duration = Duration::from_millis(750);
        let fut = self.collect_file_error_diagnostic_items(file_path, display_path);
        match tokio::time::timeout(BUDGET, fut).await {
            Ok(Ok(items)) => items,
            Ok(Err(_)) | Err(_) => Vec::new(),
        }
    }

    async fn collect_file_error_diagnostic_items(
        &self,
        file_path: &Path,
        display_path: &str,
    ) -> Result<Vec<DiagnosticItem>> {
        let file_path = crate::lap::strip_verbatim(file_path);
        let uri = file_to_uri(&file_path);
        let key = self.resolve_server_key(&file_path).await?;
        let server = self.server_arc(&key)?;
        if !server.is_running() {
            return Ok(Vec::new());
        }
        if !server.is_doc_open(&uri).await {
            server.sync_document_from_disk(&file_path, &uri).await?;
        }
        let found = server
            .wait_file_diagnostics(&uri, Duration::from_millis(600))
            .await;
        let mut items: Vec<DiagnosticItem> = extract_diagnostic_items(&found, display_path)
            .into_iter()
            .filter(|d| d.severity == "error")
            .collect();
        items.truncate(MAX_DIAGNOSTIC_ITEMS);
        Ok(items)
    }

    async fn collect_file_error_diagnostics(&self, file_path: &Path) -> Result<Option<String>> {
        let file_path = crate::lap::strip_verbatim(file_path);
        let uri = file_to_uri(&file_path);
        let key = self.resolve_server_key(&file_path).await?;
        let server = self.server_arc(&key)?;
        if !server.is_running() {
            return Ok(None);
        }
        if !server.is_doc_open(&uri).await {
            server.sync_document_from_disk(&file_path, &uri).await?;
        }
        let found = server
            .wait_file_diagnostics(&uri, Duration::from_millis(600))
            .await;
        Ok(format_error_diagnostics_block(&found))
    }

    async fn tool_action_async(
        &self,
        action: &str,
        file_path: &Path,
        line: Option<u64>,
        character: Option<u64>,
        query: Option<&str>,
    ) -> Result<LspToolOutput> {
        match self
            .tool_action_once(action, file_path, line, character, query)
            .await
        {
            // A kill can land between the liveness check and the write, so the
            // first pass may hit an already-dead pipe. One more pass resolves
            // the key again — which starts a fresh server — instead of
            // reporting that race as the answer to the query.
            Err(error) if transport_failure(&error) => {
                self.tool_action_once(action, file_path, line, character, query)
                    .await
            }
            other => other,
        }
    }

    /// One pass: resolve (spawn if needed), then ask.
    async fn tool_action_once(
        &self,
        action: &str,
        file_path: &Path,
        line: Option<u64>,
        character: Option<u64>,
        query: Option<&str>,
    ) -> Result<LspToolOutput> {
        let action = normalize_lsp_action(action);
        // Set when any request got -32801 ContentModified (ISSUE-047).
        let mut modified = false;
        let file_path = crate::lap::strip_verbatim(file_path);
        let uri = file_to_uri(&file_path);
        let lsp_line = line.map(|l| l.saturating_sub(1)).unwrap_or(0);
        let lsp_char = character.map(|c| c.saturating_sub(1)).unwrap_or(0);
        let position = serde_json::json!({ "line": lsp_line, "character": lsp_char });

        let key = self.resolve_server_key(&file_path).await?;
        let server = self.server_arc(&key)?;
        if !server.is_running() {
            return Err(LitecodeError::ToolExecution(NOT_READY_TEXT.into()));
        }
        // One deadline for the whole call, fallbacks included: the call that
        // started the server is also the one that waits for it.
        let deadline = server.index_wait_deadline();
        if file_path.is_file() {
            ensure_open_document(&server, &file_path, &uri).await?;
        }
        let mut readiness = server.index_readiness();

        let result = match action {
            "goToDefinition" => {
                let params = serde_json::json!({
                    "textDocument": { "uri": uri },
                    "position": position
                });
                match server
                    .request_nav_with_retry("textDocument/definition", params.clone(),
                        deadline,
                    )
                    .await
                {
                    Ok((LspReply::ContentModified, current)) => {
                        readiness = current;
                        // Server is updating: return the empty result, no fallback resend.
                        modified = true;
                        Value::Null
                    }
                    Ok((LspReply::Value(result), current)) => {
                        readiness = current;
                        if !crate::format::extract_locations(&result).is_empty() {
                            result
                        } else {
                            // Settled empty definition — try typeDefinition before confirming miss.
                            match server
                                .request_nav_with_retry("textDocument/typeDefinition", params,
                                    deadline,
                                )
                                .await
                            {
                                Ok((LspReply::Value(typed), current)) => {
                                    readiness = current;
                                    if !crate::format::extract_locations(&typed).is_empty() {
                                        typed
                                    } else {
                                        result
                                    }
                                }
                                Ok((LspReply::ContentModified, current)) => {
                                    readiness = current;
                                    modified = true;
                                    result
                                }
                                Err(_) => result,
                            }
                        }
                    }
                    Err(inconclusive) => {
                        // Index not ready for definition — typeDefinition may still hit.
                        match server
                            .request_nav_with_retry("textDocument/typeDefinition", params,
                                deadline,
                            )
                            .await
                        {
                            Ok((LspReply::Value(typed), current))
                                if !crate::format::extract_locations(&typed).is_empty() =>
                            {
                                readiness = current;
                                typed
                            }
                            Ok(_) => return Err(inconclusive),
                            Err(_) => return Err(inconclusive),
                        }
                    }
                }
            }
            "findReferences" => take_nav_reply(
                server
                    .request_nav_with_retry(
                        "textDocument/references",
                        serde_json::json!({
                            "textDocument": { "uri": uri },
                            "position": position,
                            "context": { "includeDeclaration": true }
                        }),
                        deadline,
                    )
                    .await?,
                &mut modified,
                &mut readiness,
            ),
            "hover" => take_nav_reply(
                server
                    .request_nav_with_retry(
                        "textDocument/hover",
                        serde_json::json!({
                            "textDocument": { "uri": uri },
                            "position": position
                        }),
                        deadline,
                    )
                    .await?,
                &mut modified,
                &mut readiness,
            ),
            "goToImplementation" => take_nav_reply(
                server
                    .request_nav_with_retry(
                        "textDocument/implementation",
                        serde_json::json!({
                            "textDocument": { "uri": uri },
                            "position": position
                        }),
                        deadline,
                    )
                    .await?,
                &mut modified,
                &mut readiness,
            ),
            "documentSymbol" => take_nav_reply(
                server
                    .request_nav_with_retry(
                        "textDocument/documentSymbol",
                        serde_json::json!({ "textDocument": { "uri": uri } }),
                        deadline,
                    )
                    .await?,
                &mut modified,
                &mut readiness,
            ),
            "workspaceSymbol" => {
                // file_path selects/starts the LS; query filters workspace symbols.
                take_nav_reply(
                    server
                        .request_nav_with_retry(
                            "workspace/symbol",
                            serde_json::json!({ "query": query.unwrap_or("") }),
                            deadline,
                        )
                        .await?,
                    &mut modified,
                    &mut readiness,
                )
            }
            "prepareCallHierarchy" => take_reply(
                server
                    .send_request_outcome(
                        "textDocument/prepareCallHierarchy",
                        serde_json::json!({
                            "textDocument": { "uri": uri },
                            "position": position
                        }),
                    )
                    .await?,
                &mut modified,
            ),
            "incomingCalls" | "outgoingCalls" => {
                let items = take_reply(
                    server
                        .send_request_outcome(
                            "textDocument/prepareCallHierarchy",
                            serde_json::json!({
                                "textDocument": { "uri": uri },
                                "position": position
                            }),
                        )
                        .await?,
                    &mut modified,
                );
                let Some(item) = items.as_array().and_then(|a| a.first()).cloned() else {
                    return Ok(LspToolOutput::new(
                        "No call hierarchy item at position".into(),
                        Value::Null,
                        modified,
                        readiness,
                    ));
                };
                let method = if action == "incomingCalls" {
                    "callHierarchy/incomingCalls"
                } else {
                    "callHierarchy/outgoingCalls"
                };
                take_reply(
                    server
                        .send_request_outcome(method, serde_json::json!({ "item": item }))
                        .await?,
                    &mut modified,
                )
            }
            "diagnostics" => {
                let value = server
                    .wait_file_diagnostics_gated(&uri, Duration::from_secs(3))
                    .await?;
                readiness = server.index_readiness();
                value
            }
            other => {
                return Err(LitecodeError::ToolExecution(format!(
                    "unknown lsp action: {other}"
                )));
            }
        };

        let root = self.workspace_root();
        let roots: Vec<&Path> = root.as_deref().into_iter().collect();
        Ok(LspToolOutput::new(
            format_action_result(action, &result, &roots),
            result,
            modified,
            readiness,
        )
        .with_degraded(server.index_health_message()))
    }
}

/// Map a [`LspReply`] to its value, recording ContentModified in `modified`.
fn take_reply(reply: LspReply, modified: &mut bool) -> Value {
    if reply == LspReply::ContentModified {
        *modified = true;
    }
    reply.into_value()
}

/// Carry the server's readiness alongside the reply; the tool reports it.
fn take_nav_reply(
    outcome: (LspReply, IndexReadiness),
    modified: &mut bool,
    readiness: &mut IndexReadiness,
) -> Value {
    *readiness = outcome.1;
    take_reply(outcome.0, modified)
}

pub(crate) fn normalize_lsp_action(action: &str) -> &str {
    match action {
        "definition" | "goToDefinition" => "goToDefinition",
        "references" | "findReferences" => "findReferences",
        "implementation" | "goToImplementation" => "goToImplementation",
        other => other,
    }
}

pub(crate) fn uri_path_from_params(params: &Value) -> Option<PathBuf> {
    let uri = params
        .get("textDocument")
        .and_then(|t| t.get("uri"))
        .and_then(|u| u.as_str())
        .or_else(|| params.get("uri").and_then(|u| u.as_str()))?;
    uri_to_path(uri)
}

fn split_want_rev(mut params: Value) -> (Value, Option<i32>) {
    let want = params
        .as_object_mut()
        .and_then(|obj| obj.remove("want_rev"))
        .and_then(|v| v.as_i64())
        .and_then(|n| i32::try_from(n).ok());
    (params, want)
}

fn diagnostics_silence_snapshot() -> Value {
    serde_json::json!({
        "rev": Value::Null,
        "fresh": false,
        "server_ready": false,
        "diagnostics": [],
    })
}

fn editor_sync_ack(rev: Option<i32>, version: Option<i32>, server_ready: bool) -> Value {
    serde_json::json!({
        "rev": rev,
        "version": version,
        "server_ready": server_ready,
    })
}

async fn ensure_open_document(server: &LspServer, file_path: &Path, uri: &str) -> Result<()> {
    if !server.is_doc_open(uri).await {
        server.sync_document_from_disk(file_path, uri).await?;
    }
    Ok(())
}

impl Default for LspHub {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for LspHub {
    fn drop(&mut self) {
        // 2.11: shut down the LSP servers so no child process / stderr task
        // outlives the hub (previously the runtime — and its running servers —
        // were leaked outright).
        //
        // Dropping a tokio `Runtime` from within an async runtime context
        // panics, and `block_on` from inside a runtime deadlocks the worker, so
        // `LspHub` (routinely dropped inside a runtime, e.g. when an
        // `AgentRuntime`'s engine handle is released at the end of a turn) must
        // not block_on here. Two paths:
        //
        // - Outside a runtime: perform a proper blocking shutdown (graceful
        //   didClose + shutdown + kill + wait), which also lets the stderr
        //   readers EOF.
        // - Inside a runtime: kill every child synchronously; the stderr reader
        //   tasks then reach EOF and finish on the (leaked) runtime.
        self.shutdown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel();
        self.reaper_wake.notify_one();
        let inside_runtime = tokio::runtime::Handle::try_current().is_ok();
        let servers: Vec<Arc<LspServer>> = self
            .inner
            .lock()
            .ok()
            .map(|mut inner| inner.servers.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        if inside_runtime {
            for server in &servers {
                server.kill_child();
            }
        } else {
            SHARED_LSP_RUNTIME.block_on(async {
                for server in servers {
                    server.shutdown().await;
                }
            });
        }
    }
}

pub type SharedLspHub = Arc<LspHub>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_budget_resets_after_cooldown() {
        // A server that survived the cooldown is a healthy start: exit resets the budget.
        assert_eq!(
            effective_restart_count(2, RESTART_COOLDOWN, false),
            0,
            "healthy lifetime must reset the restart budget"
        );
        assert_eq!(
            effective_restart_count(0, RESTART_COOLDOWN, false),
            0,
            "reset from zero stays zero"
        );
        assert_eq!(
            effective_restart_count(2, RESTART_COOLDOWN, true),
            2,
            "watchdog kill must not reset the budget"
        );
        // Rapid crash loop keeps counting.
        assert_eq!(effective_restart_count(0, Duration::from_secs(5), false), 0);
        assert_eq!(effective_restart_count(1, Duration::from_secs(5), false), 1);
        assert_eq!(effective_restart_count(2, Duration::from_secs(5), false), 2);
        // Near-zero lifetime counts as a crash loop (well below cooldown).
        assert_eq!(
            effective_restart_count(2, Duration::from_millis(0), false),
            2
        );
    }

    #[test]
    fn background_reaper_reaps_idle_entries_without_requests() {
        let hub = Arc::new(LspHub::new());
        hub.set_reaper_interval_for_test(Duration::from_millis(5));
        let key = ServerKey {
            command: "fake-ls".into(),
            project_root: PathBuf::from("/fake/project"),
        };
        {
            let mut inner = hub.inner.lock().expect("hub lock");
            inner.idle_timeout = Duration::from_millis(10);
            inner.last_used.insert(key, Instant::now());
        }
        // No hub request: reclaim must come solely from the background reaper.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !hub.inner.lock().expect("hub lock").last_used.is_empty() {
            assert!(Instant::now() < deadline, "reaper left idle entry behind");
            std::thread::sleep(Duration::from_millis(10));
        }
        hub.shutdown_reaper();
    }

    #[test]
    fn reaper_exits_on_shutdown() {
        let hub = LspHub::new();
        hub.set_reaper_interval_for_test(Duration::from_millis(5));
        assert!(hub.reaper_alive_for_test());
        hub.shutdown_reaper();
        let deadline = Instant::now() + Duration::from_secs(2);
        while hub.reaper_alive_for_test() {
            assert!(Instant::now() < deadline, "reaper task did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
