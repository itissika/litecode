//! Built-in MCP server discovery (`coding-mcp` and `mind-mcp`).
//!
//! Built-in MCP servers run as workspace singletons (`builtin:coding`,
//! `builtin:mind`). Security/permission enforcement lives 100% in the kernel
//! `PermissionEngine`, and per-session state is scoped via `_meta.session_id`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::schema::{McpServerDefinition, McpTransport};

pub const BUILTIN_CODING_SERVER_ID: &str = "coding";
pub const BUILTIN_MIND_SERVER_ID: &str = "mind";
pub const BUILTIN_RETRIEVAL_SERVER_ID: &str = "retrieval";

pub const BUILTIN_CODING_POOL_KEY: &str = "builtin:coding";
pub const BUILTIN_MIND_POOL_KEY: &str = "builtin:mind";
pub const BUILTIN_RETRIEVAL_POOL_KEY: &str = "builtin:retrieval";

/// Generous kernel-side safety-net RPC timeout (seconds) for built-in MCP servers.
/// Individual tools self-manage their own business timeouts (e.g. `exec`/`wait`).
pub const BUILTIN_MCP_SAFETY_TIMEOUT_SECS: u64 = 600;

#[derive(Debug, Clone, Default)]
pub struct BuiltinMcpEndpoints {
    pub lsp_ipc_addr: Option<String>,
    pub retrieval_ipc_addr: Option<String>,
    pub ipc_token: Option<String>,
    pub embed_addr: Option<String>,
    pub embed_token: Option<String>,
    pub sessions_db: Option<PathBuf>,
}

/// Locate a built-in MCP binary (`coding-mcp` or `mind-mcp`):
/// 1. Sibling of `current_exe()` (or parent dir when running from `target/<profile>/deps/`)
/// 2. Workspace `target/{debug,release}/<name>` in debug builds
/// 3. `PATH` lookup
pub fn resolve_builtin_mcp_binary(name: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    if let Ok(cur) = std::env::current_exe()
        && let Some(dir) = cur.parent()
    {
        let sibling = dir.join(&exe_name);
        if sibling.is_file() {
            return Some(sibling);
        }
        if dir.file_name().and_then(|n| n.to_str()) == Some("deps")
            && let Some(parent) = dir.parent()
        {
            let target_bin = parent.join(&exe_name);
            if target_bin.is_file() {
                return Some(target_bin);
            }
        }
    }

    #[cfg(debug_assertions)]
    {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        for profile in ["debug", "release"] {
            let dev = manifest_dir.join("target").join(profile).join(&exe_name);
            if dev.is_file() {
                return Some(dev);
            }
        }
    }

    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

/// Build auto-mounted built-in MCP server definitions keyed by `(server_id -> (pool_key, def))`.
pub fn builtin_mcp_server_defs(
    workspace_root: &Path,
    endpoints: &BuiltinMcpEndpoints,
) -> HashMap<String, (String, McpServerDefinition)> {
    let mut out = HashMap::new();
    let ws_str = workspace_root.display().to_string();

    if let Some(bin) = resolve_builtin_mcp_binary("coding-mcp") {
        let mut args = vec!["--workspace".to_string(), ws_str.clone()];
        if let Some(addr) = &endpoints.lsp_ipc_addr {
            args.push("--lsp-ipc".into());
            args.push(addr.clone());
        }
        let mut env = HashMap::new();
        if let Some(tok) = &endpoints.ipc_token {
            env.insert(litecode_lsp::ipc::ENV_ENGINE_IPC_TOKEN.into(), tok.clone());
        }
        out.insert(
            BUILTIN_CODING_SERVER_ID.into(),
            (
                BUILTIN_CODING_POOL_KEY.to_string(),
                McpServerDefinition {
                    command: bin.display().to_string(),
                    args,
                    env,
                    transport: McpTransport::Stdio,
                    timeout: BUILTIN_MCP_SAFETY_TIMEOUT_SECS,
                    ..Default::default()
                },
            ),
        );
    }

    if let Some(bin) = resolve_builtin_mcp_binary("mind-mcp") {
        let args = vec!["--workspace".to_string(), ws_str.clone()];
        out.insert(
            BUILTIN_MIND_SERVER_ID.into(),
            (
                BUILTIN_MIND_POOL_KEY.to_string(),
                McpServerDefinition {
                    command: bin.display().to_string(),
                    args,
                    env: HashMap::new(),
                    transport: McpTransport::Stdio,
                    timeout: BUILTIN_MCP_SAFETY_TIMEOUT_SECS,
                    ..Default::default()
                },
            ),
        );
    }

    if let Some(bin) = resolve_builtin_mcp_binary("retrieval-mcp") {
        let mut args = vec!["--workspace".to_string(), ws_str];
        if let Some(addr) = &endpoints.retrieval_ipc_addr {
            args.push("--retrieval-ipc".into());
            args.push(addr.clone());
        }
        if let Some(db) = &endpoints.sessions_db {
            args.push("--sessions-db".into());
            args.push(db.display().to_string());
        }
        let mut env = HashMap::new();
        if let Some(tok) = &endpoints.ipc_token {
            env.insert(litecode_retrieval::ENV_ENGINE_IPC_TOKEN.into(), tok.clone());
        }
        if let Some(addr) = &endpoints.embed_addr {
            env.insert(litecode_retrieval::ENV_EMBED_ADDR.into(), addr.clone());
        }
        if let Some(tok) = &endpoints.embed_token {
            env.insert(litecode_retrieval::ENV_EMBED_TOKEN.into(), tok.clone());
        }
        out.insert(
            BUILTIN_RETRIEVAL_SERVER_ID.into(),
            (
                BUILTIN_RETRIEVAL_POOL_KEY.to_string(),
                McpServerDefinition {
                    command: bin.display().to_string(),
                    args,
                    env,
                    transport: McpTransport::Stdio,
                    timeout: BUILTIN_MCP_SAFETY_TIMEOUT_SECS,
                    ..Default::default()
                },
            ),
        );
    }

    out
}
