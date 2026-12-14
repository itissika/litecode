//! Built-in MCP server definitions:
//! - `core` (`builtin:core`): external standalone `litecode-tools` binary in `--mode direct`
//! - `mind` (`builtin:mind`): in-process interactive & session MCP (`ask_user`, `plan_*`, `todo_write`, `session_search`, `memory_*`)

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::schema::{McpServerDefinition, McpTransport};

pub const BUILTIN_CORE_SERVER_ID: &str = "core";
pub const BUILTIN_MIND_SERVER_ID: &str = "mind";

pub const BUILTIN_CORE_POOL_KEY: &str = "builtin:core";
pub const BUILTIN_MIND_POOL_KEY: &str = "builtin:mind";

pub const BUILTIN_MCP_SAFETY_TIMEOUT_SECS: u64 = 600;

/// Built-in MCP server ids whose tools mount flat under `tools.<tool>`.
pub fn is_adapted_builtin_server(server_id: &str) -> bool {
    matches!(server_id, BUILTIN_CORE_SERVER_ID | BUILTIN_MIND_SERVER_ID)
}

/// Locate the standalone `litecode-tools` binary:
/// 1. Sibling of `current_exe()` (or parent dir when running from `target/<profile>/deps/`)
/// 2. Workspace `target/{debug,release}/litecode-tools` in debug builds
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

/// Build auto-mounted built-in MCP definitions keyed by `server_id -> (pool_key, def)`.
pub fn builtin_mcp_server_defs(workspace_root: &Path) -> HashMap<String, (String, McpServerDefinition)> {
    let mut out = HashMap::new();
    let ws_str = workspace_root.display().to_string();

    if let Some(bin) = resolve_builtin_mcp_binary("litecode-tools") {
        let args = vec![
            "--workspace".to_string(),
            ws_str,
            "--mode".to_string(),
            "direct".to_string(),
            "--lsp-auto-install".to_string(),
        ];
        out.insert(
            BUILTIN_CORE_SERVER_ID.into(),
            (
                BUILTIN_CORE_POOL_KEY.to_string(),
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

    out.insert(
        BUILTIN_MIND_SERVER_ID.into(),
        (
            BUILTIN_MIND_POOL_KEY.to_string(),
            McpServerDefinition {
                command: String::new(),
                args: Vec::new(),
                env: HashMap::new(),
                transport: McpTransport::InProcess {
                    server_id: BUILTIN_MIND_SERVER_ID.to_string(),
                },
                timeout: BUILTIN_MCP_SAFETY_TIMEOUT_SECS,
                ..Default::default()
            },
        ),
    );

    out
}
