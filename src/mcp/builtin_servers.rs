//! Built-in MCP server discovery (`coding-mcp` and `mind-mcp`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::schema::{McpServerDefinition, McpTransport, ToolPreset};

pub const BUILTIN_CODING_SERVER_ID: &str = "coding";
pub const BUILTIN_MIND_SERVER_ID: &str = "mind";

#[derive(Debug, Clone)]
pub struct BuiltinMcpEndpoints {
    pub lsp_ipc_addr: Option<String>,
    pub retrieval_ipc_addr: Option<String>,
    pub ipc_token: Option<String>,
    pub embed_addr: Option<String>,
    pub embed_token: Option<String>,
    pub sessions_db: Option<PathBuf>,
    pub session_id: Option<String>,
    pub coding_policy: ToolPreset,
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
            session_id: None,
            coding_policy: ToolPreset::All,
        }
    }
}

/// Locate a built-in MCP binary (`coding-mcp` or `mind-mcp`):
/// 1. Sibling of `current_exe()`
/// 2. Workspace dev build (`crates/<name>/target/{release,debug}/<name>`)
/// 3. `PATH` lookup
pub fn resolve_builtin_mcp_binary(name: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let sibling = dir.join(&exe_name);
            if sibling.is_file() {
                return Some(sibling);
            }
            for ancestor in dir.ancestors().take(5) {
                for profile in ["release", "debug"] {
                    let dev = ancestor
                        .join("crates")
                        .join(name)
                        .join("target")
                        .join(profile)
                        .join(&exe_name);
                    if dev.is_file() {
                        return Some(dev);
                    }
                }
            }
        }
    }

    #[cfg(debug_assertions)]
    {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        for profile in ["release", "debug"] {
            let dev = manifest_dir
                .join("crates")
                .join(name)
                .join("target")
                .join(profile)
                .join(&exe_name);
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

/// Build auto-mounted built-in MCP server definitions for a workspace.
/// Only servers whose binary is present on disk or PATH are emitted.
pub fn builtin_mcp_server_defs(
    workspace_root: &Path,
    endpoints: &BuiltinMcpEndpoints,
) -> HashMap<String, McpServerDefinition> {
    let mut out = HashMap::new();
    let ws_str = workspace_root.display().to_string();

    if let Some(bin) = resolve_builtin_mcp_binary("coding-mcp") {
        let policy = match endpoints.coding_policy {
            ToolPreset::All => "all",
            ToolPreset::Safe => "safe",
        };
        let mut args = vec![
            "--workspace".to_string(),
            ws_str.clone(),
            "--policy".to_string(),
            policy.to_string(),
        ];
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
        out.insert(
            BUILTIN_CODING_SERVER_ID.into(),
            McpServerDefinition {
                command: bin.display().to_string(),
                args,
                env,
                transport: McpTransport::Stdio,
                ..Default::default()
            },
        );
    }

    if let Some(bin) = resolve_builtin_mcp_binary("mind-mcp") {
        let mut args = vec!["--workspace".to_string(), ws_str];
        if let Some(sid) = &endpoints.session_id {
            args.push("--session-id".into());
            args.push(sid.clone());
        }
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
            McpServerDefinition {
                command: bin.display().to_string(),
                args,
                env,
                transport: McpTransport::Stdio,
                ..Default::default()
            },
        );
    }

    out
}
