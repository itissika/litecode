//! Isomorphic declarative configuration layer (`Global` and `Workspace`).
//!
//! Both `<global_data_dir>/` and `<workspace>/.litecode/` share the exact same
//! directory layout, file schemas, plugin expansion, and merge rules.
//! Every dimension resolves with strict precedence: `Workspace > Global > Builtin`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::apps::model::{AppDefinition, AppSource, RegistryError, parse_registry_file};
use crate::config::schema::{
    GlobalRetrievalSettings, LogSettings, McpServerDefinition,
};
use crate::types::{LitecodeError, Result};

pub const LAYER_SCHEMA_VERSION: u32 = 1;

pub const MCP_FILE_NAME: &str = "mcp.json";
pub const SETTINGS_FILE_NAME: &str = "settings.json";
pub const APPS_FILE_NAME: &str = "apps.json";
pub const RULES_DIR_NAME: &str = "rules";
pub const SKILLS_DIR_NAME: &str = "skills";
pub const PLUGINS_DIR_NAME: &str = "plugins";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LayerSource {
    Builtin,
    Global,
    Workspace,
}

impl LayerSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Global => "global",
            Self::Workspace => "workspace",
        }
    }

    pub fn as_app_source(self) -> AppSource {
        match self {
            Self::Builtin => AppSource::Builtin,
            Self::Global => AppSource::Global,
            Self::Workspace => AppSource::Workspace,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerError {
    pub source: LayerSource,
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpFile {
    #[serde(default = "default_layer_version")]
    pub version: u32,
    #[serde(default)]
    pub servers: HashMap<String, McpServerDefinition>,
}

impl Default for McpFile {
    fn default() -> Self {
        Self {
            version: LAYER_SCHEMA_VERSION,
            servers: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsFile {
    #[serde(default = "default_layer_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, String>,
    #[serde(default)]
    pub log: LogSettings,
    #[serde(default)]
    pub disabled_models: HashSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retrieval: Option<GlobalRetrievalSettings>,
}

impl Default for SettingsFile {
    fn default() -> Self {
        Self {
            version: LAYER_SCHEMA_VERSION,
            models: BTreeMap::new(),
            log: LogSettings::default(),
            disabled_models: HashSet::new(),
            retrieval: None,
        }
    }
}

fn default_layer_version() -> u32 {
    LAYER_SCHEMA_VERSION
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleDoc {
    pub id: String,
    pub path: PathBuf,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default = "default_true")]
    pub always: bool,
    pub body: String,
    pub source: LayerSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub source: LayerSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    #[serde(default = "default_layer_version")]
    pub version: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub mcp: Option<String>,
    #[serde(default)]
    pub apps: Option<String>,
    #[serde(default)]
    pub rules: Option<String>,
    #[serde(default)]
    pub skills: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayerConfig {
    pub mcp_servers: HashMap<String, McpServerDefinition>,
    pub settings: SettingsFile,
    pub apps: BTreeMap<String, AppDefinition>,
    pub rules: BTreeMap<String, RuleDoc>,
    pub skills: BTreeMap<String, SkillEntry>,
}

impl PartialEq for LayerConfig {
    fn eq(&self, other: &Self) -> bool {
        self.mcp_servers == other.mcp_servers
            && self.settings == other.settings
            && self.rules == other.rules
            && self.skills == other.skills
            && self.apps.len() == other.apps.len()
            && self
                .apps
                .iter()
                .zip(other.apps.iter())
                .all(|((k1, v1), (k2, v2))| k1 == k2 && serde_json::to_string(v1).ok() == serde_json::to_string(v2).ok())
    }
}

#[derive(Debug, Clone, Default)]
pub struct LayerLoadResult {
    pub config: LayerConfig,
    pub errors: Vec<LayerError>,
    pub app_errors: Vec<RegistryError>,
}

/// Load one complete declarative layer from `dir` (global data dir or `<ws>/.litecode`).
///
/// Direct layer files take precedence over `plugins/<id>/` entries in the same layer.
pub fn load_layer(dir: &Path, source: LayerSource) -> LayerLoadResult {
    let mut out = LayerLoadResult::default();
    if !dir.is_dir() {
        return out;
    }

    // 1. Expand plugins first so direct files in the same layer override plugin defaults.
    load_plugins_into(dir, source, &mut out);

    // 2. Direct layer files.
    load_mcp_into(&dir.join(MCP_FILE_NAME), source, &mut out);
    load_settings_into(&dir.join(SETTINGS_FILE_NAME), source, &mut out);
    load_apps_into(&dir.join(APPS_FILE_NAME), source, &mut out);
    load_rules_dir_into(&dir.join(RULES_DIR_NAME), source, None, &mut out);
    load_skills_dir_into(&dir.join(SKILLS_DIR_NAME), source, None, &mut out);

    out
}

fn load_plugins_into(dir: &Path, source: LayerSource, out: &mut LayerLoadResult) {
    let plugins_dir = dir.join(PLUGINS_DIR_NAME);
    if !plugins_dir.is_dir() {
        return;
    }
    let mut entries: Vec<PathBuf> = match std::fs::read_dir(&plugins_dir) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect(),
        Err(_) => return,
    };
    entries.sort();

    for plugin_dir in entries {
        let manifest_path = plugin_dir.join("plugin.json");
        if !manifest_path.is_file() {
            continue;
        }
        let plugin_id = plugin_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("plugin")
            .to_string();
        let raw = match std::fs::read_to_string(&manifest_path) {
            Ok(s) => s,
            Err(e) => {
                out.errors.push(LayerError {
                    source,
                    path: manifest_path.display().to_string(),
                    message: format!("read plugin manifest: {e}"),
                });
                continue;
            }
        };
        let manifest: PluginManifest = match serde_json::from_str(&raw) {
            Ok(m) => m,
            Err(e) => {
                out.errors.push(LayerError {
                    source,
                    path: manifest_path.display().to_string(),
                    message: format!("parse plugin manifest: {e}"),
                });
                continue;
            }
        };
        if !manifest.enabled {
            continue;
        }
        let mcp_rel = manifest.mcp.as_deref().unwrap_or(MCP_FILE_NAME);
        let apps_rel = manifest.apps.as_deref().unwrap_or(APPS_FILE_NAME);
        let rules_rel = manifest.rules.as_deref().unwrap_or(RULES_DIR_NAME);
        let skills_rel = manifest.skills.as_deref().unwrap_or(SKILLS_DIR_NAME);

        load_mcp_into(&plugin_dir.join(mcp_rel), source, out);
        load_apps_into(&plugin_dir.join(apps_rel), source, out);
        load_rules_dir_into(&plugin_dir.join(rules_rel), source, Some(&plugin_id), out);
        load_skills_dir_into(&plugin_dir.join(skills_rel), source, Some(&plugin_id), out);
    }
}

fn load_mcp_into(path: &Path, source: LayerSource, out: &mut LayerLoadResult) {
    if !path.is_file() {
        return;
    }
    match read_mcp_file(path) {
        Ok(file) => {
            for (id, def) in file.servers {
                out.config.mcp_servers.insert(id, def);
            }
        }
        Err(e) => out.errors.push(LayerError {
            source,
            path: path.display().to_string(),
            message: e.to_string(),
        }),
    }
}


fn load_settings_into(path: &Path, source: LayerSource, out: &mut LayerLoadResult) {
    if !path.is_file() {
        return;
    }
    match read_settings_file(path) {
        Ok(file) => {
            for (agent_id, model_ref) in file.models {
                out.config.settings.models.insert(agent_id, model_ref);
            }
            if file.log.level.is_some() {
                out.config.settings.log = file.log;
            }
            out.config
                .settings
                .disabled_models
                .extend(file.disabled_models);
            if file.retrieval.is_some() {
                out.config.settings.retrieval = file.retrieval;
            }
        }
        Err(e) => out.errors.push(LayerError {
            source,
            path: path.display().to_string(),
            message: e.to_string(),
        }),
    }
}

fn load_apps_into(path: &Path, source: LayerSource, out: &mut LayerLoadResult) {
    if !path.is_file() {
        return;
    }
    let file_str = path.display().to_string();
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            out.app_errors.push(RegistryError::error(
                source.as_str(),
                &file_str,
                None,
                format!("read apps registry: {e}"),
            ));
            return;
        }
    };
    match parse_registry_file(&raw) {
        Ok(parsed) => {
            for (id, def) in parsed.apps {
                out.config.apps.insert(id, def);
            }
            for (app_id, msg) in parsed.errors {
                out.app_errors.push(RegistryError::error(
                    source.as_str(),
                    &file_str,
                    app_id,
                    msg,
                ));
            }
        }
        Err(msg) => {
            out.app_errors.push(RegistryError::error(
                source.as_str(),
                &file_str,
                None,
                msg,
            ));
        }
    }
}

fn load_rules_dir_into(
    dir: &Path,
    source: LayerSource,
    prefix: Option<&str>,
    out: &mut LayerLoadResult,
) {
    if !dir.is_dir() {
        return;
    }
    let mut files: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("md"))
            .collect(),
        Err(_) => return,
    };
    files.sort();

    for path in files {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("rule")
            .to_string();
        let id = match prefix {
            Some(p) => format!("{p}/{stem}"),
            None => stem,
        };
        let raw = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                out.errors.push(LayerError {
                    source,
                    path: path.display().to_string(),
                    message: format!("read rule: {e}"),
                });
                continue;
            }
        };
        let (fm, body) = parse_frontmatter(&raw);
        let body = body.trim().to_string();
        if body.is_empty() {
            continue;
        }
        let paths = fm.get("paths").cloned().unwrap_or_default();
        let always = fm
            .get("always")
            .and_then(|v| v.first())
            .map(|v| !v.eq_ignore_ascii_case("false"))
            .unwrap_or(paths.is_empty());
        out.config.rules.insert(
            id.clone(),
            RuleDoc {
                id,
                path,
                paths,
                always,
                body,
                source,
            },
        );
    }
}

