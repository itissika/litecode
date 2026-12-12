//! Built-in MCP server discovery (`coding-mcp` and `mind-mcp`).
//!
//! Pool-key isolation guarantees concurrent sessions and parent/subagent turns
//! never kill or restart each other's MCP child processes:
//! - `mind-mcp` runs as one workspace singleton (`builtin:mind`) and scopes
//!   state per call via JSON-RPC `_meta.session_id`.
//! - `coding-mcp` is keyed by security policy (`builtin:coding:all`,
//!   `builtin:coding:safe`, `builtin:coding:plan`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::schema::{McpServerDefinition, McpTransport, ToolPreset};

pub const BUILTIN_CODING_SERVER_ID: &str = "coding";
pub const BUILTIN_MIND_SERVER_ID: &str = "mind";

pub const BUILTIN_CODING_POOL_PREFIX: &str = "builtin:coding:";
pub const BUILTIN_MIND_POOL_KEY: &str = "builtin:mind";

pub fn builtin_coding_pool_key(policy: ToolPreset, plan_mode: bool) -> &'static str {
    if plan_mode {
        "builtin:coding:plan"
    } else {
        match policy {
            ToolPreset::All => "builtin:coding:all",
            ToolPreset::Safe => "builtin:coding:safe",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BuiltinMcpEndpoints {
    pub lsp_ipc_addr: Option<String>,
    pub retrieval_ipc_addr: Option<String>,
    pub ipc_token: Option<String>,
    pub embed_addr: Option<String>,
    pub embed_token: Option<String>,
    pub sessions_db: Option<PathBuf>,
    pub coding_policy: ToolPreset,
    pub plan_mode: bool,
}

impl Default for BuiltinMcpEndpoints {
    fn default() -> Self {
        Self {
            lsp_ipc_addr: None,
            retrieval_ipc_addr: None,
            ipc_token: None,
            embed_addr: None,
            embed_token: None,
            sessions_db: None,
            coding_policy: ToolPreset::All,
            plan_mode: false,
        }
    }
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
        let policy = if endpoints.plan_mode {
            "safe"
        } else {
            match endpoints.coding_policy {
                ToolPreset::All => "all",
                ToolPreset::Safe => "safe",
            }
        };
        let mut args = vec![
            "--workspace".to_string(),
            ws_str.clone(),
            "--policy".to_string(),
            policy.to_string(),
        ];
        if endpoints.plan_mode {
            args.push("--writable-dir".into());
            args.push(".litecode/plan".into());
        }
        if let Some(addr) = &endpoints.lsp_ipc_addr {
            args.push("--lsp-ipc".into());
            args.push(addr.clone());
        }
        if let Some(addr) = &endpoints.retrieval_ipc_addr {
            args.push("--retrieval-ipc".into());
            args.push(addr.clone());
        }
        let mut env = HashMap::new();
        if let Some(tok) = &endpoints.ipc_token {
            env.insert(litecode_lsp::ipc::ENV_ENGINE_IPC_TOKEN.into(), tok.clone());
        }
        let pool_key = builtin_coding_pool_key(endpoints.coding_policy, endpoints.plan_mode);
        out.insert(
            BUILTIN_CODING_SERVER_ID.into(),
            (
                pool_key.to_string(),
                McpServerDefinition {
                    command: bin.display().to_string(),
                    args,
                    env,
                    transport: McpTransport::Stdio,
                    timeout: 330,
                    ..Default::default()
                },
            ),
        );
    }

    if let Some(bin) = resolve_builtin_mcp_binary("mind-mcp") {
        let mut args = vec!["--workspace".to_string(), ws_str];
        if let Some(db) = &endpoints.sessions_db {
            args.push("--sessions-db".into());
            args.push(db.display().to_string());
        }
        let mut env = HashMap::new();
        if let Some(addr) = &endpoints.embed_addr {
            env.insert(litecode_retrieval::ENV_EMBED_ADDR.into(), addr.clone());
        }
        if let Some(tok) = &endpoints.embed_token {
            env.insert(litecode_retrieval::ENV_EMBED_TOKEN.into(), tok.clone());
        }
        out.insert(
            BUILTIN_MIND_SERVER_ID.into(),
            (
                BUILTIN_MIND_POOL_KEY.to_string(),
                McpServerDefinition {
                    command: bin.display().to_string(),
                    args,
                    env,
                    transport: McpTransport::Stdio,
                    ..Default::default()
                },
            ),
        );
    }

    out
}
