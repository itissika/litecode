use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use litecode_retrieval::{AttachConfig, RetrievalClient};
use tokio::io::BufReader;

use retrieval_mcp::mcp::server::{McpServer, ServerConfig};

#[derive(Parser, Debug)]
#[command(
    name = "retrieval-mcp",
    version,
    about = "Standalone MCP 2025-06-18+ server for hybrid lexical + semantic code and session retrieval"
)]
struct Cli {
    /// Workspace root directory.
    #[arg(long, default_value = ".", env = "LITECODE_WORKSPACE")]
    workspace: PathBuf,

    /// Optional LiteCode Retrieval IPC address for code_search.
    #[arg(long, env = "LITECODE_RETRIEVAL_IPC_ADDR")]
    retrieval_ipc: Option<String>,

    /// Optional active session id (excludes active window in session_search).
    #[arg(long, env = "LITECODE_SESSION_ID")]
    session_id: Option<String>,

    /// Optional path to LiteCode sessions.db (defaults to <workspace>/.litecode/sessions.db).
    #[arg(long, env = "LITECODE_SESSIONS_DB")]
    sessions_db: Option<PathBuf>,

    /// Optional EmbedBroker TCP address for semantic session search.
    #[arg(long, env = "LITECODE_EMBED_ADDR")]
    embed_ipc: Option<String>,

    /// Optional EmbedBroker auth token.
    #[arg(long, env = "LITECODE_EMBED_TOKEN")]
    embed_token: Option<String>,
}

fn default_retrieval_discovery_file() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("LITECODE_RETRIEVAL_IPC_DISCOVERY") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
    Some(home.join(".litecode").join("retrieval-ipc.json"))
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .try_init();

    let cli = Cli::parse();
    let workspace_root = std::fs::canonicalize(&cli.workspace).unwrap_or(cli.workspace);

    let retrieval_cfg = AttachConfig {
        addr: cli.retrieval_ipc,
        token: std::env::var(litecode_retrieval::ENV_ENGINE_IPC_TOKEN).ok(),
        discovery_path: default_retrieval_discovery_file(),
    };
    let retrieval = Arc::new(RetrievalClient::connect_or_noop(&workspace_root, retrieval_cfg).await);

    let config = ServerConfig {
        workspace_root,
        session_id: cli.session_id,
        sessions_db: cli.sessions_db,
        embed_ipc: cli.embed_ipc,
        embed_token: cli.embed_token,
    };

    let server = McpServer::new(config, retrieval);
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    server.serve(stdin, stdout).await
}
