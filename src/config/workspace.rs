//! Workspace root resolution, InitWorkspace, and runtime path accessors.

use std::path::{Path, PathBuf};

use crate::types::{LitecodeError, Result};

use serde::{Deserialize, Serialize};

use super::resolved::{WorkspacePaths, WorkspaceState};
use super::schema::{McpServerDefinition, ToolReadiness};

const CLAUDE_MD_SHELL: &str =
    "# Litecode workspace contract\n\n<!-- Add project instructions here -->\n";



const WORKSPACE_DEFS_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceMcpFile {
    pub version: u32,
    #[serde(default)]
    pub servers: std::collections::HashMap<String, McpServerDefinition>,
}

impl Default for WorkspaceMcpFile {
    fn default() -> Self {
        Self {
            version: WORKSPACE_DEFS_VERSION,
            servers: std::collections::HashMap::new(),
        }
    }
}

pub const WORKSPACE_MCP_REL: &str = ".litecode/mcp.json";

pub fn workspace_mcp_path(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".litecode").join("mcp.json")
}

fn workspace_rel_key(rel: &str) -> &str {
    rel.trim_start_matches("./")
}

pub fn is_workspace_mcp_rel(rel: &str) -> bool {
    workspace_rel_key(rel) == WORKSPACE_MCP_REL
}

/// Any declarative config path under `.litecode/` that should hot-reload the workspace layer.
pub fn is_workspace_tool_defs_rel(rel: &str) -> bool {
    let key = workspace_rel_key(rel);
    matches!(
        key,
        ".litecode/mcp.json"
            | ".litecode/settings.json"
            | ".litecode/apps.json"
    ) || key.starts_with(".litecode/rules/")
        || key.starts_with(".litecode/skills/")
        || key.starts_with(".litecode/plugins/")
}

fn read_json_file<T: Default + serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    if !path.exists() {
        return Ok(T::default());
    }
    let content =
        std::fs::read_to_string(path).map_err(|e| LitecodeError::Config(e.to_string()))?;
    serde_json::from_str(&content)
        .map_err(|e| LitecodeError::Config(format!("parse {}: {e}", path.display())))
}

fn write_json_file<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| LitecodeError::Config(e.to_string()))?;
    }
    let body =
        serde_json::to_string_pretty(value).map_err(|e| LitecodeError::Config(e.to_string()))?;
    std::fs::write(path, body).map_err(|e| LitecodeError::Config(e.to_string()))
}

pub fn read_workspace_mcp(workspace_root: &Path) -> Result<WorkspaceMcpFile> {
    let mut file: WorkspaceMcpFile = read_json_file(&workspace_mcp_path(workspace_root))?;
    file.version = WORKSPACE_DEFS_VERSION;
    Ok(file)
}

pub fn write_workspace_mcp(workspace_root: &Path, file: &WorkspaceMcpFile) -> Result<()> {
    let mut file = file.clone();
    file.version = WORKSPACE_DEFS_VERSION;
    write_json_file(&workspace_mcp_path(workspace_root), &file)
}

pub(crate) fn upsert_workspace_mcp(
    workspace_root: &Path,
    id: &str,
    def: McpServerDefinition,
) -> Result<()> {
    let mut file = read_workspace_mcp(workspace_root)?;
    file.servers.insert(id.to_string(), def);
    write_workspace_mcp(workspace_root, &file)
}

pub fn delete_workspace_mcp(workspace_root: &Path, id: &str) -> Result<bool> {
    let mut file = read_workspace_mcp(workspace_root)?;
    let removed = file.servers.remove(id).is_some();
    if removed {
        write_workspace_mcp(workspace_root, &file)?;
    }
    Ok(removed)
}

pub fn load_workspace_mcp_defs(
    workspace_root: &Path,
) -> Result<std::collections::HashMap<String, McpServerDefinition>> {
    Ok(read_workspace_mcp(workspace_root)?.servers)
}

/// Workspace-scoped readiness derived directly from `tools.json`.
pub fn workspace_readiness_from_engines(
    workspace_root: &Path,
) -> std::collections::HashMap<String, ToolReadiness> {
    let cfg = litecode_retrieval::tools_config::resolve_tools_config(
        workspace_root,
        &litecode_retrieval::tools_config::CliOverrides::default(),
    );
    let mut out = std::collections::HashMap::new();
    if cfg.retrieval.enabled {
        out.insert("code_search".into(), ToolReadiness::Ready);
    }
    if cfg.lsp.enabled {
        out.insert("lsp".into(), ToolReadiness::Ready);
    }
    out
}

/// Merge workspace-scoped tool readiness from disk into a workspace state clone.
pub fn workspace_with_disk_readiness(workspace: &WorkspaceState) -> WorkspaceState {
    let mut workspace = workspace.clone();
    workspace.workspace_tool_readiness =
        workspace_readiness_from_engines(&workspace.workspace_root);
    let layer_result = crate::config::layer::load_layer(
        &workspace.workspace_root.join(".litecode"),
        crate::config::layer::LayerSource::Workspace,
    );
    for err in &layer_result.errors {
        tracing::warn!(path = %err.path, error = %err.message, "ignoring invalid workspace config file");
    }
    workspace.workspace_mcp_servers = layer_result.config.mcp_servers.clone();
    workspace.layer = layer_result.config;
    workspace
}

/// Resolve workspace root: explicit `--workspace` or absolute canonical cwd.
pub fn resolve_workspace_root(override_path: Option<&Path>) -> Result<PathBuf> {
    let raw = match override_path {
        Some(p) => PathBuf::from(p),
        None => std::env::current_dir().map_err(|e| LitecodeError::Config(e.to_string()))?,
    };
    canonicalize_workspace_root(raw)
}