fn load_skills_dir_into(
    dir: &Path,
    source: LayerSource,
    prefix: Option<&str>,
    out: &mut LayerLoadResult,
) {
    if !dir.is_dir() {
        return;
    }
    let mut subdirs: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect(),
        Err(_) => return,
    };
    subdirs.sort();

    for skill_dir in subdirs {
        let skill_md = skill_dir.join("SKILL.md");
        if !skill_md.is_file() {
            continue;
        }
        let dir_name = skill_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("skill")
            .to_string();
        let raw = match std::fs::read_to_string(&skill_md) {
            Ok(s) => s,
            Err(e) => {
                out.errors.push(LayerError {
                    source,
                    path: skill_md.display().to_string(),
                    message: format!("read skill: {e}"),
                });
                continue;
            }
        };
        let (fm, _) = parse_frontmatter(&raw);
        let name = fm
            .get("name")
            .and_then(|v| v.first())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| dir_name.clone());
        let description = fm
            .get("description")
            .and_then(|v| v.first())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let id = match prefix {
            Some(p) => format!("{p}/{name}"),
            None => name.clone(),
        };
        out.config.skills.insert(
            id.clone(),
            SkillEntry {
                id,
                name,
                description,
                path: skill_md,
                source,
            },
        );
    }
}

