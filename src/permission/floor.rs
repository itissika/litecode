//! Product hard-deny floor evaluated before MCP annotation gating.

use serde_json::Value;

use super::action::{EvalResult, PermissionAction};
use super::sensitive::is_sensitive_system_path;

/// Returns `Some(Deny)` when a hard floor rule blocks a sensitive system path write.
pub fn check_floor(tool_name: &str, args: &Value) -> Option<EvalResult> {
    let base = tool_name.rsplit('.').next().unwrap_or(tool_name);
    if base == "write"
        && let Some(path) = args.get("path").and_then(Value::as_str)
        && is_sensitive_system_path(path)
    {
        return Some(EvalResult {
            rule_id: "floor_sensitive_write".into(),
            action: PermissionAction::Deny,
        });
    }

    if base == "apply_edits"
        && let Some(edits) = args.get("edits").and_then(Value::as_array)
    {
        for item in edits {
            if let Some(path) = item.get("path").and_then(Value::as_str)
                && is_sensitive_system_path(path)
            {
                return Some(EvalResult {
                    rule_id: "floor_sensitive_write".into(),
                    action: PermissionAction::Deny,
                });
            }
        }
    }

    None
}
