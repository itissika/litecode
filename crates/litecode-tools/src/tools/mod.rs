pub mod apply_edits;
pub mod code_search;
pub mod edit_matcher;
pub mod exec;
pub mod glob;
pub mod grep;
pub mod knowledge;
pub mod lsp;
pub mod read;
pub mod set_workspace;
pub mod stat;
pub mod stop;
pub mod wait;
pub mod write;

use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// Shared JSON schema for a single structured LSP diagnostic item.
pub fn diagnostic_item_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string" },
            "line": { "type": "integer", "minimum": 1 },
            "character": { "type": "integer", "minimum": 1 },
            "severity": { "type": "string" },
            "message": { "type": "string" },
            "source": { "type": "string" },
            "code": { "type": "string" }
        },
        "required": ["path", "line", "character", "severity", "message"],
        "additionalProperties": false
    })
}

use crate::bridges::Bridges;
use crate::config::EffectiveToolsConfig;
use crate::daemon::SharedEngineClient;
use crate::jobs::JobRegistry;
use crate::mcp::protocol::{ERR_INVALID_PARAMS, JsonRpcError, ToolCallOutcome, ToolDefinition};
use crate::mcp::server::ResourceNotifier;

#[derive(Debug, Clone, Serialize)]
pub struct ClampNote {
    pub parameter: String,
    pub requested: i64,
    pub applied: i64,
}

pub fn clamp_i64(
    args: &Value,
    name: &str,
    min: i64,
    max: i64,
    clamped: &mut Vec<ClampNote>,
) -> Result<Option<i64>, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let Some(raw) = v.as_i64() else {
                return Err(format!("parameter '{name}' must be an integer"));
            };
            let applied = raw.clamp(min, max);
            if applied != raw {
                clamped.push(ClampNote {
                    parameter: name.to_string(),
                    requested: raw,
                    applied,
                });
            }
            Ok(Some(applied))
        }
    }
}

pub struct ToolContext {
    pub workspace_root: PathBuf,
    pub session_id: Option<String>,
    pub config: EffectiveToolsConfig,
    pub bridges: Bridges,
    pub engine: Arc<SharedEngineClient>,
    pub jobs: Arc<JobRegistry>,
    pub notifier: ResourceNotifier,
    pub cancel: CancellationToken,
}

pub struct ToolRegistry {
    definitions: Vec<ToolDefinition>,
    lsp_enabled: bool,
    knowledge_enabled: bool,
    code_search_enabled: bool,
    read_only: bool,
}

impl ToolRegistry {
    pub fn from_config(cfg: &EffectiveToolsConfig, code_search_ready: bool) -> Self {
        Self::from_config_with_options(cfg, code_search_ready, false)
    }

    pub fn from_config_with_options(
        cfg: &EffectiveToolsConfig,
        code_search_ready: bool,
        include_set_workspace: bool,
    ) -> Self {
        let mut definitions = vec![
            read::definition(),
            glob::definition(),
            grep::definition(),
            stat::definition(),
        ];
        if include_set_workspace {
            definitions.push(set_workspace::definition());
        }
        if !cfg.read_only {
            definitions.push(write::definition());
            definitions.push(apply_edits::definition());
            definitions.push(exec::definition());
            definitions.push(stop::definition());
            definitions.push(wait::definition());
        }
        if cfg.lsp.enabled {
            definitions.extend(lsp::definitions());
        }
        if cfg.knowledge.enabled {
            let mut kdefs = knowledge::definitions();
            if cfg.read_only {
                kdefs.retain(|d| d.annotations.read_only_hint);
            }
            definitions.extend(kdefs);
        }
        if cfg.retrieval.enabled && code_search_ready {
            definitions.push(code_search::definition());
        }
        Self {
            definitions,
            lsp_enabled: cfg.lsp.enabled,
            knowledge_enabled: cfg.knowledge.enabled,
            code_search_enabled: cfg.retrieval.enabled && code_search_ready,
            read_only: cfg.read_only,
        }
    }

    pub fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    pub fn has_tool(&self, name: &str) -> bool {
        self.definitions.iter().any(|d| d.name == name)
    }

    pub async fn call(
        &self,
        name: &str,
        args: Value,
        ctx: ToolContext,
    ) -> Result<ToolCallOutcome, JsonRpcError> {
        match name {
            "read" => Ok(read::execute(args, ctx).await),
            "glob" => Ok(glob::execute(args, ctx).await),
            "grep" => Ok(grep::execute(args, ctx).await),
            "stat" => Ok(stat::execute(args, ctx).await),
            "write" if !self.read_only => Ok(write::execute(args, ctx).await),
            "apply_edits" if !self.read_only => Ok(apply_edits::execute(args, ctx).await),
            "exec" if !self.read_only => Ok(exec::execute(args, ctx).await),
            "stop" if !self.read_only => Ok(stop::execute(args, ctx).await),
            "wait" if !self.read_only => Ok(wait::execute(args, ctx).await),
            "go_to_definition"
            | "find_references"
            | "hover"
            | "diagnostics"
            | "document_symbol"
            | "workspace_symbol"
            | "go_to_implementation"
                if self.lsp_enabled =>
            {
                Ok(lsp::execute(name, args, ctx).await)
            }
            "knowledge_list" if self.knowledge_enabled => Ok(knowledge::run_list(args, ctx).await),
            "knowledge_check" if self.knowledge_enabled => {
                Ok(knowledge::run_check(args, ctx).await)
            }
            "knowledge_refs" if self.knowledge_enabled => Ok(knowledge::run_refs(args, ctx).await),
            "knowledge_create" if self.knowledge_enabled && !self.read_only => {
                Ok(knowledge::run_create(args, ctx).await)
            }
            "code_search" if self.code_search_enabled => Ok(code_search::execute(args, ctx).await),
            "engine_refresh" => {
                let res = match ctx.engine.refresh_retrieval(&ctx.cancel).await {
                    Ok(v) => ToolCallOutcome::ok("engine refresh accepted", v),
                    Err(e) => ToolCallOutcome::err(e.to_string()),
                };
                Ok(res)
            }
            "engine_reconcile" => {
                let res = match ctx.engine.reconcile(&ctx.cancel).await {
                    Ok(v) => ToolCallOutcome::ok("engine reconciled", v),
                    Err(e) => ToolCallOutcome::err(e.to_string()),
                };
                Ok(res)
            }
            _ => Err(JsonRpcError::new(
                ERR_INVALID_PARAMS,
                format!("unknown tool: {name}"),
            )),
        }
    }
}

