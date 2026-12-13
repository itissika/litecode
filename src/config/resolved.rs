//! Resolved configuration: `Workspace > Global > Builtin` ∪ provider catalog.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::provider_catalog::ProviderCatalog;

use super::layer::{LayerConfig, RuleDoc, SkillEntry};
use super::schema::{
    AgentProfile, GlobalSettings, LogSettings, McpServerDefinition, ToolOrigin, ToolReadiness,
};

/// Workspace runtime paths under `<workspace>/.litecode/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspacePaths {
    pub sessions_db: PathBuf,
    pub logs_dir: PathBuf,
    pub plan_dir: PathBuf,
}

impl WorkspacePaths {
    pub fn for_workspace(workspace_root: &Path, _workspace_id: &str) -> Self {
        let litecode_dir = workspace_root.join(".litecode");
        Self {
            sessions_db: litecode_dir.join("sessions.db"),
            logs_dir: litecode_dir.join("logs"),
            plan_dir: litecode_dir.join("plan"),
        }
    }

    pub fn for_legacy_root(workspace_root: &Path) -> Self {
        let id = super::workspace_identity::workspace_path_id(workspace_root);
        Self::for_workspace(workspace_root, &id)
    }
}

/// Workspace-layer state — paths, contract, declarative layer, workspace-scoped tool readiness.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceState {
    pub workspace_root: PathBuf,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub contract: String,
    #[serde(default)]
    pub agents_md: String,
    pub paths: WorkspacePaths,
    #[serde(default)]
    pub workspace_tool_readiness: HashMap<String, ToolReadiness>,
    #[serde(default)]
    pub workspace_mcp_servers: HashMap<String, McpServerDefinition>,
    #[serde(default)]
    pub layer: LayerConfig,
}

