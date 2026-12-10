use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::Value;

use super::db::ProjectedRow;

/// Addressing constant matching LiteCode's virtual transcript projection.
pub const RENDER_WIDTH: usize = 160;
const VIRTUAL_SESSION_DIR: &str = ".litecode/sessions";
const BLOB_PREFIX: &str = "[blob:";

#[derive(Debug, Clone)]
pub struct LineSpan {
    pub line: u32,
    pub seq: i64,
    pub is_header: bool,
    pub char_start_in_item: usize,
    pub char_end_in_item: usize,
}

#[derive(Debug, Clone)]
pub struct TranscriptFile {
    pub lines: Vec<String>,
    pub line_index: Vec<LineSpan>,
    pub result_call_ids: HashMap<i64, String>,
    pub session_read_calls: HashSet<String>,
}

impl TranscriptFile {
    pub fn line_text(&self, line: u32) -> Option<&str> {
        self.lines
            .get(line.saturating_sub(1) as usize)
            .map(String::as_str)
    }

    pub fn is_echo_result(&self, seq: i64) -> bool {
        self.result_call_ids
            .get(&seq)
            .is_some_and(|call_id| self.session_read_calls.contains(call_id))
    }

    pub fn first_body_line(&self, seq: i64) -> Option<u32> {
        self.line_index
            .iter()
            .find(|s| s.seq == seq && !s.is_header)
            .map(|s| s.line)
    }

    pub fn line_for_char(&self, seq: i64, char_start: usize) -> Option<u32> {
        let mut last_body = None;
        for span in &self.line_index {
            if span.seq != seq || span.is_header {
                continue;
            }
            last_body = Some(span.line);
            if char_start < span.char_end_in_item {
                return Some(span.line);
            }
        }
        last_body
    }

    pub fn line_for_hit(&self, seq: i64, char_start: usize, char_end: usize) -> Option<u32> {
        if char_start == 0 && char_end == 0 {
            return self.first_body_line(seq);
        }
        self.line_for_char(seq, char_start)
            .or_else(|| self.first_body_line(seq))
    }
}

pub fn load_row_json(row: &ProjectedRow, data_root: &Path) -> Option<Value> {
    let raw = if let Some(body) = &row.body {
        body.clone()
    } else if let Some(body_ref) = &row.body_ref {
        load_blob_text(body_ref, data_root)?
    } else {
        return None;
    };
    serde_json::from_str::<Value>(&raw).ok()
}

fn load_blob_text(body_ref: &str, data_root: &Path) -> Option<String> {
    let rest = body_ref.strip_prefix(BLOB_PREFIX)?;
    let (id, _) = rest.split_once(']')?;
    let blobs = data_root.join("blobs");
    for candidate in [
        blobs.join(id),
        blobs.join(format!("{id}.bin")),
        blobs.join(format!("{id}.txt")),
    ] {
        if let Ok(bytes) = std::fs::read(&candidate)
            && let Ok(text) = String::from_utf8(bytes)
        {
            return Some(text);
        }
    }
    None
}

pub fn extract_item_text(row: &ProjectedRow, data_root: &Path) -> Option<String> {
    if row.kind.starts_with("reminder/") || row.kind.starts_with("ctx/") {
        return None;
    }
    let val = load_row_json(row, data_root)?;
    let text = item_text_from_value(&val)?;
    if text.trim().is_empty() {
        None
    } else {
        Some(normalize_newlines(&text))
    }
}

