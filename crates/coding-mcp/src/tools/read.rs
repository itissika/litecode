use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use serde_json::{Value, json};

use crate::fs_util::{
    decode_error_message, decode_utf8_bytes, display_path, read_file_cancellable, resolve_path,
    sniff_image,
};
use crate::mcp::protocol::{ContentBlock, ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::{ClampNote, ToolContext, clamp_i64};

pub const DEFAULT_LINE_LIMIT: usize = 2_000;
pub const MAX_LINE_LIMIT: usize = 5_000;
pub const MAX_LINE_CHARS: usize = 1_500;
pub const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Serialize)]
struct ReadLine {
    line: usize,
    text: String,
}

#[derive(Serialize)]
struct ReadTextOutput {
    path: String,
    kind: &'static str,
    offset: usize,
    total_lines: usize,
    has_more: bool,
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
}

#[derive(Serialize)]
struct ReadImageOutput {
    path: String,
    kind: &'static str,
    mime_type: &'static str,
    bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "read".into(),
        title: "Read File".into(),
        description: "Read a text file with 1-based line paging, a binary file as base64, or an image as an MCP image content block.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Path to the file (relative to workspace or absolute)."
                },
                "offset": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "1-based starting line number for text reads (default: 1)."
                },
                "start_line": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Alias for offset (1-based starting line)."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Maximum number of lines to return (default: 2000, clamped to 5000)."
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
        output_schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Display path of the file." },
                "kind": { "type": "string", "enum": ["text", "binary", "image"], "description": "Discriminator: 'text' populates lines/offset/total_lines/has_more; 'binary' populates encoding/bytes/data; 'image' populates mime_type/bytes/width/height." },
                "offset": { "type": "integer", "minimum": 1, "description": "kind='text' only: 1-based starting line number." },
                "total_lines": { "type": "integer", "minimum": 0, "description": "kind='text' only: total lines in file (or lines scanned when streaming a >20MB file)." },
                "has_more": { "type": "boolean", "description": "kind='text' only: true if more lines follow." },
                "truncated_lines": { "type": "integer", "minimum": 0, "description": "kind='text' only: count of lines truncated to 1500 chars." },
                "lines": {
                    "type": "array",
                    "description": "kind='text' only: array of {line, text} objects.",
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
                "encoding": { "type": "string", "enum": ["utf8", "base64"], "description": "kind='binary' only: always 'base64'." },
                "bytes": { "type": "integer", "minimum": 0, "description": "kind='binary' or 'image' only: file size in bytes." },
                "data": { "type": "string", "description": "kind='binary' only: base64-encoded file bytes (absent for kind='text')." },
                "mime_type": { "type": "string", "description": "kind='image' only: detected image MIME type." },
                "width": { "type": "integer", "minimum": 1, "description": "kind='image' only: image width in pixels." },
                "height": { "type": "integer", "minimum": 1, "description": "kind='image' only: image height in pixels." },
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
            "required": ["path", "kind"],
            "additionalProperties": false
        }),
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
    let offset_param = if args.get("offset").is_some_and(|v| !v.is_null()) {
        "offset"
    } else {
        "start_line"
    };
    let offset = match clamp_i64(&args, offset_param, 1, i64::MAX, &mut clamped) {
        Ok(Some(v)) => v as usize,
        Ok(None) => 1,
        Err(e) => return ToolCallOutcome::err(e),
    };
    let limit = match clamp_i64(&args, "limit", 1, MAX_LINE_LIMIT as i64, &mut clamped) {
        Ok(Some(v)) => v as usize,
        Ok(None) => DEFAULT_LINE_LIMIT,
        Err(e) => return ToolCallOutcome::err(e),
    };

    let resolved = match resolve_path(&ctx.workspace_root, &raw_path) {
        Ok(p) => p,
        Err(e) => return ToolCallOutcome::err(e),
    };
    let shown_path = display_path(&ctx.workspace_root, &resolved);
    let cancel = ctx.cancel.clone();

    let explicit_range = args.get("limit").is_some_and(|v| !v.is_null())
        || args.get("offset").is_some_and(|v| !v.is_null())
        || args.get("start_line").is_some_and(|v| !v.is_null());
    let stream_large_text = encoding == "utf8" && explicit_range;

    let io_res = tokio::task::spawn_blocking(move || -> std::io::Result<Option<ReadPayload>> {
        let meta = std::fs::metadata(&resolved)?;
        if meta.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("path is a directory, not a file: {}", resolved.display()),
            ));
        }
        if meta.len() > MAX_FILE_BYTES {
            if !stream_large_text {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "file exceeds maximum supported size ({} > {} bytes); pass explicit offset/limit to read a bounded line slice",
                        meta.len(),
                        MAX_FILE_BYTES
                    ),
                ));
            }
            return read_large_text_slice(&resolved, offset, limit, &cancel);
        }
        Ok(read_file_cancellable(&resolved, &cancel)?.map(ReadPayload::FullBytes))
    })
    .await;

    let bytes = match io_res {
        Ok(Ok(Some(ReadPayload::FullBytes(bytes)))) => bytes,
        Ok(Ok(Some(ReadPayload::StreamedLines {
            lines,
            total_lines,
            has_more,
            truncated_lines,
        }))) => {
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
                offset,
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
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return ToolCallOutcome::err(format!("file not found: {shown_path}"));
        }
        Ok(Err(e)) => return ToolCallOutcome::err(format!("read {shown_path}: {e}")),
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
        };
        let summary = format!("Read binary file {shown_path} ({} bytes, base64).", bytes.len());
        return ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap());
    }

    if let Some(img) = sniff_image(&bytes) {
        let encoded = STANDARD.encode(&bytes);
        let out = ReadImageOutput {
            path: shown_path.clone(),
            kind: "image",
            mime_type: img.mime_type,
            bytes: bytes.len(),
            width: img.width,
            height: img.height,
        };
        let dims = match (img.width, img.height) {
            (Some(w), Some(h)) => format!(", {w}x{h}"),
            _ => String::new(),
        };
        let summary = format!(
            "Read image {shown_path} ({}, {} bytes{dims}).",
            img.mime_type,
            bytes.len()
        );
        return ToolCallOutcome::ok_blocks(
            vec![
                ContentBlock::Image {
                    data: encoded,
                    mime_type: img.mime_type.to_string(),
                },
                ContentBlock::Text { text: summary },
            ],
            serde_json::to_value(out).unwrap(),
        );
    }

    let decoded = match decode_utf8_bytes(&bytes) {
        Ok(d) => d,
        Err(err) => return ToolCallOutcome::err(decode_error_message(err, &shown_path)),
    };

    let all_lines: Vec<&str> = decoded.text.lines().collect();
    let total_lines = all_lines.len();
    let mut lines = Vec::new();
    let mut truncated_lines = 0usize;
    let covered_end = if offset > total_lines {
        total_lines
    } else {
        let start = offset - 1;
        let end = (start + limit).min(total_lines);
        for (idx, raw) in all_lines[start..end].iter().enumerate() {
            let (text, was_truncated) = cap_line(raw);
            if was_truncated {
                truncated_lines += 1;
            }
            lines.push(ReadLine {
                line: start + idx + 1,
                text,
            });
        }
        end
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
        offset,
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
            if was_truncated {
                truncated_lines += 1;
            }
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