/// Minimal YAML-frontmatter parser for `rules/*.md` and `skills/*/SKILL.md`.
/// Supports `key: value`, `key: [a, b]`, and multi-line `- item` lists.
pub fn parse_frontmatter(raw: &str) -> (BTreeMap<String, Vec<String>>, &str) {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let Some(rest) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    else {
        return (map, raw);
    };

    let mut offset = 0usize;
    let mut closing: Option<(usize, usize)> = None;
    for line in rest.split_inclusive('\n') {
        let stripped = line.trim_end_matches(['\r', '\n']).trim();
        if stripped == "---" {
            closing = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let Some((fm_end, body_start)) = closing else {
        return (map, raw);
    };
    let fm_text = &rest[..fm_end];
    let body = &rest[body_start..];

    let mut current_key: Option<String> = None;
    for line in fm_text.lines() {
        let trimmed_line = line.trim();
        if trimmed_line.is_empty() || trimmed_line.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed_line.strip_prefix("- ") {
            if let Some(ref k) = current_key {
                map.entry(k.clone()).or_default().push(unquote(item.trim()));
            }
            continue;
        }
        if let Some((k, v)) = trimmed_line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if val.is_empty() {
                current_key = Some(key.clone());
                map.entry(key).or_default();
            } else if val.starts_with('[') && val.ends_with(']') {
                let items: Vec<String> = val[1..val.len() - 1]
                    .split(',')
                    .map(|s| unquote(s.trim()))
                    .filter(|s| !s.is_empty())
                    .collect();
                map.insert(key, items);
                current_key = None;
            } else {
                map.insert(key, vec![unquote(val)]);
                current_key = None;
            }
        }
    }
    (map, body)
}

fn unquote(s: &str) -> String {
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

// ---- Individual file readers & atomic writers ----

pub fn read_mcp_file(path: &Path) -> Result<McpFile> {
    if !path.exists() {
        return Ok(McpFile::default());
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| LitecodeError::Config(format!("read {}: {e}", path.display())))?;
    let file: McpFile = serde_json::from_str(&raw)
        .map_err(|e| LitecodeError::Config(format!("parse {}: {e}", path.display())))?;
    if file.version != LAYER_SCHEMA_VERSION {
        return Err(LitecodeError::Config(format!(
            "{}: unsupported version {}",
            path.display(),
            file.version
        )));
    }
    Ok(file)
}

pub fn write_mcp_file(path: &Path, servers: &HashMap<String, McpServerDefinition>) -> Result<()> {
    let file = McpFile {
        version: LAYER_SCHEMA_VERSION,
        servers: servers.clone(),
    };
    write_json_atomic(path, &file)
}


pub fn read_settings_file(path: &Path) -> Result<SettingsFile> {
    if !path.exists() {
        return Ok(SettingsFile::default());
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| LitecodeError::Config(format!("read {}: {e}", path.display())))?;
    let file: SettingsFile = serde_json::from_str(&raw)
        .map_err(|e| LitecodeError::Config(format!("parse {}: {e}", path.display())))?;
    if file.version != LAYER_SCHEMA_VERSION {
        return Err(LitecodeError::Config(format!(
            "{}: unsupported version {}",
            path.display(),
            file.version
        )));
    }
    Ok(file)
}

pub fn write_settings_file(path: &Path, settings: &SettingsFile) -> Result<()> {
    let mut out = settings.clone();
    out.version = LAYER_SCHEMA_VERSION;
    write_json_atomic(path, &out)
}

pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| LitecodeError::Config(format!("mkdir {}: {e}", parent.display())))?;
    }
    let body = serde_json::to_string_pretty(value)
        .map_err(|e| LitecodeError::Config(format!("serialize {}: {e}", path.display())))?;
    let tmp = path.with_extension(format!("json.litecode-tmp-{}", std::process::id()));
    std::fs::write(&tmp, body)
        .map_err(|e| LitecodeError::Config(format!("write {}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        LitecodeError::Config(format!("rename {} -> {}: {e}", tmp.display(), path.display()))
    })?;
    Ok(())
}

