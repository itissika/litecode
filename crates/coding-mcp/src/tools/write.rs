use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use serde_json::{Value, json};

use crate::bridges::FileDiagnostic;
use crate::fs_util::{atomic_write_bytes, display_path, resolve_path};
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::ToolContext;

#[derive(Serialize)]
struct WriteOutput {
    path: String,
    bytes: usize,
    encoding: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<FileDiagnostic>,
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "write".into(),
        title: "Write File".into(),
        description: "Write UTF-8 text or base64-encoded binary content to a file, automatically creating parent directories.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Target file path (relative to workspace or absolute)."
                },
                "content": {
                    "type": "string",
                    "description": "File content (UTF-8 text, or standard base64 string when encoding='base64')."
                },
                "encoding": {
                    "type": "string",
                    "enum": ["utf8", "base64"],
                    "description": "Content encoding: 'utf8' (default) or 'base64'."
                }
            },
            "required": ["path", "content"],
            "additionalProperties": false
        }),
        output_schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "bytes": { "type": "integer", "minimum": 0 },
                "encoding": { "type": "string", "enum": ["utf8", "base64"] },
                "diagnostics": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "code": { "type": "string" },
                            "severity": { "type": "string" },
                            "message": { "type": "string" },
                            "text": { "type": "string" }
                        },
                        "required": ["code", "severity", "message", "text"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["path", "bytes", "encoding"],
            "additionalProperties": false
        }),
        annotations: ToolAnnotations {
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: true,
            open_world_hint: false,
        },
    }
}

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let raw_path = match args.get("path").and_then(Value::as_str) {
        Some(p) if !p.trim().is_empty() => p.to_string(),
        _ => return ToolCallOutcome::err("parameter 'path' must be a non-empty string"),
    };
    let content = match args.get("content").and_then(Value::as_str) {
        Some(s) => s.to_string(),
        None => return ToolCallOutcome::err("parameter 'content' must be a string"),
    };
    let encoding: &'static str = match args.get("encoding") {
        None | Some(Value::Null) => "utf8",
        Some(Value::String(s)) if s == "utf8" => "utf8",
        Some(Value::String(s)) if s == "base64" => "base64",
        _ => return ToolCallOutcome::err("parameter 'encoding' must be 'utf8' or 'base64'"),
    };

    let bytes = if encoding == "base64" {
        match STANDARD.decode(content.trim()) {
            Ok(b) => b,
            Err(e) => return ToolCallOutcome::err(format!("invalid base64 content: {e}")),
        }
    } else {
        content.as_bytes().to_vec()
    };

    if ctx.cancel.is_cancelled() {
        return ToolCallOutcome::err("write cancelled before write; file was not modified");
    }

    let resolved = match resolve_path(&ctx.workspace_root, &raw_path) {
        Ok(p) => p,
        Err(e) => return ToolCallOutcome::err(e),
    };
    if let Err(e) = ctx.check_writable(&resolved) {
        return ToolCallOutcome::err(e);
    }
    let shown_path = display_path(&ctx.workspace_root, &resolved);
    let byte_len = bytes.len();

    let target = resolved.clone();
    let write_res = tokio::task::spawn_blocking(move || {
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        atomic_write_bytes(&target, &bytes)
    })
    .await;

    match write_res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return ToolCallOutcome::err(format!("write {shown_path}: {e}")),
        Err(e) => return ToolCallOutcome::err(format!("write worker failed: {e}")),
    }

    let diagnostics = if encoding == "utf8" {
        ctx.bridges
            .lsp
            .on_file_written(&resolved, Some(&content), &ctx.cancel)
            .await
    } else {
        Vec::new()
    };
    ctx.bridges
        .retrieval
        .notify_files_changed(std::slice::from_ref(&resolved), false)
        .await;

    let summary = if diagnostics.is_empty() {
        format!("Wrote {byte_len} bytes to {shown_path}.")
    } else {
        format!(
            "Wrote {byte_len} bytes to {shown_path} ({} LSP error diagnostic(s)).",
            diagnostics.len()
        )
    };
    let out = WriteOutput {
        path: shown_path,
        bytes: byte_len,
        encoding,
        diagnostics,
    };
    ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
}
