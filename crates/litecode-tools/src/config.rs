//! Re-export the shared `tools.json` config and discovery model from `litecode-retrieval`.

pub use litecode_retrieval::tools_config::{
    CliOverrides, ENGINE_PROTOCOL_VERSION, EffectiveToolsConfig, EngineDiscovery, KnowledgeConfig,
    KnowledgeConfigPatch, LspConfig, LspConfigPatch, RetrievalConfig, RetrievalConfigPatch,
    SandboxMode, ToolsConfigFile, engine_discovery_path, engine_lock_path,
    global_tools_config_path, is_unsafe_index_root, read_global_tools_config,
    read_workspace_engines_config,
    read_workspace_tools_patch, resolve_from_patches, resolve_global_tools_config,
    resolve_tools_config, user_litecode_dir,
    workspace_tools_config_path, write_global_tools_patch, write_workspace_tools_patch,
};

pub fn embedding_model_ready(cfg: &EffectiveToolsConfig) -> bool {
    if !cfg.retrieval.enabled {
        return false;
    }
    litecode_retrieval::embedding_model_ready(cfg.retrieval.model_dir.as_deref())
}
