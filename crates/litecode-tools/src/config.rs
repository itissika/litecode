use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SandboxMode {
    #[default]
    Off,
    Workspace,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_install: bool,
}

impl Default for LspConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_install: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnowledgeConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for KnowledgeConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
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

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RetrievalConfigPatch {
    pub enabled: Option<bool>,
    pub model_dir: Option<String>,
    pub excludes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LspConfigPatch {
    pub enabled: Option<bool>,
    pub auto_install: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KnowledgeConfigPatch {
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    pub disable_knowledge: bool,
    pub disable_code_search: bool,
    pub sandbox: Option<SandboxMode>,
    pub read_only: bool,
    pub max_output_bytes: Option<usize>,
}

fn default_true() -> bool {
    true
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

fn apply_patch(cfg: &mut EffectiveToolsConfig, patch: ToolsConfigFile) {
    if let Some(r) = patch.retrieval {
        if let Some(enabled) = r.enabled {
            cfg.retrieval.enabled = enabled;
        }
        if let Some(model_dir) = r.model_dir {
            cfg.retrieval.model_dir = (!model_dir.trim().is_empty()).then_some(model_dir);
        }
        if let Some(excludes) = r.excludes {
            cfg.retrieval.excludes = excludes;
        }
    }
    if let Some(l) = patch.lsp {
        if let Some(enabled) = l.enabled {
            cfg.lsp.enabled = enabled;
        }
        if let Some(auto_install) = l.auto_install {
            cfg.lsp.auto_install = auto_install;
        }
    }
    if let Some(k) = patch.knowledge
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

/// Resolve merged config: Builtin defaults -> global `~/.litecode/tools.json`
/// -> workspace `<ws>/.litecode/tools.json` -> CLI overrides.
pub fn resolve_tools_config(
    workspace_root: &Path,
    overrides: &CliOverrides,
) -> EffectiveToolsConfig {
    let mut cfg = EffectiveToolsConfig::default();
    if let Some(global_path) = global_tools_config_path() {
        apply_patch(&mut cfg, read_patch(&global_path));
    }
    let ws_path = workspace_tools_config_path(workspace_root);
    apply_patch(&mut cfg, read_patch(&ws_path));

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

pub fn embedding_model_ready(cfg: &EffectiveToolsConfig) -> bool {
    if !cfg.retrieval.enabled {
        return false;
    }
    if let Some(dir) = cfg.retrieval.model_dir.as_deref() {
        let base = PathBuf::from(dir);
        let tok = base.join("tokenizer.json");
        let onnx = base.join("artifacts").join("ort-lin-q8-emb-q4-bs128-a1.onnx");
        return tok.is_file() && onnx.is_file();
    }
    litecode_retrieval::code_search::probe_embedding_model()
        .map(|s| s.ready)
        .unwrap_or(false)
}
