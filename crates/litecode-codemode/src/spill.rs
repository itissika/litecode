use std::fs;
use std::path::Path;

use crate::utf8::{prefix_utf8, suffix_utf8};

pub const DEFAULT_SPILL_SUBDIR: &str = ".litecode/run";

fn sanitize_stem(stem: &str) -> String {
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "output".to_string()
    } else {
        cleaned
    }
}

pub fn spill_full_text(workspace_root: &Path, stem: &str, full_text: &str) -> std::io::Result<String> {
    let dir = workspace_root.join(DEFAULT_SPILL_SUBDIR);
    fs::create_dir_all(&dir)?;
    let nonce = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let name = format!("{}_{nonce}.txt", sanitize_stem(stem));
    fs::write(dir.join(&name), full_text.as_bytes())?;
    Ok(format!("{DEFAULT_SPILL_SUBDIR}/{name}"))
}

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
    let head_aligned = head_raw.rfind('\n').map(|nl| (&text[..nl], nl + 1));

    let tail_search_start = head_aligned.map_or(head_raw.len(), |(_, after_nl)| after_nl);
    let tail_raw = suffix_utf8(&text[tail_search_start..], tail_budget);
    let tail_raw_start = total_bytes - tail_raw.len();
    let tail_aligned = tail_raw
        .find('\n')
        .map(|nl| (tail_raw_start + nl + 1, &tail_raw[nl + 1..]))
        .filter(|(_, slice)| !slice.is_empty());

    if let (Some((head, head_after_nl)), Some((tail_byte_start, tail))) =
        (head_aligned, tail_aligned)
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

    let head = head_raw;
    let tail = suffix_utf8(&text[head.len()..], tail_budget);
    let omitted_bytes = total_bytes.saturating_sub(head.len() + tail.len());
    let inline_gap = format!("… {omitted_bytes} bytes omitted");
    let combined = format!("{head}\n{inline_gap}\n{tail}");
    let upfloat = format!(
        "output clipped ({omitted_bytes} of {total_bytes} bytes omitted, {total_lines} lines){path_suffix}"
    );
    SpillCutResult {
        text: combined,
        spilled_path: full_path,
        upfloat_notice: Some(upfloat),
        total_lines,
        total_bytes,
    }
}
