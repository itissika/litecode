use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::context_pipeline::Context;
use crate::types::ToolCallResult;

/// Cross-cutting execution facts prepared once by the executor.
#[derive(Clone)]
pub struct ToolExecutionContext {
    pub path_mode: crate::workspace::ToolPathMode,
    pub workspace_root: std::path::PathBuf,
    pub call_id: String,
    pub cancel: tokio_util::sync::CancellationToken,
    pub output_limit: usize,
    pub session_id: String,
    pub session: Option<crate::session::SessionDataReader>,
}

/// Provider-facing description and input schema for the outer `run_code` transport.
#[derive(Debug, Clone, PartialEq)]
pub struct TransportToolSpec {
    pub description: String,
    pub input_schema: Value,
}

/// Schema-driven contract supplied by every `run_code` tool (MCP and kernel loop primitives).
#[derive(Debug, Clone, PartialEq)]
pub struct DynamicCodeSpec {
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
}

impl ToolExecutionContext {
    pub fn session_reader(&self) -> crate::types::Result<&crate::session::SessionDataReader> {
        self.session.as_ref().ok_or_else(|| {
            crate::types::LitecodeError::ToolExecution("session reader not injected".into())
        })
    }
}

pub trait Tool: Send + Sync {
    fn name(&self) -> &str;

    /// Owning capability id (e.g. `mcp_core`, `mcp_mind`, `mcp_github`) for permission lookup.
    fn owner_capability_id(&self) -> Option<&str> {
        None
    }

    /// Code-surface names bound by the outer `run_code` transport.
    fn code_bindings(&self) -> Option<Arc<[String]>> {
        None
    }

    /// The outer `run_code` transport itself. Only this returns `true`.
    fn is_code_transport(&self) -> bool {
        false
    }

    /// Provider-facing transport spec (implemented only by `run_code`).
    fn transport_spec(&self, _ctx: &Context) -> Option<TransportToolSpec> {
        None
    }

    /// Schema-driven code tool contract (MCP and kernel loop primitives).
    fn dynamic_code_spec(&self) -> Option<DynamicCodeSpec> {
        None
    }

    /// Standard MCP tool annotations (`readOnlyHint`, `destructiveHint`, etc.).
    fn mcp_annotations(&self) -> Option<&crate::mcp::McpToolAnnotations> {
        None
    }

    /// Optional runtime JSDoc note appended to a tool fragment (e.g. `subagent.launch`).
    fn dynamic_sdk_note(&self) -> Option<String> {
        None
    }

    /// Sync helper for unit tests. Production calls enter through [`execute`].
    fn call(&self, input: Value) -> ToolCallResult {
        self.call_inner(input).finalize_signals()
    }

    fn call_inner(&self, _input: Value) -> ToolCallResult {
        ToolCallResult::ok("")
    }

    fn call_async(
        &self,
        input: Value,
    ) -> Pin<Box<dyn Future<Output = ToolCallResult> + Send + '_>> {
        let result = self.call(input);
        Box::pin(std::future::ready(result))
    }

    /// Single production execution boundary.
    fn execute(
        &self,
        input: Value,
        _execution: ToolExecutionContext,
    ) -> Pin<Box<dyn Future<Output = ToolCallResult> + Send + '_>> {
        self.call_async(input)
    }

    /// Safety-net budget for one call. `None` means no tool-level deadline.
    fn timeout(&self) -> Option<Duration> {
        None
    }

    /// Whether concurrent invocations of this tool may run in parallel.
    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }

    fn max_result_size(&self) -> usize {
        8000
    }

    fn validate_input(&self, _input: &Value) -> std::result::Result<(), String> {
        Ok(())
    }
}
