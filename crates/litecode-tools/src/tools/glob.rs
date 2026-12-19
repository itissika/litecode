use std::path::Path;

use glob::{MatchOptions, Pattern};
use ignore::WalkBuilder;
use serde::Serialize;
use serde_json::{Value, json};

use crate::fs_util::{SearchExcludes, display_path, sort_paths_deterministically};
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::{ClampNote, ToolContext, clamp_i64};

pub const DEFAULT_GLOB_LIMIT: usize = 500;
pub const MAX_GLOB_LIMIT: usize = 5_000;

#[derive(Serialize)]
struct GlobOutput {
    paths: Vec<String>,
    total: usize,
    has_more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    empty_reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    clamped: Vec<ClampNote>,
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "glob".into(),
        title: "Find Files by Glob".into(),
        description: "Fast gitignore-aware file discovery matching a glob pattern (e.g. '**/*.rs', '*.ts', 'src/**/mod.rs').".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Glob pattern to match file paths against."
                },
                "path": {
                    "type": "string",
                    "description": "Base directory to search (default: workspace root)."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of paths to return (default: 500, max: 5000)."
                },
                "no_ignore": {
                    "type": "boolean",
                    "description": "If true, include gitignored files (default: false)."
                }
            },
            "required": ["pattern"],
            "additionalProperties": false
        }),
        output_schema: Some(json!({
            "type": "object",
            "properties": {
                "paths": {
                    "type": "array",
                    "items": { "type": "string" }
                },
                "total": { "type": "integer", "minimum": 0 },
                "has_more": { "type": "boolean" },
                "empty_reason": {
                    "type": "string",
                    "enum": ["no_match", "not_found", "not_a_directory", "invalid_pattern", "outside_sandbox"]
                },
                "notice": { "type": "string" },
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
            "required": ["paths", "total", "has_more"],
            "additionalProperties": false
        })),
        annotations: ToolAnnotations {
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
    }
}

const MAX_BRACE_EXPANSIONS: usize = 64;

struct CompiledPattern {
    raw: String,
    primary: Pattern,
    stripped_doublestar: Option<Pattern>,
    basename_only: bool,
}

impl CompiledPattern {
    fn compile(norm: String, raw_input: &str) -> Result<Self, String> {
        if norm.is_empty() {
            return Err("glob pattern must not be empty".into());
        }
        let primary = Pattern::new(&norm).map_err(|e| format!("invalid glob '{raw_input}': {e}"))?;
        let stripped_doublestar = norm
            .strip_prefix("**/")
            .and_then(|rest| Pattern::new(rest).ok());
        let basename_only = !norm.contains('/');
        Ok(Self {
            raw: norm,
            primary,
            stripped_doublestar,
            basename_only,
        })
    }

    fn matches(&self, rel_slash: &str) -> bool {
        let opts = MatchOptions {
            case_sensitive: true,
            require_literal_separator: false,
            require_literal_leading_dot: false,
        };
        if self.raw == "**/*" || self.raw == "*" {
            return true;
        }
        if self.primary.matches_with(rel_slash, opts) {
            return true;
        }
        if let Some(alt) = &self.stripped_doublestar
            && alt.matches_with(rel_slash, opts)
        {
            return true;
        }
        if self.basename_only {
            let name = rel_slash.rsplit('/').next().unwrap_or(rel_slash);
            if self.primary.matches_with(name, opts) {
                return true;
            }
        }
        false
    }
}

pub struct PathGlob {
    variants: Vec<CompiledPattern>,
}

impl PathGlob {
    pub fn compile(raw: &str) -> Result<Self, String> {
        let norm = normalize_glob(raw);
        if norm.is_empty() {
            return Err("glob pattern must not be empty".into());
        }
        let expanded = expand_braces(&norm, raw)?;
        let mut variants = Vec::with_capacity(expanded.len());
        for pat in expanded {
            variants.push(CompiledPattern::compile(pat, raw)?);
        }
        Ok(Self { variants })
    }

    pub fn matches(&self, rel_slash: &str) -> bool {
        self.variants.iter().any(|v| v.matches(rel_slash))
    }
}

