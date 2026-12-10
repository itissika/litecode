//! User-facing permission denial messages.

use serde_json::Value;

pub fn permission_denied_message(tool_name: &str, rule_id: &str, input: &Value) -> String {
    let target = input
        .get("path")
        .or_else(|| input.get("workdir"))
        .and_then(Value::as_str)
        .unwrap_or(tool_name);
    match rule_id {
        "floor_sensitive_write" => format!(
            "blocked write to sensitive system path '{target}'. System locations are always protected."
        ),
        "plan_file_only" => format!(
            "blocked write to '{target}': plan mode may only write files under '.litecode/plan/'."
        ),
        "outside_workspace" => format!(
            "blocked: '{target}' is outside the workspace. Use a workspace-relative path or switch the capability preset to ALL."
        ),
        "annotation_destructive" => format!(
            "permission denied for '{tool_name}': destructive/mutating tool is blocked under the SAFE preset."
        ),
        _ => format!("permission denied for '{tool_name}'"),
    }
}

/// Message for a call the user explicitly rejected at an Ask prompt.
pub fn permission_denied_by_user_message(tool_name: &str, summary: &str) -> String {
    if summary.is_empty() {
        return format!(
            "the user denied this '{tool_name}' request. Do not retry the same call; ask the user for guidance or use an alternative approach."
        );
    }
    format!(
        "the user denied this '{tool_name}' request ('{summary}'). Do not retry the same call; ask the user for guidance or use an alternative approach."
    )
}
