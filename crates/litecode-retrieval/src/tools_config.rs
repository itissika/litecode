//! Single-source-of-truth engine configuration (`~/.litecode/tools.json` +
//! `<ws>/.litecode/tools.json`) and machine-wide daemon discovery (`~/.litecode/tools-engine.json`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::engine_wire::WorkspaceEnginesConfig;
use crate::error::{Error, Result};

pub const ENGINE_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SandboxMode {
    #[default]
    Off,
    Workspace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievalConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excludes: Vec<String>,
}

impl Default for RetrievalConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            model_dir: None,
            excludes: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Standalone MCP defaults to `false`; LiteCode host opts in per-connection.
    #[serde(default)]
    pub auto_install: bool,
}

impl Default for LspConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_install: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for KnowledgeConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ToolsConfigFile {
    #[serde(default)]
    pub retrieval: Option<RetrievalConfigPatch>,
    #[serde(default)]
    pub lsp: Option<LspConfigPatch>,
    #[serde(default)]
    pub knowledge: Option<KnowledgeConfigPatch>,
    #[serde(default)]
    pub sandbox: Option<SandboxMode>,
    #[serde(default)]
    pub max_output_bytes: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RetrievalConfigPatch {
    pub enabled: Option<bool>,
    pub model_dir: Option<String>,
    pub excludes: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LspConfigPatch {
    pub enabled: Option<bool>,
    pub auto_install: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KnowledgeConfigPatch {
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveToolsConfig {
    pub retrieval: RetrievalConfig,
    pub lsp: LspConfig,
    pub knowledge: KnowledgeConfig,
    pub sandbox: SandboxMode,
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_bytes: Option<usize>,
}

impl Default for EffectiveToolsConfig {
    fn default() -> Self {
        Self {
            retrieval: RetrievalConfig::default(),
            lsp: LspConfig::default(),
            knowledge: KnowledgeConfig::default(),
            sandbox: SandboxMode::Off,
            read_only: false,
            max_output_bytes: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CliOverrides {
    pub disable_lsp: bool,
    pub disable_lsp_auto_install: bool,
    /// Host opt-in (used by LiteCode's built-in MCP) when user did not explicitly set `lsp.auto_install`.
    pub enable_lsp_auto_install: bool,
    pub disable_knowledge: bool,
    pub disable_code_search: bool,
    pub sandbox: Option<SandboxMode>,
    pub read_only: bool,
    pub max_output_bytes: Option<usize>,
}

fn default_true() -> bool {
    true
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// Refuse semantic indexing on filesystem roots (`/`, `C:\`) or the user's home directory
/// so a broad workspace like `--workspace ~` never embeds the entire home tree.
pub fn is_unsafe_index_root(workspace_root: &Path) -> bool {
    let canon = crate::lap::canon_abs_lossy(workspace_root);
    if canon.parent().is_none() {
        return true;
    }
    if let Some(home) = user_home_dir() {
        let home_canon = crate::lap::canon_abs_lossy(&home);
        #[cfg(windows)]
        {
            if canon
                .to_string_lossy()
                .eq_ignore_ascii_case(&home_canon.to_string_lossy())
            {
                return true;
            }
        }
        #[cfg(not(windows))]
        {
            if canon == home_canon {
                return true;
            }
        }
    }
    false
}

pub fn user_litecode_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("LITECODE_HOME") {
        let t = explicit.trim();
        if !t.is_empty() {
            return Some(PathBuf::from(t));
        }
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join(".litecode"))
}

pub fn global_tools_config_path() -> Option<PathBuf> {
    user_litecode_dir().map(|d| d.join("tools.json"))
}

pub fn workspace_tools_config_path(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".litecode").join("tools.json")
}

pub fn engine_discovery_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("LITECODE_TOOLS_ENGINE_DISCOVERY") {
        let t = explicit.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    user_litecode_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("tools-engine.json")
}

pub fn engine_lock_path() -> PathBuf {
    engine_discovery_path().with_extension("lock")
}

fn read_patch(path: &Path) -> ToolsConfigFile {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return ToolsConfigFile::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn apply_patch(cfg: &mut EffectiveToolsConfig, patch: &ToolsConfigFile) {
    if let Some(r) = &patch.retrieval {
        if let Some(enabled) = r.enabled {
            cfg.retrieval.enabled = enabled;
        }
        if let Some(model_dir) = &r.model_dir {
            cfg.retrieval.model_dir = Some(model_dir.clone());
        }
        if let Some(excludes) = &r.excludes {
            cfg.retrieval.excludes = excludes.clone();
        }
    }
    if let Some(l) = &patch.lsp {
        if let Some(enabled) = l.enabled {
            cfg.lsp.enabled = enabled;
        }
        if let Some(auto) = l.auto_install {
            cfg.lsp.auto_install = auto;
        }
    }
    if let Some(k) = &patch.knowledge
        && let Some(enabled) = k.enabled
    {
        cfg.knowledge.enabled = enabled;
    }
    if let Some(sb) = patch.sandbox {
        cfg.sandbox = sb;
    }
    if let Some(max_bytes) = patch.max_output_bytes {
        cfg.max_output_bytes = Some(max_bytes);
    }
}

/// Read global `~/.litecode/tools.json` merged onto builtin defaults.
pub fn read_global_tools_config() -> EffectiveToolsConfig {
    let mut cfg = EffectiveToolsConfig::default();
    if let Some(global_path) = global_tools_config_path() {
        let patch = read_patch(&global_path);
        apply_patch(&mut cfg, &patch);
    }
    cfg
}

/// Read raw sparse override patch from `<ws>/.litecode/tools.json`.
pub fn read_workspace_tools_patch(workspace_root: &Path) -> ToolsConfigFile {
    read_patch(&workspace_tools_config_path(workspace_root))
}

/// Resolve effective workspace config from global + workspace `tools.json` + CLI overrides:
/// - `retrieval.enabled`: global master gate (`global && workspace.unwrap_or(true)`)
/// - `lsp.enabled`: workspace sparse override (`workspace.unwrap_or(global)`)
/// - `lsp.auto_install`: explicit config wins; otherwise host default (`enable_lsp_auto_install`)
pub fn resolve_tools_config(
    workspace_root: &Path,
    overrides: &CliOverrides,
) -> EffectiveToolsConfig {
    let global_patch = global_tools_config_path()
        .map(|p| read_patch(&p))
        .unwrap_or_default();
    let ws_patch = read_workspace_tools_patch(workspace_root);
    resolve_from_patches(&global_patch, &ws_patch, overrides)
}

/// Global `~/.litecode/tools.json` + CLI overrides without any workspace patch.
pub fn resolve_global_tools_config(overrides: &CliOverrides) -> EffectiveToolsConfig {
    let global_patch = global_tools_config_path()
        .map(|p| read_patch(&p))
        .unwrap_or_default();
    resolve_from_patches(&global_patch, &ToolsConfigFile::default(), overrides)
}

pub fn resolve_from_patches(
    global_patch: &ToolsConfigFile,
    ws_patch: &ToolsConfigFile,
    overrides: &CliOverrides,
) -> EffectiveToolsConfig {
    let mut global = EffectiveToolsConfig::default();
    apply_patch(&mut global, global_patch);
    let global_retrieval_enabled = global.retrieval.enabled;

    let mut cfg = global;
    apply_patch(&mut cfg, ws_patch);

    // Master gate for shared heavy retrieval engine.
    cfg.retrieval.enabled = global_retrieval_enabled && cfg.retrieval.enabled;

    // Host opt-in for LSP auto-install only applies when neither file set an explicit preference.
    let explicit_auto_install = ws_patch
        .lsp
        .as_ref()
        .and_then(|l| l.auto_install)
        .or_else(|| global_patch.lsp.as_ref().and_then(|l| l.auto_install));
    if explicit_auto_install.is_none() && overrides.enable_lsp_auto_install {
        cfg.lsp.auto_install = true;
    }

    if overrides.disable_lsp {
        cfg.lsp.enabled = false;
    }
    if overrides.disable_lsp_auto_install {
        cfg.lsp.auto_install = false;
    }
    if overrides.disable_knowledge {
        cfg.knowledge.enabled = false;
    }
    if overrides.disable_code_search {
        cfg.retrieval.enabled = false;
    }
    if let Some(sb) = overrides.sandbox {
        cfg.sandbox = sb;
    }
    if overrides.read_only {
        cfg.read_only = true;
    }
    if let Some(max_bytes) = overrides.max_output_bytes {
        cfg.max_output_bytes = Some(max_bytes);
    }
    cfg
}

/// Inspect workspace override state alongside effective and global values.
pub fn read_workspace_engines_config(workspace_root: &Path) -> WorkspaceEnginesConfig {
    let global = read_global_tools_config();
    let ws_patch = read_workspace_tools_patch(workspace_root);
    let retrieval_override = ws_patch.retrieval.as_ref().and_then(|r| r.enabled);
    let lsp_override = ws_patch.lsp.as_ref().and_then(|l| l.enabled);
    let effective = resolve_tools_config(workspace_root, &CliOverrides::default());
    WorkspaceEnginesConfig {
        retrieval_override,
        lsp_override,
        retrieval_enabled: effective.retrieval.enabled,
        lsp_enabled: effective.lsp.enabled,
        global_retrieval_enabled: global.retrieval.enabled,
        global_lsp_enabled: global.lsp.enabled,
    }
}

fn read_json_object(path: &Path) -> Map<String, Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default()
}

fn write_json_atomic(path: &Path, obj: &Map<String, Value>) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::Config(format!("mkdir {}: {e}", parent.display())))?;
    }
    let body = serde_json::to_string_pretty(&Value::Object(obj.clone()))
        .map_err(|e| Error::Config(format!("serialize {}: {e}", path.display())))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body).map_err(|e| Error::Config(format!("write {}: {e}", tmp.display())))?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path)
            .map_err(|e| Error::Config(format!("rename {}: {err} / {e}", path.display())))?;
    }
    Ok(())
}