/// Split a comma-separated glob list without splitting inside `{...}` braces.
pub fn split_glob_list(raw: &str) -> Result<Vec<&str>, String> {
    let mut parts = Vec::new();
    let mut depth: usize = 0;
    let mut start: usize = 0;
    for (idx, ch) in raw.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                if depth == 0 {
                    return Err(format!("invalid glob '{raw}': unmatched '}}'"));
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                let seg = raw[start..idx].trim();
                if !seg.is_empty() {
                    parts.push(seg);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(format!("invalid glob '{raw}': unclosed '{{'"));
    }
    let tail = raw[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    Ok(parts)
}

fn expand_braces(pattern: &str, raw_input: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    expand_braces_into(pattern, raw_input, &mut out)?;
    Ok(out)
}

fn expand_braces_into(pattern: &str, raw_input: &str, out: &mut Vec<String>) -> Result<(), String> {
    let Some(open) = pattern.find('{') else {
        if pattern.contains('}') {
            return Err(format!("invalid glob '{raw_input}': unmatched '}}'"));
        }
        if out.len() >= MAX_BRACE_EXPANSIONS {
            return Err(format!(
                "invalid glob '{raw_input}': brace expansion exceeds {MAX_BRACE_EXPANSIONS} patterns"
            ));
        }
        out.push(pattern.to_string());
        return Ok(());
    };

    if pattern[..open].contains('}') {
        return Err(format!("invalid glob '{raw_input}': unmatched '}}'"));
    }

    let mut depth: usize = 0;
    let mut close: Option<usize> = None;
    let mut commas = Vec::new();
    for (rel_idx, ch) in pattern[open..].char_indices() {
        let abs_idx = open + rel_idx;
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(abs_idx);
                    break;
                }
            }
            ',' if depth == 1 => commas.push(abs_idx),
            _ => {}
        }
    }
    let Some(close) = close else {
        return Err(format!("invalid glob '{raw_input}': unclosed '{{'"));
    };

    let prefix = &pattern[..open];
    let suffix = &pattern[close + 1..];
    let mut seg_start = open + 1;
    for comma in commas.into_iter().chain(std::iter::once(close)) {
        let alt = &pattern[seg_start..comma];
        let mut candidate = String::with_capacity(prefix.len() + alt.len() + suffix.len());
        candidate.push_str(prefix);
        candidate.push_str(alt);
        candidate.push_str(suffix);
        expand_braces_into(&candidate, raw_input, out)?;
        seg_start = comma + 1;
    }
    Ok(())
}

pub fn normalize_glob(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    s
}

pub fn pattern_reaches_parent(pattern: &str) -> bool {
    let norm = normalize_glob(pattern);
    norm == ".." || norm.starts_with("../") || norm.contains("/../") || norm.ends_with("/..")
}

fn is_literal_path_pattern(pattern: &str) -> bool {
    let norm = normalize_glob(pattern);
    norm.contains('/')
        && !norm
            .bytes()
            .any(|b| matches!(b, b'*' | b'?' | b'[' | b']' | b'{' | b'}' | b'!'))
}

fn soft_empty_glob(
    empty_reason: &'static str,
    notice: Option<String>,
    summary: String,
    clamped: Vec<ClampNote>,
) -> ToolCallOutcome {
    let out = GlobOutput {
        paths: Vec::new(),
        total: 0,
        has_more: false,
        empty_reason: Some(empty_reason),
        notice,
        clamped,
    };
    ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
}

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let pattern = match args.get("pattern").and_then(Value::as_str) {
        Some(p) if !p.trim().is_empty() => p.to_string(),
        _ => return ToolCallOutcome::err("parameter 'pattern' must be a non-empty string"),
    };
    let no_ignore = match args.get("no_ignore") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        _ => return ToolCallOutcome::err("parameter 'no_ignore' must be a boolean"),
    };
    let mut clamped = Vec::new();
    let limit = match clamp_i64(&args, "limit", 1, MAX_GLOB_LIMIT as i64, &mut clamped) {
        Ok(Some(v)) => v as usize,
        Ok(None) => DEFAULT_GLOB_LIMIT,
        Err(e) => return ToolCallOutcome::err(e),
    };
    let raw_path = match args.get("path") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => Some(s.as_str()),
        _ => return ToolCallOutcome::err("parameter 'path' must be a string"),
    };

    if pattern_reaches_parent(&pattern) {
        let msg = format!("pattern '{pattern}' reaches outside the search directory");
        return soft_empty_glob("invalid_pattern", Some(msg.clone()), msg, clamped);
    }
    let matcher = match PathGlob::compile(&pattern) {
        Ok(m) => m,
        Err(e) => return soft_empty_glob("invalid_pattern", Some(e.clone()), e, clamped),
    };

    let search_root = match raw_path {
        None => ctx.workspace_root.clone(),
        Some(s) => match crate::fs_util::resolve_path_sandboxed(
            &ctx.workspace_root,
            s,
            ctx.config.sandbox,
        ) {
            Ok(p) => p,
            Err(e) => return soft_empty_glob("outside_sandbox", Some(e.clone()), e, clamped),
        },
    };

    if !search_root.exists() {
        let shown = display_path(&ctx.workspace_root, &search_root);
        return soft_empty_glob("not_found", None, format!("Path does not exist: {shown}"), clamped);
    }
    if !search_root.is_dir() {
        let shown = display_path(&ctx.workspace_root, &search_root);
        let out = GlobOutput {
            paths: Vec::new(),
            total: 0,
            has_more: false,
            empty_reason: Some("not_a_directory"),
            notice: None,
            clamped,
        };
        return ToolCallOutcome::ok(
            format!("Path is not a directory: {shown}"),
            serde_json::to_value(out).unwrap(),
        );
    }

    // O(1) fast path for exact file patterns without glob metacharacters.
    if is_literal_path_pattern(&pattern) {
        let norm = normalize_glob(&pattern);
        let trimmed = norm.trim_end_matches('/');
        let mut hits = Vec::new();
        if !trimmed.is_empty() && !norm.ends_with('/') {
            let candidate = search_root.join(trimmed);
            if candidate.is_file() {
                hits.push(display_path(&ctx.workspace_root, &candidate));
            }
        }
        let total = hits.len();
        let empty_reason = hits.is_empty().then_some("no_match");
        let summary = if hits.is_empty() {
            format!("No files matched '{pattern}'.")
        } else {
            hits.join("\n")
        };
        let out = GlobOutput {
            paths: hits,
            total,
            has_more: false,
            empty_reason,
            notice: None,
            clamped,
        };
        return ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap());
    }

    let workspace_root = ctx.workspace_root.clone();
    let cancel = ctx.cancel.clone();

    let walk_res = tokio::task::spawn_blocking(move || {
        walk_glob(&workspace_root, &search_root, &matcher, no_ignore, &cancel)
    })
    .await;

    let mut hits = match walk_res {
        Ok(Ok(hits)) => hits,
        Ok(Err(e)) => return ToolCallOutcome::err(e),
        Err(e) => return ToolCallOutcome::err(format!("glob worker failed: {e}")),
    };

    sort_paths_deterministically(&mut hits);
    let total = hits.len();
    let has_more = total > limit;
    if has_more {
        hits.truncate(limit);
    }
    let empty_reason = hits.is_empty().then_some("no_match");

    let summary = if hits.is_empty() {
        format!("No files matched '{pattern}'.")
    } else if has_more {
        format!(
            "{}\n... ({} more files; total={total})",
            hits.join("\n"),
            total - hits.len()
        )
    } else {
        hits.join("\n")
    };

    let out = GlobOutput {
        paths: hits,
        total,
        has_more,
        empty_reason,
        notice: None,
        clamped,
    };
    ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
}

