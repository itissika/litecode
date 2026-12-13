use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, ValueEnum};
use tokio::io::BufReader;
use tracing_subscriber::EnvFilter;

use coding_mcp::bridges::{Bridges, LspBridge, NoopLspBridge};
use coding_mcp::fs_util::normalize_lexical;
use coding_mcp::lsp_bridge::LitecodeLspBridge;
use coding_mcp::mcp::server::{McpServer, ServerConfig};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliLspMode {
    Auto,
    Off,
}

#[derive(Debug, Parser)]
#[command(
    name = "coding-mcp",
    version,
    about = "Standalone MCP 2025-06-18 coding tool server"
)]
struct Cli {
    /// Initial workspace root (overridden dynamically when client supports MCP roots/list).
    #[arg(long, env = "LITECODE_WORKSPACE")]
    workspace: Option<PathBuf>,

    /// LSP integration mode: 'auto' attaches to Daemon IPC or lazily embeds standalone LSP; 'off' disables LSP tools and post-write hooks.
    #[arg(long, value_enum, default_value_t = CliLspMode::Auto)]
    lsp: CliLspMode,

    /// Optional LiteCode LSP engine IPC address (Attach mode).
    #[arg(long, env = "LITECODE_LSP_IPC_ADDR")]
    lsp_ipc: Option<String>,
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let cli = Cli::parse();
    let workspace_root = match cli.workspace {
        Some(dir) if dir.is_absolute() => normalize_lexical(&dir),
        Some(dir) => normalize_lexical(&std::env::current_dir()?.join(dir)),
        None => std::env::current_dir()?,
    };

    let ipc_token = std::env::var(litecode_lsp::ipc::ENV_ENGINE_IPC_TOKEN)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let lsp: Arc<dyn LspBridge> = match cli.lsp {
        CliLspMode::Off => Arc::new(NoopLspBridge),
        CliLspMode::Auto => {
            let cfg = litecode_lsp::AttachConfig {
                ipc_addr: cli.lsp_ipc.clone(),
                ipc_token,
                discovery_file: None,
            };
            Arc::new(LitecodeLspBridge::new(workspace_root.clone(), cfg))
        }
    };

    let mut bridges = Bridges::default();
    bridges.lsp = lsp;

    let server = McpServer::new(ServerConfig {
        workspace_root,
        bridges,
    });

    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    server.serve(stdin, stdout).await
}
