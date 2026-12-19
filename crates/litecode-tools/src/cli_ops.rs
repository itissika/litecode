use std::path::Path;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::config::{
    CliOverrides, engine_discovery_path, global_tools_config_path,
    resolve_tools_config, workspace_tools_config_path,
};
use crate::daemon::SharedEngineClient;

pub async fn run_doctor(workspace_root: &Path, as_json: bool) -> anyhow::Result<()> {
    let cfg = resolve_tools_config(workspace_root, &CliOverrides::default());
    let model_probe = litecode_retrieval::probe_embedding_model();
    let model_ready = litecode_retrieval::embedding_model_ready(cfg.retrieval.model_dir.as_deref());
    let cancel = CancellationToken::new();
    let daemon_status = SharedEngineClient::status_if_running(workspace_root, &cancel)
        .await
        .ok()
        .flatten();

    let lsp_servers: Vec<Value> = tokio::task::spawn_blocking(|| {
        litecode_lsp::deps::known_server_ids()
            .into_iter()
            .map(|id| {
                let runnable = litecode_lsp::deps::command_runnable_command_in(id, None).is_ok();
                let auto = litecode_lsp::deps::auto_installable_server_id(id).is_some();
                json!({
                    "id": id,
                    "ready": runnable,
                    "auto_installable": auto,
                })
            })
            .collect()
    })
    .await
    .unwrap_or_default();

    let report = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "default_mode": "run-code",
        "workspace": workspace_root,
        "config_paths": {
            "global": global_tools_config_path(),
            "workspace": workspace_tools_config_path(workspace_root),
            "discovery": engine_discovery_path(),
        },
        "config": cfg,
        "embedding_model": {
            "ready": model_ready,
            "probe": model_probe,
        },
        "daemon": daemon_status,
        "lsp_servers": lsp_servers,
    });

    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!("litecode-tools {} (default mode: run-code)", env!("CARGO_PKG_VERSION"));
    println!("workspace: {}", workspace_root.display());
    println!(
        "embedding model: {}",
        if model_ready {
            "ready".to_string()
        } else {
            "missing (run `litecode-tools setup-model`)".to_string()
        }
    );
    match &daemon_status {
        Some(st) => {
            let pid = st.get("daemon_pid").and_then(Value::as_u64).unwrap_or(0);
            let dev = st
                .pointer("/retrieval/embed_device")
                .and_then(Value::as_str)
                .unwrap_or("none");
            let ret_state = st
                .pointer("/retrieval/state")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let sync = st
                .pointer("/retrieval/sync_pct")
                .and_then(Value::as_u64)
                .map(|p| format!("{p}%"))
                .unwrap_or_else(|| "-".into());
            println!("engine-daemon: running (pid={pid}, retrieval={ret_state} sync={sync} device={dev})");
        }
        None => println!("engine-daemon: not running (lazy-starts on first LSP/code_search call)"),
    }
    println!(
        "lsp config: enabled={}, auto_install={}",
        cfg.lsp.enabled, cfg.lsp.auto_install
    );
    for s in &lsp_servers {
        let id = s.get("id").and_then(Value::as_str).unwrap_or("?");
        let ready = s.get("ready").and_then(Value::as_bool).unwrap_or(false);
        let auto = s
            .get("auto_installable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let state = if ready {
            "ready"
        } else if auto {
            "missing (auto-installable)"
        } else {
            "missing (manual install)"
        };
        println!("  - {id}: {state}");
    }
    Ok(())
}

pub async fn run_daemon_status(workspace_root: &Path) -> anyhow::Result<()> {
    let cancel = CancellationToken::new();
    match SharedEngineClient::status_if_running(workspace_root, &cancel).await? {
        Some(v) => println!("{}", serde_json::to_string_pretty(&v)?),
        None => println!("{}", json!({ "running": false })),
    }
    Ok(())
}

pub async fn run_daemon_stop(workspace_root: &Path) -> anyhow::Result<()> {
    let cancel = CancellationToken::new();
    match SharedEngineClient::stop_running_daemon(workspace_root, &cancel).await? {
        Some(v) => println!("{}", serde_json::to_string_pretty(&v)?),
        None => println!("{}", json!({ "running": false, "stopped": false })),
    }
    Ok(())
}

pub async fn run_daemon_refresh(workspace_root: &Path) -> anyhow::Result<()> {
    let cancel = CancellationToken::new();
    let client = SharedEngineClient::new(workspace_root.to_path_buf(), CliOverrides::default());
    let v = client.refresh_retrieval(&cancel).await?;
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}

pub async fn run_lsp_list() -> anyhow::Result<()> {
    let servers: Vec<Value> = tokio::task::spawn_blocking(|| {
        litecode_lsp::deps::known_server_ids()
            .into_iter()
            .map(|id| {
                let ready = litecode_lsp::deps::command_runnable_command_in(id, None).is_ok();
                let auto = litecode_lsp::deps::auto_installable_server_id(id).is_some();
                json!({ "id": id, "ready": ready, "auto_installable": auto })
            })
            .collect()
    })
    .await?;
    println!("{}", serde_json::to_string_pretty(&servers)?);
    Ok(())
}

pub async fn run_lsp_install(server_id: &str) -> anyhow::Result<()> {
    eprintln!("Installing language server '{server_id}'...");
    litecode_lsp::install::install_server_to_lsp_dir(server_id, None).await?;
    println!(
        "{}",
        json!({
            "server_id": server_id,
            "installed": true,
            "dir": litecode_lsp::paths::lsp_dir().ok(),
        })
    );
    Ok(())
}
