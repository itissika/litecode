use serde::{Deserialize, Serialize};

use crate::session::model::{SessionKind, SessionLogRow};

pub const HANDOFF_SUMMARY_PROMPT: &str = "You are handing off this coding session to another AI harness. \
Do NOT call any tools or modify any files. \
Write a concise, high-signal handoff summary in markdown (under 500 words) covering: \
1) User goal & current task, \
2) Completed work & exact file paths changed, \
3) Key technical decisions & constraints, \
4) Remaining steps or open issues.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffRecord {
    pub from_backend: String,
    pub to_backend: String,
    pub summary: String,
    #[serde(default)]
    pub fallback: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub transcript_path: String,
}

/// Deterministic fallback handoff from recent SQLite transcript rows when the
/// outgoing engine is rate-limited, offline, or fails to summarize.
pub fn build_fallback_summary(rows: &[SessionLogRow], max_chars: usize) -> String {
    let mut excerpts: Vec<String> = Vec::new();
    for row in rows.iter().rev() {
        match row.kind {
            SessionKind::Handoff => {
                if let Some(s) = row.body.get("summary").and_then(|v| v.as_str()) {
                    excerpts.push(format!("[Prior Handoff]\n{}", truncate_chars(s, 900)));
                }
                break;
            }
            SessionKind::ItemUser => {
                if let Some(text) = extract_row_text(&row.body) {
                    excerpts.push(format!("User: {}", truncate_chars(&text, 400)));
                }
            }
            SessionKind::ItemAssistant => {
                if let Some(text) = extract_row_text(&row.body) {
                    excerpts.push(format!("Assistant: {}", truncate_chars(&text, 600)));
                }
            }
            _ => {}
        }
        if excerpts.len() >= 10 {
            break;
        }
    }
    excerpts.reverse();
    let joined = excerpts.join("\n\n");
    if joined.is_empty() {
        "(No prior textual turns available; inspect the transcript file for details.)".to_string()
    } else {
        truncate_chars(&joined, max_chars)
    }
}

pub fn format_handoff_prefix(record: &HandoffRecord, session_id: &str) -> String {
    let mut out = format!(
        "<litecode-handoff from=\"{}\" to=\"{}\" session_id=\"{}\"",
        record.from_backend, record.to_backend, session_id
    );
    if !record.transcript_path.is_empty() {
        out.push_str(&format!(" transcript_path=\"{}\"", record.transcript_path));
    }
    out.push_str(">\n");
    out.push_str(record.summary.trim());
    out.push_str(
        "\n\n[Note: This conversation was handed off from the previous harness above. \
         If you need verbatim details from earlier turns, read or search the transcript_path file.]\n\
         </litecode-handoff>\n\n",
    );
    out
}

fn extract_row_text(body: &serde_json::Value) -> Option<String> {
    if let Some(s) = body.get("text").and_then(|v| v.as_str())
        && !s.trim().is_empty()
    {
        return Some(s.trim().to_string());
    }
    let content = body.get("content")?;
    if let Some(s) = content.as_str()
        && !s.trim().is_empty()
    {
        return Some(s.trim().to_string());
    }
    let arr = content.as_array()?;
    let parts: Vec<&str> = arr
        .iter()
        .filter_map(|part| {
            part.get("text")
                .or_else(|| part.get("output_text"))
                .and_then(|v| v.as_str())
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::model::LogState;
    use serde_json::json;

    #[test]
    fn fallback_summary_extracts_recent_dialogue_and_formats_prefix() {
        let rows = vec![
            SessionLogRow {
                seq: 1,
                time: 1,
                kind: SessionKind::ItemUser,
                body: json!({ "content": [{ "type": "input_text", "text": "Fix login bug" }] }),
                cites: vec![],
                state: LogState::Final,
                ignorable: false,
            },
            SessionLogRow {
                seq: 2,
                time: 2,
                kind: SessionKind::ItemAssistant,
                body: json!({ "content": [{ "type": "output_text", "text": "Updated auth.rs" }] }),
                cites: vec![],
                state: LogState::Final,
                ignorable: false,
            },
        ];
        let summary = build_fallback_summary(&rows, 2000);
        assert!(summary.contains("Fix login bug"));
        assert!(summary.contains("Updated auth.rs"));

        let rec = HandoffRecord {
            from_backend: "acp:agy".into(),
            to_backend: "acp:codex".into(),
            summary,
            fallback: true,
            transcript_path: "/tmp/t.jsonl".into(),
        };
        let prefix = format_handoff_prefix(&rec, "sess-1");
        assert!(prefix.contains("transcript_path=\"/tmp/t.jsonl\""));
        assert!(prefix.contains("Fix login bug"));
    }
}
