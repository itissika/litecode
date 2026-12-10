use std::path::PathBuf;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::context_pipeline::Context;
use crate::llm::ToolDef;
use crate::permission::{PermissionEngine, PermissionSink};
use crate::tool::trait_::Tool;

/// Shared runtime dependencies for tool execution and LLM tool schemas.
#[derive(Clone)]
pub struct RuntimeContext {
    pub tools: Vec<Arc<dyn Tool>>,
    /// Tool schemas derived from `tools` + `ctx`. Rebuild whenever `ctx` changes.
    pub defs: Vec<ToolDef>,
    pub permission: PermissionEngine,
    pub ctx: Context,
    pub agent_name: String,
    pub permission_sink: Arc<dyn PermissionSink>,
    pub cancel: CancellationToken,
    pub data_root: PathBuf,
    pub spill_threshold: usize,
    pub session: Option<crate::session::SessionDataReader>,
}

impl RuntimeContext {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tools: Vec<Arc<dyn Tool>>,
        permission: PermissionEngine,
        ctx: Context,
        agent_name: impl Into<String>,
        permission_sink: Arc<dyn PermissionSink>,
        cancel: CancellationToken,
        data_root: PathBuf,
        spill_threshold: usize,
        session: Option<crate::session::SessionDataReader>,
    ) -> Self {
        let defs = Self::derive_defs(&tools, &ctx);
        Self {
            defs,
            tools,
            permission,
            ctx,
            agent_name: agent_name.into(),
            permission_sink,
            cancel,
            data_root,
            spill_threshold,
            session,
        }
    }

    pub fn without_spill(
        tools: Vec<Arc<dyn Tool>>,
        permission: PermissionEngine,
        ctx: Context,
        agent_name: impl Into<String>,
        permission_sink: Arc<dyn PermissionSink>,
        cancel: CancellationToken,
    ) -> Self {
        Self::new(
            tools,
            permission,
            ctx,
            agent_name,
            permission_sink,
            cancel,
            PathBuf::from("."),
            0,
            None,
        )
    }

    pub fn tool_defs(&self) -> Vec<ToolDef> {
        self.defs.clone()
    }

    pub(crate) fn derive_defs(tools: &[Arc<dyn Tool>], ctx: &Context) -> Vec<ToolDef> {
        tools
            .iter()
            .filter_map(|t| {
                let spec = t.transport_spec(ctx)?;
                Some(ToolDef {
                    name: t.name().to_string(),
                    description: spec.description,
                    input_schema: spec.input_schema,
                })
            })
            .collect()
    }
}
