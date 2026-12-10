//! Hit anchor selection, AST enclosing-scope breadcrumbs, and bounded source excerpts.

use std::collections::HashSet;
use std::path::Path;

use crate::code_search::enclosing::{enclosing_scopes, format_breadcrumb, scope_at};
use crate::code_tokenize;
use crate::types::{CodeSearchHit, SearchHit};

pub const SNIPPET_MAX_LINES: u32 = 24;
pub const SNIPPET_MAX_LINE_CHARS: usize = 500;

/// Shape a batch of raw [`SearchHit`]s against workspace files on disk.
pub fn shape_search_hits(
    workspace_root: Option<&Path>,
    query: &str,
    hits: &[SearchHit],
) -> Vec<CodeSearchHit> {
    hits.iter()
        .map(|hit| shape_search_hit(workspace_root, query, hit))
        .collect()
}

/// Shape one raw [`SearchHit`] by reading the file under `workspace_root` when available.
pub fn shape_search_hit(
    workspace_root: Option<&Path>,
    query: &str,
    hit: &SearchHit,
) -> CodeSearchHit {
    let source = workspace_root.and_then(|root| std::fs::read_to_string(root.join(&hit.path)).ok());
    result_for_source(
        &hit.path,
        source.as_deref(),
        query,
        hit.start_line,
        hit.end_line,
        &hit.summary,
        hit.dense_similarity,
        hit.lexical_match,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn result_for_source(
    path: &str,
    source: Option<&str>,
    query: &str,
    chunk_start: u32,
    chunk_end: u32,
    summary: &str,
    dense_similarity: f64,
    lexical_match: bool,
) -> CodeSearchHit {
    let via = hit_via(dense_similarity, lexical_match);
    let Some(source) = source else {
        return CodeSearchHit {
            path: path.to_string(),
            anchor_line: chunk_start.max(1),
            start_line: chunk_start.max(1),
            end_line: chunk_end.max(chunk_start).max(1),
            symbol: None,
            via,
            dense_similarity,
            text: summary.to_string(),
            snippet: summary.to_string(),
        };
    };
    let line_count = source.lines().count() as u32;
    if line_count == 0 {
        return CodeSearchHit {
            path: path.to_string(),
            anchor_line: chunk_start.max(1),
            start_line: chunk_start.max(1),
            end_line: chunk_end.max(chunk_start).max(1),
            symbol: None,
            via,
            dense_similarity,
            text: summary.to_string(),
            snippet: summary.to_string(),
        };
    }
    let chunk_start = chunk_start.clamp(1, line_count);
    let chunk_end = chunk_end.max(chunk_start).min(line_count);

    let terms = query_terms_without_noise(query);
    let identifiers = code_tokenize::extract_identifiers(query);
    let term_anchor = best_query_anchor(source, chunk_start, chunk_end, &terms, &identifiers);

    let anchor_line = if let Some((line, _)) = term_anchor {
        line
    } else {
        let probe = first_informative_non_symbol_line(source, chunk_start, chunk_end)
            .unwrap_or(chunk_start);
        scope_at(path, source, probe, probe)
            .map(|scope| scope.start_line.clamp(chunk_start, chunk_end))
            .unwrap_or(probe)
    };

    let scope = scope_at(path, source, anchor_line, anchor_line);
    let symbol = scope
        .as_ref()
        .map(|scope| scope.chain.clone())
        .or_else(|| format_breadcrumb(&enclosing_scopes(path, source, anchor_line)));

    let (start_line, end_line) = if let Some(scope) = scope.as_ref() {
        let scope_start = scope.start_line.max(1).min(line_count);
        let scope_end = scope.end_line.max(scope_start).min(line_count);
        if scope_end.saturating_sub(scope_start) < SNIPPET_MAX_LINES {
            (scope_start, scope_end)
        } else {
            window_within(anchor_line, SNIPPET_MAX_LINES, scope_start, scope_end)
        }
    } else {
        window_within(anchor_line, SNIPPET_MAX_LINES, 1, line_count)
    };

    let snippet = bounded_snippet(source, start_line, end_line);
    let snippet = if snippet.is_empty() {
        summary.to_string()
    } else {
        snippet
    };
    let anchor_line = anchor_line.clamp(1, line_count);
    let text = bounded_snippet(source, anchor_line, anchor_line)
        .trim()
        .to_string();
    let text = if text.is_empty() {
        summary.to_string()
    } else {
        text
    };
    CodeSearchHit {
        path: path.to_string(),
        anchor_line,
        start_line,
        end_line,
        symbol,
        via,
        dense_similarity,
        text,
        snippet,
    }
}

pub fn hit_via(dense_similarity: f64, lexical_match: bool) -> String {
    match (lexical_match, dense_similarity > 0.0) {
        (true, true) => "both".to_string(),
        (true, false) => "lex".to_string(),
        (false, true) | (false, false) => "dense".to_string(),
    }
}

pub fn bounded_snippet(source: &str, start_line: u32, end_line: u32) -> String {
    let mut out = String::new();
    for (index, line) in source.lines().enumerate() {
        let line_no = index as u32 + 1;
        if line_no < start_line || line_no > end_line {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        let mut chars = line.chars();
        let kept: String = chars.by_ref().take(SNIPPET_MAX_LINE_CHARS).collect();
        out.push_str(&kept);
        if chars.next().is_some() {
            out.push_str("...");
        }
    }
    out
}

pub fn window_within(anchor: u32, max_lines: u32, low: u32, high: u32) -> (u32, u32) {
    let low = low.max(1).min(high.max(1));
    let high = high.max(low);
    let max_lines = max_lines.max(1).min(high - low + 1);
    let before = max_lines.saturating_sub(1) / 2;
    let start = anchor.saturating_sub(before).clamp(low, high);
    let end = start.saturating_add(max_lines - 1).min(high);
    let start = end.saturating_sub(max_lines - 1).max(low);
    (start, end)
}

fn query_terms_without_noise(query: &str) -> Vec<String> {
    code_tokenize::query_terms(query)
        .into_iter()
        .filter(|term| !is_query_noise(term))
        .collect()
}

fn is_query_noise(term: &str) -> bool {
    matches!(
        term,
        "a" | "an"
            | "and"
            | "are"
            | "as"
            | "at"
            | "be"
            | "by"
            | "code"
            | "do"
            | "does"
            | "find"
            | "for"
            | "from"
            | "how"
            | "in"
            | "is"
            | "it"
            | "of"
            | "on"
            | "or"
            | "that"
            | "the"
            | "this"
            | "to"
            | "where"
            | "which"
            | "with"
            | "work"
            | "works"
    )
}

fn best_query_anchor(
    source: &str,
    chunk_start: u32,
    chunk_end: u32,
    terms: &[String],
    identifiers: &[String],
) -> Option<(u32, u32)> {
    if terms.is_empty() && identifiers.is_empty() {
        return None;
    }
    let mut best: Option<(u32, u32)> = None;
    for (index, line) in source.lines().enumerate() {
        let line_no = index as u32 + 1;
        if line_no < chunk_start || line_no > chunk_end || !is_informative_line(line) {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let line_terms: HashSet<String> = code_tokenize::query_terms(line).into_iter().collect();
        let mut score = 0u32;
        for term in terms {
            if line_terms.contains(term) {
                score = score.saturating_add(2);
            } else if term.len() >= 4 && lower.contains(term) {
                score = score.saturating_add(1);
            }
        }
        for identifier in identifiers {
            if line_terms.contains(identifier) || lower.contains(identifier) {
                score = score.saturating_add(8);
            }
        }
        if is_comment_line(line) {
            score /= 2;
        }
        if score > 0 && best.is_none_or(|(_, best_score)| score > best_score) {
            best = Some((line_no, score));
        }
    }
    best
}

fn first_informative_non_symbol_line(source: &str, start: u32, end: u32) -> Option<u32> {
    let mut first_informative = None;
    let mut first_comment = None;
    for (index, line) in source.lines().enumerate() {
        let line_no = index as u32 + 1;
        if line_no < start || line_no > end || !is_informative_line(line) {
            continue;
        }
        first_informative.get_or_insert(line_no);
        if is_comment_line(line) {
            first_comment.get_or_insert(line_no);
            continue;
        }
        if !is_symbol_line(line) {
            return Some(line_no);
        }
    }
    first_comment.or(first_informative)
}

fn is_informative_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    !trimmed
        .chars()
        .all(|ch| ch.is_ascii_punctuation() || ch.is_whitespace())
}

fn is_comment_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with('#')
        || trimmed.starts_with("--")
}

fn is_symbol_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    let mut words = trimmed.split_whitespace();
    let Some(mut first) = words.next() else {
        return false;
    };
    while matches!(
        first,
        "pub"
            | "pub(crate)"
            | "public"
            | "private"
            | "protected"
            | "async"
            | "static"
            | "export"
            | "unsafe"
            | "const"
    ) {
        let Some(next) = words.next() else {
            return false;
        };
        first = next;
    }
    matches!(
        first,
        "fn" | "def"
            | "function"
            | "class"
            | "struct"
            | "enum"
            | "trait"
            | "impl"
            | "interface"
            | "namespace"
            | "module"
            | "mod"
            | "type"
            | "record"
            | "union"
            | "macro"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_anchor_uses_relevant_source_line_and_ast_symbol() {
        let mut source = String::from("pub fn outer() {\n");
        for i in 0..40 {
            source.push_str(&format!("    let filler_{i} = {i};\n"));
        }
        source.push_str("    let auth_token = compute_auth_token();\n");
        source.push_str("    consume(auth_token);\n}\n");
        let hit = result_for_source(
            "src/auth.rs",
            Some(&source),
            "compute_auth_token",
            1,
            44,
            "pub fn outer() {",
            0.0,
            true,
        );
        assert_eq!(hit.anchor_line, 42);
        assert_eq!(hit.text, "let auth_token = compute_auth_token();");
        assert_eq!(hit.via, "lex");
        assert!(hit.snippet.contains("compute_auth_token"), "{hit:?}");
        assert!((hit.end_line - hit.start_line + 1) <= SNIPPET_MAX_LINES);
        assert!(hit.start_line <= hit.anchor_line && hit.anchor_line <= hit.end_line);
        assert!(
            hit.symbol
                .as_deref()
                .unwrap_or_default()
                .contains("fn outer")
        );
    }

    #[test]
    fn long_ast_scope_is_centered_on_the_relevant_anchor_and_capped() {
        let mut source = String::from("pub fn wide() {\n");
        for i in 0..80 {
            source.push_str(&format!("    let filler_{i} = {i};\n"));
        }
        source.push_str("    let requested_anchor = auth_middleware();\n");
        source.push_str("}\n");
        let hit = result_for_source(
            "src/wide.rs",
            Some(&source),
            "auth_middleware",
            1,
            83,
            "pub fn wide() {",
            0.0,
            true,
        );
        assert_eq!(hit.anchor_line, 82);
        assert!((hit.end_line - hit.start_line + 1) <= SNIPPET_MAX_LINES);
        assert!(hit.start_line <= hit.anchor_line && hit.anchor_line <= hit.end_line);
    }
}
