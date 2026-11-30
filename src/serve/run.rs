use std::net::SocketAddr;
use std::sync::Arc;

use crate::config::{ResolvedConfig, SettingsWriter, TurnGuardRegistry, WorkspaceState};
use crate::engines::WorkspaceEngines;
use crate::optional::EngineManager;
use crate::serve::router;
use crate::serve::state::ServeState;
use crate::serve::web_dist;

pub struct ServeOptions {
    pub bind: String,
    pub loopback_only: bool,
    pub require_auth: bool,
    pub parent_pid: Option<u32>,
    pub shutdown_on_stdin_eof: bool,
    /// Multi-workspace base (`--daemon`): mounts its permanent default workspace.
    pub daemon: bool,
    /// Override the directory holding the global DB.
    pub state_dir: Option<std::path::PathBuf>,
}

/// Resolve auth token from `LITECODE_TOKEN` env only (non-empty).
fn resolve_auth_token() -> Option<String> {
    std::env::var("LITECODE_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
}

/// Bind / auth policy for `serve`:
/// - `--loopback-only` rejects non-loopback binds.
/// - Non-loopback binds require `--require-auth` (and a non-empty token).
/// - `--require-auth` alone does **not** imply loopback-only.
pub fn validate_serve_bind(
    addr: SocketAddr,
    loopback_only: bool,
    require_auth: bool,
    has_token: bool,
) -> anyhow::Result<()> {
    if loopback_only && !addr.ip().is_loopback() {
        anyhow::bail!("bind address {addr} is not loopback (loopback-only mode enabled)");
    }
    if !addr.ip().is_loopback() && !require_auth {
        anyhow::bail!(
            "non-loopback bind {addr} requires --require-auth (and a non-empty LITECODE_TOKEN)"
        );
    }
    if require_auth && !has_token {
        anyhow::bail!("--require-auth is set but LITECODE_TOKEN is missing or empty");
    }
    Ok(())
}

/// Resolve the global SQLite path (isolated under `--state-dir` when provided).
fn resolve_global_db_path(state_dir: Option<&std::path::Path>) -> anyhow::Result<std::path::PathBuf> {
    match state_dir {
        Some(dir) => {
            std::fs::create_dir_all(dir)?;
            Ok(dir.join("litecode.db"))
        }
        None => Ok(crate::config::global_db::default_db_path()),
    }
}

pub fn run(
    resolved: ResolvedConfig,
    agent_name: String,
    workspace: WorkspaceState,
    session_id: Option<String>,
    options: ServeOptions,
) -> anyhow::Result<()> {
    let addr: SocketAddr = options
        .bind
        .parse()
        .map_err(|e| anyhow::anyhow!("invalid bind {}: {e}", options.bind))?;

    let auth_token = resolve_auth_token();
    validate_serve_bind(
        addr,
        options.loopback_only,
        options.require_auth,
        auth_token.is_some(),
    )?;

    let web_dist = web_dist::resolve_web_dist()?;
    tracing::info!("web dist: {}", web_dist.display());

    // Reap language servers leaked by earlier instances that died without
    // graceful shutdown (pre job-object builds, crashes, taskkill). WP-167:
    // runs in the background; every language-server spawn waits for it
    // (crate::lsp::sweep_gate), so it still finishes before the first one.
    // Must arm before ServeState / LspHub construction (WorkspaceEngines::new).
    crate::lsp::sweep_gate::global()
        .start_background(crate::proc_lifetime::sweep_orphan_lsp_processes);

    // One guard per workspace root; this serve process owns exactly one workspace.
    let turn_guards = Arc::new(TurnGuardRegistry::new());
    let turn_guard = turn_guards.for_workspace(&workspace.workspace_root);
    let global_db_path = resolve_global_db_path(options.state_dir.as_deref())?;
    let mut settings_writer = SettingsWriter::with_registry(global_db_path, Arc::clone(&turn_guards));
    let engine_manager = Arc::new(EngineManager::new());
    engine_manager.reconcile(&resolved);
    let workspace_engines = Arc::new(WorkspaceEngines::new());
    // Shared embed broker first: the worker inherits it at spawn time.
    if let Some(broker) = engine_manager.embed_broker() {
        let (addr, token) = broker.endpoint();
        workspace_engines.set_embed_endpoint(addr, token);
    }
    settings_writer.set_engine_manager(Arc::clone(&engine_manager));
    let settings_writer = Arc::new(settings_writer);
    workspace_engines.reconcile(&resolved);
    workspace_engines
        .path_index()
        .attach(resolved.workspace_root());

    let sessions_db = workspace.paths.sessions_db.clone();
    let state = ServeState::new(
        resolved,
        agent_name,
        workspace,
        engine_manager,
        workspace_engines,
        session_id,
        auth_token,
        turn_guard,
        settings_writer,
    )
    .map_err(|e| {
        eprintln!(
            "sidecar failed before READY\n  sessions.db: {}\n  {e:#}",
            sessions_db.display()
        );
        e
    })?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let shutdown_watch = crate::serve::shutdown::ShutdownWatch {
        parent_pid: options.parent_pid,
        stdin_eof: options.shutdown_on_stdin_eof,
    };

    if options.daemon {
        // Multi-workspace base: the instance table and the shutdown sequence live
        // here. The default mount is adopted, never rebuilt, so `sweep_gate` is
        // still armed before any ServeState exists.
        let mut daemon =
            crate::serve::DaemonState::from_single_workspace(state, Arc::clone(&turn_guards));
        daemon.daemon_mode = true;
        tracing::info!(
            instances = daemon.mounted_count(),
            "--daemon: multi-workspace base active"
        );
        return rt.block_on(router::listen_daemon(daemon, addr, web_dist, shutdown_watch));
    }

    rt.block_on(router::listen(state, addr, web_dist, shutdown_watch))
}

/// `--daemon` boot: default workspace first, then the registry, then `--workspace`.
///
/// The permanent default workspace lives next to the global DB and always mounts
/// first, so no request ever meets a workspace-less daemon. Previously registered
/// roots are re-mounted best-effort so a restart restores the rail.
pub fn run_daemon(
    agent_name: String,
    initial_workspace: Option<std::path::PathBuf>,
    session_id: Option<String>,
    options: ServeOptions,
) -> anyhow::Result<()> {
    let addr: SocketAddr = options
        .bind
        .parse()
        .map_err(|e| anyhow::anyhow!("invalid bind {}: {e}", options.bind))?;

    let auth_token = resolve_auth_token();
    validate_serve_bind(
        addr,
        options.loopback_only,
        options.require_auth,
        auth_token.is_some(),
    )?;

    let web_dist = web_dist::resolve_web_dist()?;
    tracing::info!("web dist: {}", web_dist.display());

    // Same arm order as `run`: no engine or workspace may exist yet.
    crate::lsp::sweep_gate::global()
        .start_background(crate::proc_lifetime::sweep_orphan_lsp_processes);

    let turn_guards = Arc::new(TurnGuardRegistry::new());
    let global_db_path = resolve_global_db_path(options.state_dir.as_deref())?;
    let mut settings_writer =
        SettingsWriter::with_registry(global_db_path.clone(), Arc::clone(&turn_guards));
    let engine_manager = Arc::new(EngineManager::new());
    settings_writer.set_engine_manager(Arc::clone(&engine_manager));
    let settings_writer = Arc::new(settings_writer);

    // Zero instances at first: the default workspace below is the floor.
    let mut daemon = crate::serve::DaemonState::new(
        engine_manager,
        settings_writer,
        turn_guards,
        auth_token,
        global_db_path.clone(),
        None,
        true,
    );
    daemon.default_agent = agent_name;

    // Canonical default workspace: `<state dir>/default-workspace`.
    let default_dir = crate::config::global_db::default_workspace_dir_for(&global_db_path);
    std::fs::create_dir_all(&default_dir)
        .map_err(|e| anyhow::anyhow!("default workspace {}: {e}", default_dir.display()))?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let shutdown_watch = crate::serve::shutdown::ShutdownWatch {
        parent_pid: options.parent_pid,
        stdin_eof: options.shutdown_on_stdin_eof,
    };

    rt.block_on(async move {
        // ① The default workspace always mounts first; `session_id` belongs to it
        // unless `--workspace` names another folder.
        let default_session = if initial_workspace.is_none() {
            session_id.clone()
        } else {
            None
        };
        let default_mounted = daemon
            .mount_workspace(default_dir.clone(), default_session)
            .map_err(|error| {
                anyhow::anyhow!("default workspace {}: {error:#}", default_dir.display())
            })?;
        let default_id = default_mounted.state.workspace_id.clone();
        daemon.default_workspace_id = Some(default_id.clone());
        {
            let resolved = default_mounted
                .state
                .runtime
                .read()
                .expect("runtime lock")
                .resolved
                .clone();
            daemon.engine_manager.reconcile(&resolved);
            if let Some(broker) = daemon.engine_manager.embed_broker() {
                let (addr, token) = broker.endpoint();
                default_mounted.state.ide.engines.set_embed_endpoint(addr, token);
            }
            default_mounted.state.ide.engines.reconcile(&resolved);
        }
        register_default_workspace(&global_db_path, &default_id, default_mounted.root());
        tracing::info!(
            workspace_id = %default_id,
            root = %default_mounted.root().display(),
            "--daemon: default workspace mounted"
        );

        // ② Restore the last session's workspaces, one row at a time.
        let rows = crate::config::global_db::load_workspace_registry(&global_db_path)
            .unwrap_or_default();
        let mut restored = 0usize;
        for row in rows {
            let root = std::path::PathBuf::from(&row.root);
            if !root.is_dir() {
                tracing::warn!(root = %root.display(), "registered workspace is gone");
                continue;
            }
            // A locked or moved folder is skipped, never fatal.
            match daemon.mount_workspace(root.clone(), None) {
                Ok(_) => restored += 1,
                Err(error) => {
                    tracing::warn!(root = %root.display(), error = %format!("{error:#}"), "workspace restore failed")
                }
            }
        }

        // ③ An explicit `--workspace` is mounted as an ordinary row: the
        // permanent `<state dir>/default-workspace` from step ① stays the only
        // default, so this folder remains normally unmountable.
        if let Some(root) = initial_workspace {
            let mounted = daemon.mount_workspace(root.clone(), session_id).map_err(|error| {
                anyhow::anyhow!("--workspace {}: {error:#}", root.display())
            })?;
            tracing::info!(
                workspace_id = %mounted.state.workspace_id,
                root = %mounted.root().display(),
                "--daemon: --workspace mounted as a regular row"
            );
        }

        tracing::info!(
            instances = daemon.mounted_count(),
            restored,
            default_workspace = ?daemon.default_workspace_id,
            "--daemon: multi-workspace base ready"
        );
        router::listen_daemon(daemon, addr, web_dist, shutdown_watch).await
    })
}

/// Mark one registry row as THE default: `Default` name, pinned, and the flag
/// cleared from every other row.
fn register_default_workspace(db_path: &std::path::Path, workspace_id: &str, root: &std::path::Path) {
    let last_opened_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    let row = crate::config::global_db::RegisteredWorkspace {
        workspace_id: workspace_id.to_string(),
        root: root.to_string_lossy().to_string(),
        display_name: "Default".to_string(),
        last_opened_at,
        pinned: true,
        sort_index: 0,
        is_default: true,
    };
    if let Err(error) = crate::config::global_db::upsert_registered_workspace(db_path, row) {
        // Bookkeeping only: a daemon that works must not die over its registry.
        tracing::warn!(workspace_id = %workspace_id, error = %error, "default workspace registry upsert failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    fn all_interfaces(port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port)
    }

    #[test]
    fn loopback_only_rejects_non_loopback_even_with_auth() {
        let err = validate_serve_bind(all_interfaces(7483), true, true, true)
            .expect_err("loopback-only must still reject 0.0.0.0");
        assert!(err.to_string().contains("loopback"));
    }
}
