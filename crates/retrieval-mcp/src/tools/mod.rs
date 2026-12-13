pub mod code_search;
pub mod session_search;

use std::path::PathBuf;
use std::sync::Arc;

use litecode_retrieval::RetrievalClient;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::mcp::protocol::{ToolCallOutcome, ToolDefinition};

#[derive(Clone)]
pub struct ToolContext {
    pub workspace_root: PathBuf,
    pub sessions_db: PathBuf,
    pub active_session_id: Option<String>,
    pub embed_ipc: Option<String>,
    pub embed_token: Option<String>,
    pub retrieval: Arc<RetrievalClient>,
    pub cancel: CancellationToken,
}

pub fn all_definitions(retrieval_enabled: bool) -> Vec<ToolDefinition> {
    let mut defs = Vec::new();
    if retrieval_enabled {
        defs.push(code_search::definition());
    }
    defs.extend(session_search::definitions());
    defs
}

pub async fn dispatch(name: &str, args: Value, ctx: ToolContext) -> Result<ToolCallOutcome, String> {
    match name {
        "code_search" if ctx.retrieval.is_enabled() => Ok(code_search::execute(args, ctx).await),
        "session_search" => Ok(session_search::run_search(args, ctx).await),
        other => Err(format!("unknown tool: {other}")),
    }
}
