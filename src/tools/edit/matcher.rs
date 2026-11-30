use crate::workspace::text_codec::{self, ByteSpan, ExactSpans};

pub(super) const PREVIEW_CHARS: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoOpKind {
    IdenticalStrings,
    ReplacementUnchanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WhitespaceKind {
    LeadingTrailing,
    InternalSpacing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RejectReason {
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
    pub(super) fn code(&self) -> &'static str {
        match self {
            Self::EmptyOldString => "empty_old_string",
            Self::NoOp { .. } => "no_op",
            Self::ReadLinePrefix { .. } => "read_line_prefix",
            Self::WhitespaceOnly { .. } | Self::WhitespaceOnlyInput => "whitespace_only",
            Self::MultipleExact { .. } => "multiple_matches",
            Self::NoMatch => "no_match",
        }
    }

    /// Guidance for the model. Line hints stay in the text — not a details tree.
    pub(super) fn message(&self) -> String {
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

fn format_lines(ranges: &[(usize, usize)]) -> String {
    ranges
        .iter()
        .map(|(start, _)| start.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug)]
pub(super) enum ResolveOutcome {
    /// Full file contents after the unique replacement.
    Apply(String),
    Reject(RejectReason),
}

pub(super) fn resolve_one(content: &str, old_string: &str, new_string: &str) -> ResolveOutcome {
    if old_string.is_empty() {
        return ResolveOutcome::Reject(RejectReason::EmptyOldString);
    }
    if old_string == new_string {
        return ResolveOutcome::Reject(RejectReason::NoOp {
            kind: NoOpKind::IdenticalStrings,
        });
    }
    match text_codec::find_exact_spans(content, old_string) {
        ExactSpans::Hits(spans) => resolve_exact(content, old_string, new_string, &spans),
        ExactSpans::NotFound => resolve_exact_miss(content, old_string),
    }
}

fn resolve_exact(
    content: &str,
    _old_string: &str,
    new_string: &str,
    spans: &[ByteSpan],
) -> ResolveOutcome {
    if spans.is_empty() {
        return ResolveOutcome::Reject(RejectReason::NoMatch);
    }
    if spans.len() > 1 {
        let ranges = spans
            .iter()
            .map(|span| text_codec::byte_span_lines(content, *span))
            .collect();
        return ResolveOutcome::Reject(RejectReason::MultipleExact { ranges });
    }
    let span = spans[0];
    let replacement = text_codec::render_eol_replacement(content, span.start, new_string);
    if replacement == content[span.start..span.end] {
        return ResolveOutcome::Reject(RejectReason::NoOp {
            kind: NoOpKind::ReplacementUnchanged,
        });
    }
    match text_codec::apply_byte_spans(content, &[(span, replacement)]) {
        Ok(edited) => {
            if edited == content {
                ResolveOutcome::Reject(RejectReason::NoOp {
                    kind: NoOpKind::ReplacementUnchanged,
                })
            } else {
                ResolveOutcome::Apply(edited)
            }
        }
        Err(_) => ResolveOutcome::Reject(RejectReason::NoMatch),
    }
}

fn resolve_exact_miss(content: &str, old_string: &str) -> ResolveOutcome {
    if let Some(reason) = diagnose_structural_miss(content, old_string) {
        return ResolveOutcome::Reject(reason);
    }
    if non_ws_len(old_string) == 0 {
        return ResolveOutcome::Reject(RejectReason::WhitespaceOnlyInput);
    }
    ResolveOutcome::Reject(RejectReason::NoMatch)
}

fn diagnose_structural_miss(content: &str, old_string: &str) -> Option<RejectReason> {
    if looks_like_read_line_prefixes(old_string) {
        let stripped = strip_read_line_prefixes(old_string);
        let ranges = match text_codec::find_exact_spans(content, &stripped) {
            ExactSpans::Hits(spans) => spans
                .into_iter()
                .map(|span| text_codec::byte_span_lines(content, span))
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
    let (bodies, _eols) = text_codec::split_keep_eol(content);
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

fn non_ws_len(s: &str) -> usize {
    s.chars().filter(|c| !c.is_whitespace()).count()
}

pub(super) fn truncate_hint(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let kept: String = s.chars().take(max_chars).collect();
    format!("{kept}…")
}

/// The line a failed `old_string` most likely meant to point at, plus its text.
///
/// One number + preview is the cheapest correction a model can act on without
/// re-reading the whole file. The longest non-blank line (`>= 4` chars) of
/// `old_string` is compared with every file line; the closest one wins when
/// enough of it survives, so a typo or an indentation drift still lands
/// somewhere useful. `None` when nothing is close enough: a wrong line is worse
/// than no line.
pub(super) fn nearest_line_preview(content: &str, old_string: &str) -> Option<(u32, String)> {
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

#[cfg(test)]
pub(super) fn nearest_line(content: &str, old_string: &str) -> Option<u32> {
    nearest_line_preview(content, old_string).map(|(line, _)| line)
}

/// Longest common subsequence of two trimmed lines, in characters.
///
/// A subsequence survives a typo in the middle, where a common prefix does not —
/// the one-character-mistake case is exactly the one worth pointing at.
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
    fn structural_prefix_and_indent_block_before_apply() {
        let line = "fn exceptionally_long_unique_function_name_for_edit_safety() {}";
        let prefix = diagnose_structural_miss(
            &format!("{line}\n"),
            crate::tool::format_file_line(1, line).trim_end(),
        );
        assert!(matches!(prefix, Some(RejectReason::ReadLinePrefix { .. })));
        let indent = diagnose_structural_miss(&format!("{line}\n"), &format!("    {line}"));
        assert!(matches!(indent, Some(RejectReason::WhitespaceOnly { .. })));
    }
    #[test]
    fn a_one_character_typo_points_at_its_line() {
        let content = "fn alpha() {}
fn beta() {}
fn gamma() {}
";
        assert_eq!(nearest_line(content, "fn betta() {}"), Some(2));
    }

    #[test]
    fn an_indentation_drift_points_at_its_line() {
        let content = "fn alpha() {}
    fn beta() {}
fn gamma() {}
";
        assert_eq!(nearest_line(content, "fn beta() {}"), Some(2));
    }

    #[test]
    fn nothing_close_is_no_line() {
        let content = "alpha
beta
gamma
";
        assert_eq!(nearest_line(content, "fn main() {}"), None);
    }

    #[test]
    fn a_too_short_needle_is_no_line() {
        assert_eq!(nearest_line("abc
", "ab"), None);
    }

    #[test]
    fn nearest_line_preview_skips_short_opening_brace_and_returns_line_text() {
        let content = "fn alpha() {}\n    fn beta_target() {}\n";
        assert_eq!(
            nearest_line_preview(content, "{\n    fn betta_target() {}\n}"),
            Some((2, "    fn beta_target() {}".to_string()))
        );
    }

}
