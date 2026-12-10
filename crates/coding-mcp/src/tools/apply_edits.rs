use std::collections::HashMap;
use std::path::PathBuf;

use serde::Serialize;
use serde_json::{Value, json};

use crate::bridges::FileDiagnostic;
use crate::fs_util::{
    atomic_write_str, decode_error_message, decode_utf8_bytes, display_path, reattach_utf8_bom,
    resolve_path,
};
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::ToolContext;
use crate::tools::edit_matcher::{
    self, CANCELLED_MESSAGE, EMPTY_FILE_MESSAGE, EditSpec, PlanFail, nearest_line_preview,
    public_reason,
};

#[derive(Serialize)]
struct EditItemResult {
    index: usize,
    ok: bool,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<FileDiagnostic>,
}

#[derive(Serialize)]
struct ApplyEditsOutput {
    ok: bool,
    applied: usize,
    total: usize,
    results: Vec<EditItemResult>,
}

struct WrittenFile {
    path: PathBuf,
    content: String,
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "apply_edits".into(),
        title: "Apply Batch Edits".into(),
        description: "Apply an ordered batch of exact text replacements across one or more files. Executes serially: per-item failures skip and continue without aborting the batch, returning one result per input item with clear mismatch diagnostics.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "edits": {
                    "type": "array",
                    "minItems": 1,
                    "description": "Ordered list of exact replacements to apply serially.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": {
                                "type": "string",
                                "minLength": 1,
                                "description": "Path to file to edit (relative to workspace or absolute)."
                            },
                            "old_string": {
                                "type": "string",
                                "description": "Exact text to replace (must match uniquely; CRLF/LF agnostic)."
                            },
                            "new_string": {
                                "type": "string",
                                "description": "Replacement text."
                            }
                        },
                        "required": ["path", "old_string", "new_string"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["edits"],
            "additionalProperties": false
        }),
        output_schema: json!({
            "type": "object",
            "properties": {
                "ok": { "type": "boolean" },
                "applied": { "type": "integer", "minimum": 0 },
                "total": { "type": "integer", "minimum": 1 },
                "results": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "index": { "type": "integer", "minimum": 1 },
                            "ok": { "type": "boolean" },
                            "path": { "type": "string" },
                            "reason": {
                                "type": "string",
                                "enum": ["not_found", "no_match", "ambiguous", "invalid_args", "empty", "permission", "io"]
                            },
                            "detail": { "type": "string" },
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
                        "required": ["index", "ok", "path"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["ok", "applied", "total", "results"],
            "additionalProperties": false
        }),
        annotations: ToolAnnotations {
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: false,
            open_world_hint: false,
        },
    }
}

