use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use serde_json::{Value, json};

use crate::fs_util::{
    decode_error_message, decode_utf8_bytes, display_path, read_file_cancellable,
    resolve_path_sandboxed, sniff_image,
};
use crate::mcp::protocol::{ContentBlock, ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::{ClampNote, ToolContext, clamp_i64};

pub const DEFAULT_LINE_LIMIT: usize = 2_000;
pub const MAX_LINE_LIMIT: usize = 5_000;
pub const DEFAULT_READ_SOFT_BYTES: usize = 65_536;
pub const MAX_LINE_CHARS: usize = 1_500;
pub const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Serialize)]
struct ReadLine {
    line: usize,
    text: String,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Serialize)]
struct ReadTextOutput {
    path: String,
    kind: &'static str,
    start_line: usize,
    total_lines: usize,
    has_more: bool,
    #[serde(skip_serializing_if = "is_zero")]
    truncated_lines: usize,
    lines: Vec<ReadLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    clamped: Vec<ClampNote>,
}

#[derive(Serialize)]
struct ReadBinaryOutput {
    path: String,
    kind: &'static str,
    encoding: &'static str,
    bytes: usize,
    data: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
}

#[derive(Serialize)]
struct ReadImageOutput {
    path: String,
    kind: &'static str,
    mime_type: String,
    bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
}

#[derive(Serialize)]
struct ReadUnavailableOutput {
    path: String,
    kind: &'static str,
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    notice: String,
}

