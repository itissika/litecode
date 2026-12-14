pub mod memory;
pub mod protocol;
pub mod resources;
pub mod server;
pub mod session_search;
pub mod state;
pub mod tools;

use std::path::PathBuf;

use tokio::io::BufReader;

use server::{McpServer, ServerConfig};

/// Spawn the in-process internal mind MCP server connected over an in-memory duplex stream.
pub fn spawn_in_process_mind(
    workspace_root: PathBuf,
) -> (tokio::io::DuplexStream, tokio::task::JoinHandle<()>) {
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_io);
    let server = McpServer::new(ServerConfig {
        workspace_root,
        session_id: None,
        state_dir: None,
    });
    let handle = tokio::spawn(async move {
        let _ = server.serve(BufReader::new(srv_r), srv_w).await;
    });
    (client_io, handle)
}

/// Read the live `embed_addr` / `embed_token` published by `litecode-tools engine-daemon`.
pub fn discover_shared_embed_endpoint() -> Option<(String, String)> {
    let path = if let Ok(explicit) = std::env::var("LITECODE_TOOLS_ENGINE_DISCOVERY") {
        let t = explicit.trim();
        if !t.is_empty() {
            PathBuf::from(t)
        } else {
            default_discovery_path()?
        }
    } else {
        default_discovery_path()?
    };
    let raw = std::fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let addr = val
        .get("embed_addr")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let token = val
        .get("embed_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    Some((addr, token))
}

fn default_discovery_path() -> Option<PathBuf> {
    if let Ok(home) = std::env::var("LITECODE_HOME") {
        let t = home.trim();
        if !t.is_empty() {
            return Some(PathBuf::from(t).join("tools-engine.json"));
        }
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join(".litecode").join("tools-engine.json"))
}