fn parse_items(args: &Value) -> Result<Vec<(String, EditSpec)>, String> {
    let Some(obj) = args.as_object() else {
        return Err("arguments must be a JSON object".into());
    };
    for key in obj.keys() {
        if key != "edits" {
            return Err(format!("unknown parameter '{key}'"));
        }
    }
    let Some(edits) = args.get("edits") else {
        return Err("missing required parameter 'edits'".into());
    };
    let Some(items) = edits.as_array() else {
        return Err("parameter 'edits' must be an array".into());
    };
    if items.is_empty() {
        return Err("parameter 'edits' must contain at least 1 item".into());
    }
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let prefix = format!("edits[{i}]");
        let Some(map) = item.as_object() else {
            return Err(format!("{prefix} must be an object"));
        };
        for key in map.keys() {
            if !matches!(key.as_str(), "path" | "old_string" | "new_string") {
                return Err(format!("unknown parameter '{prefix}.{key}'"));
            }
        }
        let path = match map.get("path").and_then(Value::as_str) {
            Some(p) if !p.trim().is_empty() => p.to_string(),
            Some(_) => return Err(format!("{prefix}.path must be a non-empty string")),
            None => return Err(format!("missing required parameter '{prefix}.path'")),
        };
        let old_string = match map.get("old_string").and_then(Value::as_str) {
            Some(s) => s.to_string(),
            None => return Err(format!("missing or non-string parameter '{prefix}.old_string'")),
        };
        let new_string = match map.get("new_string").and_then(Value::as_str) {
            Some(s) => s.to_string(),
            None => return Err(format!("missing or non-string parameter '{prefix}.new_string'")),
        };
        out.push((
            path,
            EditSpec {
                old_string,
                new_string,
            },
        ));
    }
    Ok(out)
}

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let items = match parse_items(&args) {
        Ok(items) => items,
        Err(e) => return ToolCallOutcome::err(e),
    };
    if ctx.cancel.is_cancelled() {
        return ToolCallOutcome::err(CANCELLED_MESSAGE);
    }

    let mut results = Vec::with_capacity(items.len());
    let mut unique_written: Vec<(usize, WrittenFile)> = Vec::new();
    let mut slot_by_path: HashMap<PathBuf, usize> = HashMap::new();

    for (idx, (raw_path, spec)) in items.iter().enumerate() {
        if ctx.cancel.is_cancelled() {
            return ToolCallOutcome::err(CANCELLED_MESSAGE);
        }
        let item_index = idx + 1;
        let (item_res, written) = apply_one_item(&ctx, item_index, raw_path, spec).await;
        let Some(item_res) = item_res else {
            return ToolCallOutcome::err(CANCELLED_MESSAGE);
        };
        let result_pos = results.len();
        results.push(item_res);
        if let Some(wf) = written {
            if let Some(&slot) = slot_by_path.get(&wf.path) {
                unique_written[slot] = (result_pos, wf);
            } else {
                let slot = unique_written.len();
                slot_by_path.insert(wf.path.clone(), slot);
                unique_written.push((result_pos, wf));
            }
        }
    }

    // Notify LSP & Retrieval bridges once per unique modified file after the batch.
    if !unique_written.is_empty() {
        let mut changed_paths = Vec::with_capacity(unique_written.len());
        for (result_pos, wf) in &unique_written {
            changed_paths.push(wf.path.clone());
            let diags = ctx
                .bridges
                .lsp
                .on_file_written(&wf.path, Some(&wf.content), &ctx.cancel)
                .await;
            if !diags.is_empty() {
                results[*result_pos].diagnostics = diags;
            }
        }
        ctx.bridges
            .retrieval
            .notify_files_changed(&changed_paths, false)
            .await;
    }

    let total = results.len();
    let applied = results.iter().filter(|r| r.ok).count();
    let all_ok = applied == total;
    let out = ApplyEditsOutput {
        ok: all_ok,
        applied,
        total,
        results,
    };
    let structured = serde_json::to_value(&out).unwrap();

    if all_ok {
        ToolCallOutcome::ok(format!("Applied {applied}/{total} edits."), structured)
    } else {
        let failed_summary = out
            .results
            .iter()
            .filter(|r| !r.ok)
            .map(|r| {
                format!(
                    "#{} ({}) [{}]: {}",
                    r.index,
                    r.path,
                    r.reason.unwrap_or("io"),
                    r.detail.as_deref().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        let msg = if applied > 0 {
            format!(
                "applied {applied}/{total} edits (valid edits saved on disk); failed: {failed_summary}"
            )
        } else {
            format!("applied 0/{total} edits; failed: {failed_summary}")
        };
        // Per-item failures stay inside structuredContent ({ ok: false, applied, total, results })
        // so MCP 2025-06-18 / codemode callers receive the full batch table instead of throwing.
        ToolCallOutcome::ok(msg, structured)
    }
}

async fn apply_one_item(
    ctx: &ToolContext,
    index: usize,
    raw_path: &str,
    spec: &EditSpec,
) -> (Option<EditItemResult>, Option<WrittenFile>) {
    let resolved = match resolve_path(&ctx.workspace_root, raw_path) {
        Ok(p) => p,
        Err(e) => {
            return (
                Some(fail_item(index, raw_path, "invalid_args", e)),
                None,
            );
        }
    };
    let shown_path = display_path(&ctx.workspace_root, &resolved);
    if let Err(e) = ctx.check_writable(&resolved) {
        return (Some(fail_item(index, &shown_path, "permission", e)), None);
    }
    let cancel = ctx.cancel.clone();
    let spec_clone = spec.clone();
    let path_for_io = resolved.clone();

    let work = tokio::task::spawn_blocking(move || {
        if cancel.is_cancelled() {
            return Err(ItemAbort::Cancelled);
        }
        let raw_bytes = match std::fs::read(&path_for_io) {
            Ok(b) => b,
            Err(e) => {
                let code = match e.kind() {
                    std::io::ErrorKind::NotFound => "not_found",
                    std::io::ErrorKind::PermissionDenied => "permission",
                    _ => "io",
                };
                return Ok(ItemOutcome::Fail(code, format!("read {}: {e}", path_for_io.display())));
            }
        };
        let decoded = match decode_utf8_bytes(&raw_bytes) {
            Ok(d) => d,
            Err(e) => {
                return Ok(ItemOutcome::Fail(
                    "io",
                    decode_error_message(e, &path_for_io.display().to_string()),
                ));
            }
        };
        let edited = match edit_matcher::plan_one(&decoded.text, &spec_clone, &cancel) {
            Ok(edited) => edited,
            Err(PlanFail::Cancelled) => return Err(ItemAbort::Cancelled),
            Err(PlanFail::EmptyFile) => {
                return Ok(ItemOutcome::Fail("empty", EMPTY_FILE_MESSAGE.into()));
            }
            Err(PlanFail::Reject(reason)) => {
                let code = public_reason(reason.code());
                let mut detail = reason.message();
                if reason.code() == "no_match"
                    && let Some((line, preview)) =
                        nearest_line_preview(&decoded.text, &spec_clone.old_string)
                {
                    detail.push_str(&format!("; closest match is at line {line}: {preview}"));
                }
                return Ok(ItemOutcome::Fail(code, detail));
            }
        };
        if cancel.is_cancelled() {
            return Err(ItemAbort::Cancelled);
        }
        let to_write = reattach_utf8_bom(decoded.has_bom, &edited);
        if let Err(e) = atomic_write_str(&path_for_io, &to_write) {
            let code = if e.kind() == std::io::ErrorKind::PermissionDenied {
                "permission"
            } else {
                "io"
            };
            return Ok(ItemOutcome::Fail(code, format!("write {}: {e}", path_for_io.display())));
        }
        Ok(ItemOutcome::Applied(edited))
    })
    .await;

    match work {
        Ok(Ok(ItemOutcome::Applied(content))) => (
            Some(EditItemResult {
                index,
                ok: true,
                path: shown_path,
                reason: None,
                detail: None,
                diagnostics: Vec::new(),
            }),
            Some(WrittenFile {
                path: resolved,
                content,
            }),
        ),
        Ok(Ok(ItemOutcome::Fail(code, detail))) => {
            (Some(fail_item(index, &shown_path, code, detail)), None)
        }
        Ok(Err(ItemAbort::Cancelled)) => (None, None),
        Err(e) => (
            Some(fail_item(index, &shown_path, "io", format!("edit worker failed: {e}"))),
            None,
        ),
    }
}

enum ItemAbort {
    Cancelled,
}

enum ItemOutcome {
    Applied(String),
    Fail(&'static str, String),
}

fn fail_item(index: usize, path: &str, code: &str, detail: String) -> EditItemResult {
    EditItemResult {
        index,
        ok: false,
        path: path.to_string(),
        reason: Some(public_reason(code)),
        detail: Some(detail),
        diagnostics: Vec::new(),
    }
}