fn item_text_from_value(val: &Value) -> Option<String> {
    // OpenAI Responses Item shapes + CompactedBody fallback.
    if let Some(summary) = val.get("summary").and_then(Value::as_str)
        && val.get("from").is_some()
    {
        return Some(summary.to_string());
    }
    let ty = val.get("type").and_then(Value::as_str).unwrap_or("");
    match ty {
        "message" => {
            if let Some(s) = val.get("content").and_then(Value::as_str) {
                return Some(s.to_string());
            }
            let parts = val.get("content").and_then(Value::as_array)?;
            let joined = parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            Some(joined)
        }
        "reasoning" => {
            if let Some(parts) = val.get("content").and_then(Value::as_array) {
                let joined = parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                if !joined.is_empty() {
                    return Some(joined);
                }
            }
            if let Some(parts) = val.get("summary").and_then(Value::as_array) {
                let joined = parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !joined.is_empty() {
                    return Some(joined);
                }
            }
            None
        }
        "function_call" => {
            let name = val.get("name").and_then(Value::as_str).unwrap_or("");
            let args = val.get("arguments").and_then(Value::as_str).unwrap_or("");
            Some(format!("{name}({args})"))
        }
        "function_call_output" => {
            if let Some(s) = val.get("output").and_then(Value::as_str) {
                return Some(s.to_string());
            }
            if let Some(parts) = val.get("output").and_then(Value::as_array) {
                let joined = parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                return Some(joined);
            }
            None
        }
        _ => val
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

pub fn is_echo_call(row: &ProjectedRow, data_root: &Path) -> Option<String> {
    if row.kind != "item/tool_call" {
        return None;
    }
    let val = load_row_json(row, data_root)?;
    if val.get("type").and_then(Value::as_str) != Some("function_call") {
        return None;
    }
    let call_id = val.get("call_id").and_then(Value::as_str)?;
    let name = val.get("name").and_then(Value::as_str).unwrap_or("");
    let args = val.get("arguments").and_then(Value::as_str);
    if call_reads_sessions(name, args) {
        Some(call_id.to_string())
    } else {
        None
    }
}

pub fn result_call_id(row: &ProjectedRow, data_root: &Path) -> Option<String> {
    if row.kind != "item/tool_result" {
        return None;
    }
    let val = load_row_json(row, data_root)?;
    if val.get("type").and_then(Value::as_str) != Some("function_call_output") {
        return None;
    }
    val.get("call_id").and_then(Value::as_str).map(str::to_string)
}

pub fn call_reads_sessions(name: &str, arguments: Option<&str>) -> bool {
    if name == "session_search" || name.ends_with(".session_search") {
        return true;
    }
    let Some(raw) = arguments else {
        return false;
    };
    if name == "run_code" {
        let code = serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|v| v.get("code").and_then(Value::as_str).map(str::to_string));
        let source = code.as_deref().unwrap_or(raw);
        return source.contains("session_search") || text_targets_session_dir(source);
    }
    if matches!(name, "read" | "grep" | "glob") {
        let Ok(v) = serde_json::from_str::<Value>(raw) else {
            return false;
        };
        let mut found = Vec::new();
        collect_strings(&v, &mut found);
        return found.iter().any(|s| text_targets_session_dir(s));
    }
    false
}

fn collect_strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        Value::Object(m) => m.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

fn text_targets_session_dir(text: &str) -> bool {
    let mut norm = String::with_capacity(text.len());
    let mut prev_slash = false;
    for ch in text.chars() {
        let mapped = if ch == '\\' { '/' } else { ch };
        if mapped == '/' {
            if !prev_slash {
                norm.push('/');
            }
            prev_slash = true;
        } else {
            norm.push(mapped);
            prev_slash = false;
        }
    }
    let mut offset = 0;
    while let Some(rel) = norm[offset..].find(VIRTUAL_SESSION_DIR) {
        let end = offset + rel + VIRTUAL_SESSION_DIR.len();
        let next = norm[end..].chars().next();
        match next {
            None | Some('/') => return true,
            Some(c) if !(c == '.' || c == '_' || c == '-' || c.is_ascii_alphanumeric()) => {
                return true;
            }
            _ => offset = end,
        }
    }
    false
}

pub fn render_transcript(
    session_id: &str,
    rows: &[ProjectedRow],
    data_root: &Path,
) -> TranscriptFile {
    let mut lines = Vec::new();
    let mut line_index = Vec::new();
    let mut result_call_ids = HashMap::new();
    let mut session_read_calls = HashSet::new();

    for row in rows {
        if row.session_id != session_id {
            continue;
        }
        if let Some(call_id) = is_echo_call(row, data_root) {
            session_read_calls.insert(call_id);
        }
        if let Some(call_id) = result_call_id(row, data_root) {
            result_call_ids.insert(row.seq, call_id);
        }
        let Some(plain) = extract_item_text(row, data_root) else {
            continue;
        };
        push_item(
            &mut lines,
            &mut line_index,
            row.seq,
            &row.kind,
            &row.item_type,
            &plain,
        );
    }

    TranscriptFile {
        lines,
        line_index,
        result_call_ids,
        session_read_calls,
    }
}

fn push_item(
    lines: &mut Vec<String>,
    index: &mut Vec<LineSpan>,
    seq: i64,
    kind: &str,
    item_type: &str,
    plain: &str,
) {
    let header = format!("[s{seq} {}]", type_label(kind, item_type));
    push_line(
        lines,
        index,
        LineSpan {
            line: 0,
            seq,
            is_header: true,
            char_start_in_item: 0,
            char_end_in_item: 0,
        },
        header,
    );

    let total_chars = plain.chars().count();
    let mut offset = 0usize;
    let body_lines: Vec<&str> = plain.lines().collect();
    for (i, body) in body_lines.iter().enumerate() {
        let line_chars = body.chars().count();
        let mut line_end = offset + line_chars;
        let has_more = i + 1 < body_lines.len() || plain.ends_with('\n');
        if has_more && line_end < total_chars {
            line_end += 1;
        }
        if line_end < offset {
            line_end = offset;
        }
        let chars: Vec<char> = body.chars().collect();
        let mut seg_start = 0usize;
        loop {
            let seg_end = (seg_start + RENDER_WIDTH).min(chars.len());
            let is_last = seg_end == chars.len();
            let start = offset + seg_start;
            let end = if is_last { line_end } else { offset + seg_end };
            push_line(
                lines,
                index,
                LineSpan {
                    line: 0,
                    seq,
                    is_header: false,
                    char_start_in_item: start,
                    char_end_in_item: end.max(start),
                },
                chars[seg_start..seg_end].iter().collect(),
            );
            if is_last {
                break;
            }
            seg_start = seg_end;
        }
        offset = line_end;
    }
}

fn push_line(
    lines: &mut Vec<String>,
    index: &mut Vec<LineSpan>,
    mut span: LineSpan,
    text: String,
) {
    let line_no = (lines.len() + 1) as u32;
    span.line = line_no;
    lines.push(text);
    index.push(span);
}

fn type_label(kind: &str, item_type: &str) -> String {
    match (kind, item_type) {
        ("item/user", _) => "user".into(),
        ("item/assistant", "reasoning") => "assistant reasoning".into(),
        ("item/assistant", _) => "assistant message".into(),
        ("item/tool_call", _) => "tool call".into(),
        ("item/tool_result", _) => "tool result".into(),
        ("compacted", _) => "compacted".into(),
        _ => format!("{kind}/{item_type}"),
    }
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}
