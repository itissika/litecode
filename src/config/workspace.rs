//! Workspace root resolution, InitWorkspace, and runtime path accessors.

use std::path::{Path, PathBuf};

use crate::types::{LitecodeError, Result};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::resolved::{WorkspacePaths, WorkspaceState};
use super::schema::{McpServerDefinition, ToolReadiness};

const CLAUDE_MD_SHELL: &str =
    "# Litecode workspace contract\n\n<!-- Add project instructions here -->\n";

const WORKSPACE_ENGINES_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WorkspaceEnginesFile {
    pub version: u32,
    #[serde(default)]
    pub lsp: WorkspaceLspState,
    #[serde(default)]
    pub retrieval: WorkspaceRetrievalState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, TS)]
pub struct WorkspaceLspState {
    #[serde(default)]
    pub desired: bool,
    #[serde(default)]
    pub servers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, TS)]
pub struct WorkspaceRetrievalState {
    #[serde(default)]
    pub desired: bool,
}

impl Default for WorkspaceEnginesFile {
    fn default() -> Self {
        Self {
            version: WORKSPACE_ENGINES_VERSION,
            lsp: WorkspaceLspState::default(),
            retrieval: WorkspaceRetrievalState::default(),
        }
    }
}

pub fn workspace_engines_path(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".litecode").join("engines.json")
}

pub fn read_workspace_engines(workspace_root: &Path) -> Result<WorkspaceEnginesFile> {
    let path = workspace_engines_path(workspace_root);
    if !path.exists() {
        return Ok(WorkspaceEnginesFile::default());
    }
    let content =
        std::fs::read_to_string(&path).map_err(|e| LitecodeError::Config(e.to_string()))?;
    serde_json::from_str(&content)
        .map_err(|e| LitecodeError::Config(format!("parse {}: {e}", path.display())))
}

pub fn write_workspace_engines(workspace_root: &Path, file: &WorkspaceEnginesFile) -> Result<()> {
    let path = workspace_engines_path(workspace_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| LitecodeError::Config(e.to_string()))?;
    }
    let mut file = file.clone();
    file.version = WORKSPACE_ENGINES_VERSION;
    let body =
        serde_json::to_string_pretty(&file).map_err(|e| LitecodeError::Config(e.to_string()))?;
    std::fs::write(&path, body).map_err(|e| LitecodeError::Config(e.to_string()))?;
    Ok(())
}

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

pub fn workspace_engine_desired(workspace_root: &Path, id: &str) -> bool {
    read_workspace_engines(workspace_root)
        .map(|file| match id {
            "lsp" => file.lsp.desired && !file.lsp.servers.is_empty(),
            "code_search" => file.retrieval.desired,
            _ => false,
        })
        .unwrap_or(false)
}

pub fn set_workspace_engine_desired(workspace_root: &Path, id: &str, desired: bool) -> Result<()> {
    let mut file = read_workspace_engines(workspace_root)?;
    match id {
        "lsp" => {
            if desired && file.lsp.servers.is_empty() {
                return Err(LitecodeError::Config(
                    "lsp engine requires at least one language server".into(),
                ));
            }
            file.lsp.desired = desired;
        }
        "code_search" => file.retrieval.desired = desired,
        _ => {
            return Err(LitecodeError::Config(format!(
                "unknown workspace engine '{id}'"
            )));
        }
    }
    write_workspace_engines(workspace_root, &file)
}

/// Workspace-scoped readiness derived from `.litecode/engines.json`.
pub fn workspace_readiness_from_engines(
    workspace_root: &Path,
) -> std::collections::HashMap<String, ToolReadiness> {
    let file = read_workspace_engines(workspace_root).unwrap_or_default();
    let mut out = std::collections::HashMap::new();
    if file.retrieval.desired {
        out.insert("code_search".into(), ToolReadiness::Ready);
    }
    if file.lsp.desired && !file.lsp.servers.is_empty() {
        out.insert("lsp".into(), ToolReadiness::Ready);
    }
    out
}