// ---- Unified Workspace > Global > Builtin Merge ----

/// Merge two layers with strict `Workspace > Global` precedence.
pub fn merge_layers(global: &LayerConfig, workspace: &LayerConfig) -> LayerConfig {
    let mut mcp_servers = global.mcp_servers.clone();
    for (id, def) in &workspace.mcp_servers {
        mcp_servers.insert(id.clone(), def.clone());
    }

    let mut apps = global.apps.clone();
    for (id, def) in &workspace.apps {
        apps.insert(id.clone(), def.clone());
    }

    let mut rules = global.rules.clone();
    for (id, doc) in &workspace.rules {
        rules.insert(id.clone(), doc.clone());
    }

    let mut skills = global.skills.clone();
    for (id, skill) in &workspace.skills {
        skills.insert(id.clone(), skill.clone());
    }

    let mut models = global.settings.models.clone();
    for (id, model_ref) in &workspace.settings.models {
        models.insert(id.clone(), model_ref.clone());
    }

    let mut disabled_models = global.settings.disabled_models.clone();
    disabled_models.extend(workspace.settings.disabled_models.iter().cloned());

    let log = LogSettings {
        level: workspace
            .settings
            .log
            .level
            .clone()
            .or_else(|| global.settings.log.level.clone()),
    };
    let retrieval = workspace
        .settings
        .retrieval
        .clone()
        .or_else(|| global.settings.retrieval.clone());

    LayerConfig {
        mcp_servers,
        settings: SettingsFile {
            version: LAYER_SCHEMA_VERSION,
            models,
            log,
            disabled_models,
            retrieval,
        },
        apps,
        rules,
        skills,
    }
}


// ---- Plugin Listing & Layer CRUD Helpers (used by Settings API & CLI) ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub path: PathBuf,
    pub source: LayerSource,
    pub mcp_count: usize,
    pub apps_count: usize,
    pub rules_count: usize,
    pub skills_count: usize,
}