fn set_section_bool(root: &mut Map<String, Value>, section: &str, key: &str, value: Option<bool>) {
    match value {
        Some(v) => {
            let entry = root
                .entry(section.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if !entry.is_object() {
                *entry = Value::Object(Map::new());
            }
            if let Some(map) = entry.as_object_mut() {
                map.insert(key.to_string(), Value::Bool(v));
            }
        }
        None => {
            if let Some(Value::Object(map)) = root.get_mut(section) {
                map.remove(key);
                if map.is_empty() {
                    root.remove(section);
                }
            }
        }
    }
}

/// Update global `~/.litecode/tools.json`, preserving unrelated user fields.
pub fn write_global_tools_patch(
    retrieval_enabled: Option<bool>,
    lsp_enabled: Option<bool>,
) -> Result<()> {
    let path = global_tools_config_path()
        .ok_or_else(|| Error::Config("cannot resolve home directory for ~/.litecode/tools.json".into()))?;
    let mut root = read_json_object(&path);
    if let Some(v) = retrieval_enabled {
        set_section_bool(&mut root, "retrieval", "enabled", Some(v));
    }
    if let Some(v) = lsp_enabled {
        set_section_bool(&mut root, "lsp", "enabled", Some(v));
    }
    write_json_atomic(&path, &root)
}

/// Update sparse `<ws>/.litecode/tools.json` overrides (`Some(None)` clears back to inherit).
pub fn write_workspace_tools_patch(
    workspace_root: &Path,
    retrieval_override: Option<Option<bool>>,
    lsp_override: Option<Option<bool>>,
) -> Result<()> {
    let path = workspace_tools_config_path(workspace_root);
    let mut root = read_json_object(&path);
    if let Some(v) = retrieval_override {
        set_section_bool(&mut root, "retrieval", "enabled", v);
    }
    if let Some(v) = lsp_override {
        set_section_bool(&mut root, "lsp", "enabled", v);
    }
    write_json_atomic(&path, &root)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineDiscovery {
    pub protocol_version: u32,
    pub pid: u32,
    pub addr: String,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed_token: Option<String>,
}

impl EngineDiscovery {
    pub fn read_live(path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        let rec: Self = serde_json::from_str(&raw).ok()?;
        if rec.protocol_version != ENGINE_PROTOCOL_VERSION {
            return None;
        }
        if !crate::process::is_process_alive(rec.pid) {
            return None;
        }
        Some(rec)
    }

    pub fn write_atomic(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let payload = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(&tmp, payload)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        if let Err(err) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(path);
            std::fs::rename(&tmp, path).map_err(|_| err)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retrieval_obeys_global_master_gate_and_lsp_obeys_workspace_override() {
        let global_off = ToolsConfigFile {
            retrieval: Some(RetrievalConfigPatch {
                enabled: Some(false),
                ..Default::default()
            }),
            lsp: Some(LspConfigPatch {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let ws_on = ToolsConfigFile {
            retrieval: Some(RetrievalConfigPatch {
                enabled: Some(true),
                ..Default::default()
            }),
            lsp: Some(LspConfigPatch {
                enabled: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        let eff = resolve_from_patches(&global_off, &ws_on, &CliOverrides::default());
        assert!(!eff.retrieval.enabled, "global retrieval=false must gate workspace=true");
        assert!(eff.lsp.enabled, "workspace lsp=true must override global lsp=false");
        assert!(!eff.lsp.auto_install, "standalone default auto_install must be false");
    }

    #[test]
    fn host_lsp_auto_install_opt_in_respects_explicit_config() {
        let host = CliOverrides {
            enable_lsp_auto_install: true,
            ..Default::default()
        };
        let eff_default = resolve_from_patches(&ToolsConfigFile::default(), &ToolsConfigFile::default(), &host);
        assert!(eff_default.lsp.auto_install);

        let global_explicit_off = ToolsConfigFile {
            lsp: Some(LspConfigPatch {
                enabled: None,
                auto_install: Some(false),
            }),
            ..Default::default()
        };
        let eff_off = resolve_from_patches(&global_explicit_off, &ToolsConfigFile::default(), &host);
        assert!(!eff_off.lsp.auto_install, "explicit tools.json false must win over host opt-in");
    }

    #[test]
    fn sparse_workspace_patch_preserves_other_fields_and_supports_clear() {
        let dir = std::env::temp_dir().join(format!("litecode_tools_cfg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ws_path = workspace_tools_config_path(&dir);
        std::fs::create_dir_all(ws_path.parent().unwrap()).unwrap();
        std::fs::write(&ws_path, r#"{"sandbox":"workspace","retrieval":{"excludes":["dist/**"]}}"#).unwrap();

        write_workspace_tools_patch(&dir, Some(Some(false)), Some(Some(false))).unwrap();
        let p1 = read_workspace_tools_patch(&dir);
        assert_eq!(p1.sandbox, Some(SandboxMode::Workspace));
        assert_eq!(p1.retrieval.as_ref().and_then(|r| r.enabled), Some(false));
        assert_eq!(p1.retrieval.as_ref().and_then(|r| r.excludes.clone()), Some(vec!["dist/**".to_string()]));
        assert_eq!(p1.lsp.as_ref().and_then(|l| l.enabled), Some(false));

        write_workspace_tools_patch(&dir, Some(None), Some(None)).unwrap();
        let p2 = read_workspace_tools_patch(&dir);
        assert_eq!(p2.retrieval.as_ref().and_then(|r| r.enabled), None);
        assert_eq!(p2.retrieval.as_ref().and_then(|r| r.excludes.clone()), Some(vec!["dist/**".to_string()]));
        assert_eq!(p2.lsp, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_filesystem_root_and_home_as_index_root() {
        #[cfg(windows)]
        assert!(is_unsafe_index_root(Path::new("C:\\")));
        #[cfg(not(windows))]
        assert!(is_unsafe_index_root(Path::new("/")));
        if let Some(home) = user_home_dir() {
            assert!(is_unsafe_index_root(&home));
            assert!(!is_unsafe_index_root(&home.join("some-project")));
        }
    }
}