/// Configured LSP server ids from engines.json.
pub fn lsp_servers_from_engines(workspace_root: &Path) -> Vec<String> {
    read_workspace_engines(workspace_root)
        .map(|file| file.lsp.servers)
        .unwrap_or_default()
}

pub fn sync_workspace_tools_json(
    workspace_root: &Path,
    retrieval_enabled: Option<bool>,
    lsp_enabled: Option<bool>,
) -> Result<()> {
    let path = workspace_root.join(".litecode").join("tools.json");
    let mut doc: serde_json::Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if !doc.is_object() {
        doc = serde_json::json!({});
    }
    if let Some(enabled) = retrieval_enabled {
        let obj = doc.as_object_mut().unwrap();
        let entry = obj
            .entry("retrieval")
            .or_insert_with(|| serde_json::json!({}));
        if let Some(m) = entry.as_object_mut() {
            m.insert("enabled".into(), serde_json::Value::Bool(enabled));
        }
    }
    if let Some(enabled) = lsp_enabled {
        let obj = doc.as_object_mut().unwrap();
        let entry = obj.entry("lsp").or_insert_with(|| serde_json::json!({}));
        if let Some(m) = entry.as_object_mut() {
            m.insert("enabled".into(), serde_json::Value::Bool(enabled));
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".into());
    std::fs::write(&path, body)
        .map_err(|e| LitecodeError::Config(format!("write {}: {e}", path.display())))
}

pub fn sync_global_tools_json(retrieval_enabled: bool) -> Result<()> {
    let dir = if let Ok(explicit) = std::env::var("LITECODE_HOME")
        && !explicit.trim().is_empty()
    {
        PathBuf::from(explicit.trim())
    } else {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(|h| PathBuf::from(h).join(".litecode"))
            .ok_or_else(|| LitecodeError::Config("cannot resolve home directory".into()))?
    };
    let path = dir.join("tools.json");
    let mut doc: serde_json::Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if !doc.is_object() {
        doc = serde_json::json!({});
    }
    let obj = doc.as_object_mut().unwrap();
    let entry = obj
        .entry("retrieval")
        .or_insert_with(|| serde_json::json!({}));
    if let Some(m) = entry.as_object_mut() {
        m.insert("enabled".into(), serde_json::Value::Bool(retrieval_enabled));
    }
    let _ = std::fs::create_dir_all(&dir);
    let body = serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".into());
    std::fs::write(&path, body)
        .map_err(|e| LitecodeError::Config(format!("write {}: {e}", path.display())))
}

pub fn enable_code_search_engine(workspace_root: &Path) -> Result<()> {
    sync_workspace_tools_json(workspace_root, Some(true), None)?;
    set_workspace_engine_desired(workspace_root, "code_search", true)
}

/// Persist LSP engine init: desired on + configured server ids.
pub fn write_lsp_init(workspace_root: &Path, servers: Vec<String>) -> Result<()> {
    if servers.is_empty() {
        return Err(LitecodeError::Config(
            "lsp init requires at least one language server".into(),
        ));
    }
    let mut engines = read_workspace_engines(workspace_root)?;
    engines.lsp = WorkspaceLspState {
        desired: true,
        servers,
    };
    write_workspace_engines(workspace_root, &engines)
}

/// Clear the enabled LSP server list and force desired off.
///
/// Distinct from stop: stop keeps `servers` so Start can reuse them; clearing
/// is what the UI needs when the last language-server card is turned Off.
pub fn clear_lsp_servers(workspace_root: &Path) -> Result<()> {
    let mut engines = read_workspace_engines(workspace_root)?;
    engines.lsp = WorkspaceLspState {
        desired: false,
        servers: vec![],
    };
    write_workspace_engines(workspace_root, &engines)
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