/// List all plugins installed in `dir/plugins/*`, including disabled ones, with contribution counts.
pub fn list_plugins(dir: &Path, source: LayerSource) -> Vec<PluginInfo> {
    let plugins_dir = dir.join(PLUGINS_DIR_NAME);
    if !plugins_dir.is_dir() {
        return Vec::new();
    }
    let mut entries: Vec<PathBuf> = match std::fs::read_dir(&plugins_dir) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect(),
        Err(_) => return Vec::new(),
    };
    entries.sort();

    let mut out = Vec::new();
    for plugin_dir in entries {
        let manifest_path = plugin_dir.join("plugin.json");
        if !manifest_path.is_file() {
            continue;
        }
        let id = plugin_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("plugin")
            .to_string();
        let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<PluginManifest>(&raw) else {
            continue;
        };
        let mut probe = LayerLoadResult::default();
        let mcp_rel = manifest.mcp.as_deref().unwrap_or(MCP_FILE_NAME);
        let apps_rel = manifest.apps.as_deref().unwrap_or(APPS_FILE_NAME);
        let rules_rel = manifest.rules.as_deref().unwrap_or(RULES_DIR_NAME);
        let skills_rel = manifest.skills.as_deref().unwrap_or(SKILLS_DIR_NAME);
        load_mcp_into(&plugin_dir.join(mcp_rel), source, &mut probe);
        load_apps_into(&plugin_dir.join(apps_rel), source, &mut probe);
        load_rules_dir_into(&plugin_dir.join(rules_rel), source, Some(&id), &mut probe);
        load_skills_dir_into(&plugin_dir.join(skills_rel), source, Some(&id), &mut probe);

        out.push(PluginInfo {
            name: if manifest.name.trim().is_empty() {
                id.clone()
            } else {
                manifest.name
            },
            id,
            enabled: manifest.enabled,
            path: manifest_path,
            source,
            mcp_count: probe.config.mcp_servers.len(),
            apps_count: probe.config.apps.len(),
            rules_count: probe.config.rules.len(),
            skills_count: probe.config.skills.len(),
        });
    }
    out
}


#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExtensionItem {
    pub kind: String,
    pub id: String,
    pub summary: String,
    pub config: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExtensionGroup {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: LayerSource,
    pub enabled: bool,
    pub toggleable: bool,
    pub path: String,
    pub items: Vec<ExtensionItem>,
}

fn collect_extension_items(
    probe: &LayerLoadResult,
    mcp_path: &Path,
    apps_path: &Path,
) -> Vec<ExtensionItem> {
    let mut items = Vec::new();

    let mut mcp_ids: Vec<&String> = probe.config.mcp_servers.keys().collect();
    mcp_ids.sort();
    for id in mcp_ids {
        let def = &probe.config.mcp_servers[id];
        let cmd = def.command.trim();
        let target = if !cmd.is_empty() {
            if def.args.is_empty() {
                cmd.to_string()
            } else {
                format!("{cmd} {}", def.args.join(" "))
            }
        } else {
            String::new()
        };
        let mut summary = if target.is_empty() {
            id.clone()
        } else {
            format!("{id} · {target}")
        };
        if !def.enabled {
            summary.push_str(" (disabled)");
        }
        let config = serde_json::to_string_pretty(def).unwrap_or_default();
        items.push(ExtensionItem {
            kind: "mcp".to_string(),
            id: id.clone(),
            summary,
            config,
            path: mcp_path.display().to_string(),
        });
    }

    let mut app_ids: Vec<&String> = probe.config.apps.keys().collect();
    app_ids.sort();
    for id in app_ids {
        let app = &probe.config.apps[id];
        let label = if app.name.trim().is_empty() {
            id.as_str()
        } else {
            app.name.as_str()
        };
        let summary = if app.description.trim().is_empty() {
            label.to_string()
        } else {
            format!("{label} · {}", app.description.trim())
        };
        let config = serde_json::to_string_pretty(app).unwrap_or_default();
        items.push(ExtensionItem {
            kind: "app".to_string(),
            id: id.clone(),
            summary,
            config,
            path: apps_path.display().to_string(),
        });
    }

    for rule in probe.config.rules.values() {
        let scope_hint = if rule.always {
            "always".to_string()
        } else if !rule.paths.is_empty() {
            rule.paths.join(", ")
        } else {
            "manual".to_string()
        };
        let config = std::fs::read_to_string(&rule.path).unwrap_or_else(|_| rule.body.clone());
        items.push(ExtensionItem {
            kind: "rule".to_string(),
            id: rule.id.clone(),
            summary: format!("{} · {scope_hint}", rule.id),
            config,
            path: rule.path.display().to_string(),
        });
    }

    for skill in probe.config.skills.values() {
        let label = if skill.name.trim().is_empty() {
            skill.id.as_str()
        } else {
            skill.name.as_str()
        };
        let summary = if skill.description.trim().is_empty() {
            label.to_string()
        } else {
            format!("{label} · {}", skill.description.trim())
        };
        let config = std::fs::read_to_string(&skill.path).unwrap_or_default();
        items.push(ExtensionItem {
            kind: "skill".to_string(),
            id: skill.id.clone(),
            summary,
            config,
            path: skill.path.display().to_string(),
        });
    }

    items
}

