//! Product hard-deny floor evaluated before user-configurable policy.

use serde_json::Value;

use super::action::PermissionAction;
use super::evaluate::EvalResult;
use super::matchers::MatchContext;
use super::sensitive::is_sensitive_system_path;

/// Returns `Some(Deny)` when a hard floor rule blocks a sensitive system path write.
pub fn check_floor(tool_name: &str, args: &Value, _ctx: &MatchContext<'_>) -> Option<EvalResult> {
    let base = tool_name.rsplit('.').next().unwrap_or(tool_name);
    if matches!(base, "write" | "edit")
        && let Some(path) = code_file_arg(args)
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
            if let Some(path) = item
                .get("path")
                .and_then(Value::as_str)
                .or_else(|| item.get("file_path").and_then(Value::as_str))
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

fn code_file_arg(args: &Value) -> Option<&str> {
    args.get("path")
        .and_then(Value::as_str)
        .or_else(|| args.get("file_path").and_then(Value::as_str))
}
