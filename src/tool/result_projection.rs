//! Pass-through result projection for `run_code`.
//!
//! MCP tools return schema-validated `structuredContent`; the kernel does not
//! rewrite or strip tool-specific JSON keys.

use crate::types::ToolCallResult;

pub fn project_code_result(_tool_name: &str, result: ToolCallResult) -> ToolCallResult {
    result
}