/// List all extensions in a layer as unified extension cards:
/// direct standalone items (`mcp.json`, `apps.json`, `rules/`, `skills/`) are
/// grouped into a single scope custom extension card, followed by each plugin.
pub fn list_extensions(dir: &Path, source: LayerSource) -> Vec<ExtensionGroup> {
    let mut out = Vec::new();

    // 1. Direct (non-plugin) items in this layer
    let mut direct = LayerLoadResult::default();
    let direct_mcp = dir.join(MCP_FILE_NAME);
    let direct_apps = dir.join(APPS_FILE_NAME);
    load_mcp_into(&direct_mcp, source, &mut direct);
    load_apps_into(&direct_apps, source, &mut direct);
    load_rules_dir_into(&dir.join(RULES_DIR_NAME), source, None, &mut direct);
    load_skills_dir_into(&dir.join(SKILLS_DIR_NAME), source, None, &mut direct);
    let direct_items = collect_extension_items(&direct, &direct_mcp, &direct_apps);
    if !direct_items.is_empty() {
        let (id, name, description) = match source {
            LayerSource::Workspace => (
                "__workspace_custom__".to_string(),
                "Workspace Custom".to_string(),
                format!("Custom extensions configured directly in {}", dir.display()),
            ),
            LayerSource::Global => (
                "__global_custom__".to_string(),
                "Global Custom".to_string(),
                format!("Custom extensions configured directly in {}", dir.display()),
            ),
            LayerSource::Builtin => (
                "__builtin__".to_string(),
                "Built-in".to_string(),
                "Built-in LiteCode extensions".to_string(),
            ),
        };
        out.push(ExtensionGroup {
            id,
            name,
            description,
            source,
            enabled: true,
            toggleable: false,
            path: dir.display().to_string(),
            items: direct_items,
        });
    }

    // 2. Installed plugins in dir/plugins/*
    let plugins_dir = dir.join(PLUGINS_DIR_NAME);
    if plugins_dir.is_dir() {
        let mut entries: Vec<PathBuf> = match std::fs::read_dir(&plugins_dir) {
            Ok(rd) => rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect(),
            Err(_) => Vec::new(),
        };
        entries.sort();
        for plugin_dir in entries {
            let manifest_path = plugin_dir.join("plugin.json");
            if !manifest_path.is_file() {
                continue;
            }
            let id = plugin_dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("plugin")
                .to_string();
            let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(manifest) = serde_json::from_str::<PluginManifest>(&raw) else {
                continue;
            };
            let mut probe = LayerLoadResult::default();
            let mcp_path = plugin_dir.join(manifest.mcp.as_deref().unwrap_or(MCP_FILE_NAME));
            let apps_path = plugin_dir.join(manifest.apps.as_deref().unwrap_or(APPS_FILE_NAME));
            let rules_path = plugin_dir.join(manifest.rules.as_deref().unwrap_or(RULES_DIR_NAME));
            let skills_path = plugin_dir.join(manifest.skills.as_deref().unwrap_or(SKILLS_DIR_NAME));
            load_mcp_into(&mcp_path, source, &mut probe);
            load_apps_into(&apps_path, source, &mut probe);
            load_rules_dir_into(&rules_path, source, Some(&id), &mut probe);
            load_skills_dir_into(&skills_path, source, Some(&id), &mut probe);
            let items = collect_extension_items(&probe, &mcp_path, &apps_path);
            let name = if manifest.name.trim().is_empty() {
                id.clone()
            } else {
                manifest.name
            };
            out.push(ExtensionGroup {
                id,
                name,
                description: manifest.description,
                source,
                enabled: manifest.enabled,
                toggleable: true,
                path: manifest_path.display().to_string(),
                items,
            });
        }
    }

    out
}

