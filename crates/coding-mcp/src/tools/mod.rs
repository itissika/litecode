pub mod apply_edits;
pub mod code_search;
pub mod edit_matcher;
pub mod exec;
pub mod glob;
pub mod grep;
pub mod lsp;
pub mod read;
pub mod stop;
pub mod wait;
pub mod write;

use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::bridges::Bridges;
use crate::jobs::JobRegistry;
use crate::mcp::protocol::{ERR_INVALID_PARAMS, JsonRpcError, ToolCallOutcome, ToolDefinition};
use crate::mcp::server::{ClientRequester, Policy};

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
    pub policy: Policy,
    pub writable_dirs: Arc<Vec<PathBuf>>,
    pub session_id: Option<String>,
    pub bridges: Bridges,
    pub jobs: Arc<JobRegistry>,
    pub cancel: CancellationToken,
    pub client: ClientRequester,
}

impl ToolContext {
    /// When `--writable-dir` restrictions are configured, enforce that `resolved`
    /// lies strictly inside one of the allowed directories.
    pub fn check_writable(&self, resolved: &std::path::Path) -> Result<(), String> {
        if self.writable_dirs.is_empty() {
            return Ok(());
        }
        let target = crate::fs_util::strip_verbatim(crate::fs_util::normalize_lexical(resolved));
        for allowed in self.writable_dirs.iter() {
            let base = crate::fs_util::strip_verbatim(crate::fs_util::normalize_lexical(allowed));
            if target != base && target.starts_with(&base) {
                return Ok(());
            }
        }
        let shown = crate::fs_util::display_path(&self.workspace_root, resolved);
        let allowed_list = self
            .writable_dirs
            .iter()
            .map(|d| crate::fs_util::display_path(&self.workspace_root, d))
            .collect::<Vec<_>>()
            .join(", ");
        Err(format!(
            "permission denied: '{shown}' is outside allowed writable directories ({allowed_list})"
        ))
    }
}

pub struct ToolRegistry {
    definitions: Vec<ToolDefinition>,
}

impl ToolRegistry {
    pub fn core_seven() -> Self {
        Self {
            definitions: vec![
                read::definition(),
                write::definition(),
                apply_edits::definition(),
                glob::definition(),
                grep::definition(),
                exec::definition(),
                stop::definition(),
                wait::definition(),
            ],
        }
    }

    pub fn from_bridges(bridges: &Bridges) -> Self {
        let mut reg = Self::core_seven();
        if bridges.lsp.is_enabled() {
            reg.definitions.extend(lsp::definitions());
        }
        if bridges.retrieval.is_enabled() {
            reg.definitions.push(code_search::definition());
        }
        reg
    }

    pub fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    pub async fn call(
        &self,
        name: &str,
        args: Value,
        ctx: ToolContext,
    ) -> Result<ToolCallOutcome, JsonRpcError> {
        match name {
            "read" => Ok(read::execute(args, ctx).await),
            "write" => Ok(write::execute(args, ctx).await),
            "apply_edits" => Ok(apply_edits::execute(args, ctx).await),
            "glob" => Ok(glob::execute(args, ctx).await),
            "grep" => Ok(grep::execute(args, ctx).await),
            "exec" => Ok(exec::execute(args, ctx).await),
            "stop" => Ok(stop::execute(args, ctx).await),
            "wait" => Ok(wait::execute(args, ctx).await),
            "go_to_definition"
            | "find_references"
            | "hover"
            | "diagnostics"
            | "document_symbol"
            | "workspace_symbol"
            | "go_to_implementation"
                if ctx.bridges.lsp.is_enabled() =>
            {
                Ok(lsp::execute(name, args, ctx).await)
            }
            "code_search" if ctx.bridges.retrieval.is_enabled() => {
                Ok(code_search::execute(args, ctx).await)
            }
            _ => Err(JsonRpcError::new(
                ERR_INVALID_PARAMS,
                format!("unknown tool: {name}"),
            )),
        }
    }
}
