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
    /// Multi-workspace base (`--daemon`): no implicit default workspace.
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
    let workspace_engines = Arc::new(WorkspaceEngines::new());
    // Shared embed broker first: the worker inherits it at spawn time.
    if let Some(broker) = engine_manager.embed_broker() {
        let (addr, token) = broker.endpoint();
        workspace_engines.set_embed_endpoint(addr, token);
    }
    settings_writer.set_engine_manager(Arc::clone(&engine_manager));
    let settings_writer = Arc::new(settings_writer);

    // WP-167: web clients are built on first use (P2), not before READY.
    engine_manager.defer_reconcile(&resolved);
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
        // A daemon never guesses a default: every request names its workspace.
        daemon.default_workspace_id = None;
        tracing::info!(
            instances = daemon.mounted_count(),
            "--daemon: multi-workspace base active"
        );
        return rt.block_on(router::listen_daemon(daemon, addr, web_dist, shutdown_watch));
    }

    rt.block_on(router::listen(state, addr, web_dist, shutdown_watch))
}

/// `--daemon` boot: zero mounts, then the registry, then `--workspace`.
///
/// Unlike [`run`] no implicit (cwd) workspace is adopted: `initial_workspace`
/// is `Some` only when the user passed `--workspace` explicitly. Previously
/// registered roots are re-mounted best-effort so a restart restores the rail.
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

    // Zero instances: every mount below is explicit, never guessed.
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

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let shutdown_watch = crate::serve::shutdown::ShutdownWatch {
        parent_pid: options.parent_pid,
        stdin_eof: options.shutdown_on_stdin_eof,
    };

    rt.block_on(async move {
        // Restore the last session's workspaces, one row at a time.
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

        // An explicit `--workspace` is the user's choice, not a guess.
        if let Some(root) = initial_workspace {
            let mounted = daemon.mount_workspace(root.clone(), session_id).map_err(|error| {
                anyhow::anyhow!("--workspace {}: {error:#}", root.display())
            })?;
            daemon.default_workspace_id = Some(mounted.state.workspace_id.clone());
        }

        tracing::info!(
            instances = daemon.mounted_count(),
            restored,
            "--daemon: multi-workspace base ready"
        );
        // `listen_daemon` starts upkeep for every mount, empty is fine.
        router::listen_daemon(daemon, addr, web_dist, shutdown_watch).await
    })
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