impl WorkspaceState {
    pub const FIELD_NAMES: &'static [&'static str] = &[
        "workspace_root",
        "workspace_id",
        "contract",
        "agents_md",
        "paths",
        "workspace_tool_readiness",
        "workspace_mcp_servers",
        "layer",
    ];

    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        let workspace_root = workspace_root.into();
        let workspace_id = super::workspace_identity::workspace_path_id(&workspace_root);
        Self {
            paths: WorkspacePaths::for_workspace(&workspace_root, &workspace_id),
            workspace_root,
            workspace_id,
            contract: String::new(),
            agents_md: String::new(),
            workspace_tool_readiness: HashMap::new(),
            workspace_mcp_servers: HashMap::new(),
            layer: LayerConfig::default(),
        }
    }

    pub fn with_identity(workspace_root: PathBuf, workspace_id: String) -> Self {
        let paths = WorkspacePaths::for_workspace(&workspace_root, &workspace_id);
        Self {
            workspace_root,
            workspace_id,
            contract: String::new(),
            agents_md: String::new(),
            paths,
            workspace_tool_readiness: HashMap::new(),
            workspace_mcp_servers: HashMap::new(),
            layer: LayerConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolvedConfig {
    global: GlobalSettings,
    workspace: WorkspaceState,
    #[serde(skip)]
    catalog: Arc<ProviderCatalog>,
    #[serde(skip)]
    merged_agents: HashMap<String, AgentProfile>,
    #[serde(skip)]
    merged_rules: BTreeMap<String, RuleDoc>,
    #[serde(skip)]
    merged_skills: BTreeMap<String, SkillEntry>,
    #[serde(skip)]
    merged_disabled_models: HashSet<String>,
    #[serde(skip)]
    merged_log: LogSettings,
    #[serde(skip)]
    merged_retrieval_enabled: bool,
}

impl PartialEq for ResolvedConfig {
    fn eq(&self, other: &Self) -> bool {
        self.global == other.global
            && self.workspace == other.workspace
            && Arc::ptr_eq(&self.catalog, &other.catalog)
    }
}

fn compute_merged(
    global: &GlobalSettings,
    workspace: &WorkspaceState,
) -> (
    HashMap<String, AgentProfile>,
    BTreeMap<String, RuleDoc>,
    BTreeMap<String, SkillEntry>,
    HashSet<String>,
    LogSettings,
    bool,
) {
    let mut merged_mcp = global.mcp_servers.clone();
    for (id, def) in &workspace.workspace_mcp_servers {
        merged_mcp.insert(id.clone(), def.clone());
    }
    let merged_agents = super::global_db::apply_layer_to_builtin_agents(
        global.agents.clone(),
        &workspace.layer.settings.models,
        &merged_mcp,
    );

    let mut merged_rules = global.rules.clone();
    for (id, rule) in &workspace.layer.rules {
        merged_rules.insert(id.clone(), rule.clone());
    }

    let mut merged_skills = BTreeMap::new();
    let readme_path = workspace.workspace_root.join(".litecode").join("README.md");
    if readme_path.is_file() {
        merged_skills.insert(
            "customize-litecode".into(),
            SkillEntry {
                id: "customize-litecode".into(),
                name: "customize-litecode".into(),
                description: "How to customize LiteCode (global & workspace settings.json, mcp.json, apps.json, rules, skills, plugins) and validate with `litecode config validate`".into(),
                path: readme_path,
                source: super::layer::LayerSource::Builtin,
            },
        );
    }
    for (id, skill) in &global.skills {
        merged_skills.insert(id.clone(), skill.clone());
    }
    for (id, skill) in &workspace.layer.skills {
        merged_skills.insert(id.clone(), skill.clone());
    }

    let mut merged_disabled_models = global.disabled_models.clone();
    merged_disabled_models.extend(workspace.layer.settings.disabled_models.iter().cloned());

    let merged_log = if workspace.layer.settings.log != LogSettings::default() {
        workspace.layer.settings.log.clone()
    } else {
        global.log.clone()
    };

    let merged_retrieval_enabled = workspace
        .layer
        .settings
        .retrieval
        .as_ref()
        .map(|r| r.enabled)
        .unwrap_or(global.retrieval.enabled);

    (
        merged_agents,
        merged_rules,
        merged_skills,
        merged_disabled_models,
        merged_log,
        merged_retrieval_enabled,
    )
}

impl ResolvedConfig {
    pub const FIELD_NAMES: &'static [&'static str] = &[
        "provider_credentials",
        "disabled_models",
        "agents",
        "mcp_servers",
        "auth",
        "log",
        "workspace_root",
        "workspace_id",
        "contract",
        "agents_md",
        "paths",
        "workspace_tool_readiness",
        "workspace_mcp_servers",
    ];

    pub fn new(
        global: GlobalSettings,
        workspace: WorkspaceState,
        catalog: Arc<ProviderCatalog>,
    ) -> Self {
        let (
            merged_agents,
            merged_rules,
            merged_skills,
            merged_disabled_models,
            merged_log,
            merged_retrieval_enabled,
        ) = compute_merged(&global, &workspace);
        Self {
            global,
            workspace,
            catalog,
            merged_agents,
            merged_rules,
            merged_skills,
            merged_disabled_models,
            merged_log,
            merged_retrieval_enabled,
        }
    }

    pub fn global(&self) -> &GlobalSettings {
        &self.global
    }

    pub fn workspace(&self) -> &WorkspaceState {
        &self.workspace
    }

    pub fn catalog(&self) -> &Arc<ProviderCatalog> {
        &self.catalog
    }

    pub fn provider_api_key(&self, provider_id: &str) -> Option<&str> {
        self.global
            .provider_credentials
            .get(provider_id)
            .map(String::as_str)
            .filter(|key| !key.trim().is_empty())
    }

    pub fn configured_providers(&self) -> Vec<Arc<crate::provider_catalog::ResolvedProvider>> {
        self.catalog
            .providers()
            .iter()
            .filter(|provider| self.provider_api_key(&provider.id).is_some())
            .cloned()
            .collect()
    }

    pub fn is_model_runnable(&self, reference: &str) -> bool {
        crate::config::bridge::model_runnable(
            self.catalog.as_ref(),
            &self.global.provider_credentials,
            &self.merged_disabled_models,
            reference,
        )
    }

    pub fn active_models(&self) -> Vec<Arc<crate::provider_catalog::ResolvedModel>> {
        self.catalog
            .models()
            .iter()
            .filter(|model| self.is_model_runnable(&model.reference))
            .cloned()
            .collect()
    }

    pub fn agents(&self) -> &HashMap<String, AgentProfile> {
        &self.merged_agents
    }

    pub fn rules(&self) -> &BTreeMap<String, RuleDoc> {
        &self.merged_rules
    }

    pub fn skills(&self) -> &BTreeMap<String, SkillEntry> {
        &self.merged_skills
    }

    pub fn fallback_model_ref(&self) -> Option<String> {
        crate::config::bridge::fallback_model_ref(
            self.catalog.as_ref(),
            &self.global.provider_credentials,
            &self.merged_disabled_models,
        )
    }

    pub fn model_for_agent_ref(
        &self,
        reference: &str,
    ) -> Option<Arc<crate::provider_catalog::ResolvedModel>> {
        let model = self.catalog.model(reference.trim())?;
        self.is_model_runnable(&model.reference)
            .then(|| Arc::clone(model))
    }

    pub fn declared_model_for_agent(
        &self,
        agent_name: &str,
    ) -> Option<Arc<crate::provider_catalog::ResolvedModel>> {
        let reference = self.agents().get(agent_name)?.model_ref.trim().to_string();
        if reference.is_empty() {
            return None;
        }
        self.catalog.model(&reference).cloned()
    }

    pub fn model_for_agent(
        &self,
        agent_name: &str,
    ) -> Option<Arc<crate::provider_catalog::ResolvedModel>> {
        let model = self.declared_model_for_agent(agent_name)?;
        self.is_model_runnable(&model.reference).then_some(model)
    }

    pub fn global_mcp_servers(&self) -> &HashMap<String, McpServerDefinition> {
        &self.global.mcp_servers
    }

    pub fn workspace_mcp_servers(&self) -> &HashMap<String, McpServerDefinition> {
        &self.workspace.workspace_mcp_servers
    }

    pub fn mcp_servers(&self) -> HashMap<String, McpServerDefinition> {
        let mut map = self.global.mcp_servers.clone();
        for (id, def) in &self.workspace.workspace_mcp_servers {
            map.insert(id.clone(), def.clone());
        }
        map
    }

    pub fn mcp_origin(&self, server_id: &str) -> Option<ToolOrigin> {
        if self.workspace.workspace_mcp_servers.contains_key(server_id) {
            Some(ToolOrigin::Workspace)
        } else if self.global.mcp_servers.contains_key(server_id) {
            Some(ToolOrigin::Global)
        } else {
            None
        }
    }

    pub fn mcp_pool_key(&self, server_id: &str) -> String {
        match self.mcp_origin(server_id) {
            Some(ToolOrigin::Workspace) => format!("workspace:{server_id}"),
            _ => format!("global:{server_id}"),
        }
    }

    pub fn log(&self) -> &LogSettings {
        &self.merged_log
    }

    pub fn global_retrieval_enabled(&self) -> bool {
        self.merged_retrieval_enabled
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace.workspace_root
    }

    pub fn workspace_id(&self) -> &str {
        &self.workspace.workspace_id
    }

    pub fn contract(&self) -> &str {
        &self.workspace.contract
    }

    pub fn agents_md(&self) -> &str {
        &self.workspace.agents_md
    }

    pub fn paths(&self) -> &WorkspacePaths {
        &self.workspace.paths
    }

    pub fn workspace_tool_readiness(&self) -> &HashMap<String, ToolReadiness> {
        &self.workspace.workspace_tool_readiness
    }

    pub fn workspace_mut(&mut self) -> &mut WorkspaceState {
        &mut self.workspace
    }

    pub fn replace_workspace(&mut self, workspace: WorkspaceState) {
        self.workspace = workspace;
        let (
            merged_agents,
            merged_rules,
            merged_skills,
            merged_disabled_models,
            merged_log,
            merged_retrieval_enabled,
        ) = compute_merged(&self.global, &self.workspace);
        self.merged_agents = merged_agents;
        self.merged_rules = merged_rules;
        self.merged_skills = merged_skills;
        self.merged_disabled_models = merged_disabled_models;
        self.merged_log = merged_log;
        self.merged_retrieval_enabled = merged_retrieval_enabled;
    }
}

pub fn resolve_without_catalog(
    global: GlobalSettings,
    workspace: WorkspaceState,
) -> ResolvedConfig {
    let catalog = Arc::new(
        ProviderCatalog::parse(
            "version = 1
",
            Path::new("<empty-catalog>"),
        )
        .expect("an empty catalog is valid"),
    );
    resolve(global, workspace, catalog)
}

pub fn resolve(
    global: GlobalSettings,
    workspace: WorkspaceState,
    catalog: Arc<ProviderCatalog>,
) -> ResolvedConfig {
    ResolvedConfig::new(global, workspace, catalog)
}


#[cfg(test)]
mod merge_tests {
    use super::*;
    use crate::config::layer::{LayerSource, RuleDoc, SkillEntry};
    use crate::config::schema::GlobalRetrievalSettings;

    #[test]
    fn workspace_overrides_global_across_all_dimensions() {
        let mut global = GlobalSettings::default();
        global.agents = crate::config::global_db::default_builtin_agent_profiles();
        global.agents.get_mut("default").unwrap().model_ref = "global/model".into();
        global.log.level = Some("info".into());
        global.retrieval = GlobalRetrievalSettings { enabled: true };
        global.disabled_models.insert("global/off".into());
        global.rules.insert(
            "style".into(),
            RuleDoc {
                id: "style".into(),
                path: PathBuf::from("/global/rules/style.md"),
                paths: vec![],
                always: true,
                body: "global rule".into(),
                source: LayerSource::Global,
            },
        );
        global.skills.insert(
            "deploy".into(),
            SkillEntry {
                id: "deploy".into(),
                name: "deploy".into(),
                description: "global deploy".into(),
                path: PathBuf::from("/global/skills/deploy/SKILL.md"),
                source: LayerSource::Global,
            },
        );

        let mut ws = WorkspaceState::new("/tmp/ws");
        ws.layer
            .settings
            .models
            .insert("default".into(), "workspace/model".into());
        ws.layer.settings.log.level = Some("debug".into());
        ws.layer.settings.retrieval = Some(GlobalRetrievalSettings { enabled: false });
        ws.layer.settings.disabled_models.insert("ws/off".into());
        ws.layer.rules.insert(
            "style".into(),
            RuleDoc {
                id: "style".into(),
                path: PathBuf::from("/tmp/ws/.litecode/rules/style.md"),
                paths: vec![],
                always: true,
                body: "workspace rule".into(),
                source: LayerSource::Workspace,
            },
        );
        ws.layer.skills.insert(
            "deploy".into(),
            SkillEntry {
                id: "deploy".into(),
                name: "deploy".into(),
                description: "workspace deploy".into(),
                path: PathBuf::from("/tmp/ws/.litecode/skills/deploy/SKILL.md"),
                source: LayerSource::Workspace,
            },
        );

        let resolved = resolve_without_catalog(global, ws);
        assert_eq!(resolved.agents()["default"].model_ref, "workspace/model");
        assert_eq!(resolved.log().level.as_deref(), Some("debug"));
        assert!(!resolved.global_retrieval_enabled());
        assert_eq!(resolved.rules()["style"].body, "workspace rule");
        assert_eq!(resolved.skills()["deploy"].description, "workspace deploy");
    }
}
