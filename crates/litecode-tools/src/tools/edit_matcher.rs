use tokio_util::sync::CancellationToken;

use crate::fs_util::{
    self, ByteSpan, ExactSpans, apply_byte_spans, byte_span_lines, find_exact_spans,
    render_eol_replacement,
};

pub const PREVIEW_CHARS: usize = 160;
pub const CANCELLED_MESSAGE: &str = "edit cancelled before write; file was not modified";
pub const EMPTY_FILE_MESSAGE: &str =
    "The file is empty. old_string cannot match an empty file; use write instead.";

#[derive(Clone, Debug)]
pub struct EditSpec {
    pub old_string: String,
    pub new_string: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoOpKind {
    IdenticalStrings,
    ReplacementUnchanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhitespaceKind {
    LeadingTrailing,
    InternalSpacing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RejectReason {
    EmptyOldString,
    NoOp {
        kind: NoOpKind,
    },
    ReadLinePrefix {
        ranges: Vec<(usize, usize)>,
    },
    WhitespaceOnly {
        start_line: usize,
        end_line: usize,
        kind: WhitespaceKind,
        file_preview: String,
    },
    WhitespaceOnlyInput,
    MultipleExact {
        ranges: Vec<(usize, usize)>,
    },
    NoMatch,
}

impl RejectReason {
    pub fn code(&self) -> &'static str {
        match self {
            Self::EmptyOldString => "empty_old_string",
            Self::NoOp { .. } => "no_op",
            Self::ReadLinePrefix { .. } => "read_line_prefix",
            Self::WhitespaceOnly { .. } | Self::WhitespaceOnlyInput => "whitespace_only",
            Self::MultipleExact { .. } => "multiple_matches",
            Self::NoMatch => "no_match",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::EmptyOldString => "old_string is empty".into(),
            Self::NoOp {
                kind: NoOpKind::IdenticalStrings,
            } => "old_string and new_string are the same".into(),
            Self::NoOp {
                kind: NoOpKind::ReplacementUnchanged,
            } => "replacement does not change the matched text".into(),
            Self::ReadLinePrefix { ranges } => {
                if ranges.is_empty() {
                    "old_string includes a read line-number prefix; strip the prefixes and retry"
                        .into()
                } else {
                    let lines = format_lines(ranges);
                    format!(
                        "old_string includes a read line-number prefix (near lines {lines}); strip the prefixes and retry"
                    )
                }
            }
            Self::WhitespaceOnly {
                start_line,
                end_line,
                kind,
                file_preview,
            } => {
                let kind = match kind {
                    WhitespaceKind::LeadingTrailing => "leading/trailing whitespace",
                    WhitespaceKind::InternalSpacing => "internal spacing",
                };
                format!(
                    "old_string differs from the file only by {kind} (lines {start_line}-{end_line}); file has: {file_preview}"
                )
            }
            Self::WhitespaceOnlyInput => "old_string is only whitespace".into(),
            Self::MultipleExact { ranges } => {
                let lines = format_lines(ranges);
                format!(
                    "old_string matched more than once (lines {lines}); add surrounding lines to make the match unique"
                )
            }
            Self::NoMatch => "old_string was not found".into(),
        }
    }
}

#[derive(Debug)]
pub enum PlanFail {
    Cancelled,
    EmptyFile,
    Reject(RejectReason),
}

pub fn public_reason(internal: &str) -> &'static str {
    match internal {
        "not_found" => "not_found",
        "no_match" => "no_match",
        "empty" => "empty",
        "permission" | "permission_denied" => "permission",
        "io" => "io",
        "invalid_args" | "invalid_input" | "empty_old_string" | "no_op" | "read_line_prefix"
        | "whitespace_only" => "invalid_args",
        "multiple_matches" | "ambiguous" => "ambiguous",
        _ => "io",
    }
}

pub fn plan_one(
    content: &str,
    spec: &EditSpec,
    cancel: &CancellationToken,
) -> Result<String, PlanFail> {
    if cancel.is_cancelled() {
        return Err(PlanFail::Cancelled);
    }
    if content.is_empty() {
        return Err(PlanFail::EmptyFile);
    }
    match resolve_one(content, &spec.old_string, &spec.new_string) {
        ResolveOutcome::Apply(edited) => {
            if cancel.is_cancelled() {
                return Err(PlanFail::Cancelled);
            }
            Ok(edited)
        }
        ResolveOutcome::Reject(reason) => Err(PlanFail::Reject(reason)),
    }
}

enum ResolveOutcome {
    Apply(String),
    Reject(RejectReason),
}

fn resolve_one(content: &str, old_string: &str, new_string: &str) -> ResolveOutcome {
    if old_string.is_empty() {
        return ResolveOutcome::Reject(RejectReason::EmptyOldString);
    }
    if old_string == new_string {
        return ResolveOutcome::Reject(RejectReason::NoOp {
            kind: NoOpKind::IdenticalStrings,
        });
    }
    match find_exact_spans(content, old_string) {
        ExactSpans::Hits(spans) => resolve_exact(content, new_string, &spans),
        ExactSpans::NotFound => resolve_exact_miss(content, old_string),
    }
}

fn resolve_exact(content: &str, new_string: &str, spans: &[ByteSpan]) -> ResolveOutcome {
    if spans.is_empty() {
        return ResolveOutcome::Reject(RejectReason::NoMatch);
    }
    if spans.len() > 1 {
        let ranges = spans
            .iter()
            .map(|span| byte_span_lines(content, *span))
            .collect();
        return ResolveOutcome::Reject(RejectReason::MultipleExact { ranges });
    }
    let span = spans[0];
    let replacement = render_eol_replacement(content, span.start, new_string);
    if replacement == content[span.start..span.end] {
        return ResolveOutcome::Reject(RejectReason::NoOp {
            kind: NoOpKind::ReplacementUnchanged,
        });
    }
    match apply_byte_spans(content, &[(span, replacement)]) {
        Ok(edited) if edited != content => ResolveOutcome::Apply(edited),
        Ok(_) => ResolveOutcome::Reject(RejectReason::NoOp {
            kind: NoOpKind::ReplacementUnchanged,
        }),
        Err(_) => ResolveOutcome::Reject(RejectReason::NoMatch),
    }
}

fn resolve_exact_miss(content: &str, old_string: &str) -> ResolveOutcome {
    if let Some(reason) = diagnose_structural_miss(content, old_string) {
        return ResolveOutcome::Reject(reason);
    }
    if old_string.chars().all(char::is_whitespace) {
        return ResolveOutcome::Reject(RejectReason::WhitespaceOnlyInput);
    }
    ResolveOutcome::Reject(RejectReason::NoMatch)
}

fn diagnose_structural_miss(content: &str, old_string: &str) -> Option<RejectReason> {
    if looks_like_read_line_prefixes(old_string) {
        let stripped = strip_read_line_prefixes(old_string);
        let ranges = match find_exact_spans(content, &stripped) {
            ExactSpans::Hits(spans) => spans
                .into_iter()
                .map(|span| byte_span_lines(content, span))
                .collect(),
            ExactSpans::NotFound => Vec::new(),
        };
        return Some(RejectReason::ReadLinePrefix { ranges });
    }
    if let Some((start_line, end_line, kind, preview)) = unique_relaxed_match(content, old_string) {
        return Some(RejectReason::WhitespaceOnly {
            start_line,
            end_line,
            kind,
            file_preview: preview,
        });
    }
    None
}

fn looks_like_read_line_prefixes(old: &str) -> bool {
    let lines: Vec<&str> = old.lines().collect();
    if lines.is_empty() {
        return false;
    }
    let prefixed = lines
        .iter()
        .filter(|line| strip_one_read_prefix(line).is_some())
        .count();
    prefixed * 2 >= lines.len()
}

fn strip_read_line_prefixes(old: &str) -> String {
    old.lines()
        .map(|line| strip_one_read_prefix(line).unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_one_read_prefix(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let after = &rest[digits..];
    if let Some(stripped) = after.strip_prefix(": ") {
        return Some(stripped);
    }
    if let Some(stripped) = after.strip_prefix(':') {
        return Some(stripped);
    }
    if let Some(stripped) = after.strip_prefix("| ") {
        return Some(stripped);
    }
    if let Some(stripped) = after.strip_prefix('|') {
        return Some(stripped);
    }
    if let Some(stripped) = after.strip_prefix('→') {
        return Some(stripped.strip_prefix(' ').unwrap_or(stripped));
    }
    None
}

fn unique_relaxed_match(
    content: &str,
    old: &str,
) -> Option<(usize, usize, WhitespaceKind, String)> {
    let search: Vec<&str> = old.lines().collect();
    if search.is_empty() || search.iter().all(|line| line.trim().is_empty()) {
        return None;
    }
    let (bodies, _eols) = fs_util::split_keep_eol(content);
    if bodies.len() < search.len() {
        return None;
    }
    let mut trim_hits = Vec::new();
    let mut space_hits = Vec::new();
    for start in 0..=(bodies.len() - search.len()) {
        let window = &bodies[start..start + search.len()];
        if window.iter().zip(search.iter()).all(|(a, b)| *a == *b) {
            continue;
        }
        if window
            .iter()
            .zip(search.iter())
            .all(|(a, b)| a.trim() == b.trim())
        {
            trim_hits.push(start);
        } else if window
            .iter()
            .zip(search.iter())
            .all(|(a, b)| collapse_ws(a) == collapse_ws(b))
        {
            space_hits.push(start);
        }
    }
    let (starts, kind) = if trim_hits.len() == 1 {
        (trim_hits, WhitespaceKind::LeadingTrailing)
    } else if space_hits.len() == 1 {
        (space_hits, WhitespaceKind::InternalSpacing)
    } else {
        return None;
    };
    let start = starts[0];
    let end = start + search.len();
    let diff_line = bodies[start..end]
        .iter()
        .zip(search.iter())
        .find(|(a, b)| *a != *b)
        .map(|(a, _)| *a)
        .unwrap_or(bodies[start]);
    let preview = truncate_hint(diff_line, PREVIEW_CHARS);
    Some((start + 1, end, kind, preview))
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_lines(ranges: &[(usize, usize)]) -> String {
    ranges
        .iter()
        .map(|(start, _)| start.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn truncate_hint(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let kept: String = s.chars().take(max_chars).collect();
    format!("{kept}…")
}

/// Closest line preview via character LCS to pinpoint single-character typos.
pub fn nearest_line_preview(content: &str, old_string: &str) -> Option<(u32, String)> {
    let (needle, needle_len) = old_string
        .lines()
        .map(str::trim)
        .filter(|line| line.chars().count() >= 4)
        .fold(None, |best: Option<(&str, usize)>, line| {
            let len = line.chars().count();
            match best {
                Some((_, best_len)) if best_len >= len => best,
                _ => Some((line, len)),
            }
        })?;
    let mut best: Option<(usize, u32, &str)> = None;
    for (index, line) in content.lines().take(5000).enumerate() {
        let hay = line.trim();
        if hay.is_empty() {
            continue;
        }
        let shared = shared_chars(hay, needle);
        if shared < 4 {
            continue;
        }
        if best.is_none_or(|(top, _, _)| shared > top) {
            best = Some((shared, index as u32 + 1, line.trim_end()));
        }
        if shared == needle_len {
            break;
        }
    }
    let (shared, line, raw) = best?;
    (shared * 2 >= needle_len).then(|| (line, truncate_hint(raw, PREVIEW_CHARS)))
}

fn shared_chars(a: &str, b: &str) -> usize {
    const CAP: usize = 400;
    let a: Vec<char> = a.chars().take(CAP).collect();
    let b: Vec<char> = b.chars().take(CAP).collect();
    let mut prev = vec![0usize; b.len() + 1];
    let mut cur = vec![0usize; b.len() + 1];
    for &ca in &a {
        for (index, &cb) in b.iter().enumerate() {
            cur[index + 1] = if ca == cb {
                prev[index] + 1
            } else {
                cur[index].max(prev[index + 1])
            };
        }
        std::mem::swap(&mut prev, &mut cur);
        cur.fill(0);
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_two_space_vs_four_space_is_whitespace_only() {
        let py = "def process(items):\n    result = []\n    for item in items:\n        result.append(item)\n    return result\n";
        let old = "def process(items):\n  result = []\n  for item in items:\n    result.append(item)\n  return result";
        let err = plan_one(
            py,
            &EditSpec {
                old_string: old.into(),
                new_string: "CHANGED".into(),
            },
            &CancellationToken::new(),
        )
        .unwrap_err();
        assert!(matches!(err, PlanFail::Reject(RejectReason::WhitespaceOnly { .. })));
    }

    #[test]
    fn nearest_line_points_at_typo() {
        let content = "fn alpha() {}\nfn beta() {}\nfn gamma() {}\n";
        assert_eq!(
            nearest_line_preview(content, "fn betta() {}"),
            Some((2, "fn beta() {}".into()))
        );
    }

    #[test]
    fn read_line_prefix_detected() {
        let content = "fn unique_target_function_name() {}\n";
        let err = plan_one(
            content,
            &EditSpec {
                old_string: "1: fn unique_target_function_name() {}".into(),
                new_string: "fn changed() {}".into(),
            },
            &CancellationToken::new(),
        )
        .unwrap_err();
        assert!(matches!(err, PlanFail::Reject(RejectReason::ReadLinePrefix { .. })));
    }
}

