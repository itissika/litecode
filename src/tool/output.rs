use std::fs;
use std::path::Path;

use crate::authority::responses::FunctionCallOutput;
use crate::context_pipeline::media::{MediaPolicy, NormalizeHint, normalize_media};
use crate::session::media::ephemeral_media_pool;
use crate::types::{Item, LitecodeError, MediaSource, Result, ToolOutputPart};
use crate::types::utf8::{prefix_utf8, suffix_utf8};

pub const RUN_SPILL_DIR: &str = ".litecode/run";

// The transcript blob envelope belongs to session storage, not the tool layer.
// Re-exported here so every tool/runtime caller keeps the old path.
pub use crate::session::data::blob::{BLOB_PREFIX, DEFAULT_SPILL_THRESHOLD, blob_dir};

fn sanitize_stem(stem: &str) -> String {
    let cleaned: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    if cleaned.is_empty() {
        "output".to_string()
    } else {
        cleaned
    }
}

/// Write the complete unclipped output once to `.litecode/run/{stem}_{nonce}.txt`.
pub fn spill_full_text(
    workspace_root: &Path,
    stem: &str,
    full_text: &str,
) -> std::io::Result<String> {
    let dir = workspace_root.join(RUN_SPILL_DIR);
    fs::create_dir_all(&dir)?;
    let nonce = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let name = format!("{}_{nonce}.txt", sanitize_stem(stem));
    fs::write(dir.join(&name), full_text.as_bytes())?;
    Ok(format!("{RUN_SPILL_DIR}/{name}"))
}

/// Result of spilling and clipping a `run_code` model view stream.
///
/// The clipped `text` keeps a minimal inline gap marker between head and tail,
/// while `upfloat_notice` carries the full-output path and exact omitted line
/// range for the upfloat block above the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpillCutResult {
    pub text: String,
    pub spilled_path: Option<String>,
    pub upfloat_notice: Option<String>,
    pub total_lines: usize,
    pub total_bytes: usize,
}

fn line_count_1based(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.bytes().filter(|&b| b == b'\n').count() + 1
    }
}

/// Cut `text` to fit `max_bytes`, spilling the complete unclipped text once
/// under `.litecode/run/` when it exceeds `max_bytes`.
///
/// Prefers line-aligned 50/50 head+tail cuts so the inline gap marker and
/// upfloat notice report exact 1-based omitted line ranges (`lines A-B omitted`).
pub fn cut_and_spill_lines(
    text: &str,
    max_bytes: usize,
    workspace_root: Option<&Path>,
    stem: &str,
) -> SpillCutResult {
    let total_bytes = text.len();
    let total_lines = line_count_1based(text);
    if total_bytes <= max_bytes {
        return SpillCutResult {
            text: text.to_string(),
            spilled_path: None,
            upfloat_notice: None,
            total_lines,
            total_bytes,
        };
    }
    let full_path = workspace_root.and_then(|root| match spill_full_text(root, stem, text) {
        Ok(rel) => Some(rel),
        Err(error) => {
            tracing::warn!(error = %error, stem, "failed to spill full tool output");
            None
        }
    });
    let path_suffix = full_path
        .as_deref()
        .map(|p| format!("; full output: {p}"))
        .unwrap_or_default();

    // Reserve enough space for the minimal inline gap line (`\n… lines X-Y omitted\n`).
    let marker_reserve = 64usize;
    if max_bytes <= marker_reserve {
        let gap = format!("… {total_bytes} bytes omitted");
        let upfloat = format!("output clipped ({total_lines} lines, {total_bytes} bytes){path_suffix}");
        return SpillCutResult {
            text: prefix_utf8(&gap, max_bytes).to_string(),
            spilled_path: full_path,
            upfloat_notice: Some(upfloat),
            total_lines,
            total_bytes,
        };
    }

    let preview_budget = max_bytes.saturating_sub(marker_reserve);
    let head_budget = preview_budget / 2;
    let tail_budget = preview_budget - head_budget;

    let head_raw = prefix_utf8(text, head_budget);
    // Align head end to a newline boundary when possible so kept head ends cleanly on a full line.
    let head_aligned = head_raw
        .rfind('\n')
        .map(|nl| (&text[..nl], nl + 1));

    let tail_search_start = head_aligned.map_or(head_raw.len(), |(_, after_nl)| after_nl);
    let tail_raw = suffix_utf8(&text[tail_search_start..], tail_budget);
    let tail_raw_start = total_bytes - tail_raw.len();
    let tail_aligned = tail_raw
        .find('\n')
        .map(|nl| (tail_raw_start + nl + 1, &tail_raw[nl + 1..]))
        .filter(|(_, slice)| !slice.is_empty());

    if let (Some((head, head_after_nl)), Some((tail_byte_start, tail))) = (head_aligned, tail_aligned)
        && head_after_nl <= tail_byte_start
    {
        let head_lines = line_count_1based(head);
        let tail_start_line = text[..tail_byte_start]
            .bytes()
            .filter(|&b| b == b'\n')
            .count()
            + 1;
        let omit_start = head_lines + 1;
        let omit_end = tail_start_line.saturating_sub(1);
        if omit_start <= omit_end {
            let inline_gap = format!("… lines {omit_start}-{omit_end} omitted");
            let combined = format!("{head}\n{inline_gap}\n{tail}");
            if combined.len() <= max_bytes {
                let upfloat = format!(
                    "output clipped (lines {omit_start}-{omit_end} of {total_lines} omitted, {total_bytes} bytes){path_suffix}"
                );
                return SpillCutResult {
                    text: combined,
                    spilled_path: full_path,
                    upfloat_notice: Some(upfloat),
                    total_lines,
                    total_bytes,
                };
            }
        }
    }

    // Fallback for single very long lines or narrow budgets: UTF-8 byte head+tail cut.
    let head = head_raw;
    let tail = suffix_utf8(&text[head.len()..], tail_budget);
    let omitted_bytes = total_bytes.saturating_sub(head.len() + tail.len());
    let head_line = text[..head.len()].bytes().filter(|&b| b == b'\n').count() + 1;
    let tail_start_byte = total_bytes.saturating_sub(tail.len());
    let tail_line = text[..tail_start_byte]
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        + 1;
    let (inline_gap, detail) = if tail_line > head_line + 1 {
        let s = head_line + 1;
        let e = tail_line - 1;
        (
            format!("… lines {s}-{e} omitted"),
            format!("lines {s}-{e} of {total_lines} omitted, {total_bytes} bytes"),
        )
    } else {
        (
            format!("… {omitted_bytes} bytes omitted (line {head_line})"),
            format!("{omitted_bytes} bytes omitted on line {head_line}, {total_bytes} bytes total"),
        )
    };
    let mut combined = match (head.is_empty(), tail.is_empty()) {
        (false, false) => format!("{head}\n{inline_gap}\n{tail}"),
        (false, true) => format!("{head}\n{inline_gap}"),
        (true, false) => format!("{inline_gap}\n{tail}"),
        (true, true) => inline_gap,
    };
    if combined.len() > max_bytes {
        combined = prefix_utf8(&combined, max_bytes).to_string();
    }
    let upfloat = format!("output clipped ({detail}){path_suffix}");
    SpillCutResult {
        text: combined,
        spilled_path: full_path,
        upfloat_notice: Some(upfloat),
        total_lines,
        total_bytes,
    }
}

