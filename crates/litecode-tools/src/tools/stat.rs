use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::Serialize;
use serde_json::{Value, json};

use crate::fs_util::{display_path, format_rfc3339_utc, resolve_path_sandboxed};
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::{ClampNote, ToolContext};

pub const MAX_STAT_PATHS: usize = 200;

#[derive(Serialize)]
struct StatEntry {
    path: String,
    exists: bool,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_symlink: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mtime: Option<String>,
}

#[derive(Serialize)]
struct StatOutput {
    entries: Vec<StatEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    clamped: Vec<ClampNote>,
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "stat".into(),
        title: "Stat Workspace Paths".into(),
        description: "Check existence and metadata (kind, size, mtime) for paths without reading contents.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "paths": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "string", "minLength": 1 },
                    "description": "Paths to inspect (clamped to 200)."
                }
            },
            "required": ["paths"],
            "additionalProperties": false
        }),
        output_schema: Some(json!({
            "type": "object",
            "properties": {
                "entries": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "exists": { "type": "boolean" },
                            "kind": {
                                "type": "string",
                                "enum": ["file", "dir", "symlink", "missing", "outside_sandbox"]
                            },
                            "bytes": { "type": "integer", "minimum": 0 },
                            "is_symlink": { "type": "boolean" },
                            "target_kind": { "type": "string", "enum": ["file", "dir", "broken"] },
                            "mtime": { "type": "string", "description": "RFC3339 UTC modification timestamp." }
                        },
                        "required": ["path", "exists", "kind"],
                        "additionalProperties": false
                    }
                },
                "clamped": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "parameter": { "type": "string" },
                            "requested": { "type": "integer" },
                            "applied": { "type": "integer" }
                        },
                        "required": ["parameter", "requested", "applied"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["entries"],
            "additionalProperties": false
        })),
        annotations: ToolAnnotations {
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
    }
}

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let Some(obj) = args.as_object() else {
        return ToolCallOutcome::err("arguments must be a JSON object");
    };
    for key in obj.keys() {
        if key != "paths" {
            return ToolCallOutcome::err(format!("unknown parameter '{key}'"));
        }
    }
    let Some(raw_arr) = obj.get("paths").and_then(Value::as_array) else {
        return ToolCallOutcome::err("parameter 'paths' must be a non-empty array of strings");
    };
    if raw_arr.is_empty() {
        return ToolCallOutcome::err("parameter 'paths' must be a non-empty array of strings");
    }

    let mut raw_paths = Vec::with_capacity(raw_arr.len().min(MAX_STAT_PATHS));
    let mut clamped = Vec::new();
    let requested = raw_arr.len();
    for item in raw_arr.iter().take(MAX_STAT_PATHS) {
        let Some(s) = item.as_str() else {
            return ToolCallOutcome::err("every item in 'paths' must be a string");
        };
        raw_paths.push(s.to_string());
    }
    if requested > MAX_STAT_PATHS {
        clamped.push(ClampNote {
            parameter: "paths".into(),
            requested: requested as i64,
            applied: MAX_STAT_PATHS as i64,
        });
    }

    let workspace_root = ctx.workspace_root.clone();
    let sandbox = ctx.config.sandbox;
    let res = tokio::task::spawn_blocking(move || {
        raw_paths
            .into_iter()
            .map(|raw| probe_one(&workspace_root, &raw, sandbox))
            .collect::<Vec<_>>()
    })
    .await;

    let entries = match res {
        Ok(e) => e,
        Err(e) => return ToolCallOutcome::err(format!("stat worker failed: {e}")),
    };

    let summary = entries
        .iter()
        .map(|e| match e.bytes {
            Some(b) => format!("{} ({}, {} bytes)", e.path, e.kind, b),
            None => format!("{} ({})", e.path, e.kind),
        })
        .collect::<Vec<_>>()
        .join("\n");

    let out = StatOutput { entries, clamped };
    ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
}

fn probe_one(
    workspace_root: &Path,
    raw: &str,
    sandbox: crate::config::SandboxMode,
) -> StatEntry {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return StatEntry {
            path: String::new(),
            exists: false,
            kind: "missing",
            bytes: None,
            is_symlink: None,
            target_kind: None,
            mtime: None,
        };
    }
    let resolved = match resolve_path_sandboxed(workspace_root, trimmed, sandbox) {
        Ok(p) => p,
        Err(_) => {
            return StatEntry {
                path: trimmed.replace('\\', "/"),
                exists: false,
                kind: "outside_sandbox",
                bytes: None,
                is_symlink: None,
                target_kind: None,
                mtime: None,
            };
        }
    };
    let shown = display_path(workspace_root, &resolved);
    let sym = match std::fs::symlink_metadata(&resolved) {
        Ok(m) => m,
        Err(_) => {
            return StatEntry {
                path: shown,
                exists: false,
                kind: "missing",
                bytes: None,
                is_symlink: None,
                target_kind: None,
                mtime: None,
            };
        }
    };

    if sym.file_type().is_symlink() {
        match std::fs::metadata(&resolved) {
            Ok(target) => {
                let (target_kind, bytes) = if target.is_dir() {
                    ("dir", None)
                } else {
                    ("file", Some(target.len()))
                };
                StatEntry {
                    path: shown,
                    exists: true,
                    kind: "symlink",
                    bytes,
                    is_symlink: Some(true),
                    target_kind: Some(target_kind),
                    mtime: mtime_rfc3339(&target),
                }
            }
            Err(_) => StatEntry {
                path: shown,
                exists: false,
                kind: "symlink",
                bytes: None,
                is_symlink: Some(true),
                target_kind: Some("broken"),
                mtime: None,
            },
        }
    } else if sym.is_dir() {
        StatEntry {
            path: shown,
            exists: true,
            kind: "dir",
            bytes: None,
            is_symlink: None,
            target_kind: None,
            mtime: mtime_rfc3339(&sym),
        }
    } else {
        StatEntry {
            path: shown,
            exists: true,
            kind: "file",
            bytes: Some(sym.len()),
            is_symlink: None,
            target_kind: None,
            mtime: mtime_rfc3339(&sym),
        }
    }
}

fn mtime_rfc3339(meta: &std::fs::Metadata) -> Option<String> {
    let secs = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    Some(format_rfc3339_utc(secs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SandboxMode;

    #[test]
    fn probe_one_distinguishes_file_dir_missing_and_sandbox() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "hello").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();

        let f = probe_one(dir.path(), "a.txt", SandboxMode::Workspace);
        assert!(f.exists && f.kind == "file" && f.bytes == Some(5));

        let d = probe_one(dir.path(), "sub", SandboxMode::Workspace);
        assert!(d.exists && d.kind == "dir" && d.bytes.is_none());

        let m = probe_one(dir.path(), "nope.txt", SandboxMode::Workspace);
        assert!(!m.exists && m.kind == "missing");

        let o = probe_one(dir.path(), "../outside.txt", SandboxMode::Workspace);
        assert!(!o.exists && o.kind == "outside_sandbox");
    }
}