fn validate_safe_slug(id: &str, kind: &str) -> Result<String> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(LitecodeError::Config(format!(
            "invalid {kind} id '{trimmed}': use ASCII letters, digits, '-' or '_'"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn set_plugin_enabled(dir: &Path, plugin_id: &str, enabled: bool) -> Result<()> {
    let id = validate_safe_slug(plugin_id, "plugin")?;
    let manifest_path = dir.join(PLUGINS_DIR_NAME).join(&id).join("plugin.json");
    if !manifest_path.is_file() {
        return Err(LitecodeError::Config(format!("plugin '{id}' not found")));
    }
    let raw = std::fs::read_to_string(&manifest_path)
        .map_err(|e| LitecodeError::Config(format!("read {}: {e}", manifest_path.display())))?;
    let mut val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| LitecodeError::Config(format!("parse {}: {e}", manifest_path.display())))?;
    let obj = val.as_object_mut().ok_or_else(|| {
        LitecodeError::Config(format!("{}: expected JSON object", manifest_path.display()))
    })?;
    obj.insert("enabled".into(), serde_json::Value::Bool(enabled));
    write_json_atomic(&manifest_path, &val)
}

pub fn create_rule_template(dir: &Path, id: &str, paths: &[String]) -> Result<PathBuf> {
    let slug = validate_safe_slug(id, "rule")?;
    let rules_dir = dir.join(RULES_DIR_NAME);
    std::fs::create_dir_all(&rules_dir)
        .map_err(|e| LitecodeError::Config(format!("mkdir {}: {e}", rules_dir.display())))?;
    let path = rules_dir.join(format!("{slug}.md"));
    if path.exists() {
        return Err(LitecodeError::Config(format!("rule '{slug}' already exists")));
    }
    let content = if paths.is_empty() {
        format!("---\nalways: true\n---\n\n# {slug}\n\n<!-- Write rule instructions here -->\n")
    } else {
        let list = paths
            .iter()
            .map(|p| format!("  - \"{p}\""))
            .collect::<Vec<_>>()
            .join("\n");
        format!("---\npaths:\n{list}\n---\n\n# {slug}\n\n<!-- Write path-scoped rule instructions here -->\n")
    };
    std::fs::write(&path, content)
        .map_err(|e| LitecodeError::Config(format!("write {}: {e}", path.display())))?;
    Ok(path)
}

pub fn delete_rule(dir: &Path, id: &str) -> Result<bool> {
    let slug = validate_safe_slug(id, "rule")?;
    let path = dir.join(RULES_DIR_NAME).join(format!("{slug}.md"));
    if !path.is_file() {
        return Ok(false);
    }
    std::fs::remove_file(&path)
        .map_err(|e| LitecodeError::Config(format!("remove {}: {e}", path.display())))?;
    Ok(true)
}

pub fn create_skill_template(dir: &Path, id: &str, description: &str) -> Result<PathBuf> {
    let slug = validate_safe_slug(id, "skill")?;
    let skill_dir = dir.join(SKILLS_DIR_NAME).join(&slug);
    let path = skill_dir.join("SKILL.md");
    if path.exists() {
        return Err(LitecodeError::Config(format!("skill '{slug}' already exists")));
    }
    std::fs::create_dir_all(&skill_dir)
        .map_err(|e| LitecodeError::Config(format!("mkdir {}: {e}", skill_dir.display())))?;
    let desc = if description.trim().is_empty() {
        format!("Instructions for {slug}")
    } else {
        description.trim().to_string()
    };
    let content = format!(
        "---\nname: {slug}\ndescription: {desc}\n---\n\n# {slug}\n\n<!-- Write skill instructions here -->\n"
    );
    std::fs::write(&path, content)
        .map_err(|e| LitecodeError::Config(format!("write {}: {e}", path.display())))?;
    Ok(path)
}

pub fn delete_skill(dir: &Path, id: &str) -> Result<bool> {
    let slug = validate_safe_slug(id, "skill")?;
    let skill_dir = dir.join(SKILLS_DIR_NAME).join(&slug);
    if !skill_dir.is_dir() {
        return Ok(false);
    }
    std::fs::remove_dir_all(&skill_dir)
        .map_err(|e| LitecodeError::Config(format!("remove {}: {e}", skill_dir.display())))?;
    Ok(true)
}

pub fn write_layer_models(dir: &Path, models: &BTreeMap<String, String>) -> Result<()> {
    let path = dir.join(SETTINGS_FILE_NAME);
    let mut sf = read_settings_file(&path).unwrap_or_default();
    sf.models = models
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| (k.clone(), v.trim().to_string()))
        .collect();
    write_settings_file(&path, &sf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isomorphic_load_and_workspace_over_global_merge() {
        let g = tempfile::tempdir().unwrap();
        let w = tempfile::tempdir().unwrap();

        // Global mcp, rule, skill, settings
        write_mcp_file(
            &g.path().join(MCP_FILE_NAME),
            &HashMap::from([
                ("shared".into(), McpServerDefinition { command: "global-cmd".into(), ..Default::default() }),
                ("global_only".into(), McpServerDefinition { command: "g-only".into(), ..Default::default() }),
            ]),
        )
        .unwrap();
        std::fs::create_dir_all(g.path().join("rules")).unwrap();
        std::fs::write(
            g.path().join("rules/style.md"),
            "---\nalways: true\n---\nGlobal style rule\n",
        )
        .unwrap();
        std::fs::create_dir_all(g.path().join("skills/deploy")).unwrap();
        std::fs::write(
            g.path().join("skills/deploy/SKILL.md"),
            "---\nname: deploy\ndescription: Global deploy steps\n---\n# Global\n",
        )
        .unwrap();
        write_settings_file(
            &g.path().join(SETTINGS_FILE_NAME),
            &SettingsFile {
                version: 1,
                models: BTreeMap::new(),
                log: LogSettings { level: Some("info".into()) },
                disabled_models: HashSet::from(["p/m1".into()]),
                retrieval: Some(GlobalRetrievalSettings { enabled: true }),
            },
        )
        .unwrap();

        // Workspace overrides shared mcp, rule, skill, log level
        write_mcp_file(
            &w.path().join(MCP_FILE_NAME),
            &HashMap::from([
                ("shared".into(), McpServerDefinition { command: "ws-cmd".into(), ..Default::default() }),
            ]),
        )
        .unwrap();
        std::fs::create_dir_all(w.path().join("rules")).unwrap();
        std::fs::write(
            w.path().join("rules/style.md"),
            "---\npaths: [src/**/*.rs]\n---\nWorkspace rust style\n",
        )
        .unwrap();
        std::fs::create_dir_all(w.path().join("skills/deploy")).unwrap();
        std::fs::write(
            w.path().join("skills/deploy/SKILL.md"),
            "---\nname: deploy\ndescription: Workspace deploy steps\n---\n# WS\n",
        )
        .unwrap();
        write_settings_file(
            &w.path().join(SETTINGS_FILE_NAME),
            &SettingsFile {
                version: 1,
                models: BTreeMap::new(),
                log: LogSettings { level: Some("debug".into()) },
                disabled_models: HashSet::from(["p/m2".into()]),
                retrieval: None,
            },
        )
        .unwrap();

        let gl = load_layer(g.path(), LayerSource::Global);
        let wl = load_layer(w.path(), LayerSource::Workspace);
        assert!(gl.errors.is_empty(), "{:?}", gl.errors);
        assert!(wl.errors.is_empty(), "{:?}", wl.errors);

        let merged = merge_layers(&gl.config, &wl.config);
        assert_eq!(merged.mcp_servers["shared"].command, "ws-cmd");
        assert_eq!(merged.mcp_servers["global_only"].command, "g-only");
        assert_eq!(merged.rules["style"].body, "Workspace rust style");
        assert_eq!(merged.rules["style"].paths, vec!["src/**/*.rs"]);
        assert!(!merged.rules["style"].always);
        assert_eq!(merged.skills["deploy"].description, "Workspace deploy steps");
        assert_eq!(merged.skills["deploy"].source, LayerSource::Workspace);
        assert_eq!(merged.settings.log.level.as_deref(), Some("debug"));
        assert!(merged.settings.disabled_models.contains("p/m1"));
        assert!(merged.settings.disabled_models.contains("p/m2"));
        assert_eq!(merged.settings.retrieval.as_ref().unwrap().enabled, true);
    }

    #[test]
    fn plugin_bundle_expands_and_direct_layer_file_overrides_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let pdir = dir.path().join("plugins/myplug");
        std::fs::create_dir_all(pdir.join("rules")).unwrap();
        std::fs::create_dir_all(pdir.join("skills/helper")).unwrap();
        std::fs::write(
            pdir.join("plugin.json"),
            r#"{"version":1,"name":"myplug","enabled":true}"#,
        )
        .unwrap();
        write_mcp_file(
            &pdir.join("mcp.json"),
            &HashMap::from([(
                "plug_mcp".into(),
                McpServerDefinition { command: "from-plugin".into(), ..Default::default() },
            )]),
        )
        .unwrap();
        std::fs::write(pdir.join("rules/r1.md"), "Plugin rule body").unwrap();
        std::fs::write(
            pdir.join("skills/helper/SKILL.md"),
            "---\nname: helper\ndescription: Plugin helper\n---\nbody",
        )
        .unwrap();

        // Direct mcp.json overrides plugin's mcp entry
        write_mcp_file(
            &dir.path().join("mcp.json"),
            &HashMap::from([(
                "plug_mcp".into(),
                McpServerDefinition { command: "from-direct".into(), ..Default::default() },
            )]),
        )
        .unwrap();

        let loaded = load_layer(dir.path(), LayerSource::Workspace);
        assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
        assert_eq!(loaded.config.mcp_servers["plug_mcp"].command, "from-direct");
        assert!(loaded.config.rules.contains_key("myplug/r1"));
        assert!(loaded.config.skills.contains_key("myplug/helper"));
    }
}
