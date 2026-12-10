use std::path::PathBuf;

use clap::Parser;
use tokio::io::BufReader;

use mind_mcp::mcp::server::{McpServer, ServerConfig};

#[derive(Parser, Debug)]
#[command(
    name = "mind-mcp",
    version,
    about = "Standalone bidirectional MCP 2025-06-18+ server for cognitive, workflow, knowledge, and session-memory tools"
)]
struct Cli {
    /// Workspace root directory (overridden by MCP roots/list when client supports roots).
    #[arg(long, default_value = ".", env = "LITECODE_WORKSPACE")]
    workspace: PathBuf,

    /// Optional active session id (scopes todo/plan/memory state and excludes active window in session_search).
    #[arg(long, env = "LITECODE_SESSION_ID")]
    session_id: Option<String>,

    /// Optional path to LiteCode sessions.db (defaults to <workspace>/.litecode/sessions.db).
    #[arg(long, env = "LITECODE_SESSIONS_DB")]
    sessions_db: Option<PathBuf>,

    /// Optional state directory for mind-owned session files (defaults to <workspace>/.litecode/mind).
    #[arg(long, env = "LITECODE_MIND_STATE_DIR")]
    state_dir: Option<PathBuf>,

    /// Optional EmbedBroker TCP address for semantic session search.
    #[arg(long, env = "LITECODE_EMBED_ADDR")]
    embed_ipc: Option<String>,

    /// Optional EmbedBroker auth token.
    #[arg(long, env = "LITECODE_EMBED_TOKEN")]
    embed_token: Option<String>,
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

    let config = ServerConfig {
        workspace_root,
        session_id: cli.session_id,
        sessions_db: cli.sessions_db,
        state_dir: cli.state_dir,
        embed_ipc: cli.embed_ipc,
        embed_token: cli.embed_token,
    };

    let server = McpServer::new(config);
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    server.serve(stdin, stdout).await
}
