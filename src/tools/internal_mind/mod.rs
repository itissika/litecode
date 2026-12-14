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
    if !litecode_retrieval::tools_config::read_global_tools_config()
        .retrieval
        .enabled
    {
        return None;
    }
    let disc = litecode_retrieval::tools_config::EngineDiscovery::read_live(
        &litecode_retrieval::tools_config::engine_discovery_path(),
    )?;
    let addr = disc.embed_addr?.trim().to_string();
    if addr.is_empty() {
        return None;
    }
    let token = disc.embed_token.unwrap_or_default().trim().to_string();
    Some((addr, token))
}