/// Unified tool-pipeline media ingestion governed by `ctx` `MediaPolicy`.
///
/// Validates input size before reading from disk, normalizes via `context_pipeline::media`,
/// and stages bytes ONLY in the in-memory ephemeral pool (never `.litecode/blobs/`).
pub fn ingest_tool_media_parts(
    parts: Vec<ToolOutputPart>,
    session_id: &str,
    workspace_root: Option<&Path>,
    policy: &MediaPolicy,
) -> Result<Vec<ToolOutputPart>> {
    let media_count = parts
        .iter()
        .filter(|part| matches!(part, ToolOutputPart::Media { .. }))
        .count();
    if media_count > policy.max_parts_per_request {
        return Err(LitecodeError::ToolExecution(format!(
            "ctx media policy: tool returned {media_count} media parts (max {})",
            policy.max_parts_per_request
        )));
    }
    let pool = ephemeral_media_pool();
    parts
        .into_iter()
        .map(|part| {
            let ToolOutputPart::Media { mut artifact } = part else {
                return Ok(part);
            };
            match &artifact.source {
                MediaSource::MediaRef { media_ref } => {
                    if crate::context_pipeline::media::parse_media_ref(media_ref).is_none() {
                        return Err(LitecodeError::ToolExecution(
                            "ctx media policy: invalid tool media ref".into(),
                        ));
                    }
                    Ok(ToolOutputPart::Media { artifact })
                }
                MediaSource::Url { url } => {
                    if let Some((mime, b64)) = split_base64_data_url(url) {
                        let estimated_raw = (b64.len() as u64 * 3) / 4;
                        if estimated_raw > policy.max_upload_bytes() {
                            return Err(LitecodeError::ToolExecution(format!(
                                "ctx media policy: base64 media payload (~{} bytes) exceeds max upload limit ({} bytes)",
                                estimated_raw,
                                policy.max_upload_bytes()
                            )));
                        }
                        let decoded = base64::Engine::decode(
                            &base64::engine::general_purpose::STANDARD,
                            b64,
                        )
                        .map_err(|e| {
                            LitecodeError::ToolExecution(format!(
                                "ctx media policy: invalid base64 media data URL: {e}"
                            ))
                        })?;
                        let normalized = normalize_media(
                            &decoded,
                            NormalizeHint {
                                filename: artifact.origin_path.as_deref(),
                                mime_hint: if mime.is_empty() {
                                    Some(&artifact.mime_type)
                                } else {
                                    Some(mime)
                                },
                                origin_path: artifact.origin_path.as_deref(),
                                fps: artifact.fps,
                            },
                            policy,
                        )?;
                        apply_normalized(&mut artifact, &normalized);
                        let media_ref = pool.stage(session_id, normalized, policy)?;
                        artifact.source = MediaSource::MediaRef { media_ref };
                        Ok(ToolOutputPart::Media { artifact })
                    } else if url.starts_with("https://") || url.starts_with("http://") {
                        Ok(ToolOutputPart::Media { artifact })
                    } else {
                        Err(LitecodeError::ToolExecution(
                            "ctx media policy: unsupported tool media URL scheme".into(),
                        ))
                    }
                }
                MediaSource::LocalFile { path } => {
                    let candidate = Path::new(path);
                    let canonical = fs::canonicalize(candidate).map_err(|e| {
                        LitecodeError::ToolExecution(format!(
                            "failed to resolve tool media '{path}': {e}"
                        ))
                    })?;
                    if let Some(root) = workspace_root {
                        let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
                        if !canonical.starts_with(&canon_root) {
                            return Err(LitecodeError::ToolExecution(format!(
                                "ctx media policy: tool media path '{path}' escapes workspace boundary"
                            )));
                        }
                    }
                    let meta = fs::metadata(&canonical).map_err(|e| {
                        LitecodeError::ToolExecution(format!(
                            "failed to stat tool media '{path}': {e}"
                        ))
                    })?;
                    if !meta.is_file() {
                        return Err(LitecodeError::ToolExecution(format!(
                            "ctx media policy: tool media '{path}' is not a regular file"
                        )));
                    }
                    // Reject oversized files (e.g. 500MB video) before reading bytes into RAM.
                    policy
                        .check_input_size(artifact.kind, meta.len(), path)
                        .map_err(LitecodeError::ToolExecution)?;
                    let bytes = fs::read(&canonical).map_err(|e| {
                        LitecodeError::ToolExecution(format!(
                            "failed to read tool media '{path}': {e}"
                        ))
                    })?;
                    let normalized = normalize_media(
                        &bytes,
                        NormalizeHint {
                            filename: Path::new(path).file_name().and_then(|n| n.to_str()),
                            mime_hint: Some(&artifact.mime_type),
                            origin_path: Some(path.as_str()),
                            fps: artifact.fps,
                        },
                        policy,
                    )?;
                    apply_normalized(&mut artifact, &normalized);
                    let media_ref = pool.stage(session_id, normalized, policy)?;
                    artifact.source = MediaSource::MediaRef { media_ref };
                    Ok(ToolOutputPart::Media { artifact })
                }
            }
        })
        .collect()
}

