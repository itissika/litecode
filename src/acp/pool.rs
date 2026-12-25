use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::client::AcpStdioClient;
use super::config::{AcpConfigFile, read_acp_config};
use super::presets::{AcpPresetId, resolve_binary};
use crate::types::{LitecodeError, Result};

#[derive(Default)]
pub struct AcpProcessPool {
    clients: Mutex<HashMap<(PathBuf, AcpPresetId), Arc<AcpStdioClient>>>,
}

impl AcpProcessPool {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn get_or_spawn(
        &self,
        workspace_root: &Path,
        preset: AcpPresetId,
    ) -> Result<Arc<AcpStdioClient>> {
        let key = (workspace_root.to_path_buf(), preset);
        {
            let mut map = self.clients.lock().await;
            if let Some(client) = map.get(&key) {
                if client.is_alive() {
                    return Ok(Arc::clone(client));
                }
                map.remove(&key);
            }
        }

        let cfg = read_acp_config();
        let spec = preset.spec();
        if !cfg.cli_override(preset).enabled {
            return Err(LitecodeError::Config(format!(
                "ACP CLI '{}' is disabled in Settings → CLI",
                spec.display_name
            )));
        }
        let (cmd, args) = cfg.effective_command(spec);
        let resolved = resolve_binary(&cmd).ok_or_else(|| {
            LitecodeError::Config(format!(
                "ACP CLI '{}' ('{}') not found on PATH. Install: {}",
                spec.display_name, cmd, spec.install_hint
            ))
        })?;
        let client = Arc::new(AcpStdioClient::spawn(
            preset.as_str(),
            &resolved.to_string_lossy(),
            &args,
            workspace_root,
        )?);
        client.ensure_initialized().await?;

        let mut map = self.clients.lock().await;
        map.insert(key, Arc::clone(&client));
        Ok(client)
    }

    pub async fn get_live_with_session(
        &self,
        workspace_root: &Path,
        preset: AcpPresetId,
        remote_sid: &str,
    ) -> Option<Arc<AcpStdioClient>> {
        let key = (workspace_root.to_path_buf(), preset);
        let map = self.clients.lock().await;
        let client = map.get(&key)?;
        if client.is_alive() && client.has_open_session(remote_sid) {
            Some(Arc::clone(client))
        } else {
            None
        }
    }

    pub async fn shutdown_all(&self) {
        let mut map = self.clients.lock().await;
        for (_, client) in map.drain() {
            client.shutdown();
        }
    }
}

fn ensure_absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    std::fs::canonicalize(path)
        .or_else(|_| std::env::current_dir().map(|d| d.join(path)))
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Build ACP `mcpServers` list injecting standalone `litecode-tools --mode run-code`.
pub fn build_injected_mcp_servers(workspace_root: &Path, cfg: &AcpConfigFile) -> Vec<Value> {
    if !cfg.inject_litecode_tools {
        return Vec::new();
    }
    let Some(bin) = crate::mcp::builtin_servers::resolve_builtin_mcp_binary("litecode-tools")
    else {
        tracing::warn!("litecode-tools binary not found; skipping ACP MCP injection");
        return Vec::new();
    };
    let abs_bin = ensure_absolute(&bin);
    let abs_ws = ensure_absolute(workspace_root);
    vec![json!({
        "name": "litecode-tools",
        "command": abs_bin.to_string_lossy(),
        "args": [
            "--mode",
            "run-code",
            "--workspace",
            abs_ws.to_string_lossy(),
        ],
        "env": []
    })]
}
