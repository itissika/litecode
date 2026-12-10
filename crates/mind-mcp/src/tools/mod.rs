pub mod ask_user;
pub mod knowledge;
pub mod memory;
pub mod plan;
pub mod session_search;
pub mod todo;

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::mcp::protocol::{ERR_INVALID_PARAMS, JsonRpcError, ToolCallOutcome, ToolDefinition};
use crate::mcp::resources::ResourceNotifier;
use crate::mcp::server::ClientRequester;
use crate::state::MindStore;

pub struct ToolContext {
    pub workspace_root: PathBuf,
    pub state_session_id: String,
    pub active_session_id: Option<String>,
    pub sessions_db: PathBuf,
    pub embed_ipc: Option<String>,
    pub embed_token: Option<String>,
    pub store: Arc<MindStore>,
    pub notifier: ResourceNotifier,
    pub cancel: CancellationToken,
    pub client: ClientRequester,
}

pub struct ToolRegistry {
    defs: Vec<ToolDefinition>,
}

impl ToolRegistry {
    pub fn mind_default() -> Self {
        let mut defs = Vec::new();
        defs.extend(knowledge::definitions());
        defs.extend(plan::definitions());
        defs.extend(todo::definitions());
        defs.extend(memory::definitions());
        defs.extend(ask_user::definitions());
        defs.extend(session_search::definitions());
        Self { defs }
    }

    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.defs.clone()
    }

    pub async fn call(
        &self,
        name: &str,
        args: Value,
        ctx: ToolContext,
    ) -> Result<ToolCallOutcome, JsonRpcError> {
        let outcome = match name {
            "knowledge_list" => knowledge::run_list(args, ctx).await,
            "knowledge_check" => knowledge::run_check(args, ctx).await,
            "knowledge_refs" => knowledge::run_refs(args, ctx).await,
            "knowledge_create" => knowledge::run_create(args, ctx).await,
            "plan_create" => plan::run_create(args, ctx).await,
            "plan_finish" => plan::run_finish(args, ctx).await,
            "todo_write" => todo::run_write(args, ctx).await,
            "memory_list" => memory::run_list(args, ctx).await,
            "memory_upsert" => memory::run_upsert(args, ctx).await,
            "memory_delete" => memory::run_delete(args, ctx).await,
            "ask_user" => ask_user::run_ask_user(args, ctx).await,
            "session_search" => session_search::run_search(args, ctx).await,
            _ => {
                return Err(JsonRpcError::new(
                    ERR_INVALID_PARAMS,
                    format!("unknown tool: {name}"),
                ));
            }
        };
        Ok(outcome)
    }
}