fn unavailable_outcome(
    path: String,
    reason: &'static str,
    bytes: Option<u64>,
    notice: String,
) -> ToolCallOutcome {
    let out = ReadUnavailableOutput {
        path,
        kind: "unavailable",
        reason,
        bytes,
        notice: notice.clone(),
    };
    ToolCallOutcome::ok(notice, serde_json::to_value(out).unwrap())
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "read".into(),
        title: "Read File".into(),
        description: "Read a UTF-8 text file with 1-based line paging, an image, or raw binary with encoding='base64'.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Path to the file (relative to workspace or absolute)."
                },
                "start_line": {
                    "type": "integer",
                    "description": "1-based starting line number (default: 1)."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum lines to return (default: 2000, max: 5000; ~64 KiB cap)."
                },
                "encoding": {
                    "type": "string",
                    "enum": ["utf8", "base64"],
                    "description": "Read mode: 'utf8' (default; auto-detects images) or 'base64' for raw binary."
                }
            },
            "required": ["path"],
            "additionalProperties": false
        }),
        output_schema: Some(json!({
            "oneOf": [
                {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "kind": { "const": "text" },
                        "start_line": { "type": "integer", "minimum": 1, "description": "1-based starting line number." },
                        "total_lines": { "type": "integer", "minimum": 0, "description": "Total lines in file (or lines scanned for >20MB files)." },
                        "has_more": { "type": "boolean", "description": "True if more lines follow." },
                        "truncated_lines": { "type": "integer", "minimum": 1, "description": "Count of lines truncated to 1500 chars (present only when > 0)." },
                        "lines": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "line": { "type": "integer", "minimum": 1 },
                                    "text": { "type": "string" }
                                },
                                "required": ["line", "text"],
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
                    "required": ["path", "kind", "start_line", "total_lines", "has_more", "lines"],
                    "additionalProperties": false
                },
                {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "kind": { "const": "binary" },
                        "encoding": { "type": "string", "enum": ["base64", "none"] },
                        "bytes": { "type": "integer", "minimum": 0 },
                        "data": { "type": "string", "description": "Base64-encoded file bytes (empty when encoding is 'none')." },
                        "notice": { "type": "string", "description": "Present when a non-UTF-8 file was skipped under default utf8 mode." }
                    },
                    "required": ["path", "kind", "encoding", "bytes", "data"],
                    "additionalProperties": false
                },
                {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "kind": { "const": "image" },
                        "mime_type": { "type": "string" },
                        "bytes": { "type": "integer", "minimum": 0 },
                        "width": { "type": "integer", "minimum": 1 },
                        "height": { "type": "integer", "minimum": 1 },
                        "media": { "type": "array", "items": {} }
                    },
                    "required": ["path", "kind", "mime_type", "bytes"],
                    "additionalProperties": false
                },
                {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "kind": { "const": "unavailable" },
                        "reason": { "type": "string", "enum": ["not_found", "is_directory", "too_large", "outside_sandbox", "permission_denied", "io_error"] },
                        "bytes": { "type": "integer", "minimum": 0 },
                        "notice": { "type": "string" }
                    },
                    "required": ["path", "kind", "reason", "notice"],
                    "additionalProperties": false
                }
            ]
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
    let raw_path = match args.get("path").and_then(Value::as_str) {
        Some(p) if !p.trim().is_empty() => p.to_string(),
        _ => return ToolCallOutcome::err("parameter 'path' must be a non-empty string"),
    };
    let encoding = match args.get("encoding") {
        None | Some(Value::Null) => "utf8",
        Some(Value::String(s)) if s == "utf8" || s == "base64" => s.as_str(),
        _ => return ToolCallOutcome::err("parameter 'encoding' must be 'utf8' or 'base64'"),
    }
    .to_string();

    let mut clamped = Vec::new();
    let start_line = match clamp_i64(&args, "start_line", 1, i64::MAX, &mut clamped) {
        Ok(Some(v)) => v as usize,
        Ok(None) => 1,
        Err(e) => return ToolCallOutcome::err(e),
    };
    let limit = match clamp_i64(&args, "limit", 1, MAX_LINE_LIMIT as i64, &mut clamped) {
        Ok(Some(v)) => v as usize,
        Ok(None) => DEFAULT_LINE_LIMIT,
        Err(e) => return ToolCallOutcome::err(e),
    };

    let resolved = match resolve_path_sandboxed(&ctx.workspace_root, &raw_path, ctx.config.sandbox) {
        Ok(p) => p,
        Err(e) => {
            return unavailable_outcome(
                raw_path.replace('\\', "/"),
                "outside_sandbox",
                None,
                e,
            );
        }
    };
    let shown_path = display_path(&ctx.workspace_root, &resolved);
    let cancel = ctx.cancel.clone();

    let explicit_range = args.get("limit").is_some_and(|v| !v.is_null())
        || args.get("start_line").is_some_and(|v| !v.is_null());
    let stream_large_text = encoding == "utf8" && explicit_range;

    enum ReadProbe {
        Payload(ReadPayload),
        Unavailable {
            reason: &'static str,
            bytes: Option<u64>,
            notice: String,
        },
    }

    let shown_for_worker = shown_path.clone();
    let io_res = tokio::task::spawn_blocking(move || -> std::io::Result<Option<ReadProbe>> {
        let meta = match std::fs::metadata(&resolved) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Some(ReadProbe::Unavailable {
                    reason: "not_found",
                    bytes: None,
                    notice: format!("file not found: {shown_for_worker}"),
                }));
            }
            Err(e) => return Err(e),
        };
        if meta.is_dir() {
            return Ok(Some(ReadProbe::Unavailable {
                reason: "is_directory",
                bytes: None,
                notice: format!("path is a directory, not a file: {shown_for_worker}"),
            }));
        }
        if meta.len() > MAX_FILE_BYTES {
            if !stream_large_text {
                return Ok(Some(ReadProbe::Unavailable {
                    reason: "too_large",
                    bytes: Some(meta.len()),
                    notice: format!(
                        "file exceeds maximum supported size ({} > {} bytes); pass explicit start_line/limit to read a bounded line slice",
                        meta.len(),
                        MAX_FILE_BYTES
                    ),
                }));
            }
            return Ok(read_large_text_slice(&resolved, start_line, limit, &cancel)?
                .map(ReadProbe::Payload));
        }
        Ok(read_file_cancellable(&resolved, &cancel)?
            .map(ReadPayload::FullBytes)
            .map(ReadProbe::Payload))
    })
    .await;

    let bytes = match io_res {
        Ok(Ok(Some(ReadProbe::Unavailable {
            reason,
            bytes,
            notice,
        }))) => return unavailable_outcome(shown_path, reason, bytes, notice),
        Ok(Ok(Some(ReadProbe::Payload(ReadPayload::FullBytes(bytes))))) => bytes,
        Ok(Ok(Some(ReadProbe::Payload(ReadPayload::StreamedLines {
            lines,
            total_lines,
            has_more,
            truncated_lines,
        })))) => {
            let mut summary = String::new();
            for item in &lines {
                summary.push_str(&format!("{}: {}\n", item.line, item.text));
            }
            if lines.is_empty() {
                summary.push_str(&format!("(empty range; scanned_lines={total_lines})"));
            } else if has_more {
                summary.push_str(&format!("... (more lines in file; scanned_lines={total_lines})"));
            }
            let out = ReadTextOutput {
                path: shown_path,
                kind: "text",
                start_line,
                total_lines,
                has_more,
                truncated_lines,
                lines,
                clamped,
            };
            return ToolCallOutcome::ok(
                summary.trim_end_matches('\n'),
                serde_json::to_value(out).unwrap(),
            );
        }
        Ok(Ok(None)) => return ToolCallOutcome::err("read cancelled"),
        Ok(Err(e)) => {
            let reason = match e.kind() {
                std::io::ErrorKind::NotFound => "not_found",
                std::io::ErrorKind::PermissionDenied => "permission_denied",
                _ => "io_error",
            };
            return unavailable_outcome(
                shown_path.clone(),
                reason,
                None,
                format!("read {shown_path}: {e}"),
            );
        }
        Err(e) => return ToolCallOutcome::err(format!("read worker failed: {e}")),
    };

    if encoding == "base64" {
        let encoded = STANDARD.encode(&bytes);
        let out = ReadBinaryOutput {
            path: shown_path.clone(),
            kind: "binary",
            encoding: "base64",
            bytes: bytes.len(),
            data: encoded,
            notice: None,
        };
        let summary = format!("Read binary file {shown_path} ({} bytes, base64).", bytes.len());
        return ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap());
    }

    if let Some(img) = sniff_image(&bytes) {
        let capped = match litecode_codemode::cap_image_payload(
            &bytes,
            img.mime_type,
            Some(shown_path.clone()),
        ) {
            Ok(p) => p,
            Err(e) => {
                return unavailable_outcome(
                    shown_path.clone(),
                    "io_error",
                    Some(bytes.len() as u64),
                    format!("read image {shown_path}: {e}"),
                );
            }
        };
        let out_bytes = (capped.data_base64.len() * 3) / 4;
        let out = ReadImageOutput {
            path: shown_path.clone(),
            kind: "image",
            mime_type: capped.mime_type.clone(),
            bytes: out_bytes,
            width: capped.width.or(img.width),
            height: capped.height.or(img.height),
        };
        let dims = match (out.width, out.height) {
            (Some(w), Some(h)) => format!(", {w}x{h}"),
            _ => String::new(),
        };
        let summary = format!(
            "Read image {shown_path} ({}, {} bytes{dims}).",
            capped.mime_type, out_bytes
        );
        return ToolCallOutcome::ok_blocks(
            vec![
                ContentBlock::Image {
                    data: capped.data_base64,
                    mime_type: capped.mime_type,
                },
                ContentBlock::Text { text: summary },
            ],
            serde_json::to_value(out).unwrap(),
        );
    }

    let decoded = match decode_utf8_bytes(&bytes) {
        Ok(d) => d,
        Err(err) => {
            let notice = decode_error_message(err, &shown_path);
            let out = ReadBinaryOutput {
                path: shown_path.clone(),
                kind: "binary",
                encoding: "none",
                bytes: bytes.len(),
                data: String::new(),
                notice: Some(notice.clone()),
            };
            let summary = format!("{notice} ({} bytes).", bytes.len());
            return ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap());
        }
    };

    let all_lines: Vec<&str> = decoded.text.lines().collect();
    let total_lines = all_lines.len();
    let mut lines = Vec::new();
    let mut truncated_lines = 0usize;
    let mut text_bytes = 0usize;
    let covered_end = if start_line > total_lines {
        total_lines
    } else {
        let start = start_line - 1;
        let end = (start + limit).min(total_lines);
        let mut reached = start;
        for (idx, raw) in all_lines[start..end].iter().enumerate() {
            let (text, was_truncated) = cap_line(raw);
            let line_cost = text.len() + 12;
            if !lines.is_empty() && text_bytes + line_cost > DEFAULT_READ_SOFT_BYTES {
                break;
            }
            if was_truncated {
                truncated_lines += 1;
            }
            text_bytes += line_cost;
            lines.push(ReadLine {
                line: start + idx + 1,
                text,
            });
            reached = start + idx + 1;
        }
        reached
    };
    let has_more = covered_end < total_lines;

    let mut summary = String::new();
    for item in &lines {
        summary.push_str(&format!("{}: {}\n", item.line, item.text));
    }
    if lines.is_empty() {
        summary.push_str(&format!("(empty range; total_lines={total_lines})"));
    } else if has_more {
        summary.push_str(&format!(
            "... ({} more lines; total_lines={total_lines})",
            total_lines - covered_end
        ));
    }

    let out = ReadTextOutput {
        path: shown_path,
        kind: "text",
        start_line,
        total_lines,
        has_more,
        truncated_lines,
        lines,
        clamped,
    };
    ToolCallOutcome::ok(summary.trim_end_matches('\n'), serde_json::to_value(out).unwrap())
}

