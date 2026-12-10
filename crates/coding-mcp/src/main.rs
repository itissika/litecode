use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, ValueEnum};
use tokio::io::BufReader;
use tracing_subscriber::EnvFilter;

use coding_mcp::bridges::{Bridges, LspBridge, NoopLspBridge};
use coding_mcp::fs_util::normalize_lexical;
use coding_mcp::lsp_bridge::LitecodeLspBridge;
use coding_mcp::mcp::server::{McpServer, Policy, ServerConfig};
use coding_mcp::retrieval_bridge::LitecodeRetrievalBridge;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliPolicy {
    All,
    Safe,
}

impl From<CliPolicy> for Policy {
    fn from(p: CliPolicy) -> Self {
        match p {
            CliPolicy::All => Policy::All,
            CliPolicy::Safe => Policy::Safe,
        }
    }
}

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
    /// Initial workspace root (defaults to current working directory; updated by MCP roots/list).
    #[arg(long)]
    workspace: Option<PathBuf>,

    /// Execution policy: 'all' runs shell commands directly; 'safe' requests confirmation via MCP elicitation/create for non-readonly commands.
    #[arg(long, value_enum, default_value_t = CliPolicy::All)]
    policy: CliPolicy,

    /// LSP integration mode: 'auto' attaches to Daemon IPC or lazily embeds standalone LSP; 'off' disables LSP tools and post-write hooks.
    #[arg(long, value_enum, default_value_t = CliLspMode::Auto)]
    lsp: CliLspMode,

    /// Optional LiteCode LSP engine IPC address (Attach mode).
    #[arg(long, env = "LITECODE_LSP_IPC_ADDR")]
    lsp_ipc: Option<String>,

    /// Optional LiteCode Retrieval engine IPC address (Attach mode).
    #[arg(long, env = "LITECODE_RETRIEVAL_IPC_ADDR")]
    retrieval_ipc: Option<String>,

    /// Restrict write/apply_edits strictly to these directories (repeatable; relative to workspace or absolute).
    #[arg(long = "writable-dir")]
    writable_dirs: Vec<PathBuf>,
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
                ipc_token: ipc_token.clone(),
                discovery_file: None,
            };
            Arc::new(LitecodeLspBridge::new(workspace_root.clone(), cfg))
        }
    };

    let retrieval_cfg = litecode_retrieval::AttachConfig {
        addr: cli.retrieval_ipc.clone(),
        token: ipc_token,
        discovery_path: None,
    };
    let retrieval = Arc::new(
        LitecodeRetrievalBridge::connect_or_noop(&workspace_root, retrieval_cfg).await,
    );

    let mut bridges = Bridges::default();
    bridges.lsp = lsp;
    bridges.retrieval = retrieval;

    let writable_dirs = cli
        .writable_dirs
        .into_iter()
        .map(|d| {
            if d.is_absolute() {
                normalize_lexical(&d)
            } else {
                normalize_lexical(&workspace_root.join(d))
            }
        })
        .collect();

    let server = McpServer::new(ServerConfig {
        workspace_root,
        policy: cli.policy.into(),
        writable_dirs,
        bridges,
    });

    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    server.serve(stdin, stdout).await
}