/// Canonicalize a workspace root path (creates the directory when missing).
///
/// Result is LAP ([`crate::config::path::canon_abs`]).
pub fn canonicalize_workspace_root(path: PathBuf) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path
    } else {
        let cwd = std::env::current_dir().map_err(|e| LitecodeError::Config(e.to_string()))?;
        cwd.join(path)
    };
    if !absolute.exists() {
        std::fs::create_dir_all(&absolute).map_err(|e| LitecodeError::Config(e.to_string()))?;
    }
    crate::config::path::canon_abs(&absolute)
        .map_err(|e| LitecodeError::Config(format!("canonicalize workspace root: {e}")))
}

/// Create workspace contract shell and `.litecode/` runtime layout.
pub fn init_workspace(workspace_root: &Path) -> Result<()> {
    let claude_md = workspace_root.join("CLAUDE.md");
    if !claude_md.exists() {
        std::fs::write(&claude_md, CLAUDE_MD_SHELL)
            .map_err(|e| LitecodeError::Config(e.to_string()))?;
    }

    let litecode_dir = workspace_root.join(".litecode");
    std::fs::create_dir_all(litecode_dir.join("logs"))
        .map_err(|e| LitecodeError::Config(e.to_string()))?;
    std::fs::create_dir_all(litecode_dir.join("plan"))
        .map_err(|e| LitecodeError::Config(e.to_string()))?;
    // Product-owned map of this directory; always refresh so upgrades stay accurate.
    std::fs::write(
        litecode_dir.join("README.md"),
        crate::config::guides::WORKSPACE_README,
    )
    .map_err(|e| LitecodeError::Config(e.to_string()))?;

    // Persist / reconcile stable workspace_id (move vs copy).
    super::workspace_identity::ensure_workspace_identity(workspace_root)?;

    crate::workspace::filter::ensure_workspace_excludes(workspace_root)?;

    Ok(())
}

pub fn read_contract(workspace_root: &Path) -> String {
    match read_contract_result(workspace_root) {
        ContractRead::Found(content) => content,
        ContractRead::Missing | ContractRead::IoError(_) => String::new(),
    }
}

/// Process snapshot of `AGENTS.md`. Missing or unreadable is empty.
///
/// Called only from workspace load. Turns reuse [`WorkspaceState::agents_md`]
/// and do not read the file again.
fn read_agents_md(workspace_root: &Path) -> String {
    let path = workspace_root.join("AGENTS.md");
    match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "failed to read AGENTS.md; process snapshot stays empty"
            );
            String::new()
        }
    }
}

/// Outcome of reading `CLAUDE.md` — distinguishes missing file from IO failure (G16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractRead {
    Found(String),
    Missing,
    IoError(std::io::ErrorKind),
}

pub fn read_contract_result(workspace_root: &Path) -> ContractRead {
    let path = workspace_root.join("CLAUDE.md");
    match std::fs::read_to_string(&path) {
        Ok(content) => ContractRead::Found(content),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ContractRead::Missing,
        Err(e) => {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "failed to read workspace contract"
            );
            ContractRead::IoError(e.kind())
        }
    }
}

/// Load workspace layer: resolve root, init layout, snapshot `CLAUDE.md` and `AGENTS.md`.
///
/// Process contract: one serve/CLI process owns one workspace for life.
/// Instruction files are read here and not again, so a later disk edit does not
/// move the prompt-cache prefix until the process restarts.
/// The process cwd is left untouched (no global `chdir` side effect); consumers
/// take `WorkspacePaths` from the returned state, never from a thread-local.
pub fn load_workspace_state(override_path: Option<&Path>) -> Result<WorkspaceState> {
    let workspace_root = resolve_workspace_root(override_path)?;
    init_workspace(&workspace_root)?;
    let workspace_id = super::workspace_identity::ensure_workspace_identity(&workspace_root)?;
    let paths = WorkspacePaths::for_workspace(&workspace_root, &workspace_id);
    let workspace_tool_readiness = workspace_readiness_from_engines(&workspace_root);
    let layer_result = crate::config::layer::load_layer(
        &workspace_root.join(".litecode"),
        crate::config::layer::LayerSource::Workspace,
    );
    for err in &layer_result.errors {
        tracing::warn!(path = %err.path, error = %err.message, "ignoring invalid workspace config file");
    }
    let workspace_mcp_servers = layer_result.config.mcp_servers.clone();
    Ok(WorkspaceState {
        workspace_root: workspace_root.clone(),
        workspace_id,
        contract: read_contract(&workspace_root),
        agents_md: read_agents_md(&workspace_root),
        paths,
        workspace_tool_readiness,
        workspace_mcp_servers,
        layer: layer_result.config,
    })
}

#[cfg(test)]
mod engine_state_tests {}

/// Workspace root derived from resolved `.litecode/` paths.
pub fn workspace_root_from_paths(paths: &WorkspacePaths) -> PathBuf {
    paths
        .sessions_db
        .parent()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolate_litecode_home() -> crate::config::workspace_identity::test_home::HomeGuard {
        crate::config::workspace_identity::test_home::isolate_home()
    }

    #[test]
    fn load_workspace_state_populates_identity_and_paths() {
        let _home = isolate_litecode_home();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("CLAUDE.md"), "# Contract\n").unwrap();
        let state = load_workspace_state(Some(root)).unwrap();
        assert!(!state.workspace_id.is_empty());
        assert!(
            state
                .paths
                .sessions_db
                .ends_with(std::path::Path::new(".litecode").join("sessions.db"))
        );
    }

}
