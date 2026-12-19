use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use tokio::io::BufReader;
use tracing_subscriber::EnvFilter;

use litecode_tools::config::{CliOverrides, SandboxMode};
use litecode_tools::fs_util::normalize_lexical;
use litecode_tools::mcp::server::{McpServer, ServerConfig, ServerMode, WorkspacePolicy};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliMode {
    RunCode,
    Direct,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliSandbox {
    Off,
    Workspace,
}

#[derive(Debug, Parser)]
#[command(
    name = "litecode-tools",
    version,
    about = "Unified standalone MCP 2025-06-18 tool server with built-in run_code mode and shared engine daemon"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    #[arg(long, env = "LITECODE_WORKSPACE")]
    workspace: Option<PathBuf>,

    #[arg(long, value_enum, default_value_t = CliMode::RunCode)]
    mode: CliMode,

    #[arg(long)]
    disable_lsp: bool,

    #[arg(long)]
    no_lsp_auto_install: bool,

    #[arg(long)]
    lsp_auto_install: bool,

    #[arg(long)]
    disable_knowledge: bool,

    #[arg(long)]
    disable_code_search: bool,

    #[arg(long, value_enum)]
    sandbox: Option<CliSandbox>,

    #[arg(long)]
    read_only: bool,

    #[arg(long)]
    max_output_bytes: Option<usize>,

    #[arg(long)]
    spill_dir: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    #[command(hide = true, name = "engine-daemon")]
    EngineDaemon,
    #[command(hide = true, name = "code-search-worker")]
    CodeSearchWorker,
    #[command(hide = true, name = "embed-worker")]
    EmbedWorker,
    #[command(name = "setup-model", about = "Download and verify the local embedding model")]
    SetupModel {
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        target_dir: Option<PathBuf>,
    },
    #[command(name = "doctor", about = "Diagnose model, engine-daemon, and LSP server readiness")]
    Doctor {
        #[arg(long)]
        json: bool,
    },
    #[command(name = "daemon", about = "Inspect or control the shared engine-daemon")]
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    #[command(name = "lsp", about = "List or install managed language servers")]
    Lsp {
        #[command(subcommand)]
        action: LspAction,
    },
}

#[derive(Debug, Subcommand)]
enum DaemonAction {
    Status,
    Stop,
    Refresh,
}

#[derive(Debug, Subcommand)]
enum LspAction {
    List,
    Install { server_id: String },
}

fn resolve_cli_workspace(cli_ws: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    match cli_ws {
        Some(dir) if dir.is_absolute() => Ok(normalize_lexical(&dir)),
        Some(dir) => Ok(normalize_lexical(&std::env::current_dir()?.join(dir))),
        None => Ok(std::env::current_dir()?),
    }
}

fn resolve_workspace_policy(cli_ws: Option<PathBuf>) -> anyhow::Result<WorkspacePolicy> {
    match cli_ws {
        Some(dir) if dir.is_absolute() => Ok(WorkspacePolicy::Pinned(normalize_lexical(&dir))),
        Some(dir) => Ok(WorkspacePolicy::Pinned(normalize_lexical(
            &std::env::current_dir()?.join(dir),
        ))),
        None => Ok(WorkspacePolicy::Dynamic),
    }
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::CodeSearchWorker) => return litecode_tools::workers::code_search_worker::run(),
        Some(Command::EmbedWorker) => return litecode_tools::workers::embed_worker::run(),
        _ => {}
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    rt.block_on(async move {
        match cli.command {
            Some(Command::EngineDaemon) => litecode_tools::daemon::run_engine_daemon().await,
            Some(Command::SetupModel {
                base_url,
                target_dir,
            }) => litecode_tools::setup_model::run_setup_model(base_url, target_dir).await,
            Some(Command::Doctor { json }) => {
                let ws = resolve_cli_workspace(cli.workspace)?;
                litecode_tools::cli_ops::run_doctor(&ws, json).await
            }
            Some(Command::Daemon { action }) => {
                let ws = resolve_cli_workspace(cli.workspace)?;
                match action {
                    DaemonAction::Status => litecode_tools::cli_ops::run_daemon_status(&ws).await,
                    DaemonAction::Stop => litecode_tools::cli_ops::run_daemon_stop(&ws).await,
                    DaemonAction::Refresh => litecode_tools::cli_ops::run_daemon_refresh(&ws).await,
                }
            }
            Some(Command::Lsp { action }) => match action {
                LspAction::List => litecode_tools::cli_ops::run_lsp_list().await,
                LspAction::Install { server_id } => {
                    litecode_tools::cli_ops::run_lsp_install(&server_id).await
                }
            },
            None => {
                let workspace = resolve_workspace_policy(cli.workspace)?;
                let mode = match cli.mode {
                    CliMode::RunCode => ServerMode::RunCode,
                    CliMode::Direct => ServerMode::Direct,
                };
                let overrides = CliOverrides {
                    disable_lsp: cli.disable_lsp,
                    disable_lsp_auto_install: cli.no_lsp_auto_install,
                    enable_lsp_auto_install: cli.lsp_auto_install,
                    disable_knowledge: cli.disable_knowledge,
                    disable_code_search: cli.disable_code_search,
                    sandbox: cli.sandbox.map(|s| match s {
                        CliSandbox::Off => SandboxMode::Off,
                        CliSandbox::Workspace => SandboxMode::Workspace,
                    }),
                    read_only: cli.read_only,
                    max_output_bytes: cli.max_output_bytes,
                };
                let server = McpServer::new(ServerConfig {
                    workspace,
                    mode,
                    overrides,
                    spill_dir: cli.spill_dir,
                });
                let stdin = BufReader::new(tokio::io::stdin());
                let stdout = tokio::io::stdout();
                server.serve(stdin, stdout).await?;
                Ok(())
            }
            Some(Command::CodeSearchWorker | Command::EmbedWorker) => unreachable!(),
        }
    })
}