fn apply_normalized(
    artifact: &mut crate::types::MediaArtifact,
    normalized: &crate::context_pipeline::media::NormalizedMedia,
) {
    artifact.kind = normalized.kind;
    artifact.mime_type = normalized.mime.to_string();
    artifact.byte_len = Some(normalized.meta.byte_len);
    artifact.width = normalized.meta.width;
    artifact.height = normalized.meta.height;
    artifact.page_count = normalized.meta.page_count;
    artifact.duration_secs = normalized.meta.duration_secs;
    artifact.estimated_tokens = Some(normalized.meta.estimated_tokens);
    if artifact.origin_path.is_none() {
        artifact.origin_path = normalized.meta.origin_path.clone();
    }
}

/// Resolve `[blob:{id}]` references back to full content for historical client hydration.
pub fn resolve_body_refs(items: &mut [Item], data_root: &Path) -> Result<()> {
    let blob_dir = blob_dir(data_root);
    for item in items.iter_mut() {
        if let Item::FunctionCallOutput(out) = item
            && let FunctionCallOutput::Text(body) = &mut out.output
            && let Some(resolved) = resolve_single_blob(body, &blob_dir)
        {
            *body = resolved;
        }
    }
    Ok(())
}

fn split_base64_data_url(url: &str) -> Option<(&str, &str)> {
    let prefix = url.get(..5)?;
    if !prefix.eq_ignore_ascii_case("data:") {
        return None;
    }
    let rest = &url[5..];
    let (meta, b64) = rest.split_once(',')?;
    let has_base64 = meta
        .split(';')
        .skip(1)
        .any(|param| param.trim().eq_ignore_ascii_case("base64"));
    if !has_base64 {
        return None;
    }
    let mime = meta.split(';').next().unwrap_or("").trim();
    Some((mime, b64.trim()))
}

pub fn resolve_single_blob(body: &str, blob_dir: &Path) -> Option<String> {
    let rest = body.strip_prefix(BLOB_PREFIX)?;
    let (id, _) = rest.split_once(']')?;
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    let blob_path = blob_dir.join(format!("{id}.txt"));
    fs::read_to_string(blob_path).ok()
}