fn cap_line(line: &str) -> (String, bool) {
    let mut chars = line.chars();
    let kept: String = chars.by_ref().take(MAX_LINE_CHARS).collect();
    let omitted = chars.count();
    if omitted > 0 {
        (format!("{kept}... [+{omitted} chars]"), true)
    } else {
        (kept, false)
    }
}


enum ReadPayload {
    FullBytes(Vec<u8>),
    StreamedLines {
        lines: Vec<ReadLine>,
        total_lines: usize,
        has_more: bool,
        truncated_lines: usize,
    },
}

fn read_large_text_slice(
    path: &std::path::Path,
    offset: usize,
    limit: usize,
    cancel: &tokio_util::sync::CancellationToken,
) -> std::io::Result<Option<ReadPayload>> {
    use std::io::BufRead;
    let file = std::fs::File::open(path)?;
    let mut reader = std::io::BufReader::new(file);
    let mut raw_buf = Vec::new();
    let mut lines = Vec::new();
    let mut truncated_lines = 0usize;
    let mut text_bytes = 0usize;
    let mut line_no = 0usize;
    let mut bytes_read: u64 = 0;
    let mut has_more = false;
    let target_end = offset.saturating_add(limit).saturating_sub(1);

    loop {
        if cancel.is_cancelled() {
            return Ok(None);
        }
        raw_buf.clear();
        let n = reader.read_until(b'\n', &mut raw_buf)?;
        if n == 0 {
            break;
        }
        bytes_read = bytes_read.saturating_add(n as u64);
        line_no += 1;
        if line_no > target_end {
            has_more = true;
            break;
        }
        if line_no >= offset {
            if raw_buf.ends_with(b"\n") {
                raw_buf.pop();
                if raw_buf.ends_with(b"\r") {
                    raw_buf.pop();
                }
            }
            let text_cow = String::from_utf8_lossy(&raw_buf);
            let (text, was_truncated) = cap_line(&text_cow);
            let line_cost = text.len() + 12;
            if !lines.is_empty() && text_bytes + line_cost > DEFAULT_READ_SOFT_BYTES {
                has_more = true;
                break;
            }
            if was_truncated {
                truncated_lines += 1;
            }
            text_bytes += line_cost;
            lines.push(ReadLine {
                line: line_no,
                text,
            });
        }
        if bytes_read >= MAX_FILE_BYTES {
            has_more = true;
            break;
        }
    }

    Ok(Some(ReadPayload::StreamedLines {
        lines,
        total_lines: line_no,
        has_more,
        truncated_lines,
    }))
}

