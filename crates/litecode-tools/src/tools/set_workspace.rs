use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::fs_util::normalize_lexical;
use crate::mcp::protocol::{ToolAnnotations, ToolDefinition};

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "set_workspace".into(),
        title: "Activate Workspace".into(),
        description: "Activate a workspace directory when the host did not supply workspace roots."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Path to the workspace directory."
                }
            },
            "required": ["path"],
            "additionalProperties": false
        }),
        output_schema: Some(json!({
            "type": "object",
            "properties": {
                "workspace": { "type": "string" },
                "active": { "type": "boolean" }
            },
            "required": ["workspace", "active"],
            "additionalProperties": false
        })),
        annotations: ToolAnnotations {
            read_only_hint: false,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
    }
}

pub fn resolve_workspace_arg(current: &Path, args: &Value) -> Result<PathBuf, String> {
    let Some(obj) = args.as_object() else {
        return Err("arguments must be a JSON object".into());
    };
    for key in obj.keys() {
        if key != "path" {
            return Err(format!("unknown parameter '{key}'"));
        }
    }
    let Some(raw) = obj
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err("parameter 'path' must be a non-empty string".into());
    };
    let candidate = PathBuf::from(raw);
    let abs = if candidate.is_absolute() {
        normalize_lexical(&candidate)
    } else {
        normalize_lexical(&current.join(candidate))
    };
    let meta = std::fs::metadata(&abs)
        .map_err(|e| format!("workspace path '{}' is not accessible: {e}", abs.display()))?;
    if !meta.is_dir() {
        return Err(format!("workspace path '{}' is not a directory", abs.display()));
    }
    Ok(abs)
}