fn walk_glob(
    workspace_root: &Path,
    search_root: &Path,
    matcher: &PathGlob,
    no_ignore: bool,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Vec<String>, String> {
    let mut builder = WalkBuilder::new(search_root);
    builder
        .hidden(false)
        .parents(true)
        .git_ignore(!no_ignore)
        .git_global(!no_ignore)
        .git_exclude(!no_ignore)
        .ignore(!no_ignore)
        .require_git(false);

    let skip_noisy = !no_ignore;
    let search_excludes = if skip_noisy {
        SearchExcludes::load(workspace_root)
    } else {
        SearchExcludes::default()
    };
    let ws_root_owned = workspace_root.to_path_buf();
    builder.filter_entry(move |entry| {
        if entry.depth() == 0 {
            return true;
        }
        let name = entry.file_name().to_string_lossy();
        if entry.file_type().is_some_and(|ft| ft.is_dir()) {
            if name == ".git" {
                return false;
            }
            if skip_noisy && (name == "node_modules" || name == ".litecode") {
                return false;
            }
        }
        if skip_noisy {
            let rel_ws = entry
                .path()
                .strip_prefix(&ws_root_owned)
                .ok()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            if search_excludes.is_excluded(&rel_ws, &name) {
                return false;
            }
        }
        true
    });

    let mut hits = Vec::new();
    for entry in builder.build() {
        if cancel.is_cancelled() {
            return Err("glob cancelled".into());
        }
        let Ok(entry) = entry else {
            continue;
        };
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let rel_to_search = entry
            .path()
            .strip_prefix(search_root)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if rel_to_search.is_empty() {
            continue;
        }
        if matcher.matches(&rel_to_search) {
            hits.push(display_path(workspace_root, entry.path()));
        }
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::{PathGlob, split_glob_list};

    #[test]
    fn path_glob_expands_braces_and_nested_braces() {
        let g = PathGlob::compile("*.{ts,tsx,css}").unwrap();
        assert!(g.matches("src/App.tsx"));
        assert!(g.matches("src/a.ts"));
        assert!(g.matches("theme/settings.css"));
        assert!(!g.matches("src/lib.rs"));

        let nested = PathGlob::compile("src/**/*.{spec,{unit,e2e}.test}.{ts,tsx}").unwrap();
        assert!(nested.matches("src/a/foo.spec.ts"));
        assert!(nested.matches("src/a/foo.unit.test.tsx"));
        assert!(nested.matches("src/a/foo.e2e.test.ts"));
        assert!(!nested.matches("src/a/foo.int.test.ts"));
    }

    #[test]
    fn split_glob_list_keeps_brace_commas_intact() {
        let parts = split_glob_list("*.{ts,tsx}, !*.{test,spec}.ts, src/**/*.css").unwrap();
        assert_eq!(parts, vec!["*.{ts,tsx}", "!*.{test,spec}.ts", "src/**/*.css"]);
    }

    #[test]
    fn brace_errors_are_rejected_explicitly() {
        assert!(split_glob_list("*.{ts,tsx").is_err());
        assert!(split_glob_list("*.ts,tsx}").is_err());
        assert!(PathGlob::compile("*.{ts,tsx").is_err());
        assert!(PathGlob::compile("a}b").is_err());
        assert!(PathGlob::compile("{a,b}{c,d}{e,f}{g,h}{i,j}{k,l}{m,n}").is_err());
    }
}

