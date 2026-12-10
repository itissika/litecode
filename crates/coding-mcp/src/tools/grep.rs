use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grep::regex::RegexMatcherBuilder;
use grep::searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkMatch};
use ignore::WalkBuilder;
use serde::Serialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::bridges::ScopeEnricher;
use crate::fs_util::{display_path, path_sort_key, resolve_path};
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::glob::PathGlob;
use crate::tools::{ClampNote, ToolContext, clamp_i64};

pub const DEFAULT_GREP_LIMIT: usize = 40;
pub const MAX_GREP_LIMIT: usize = 100;
pub const MAX_CONTEXT_LINES: usize = 10;
pub const MAX_MATCH_LINE_CHARS: usize = 500;
/// ~8K tokens conservative serialized payload cap.
pub const MAX_GREP_DATA_BYTES: usize = 32_000;

#[derive(Clone)]
struct ContextLine {
    line: u32,
    text: String,
}

#[derive(Clone)]
struct RawHit {
    abs_path: PathBuf,
    path: String,
    line: u32,
    text: String,
    before: Vec<ContextLine>,
    after: Vec<ContextLine>,
    scope: Option<String>,
}

#[derive(Serialize)]
struct GrepHitRow {
    path: String,
    line: u32,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
}

#[derive(Serialize)]
struct GrepOutput {
    hits: Vec<GrepHitRow>,
    truncated: bool,
    at_limit_cap: bool,
    context_omitted: bool,
    output_capped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    empty_reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    clamped: Vec<ClampNote>,
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "grep".into(),
        title: "Search File Contents".into(),
        description: "Fast ripgrep-based bounded content search across files, returning flat hits with optional context and enclosing scope breadcrumbs.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Regular expression (or plain text when literal=true)."
                },
                "path": {
                    "type": "string",
                    "description": "File or directory to search (default: workspace root)."
                },
                "glob": {
                    "type": "string",
                    "description": "Comma-separated include/exclude file globs (prefix with '!' to exclude, e.g. '*.rs,!target/**')."
                },
                "ignore_case": {
                    "type": "boolean",
                    "description": "Case-insensitive search (default: false)."
                },
                "literal": {
                    "type": "boolean",
                    "description": "Treat pattern as a literal string rather than regex (default: false)."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_GREP_LIMIT,
                    "description": "Maximum number of hits to return (default: 40, max: 100)."
                },
                "before": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CONTEXT_LINES,
                    "description": "Number of context lines before each match (0..=10)."
                },
                "after": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CONTEXT_LINES,
                    "description": "Number of context lines after each match (0..=10)."
                }
            },
            "required": ["pattern"],
            "additionalProperties": false
        }),
        output_schema: json!({
            "type": "object",
            "properties": {
                "hits": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "line": { "type": "integer", "minimum": 1 },
                            "text": { "type": "string" },
                            "scope": { "type": "string" }
                        },
                        "required": ["path", "line", "text"],
                        "additionalProperties": false
                    }
                },
                "truncated": { "type": "boolean" },
                "at_limit_cap": { "type": "boolean" },
                "context_omitted": { "type": "boolean" },
                "output_capped": { "type": "boolean" },
                "empty_reason": {
                    "type": "string",
                    "enum": ["no_match", "no_files", "glob_no_files"]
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
            "required": ["hits", "truncated", "at_limit_cap", "context_omitted", "output_capped"],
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

struct GrepArgs {
    pattern: String,
    path: Option<String>,
    include: Vec<PathGlob>,
    exclude: Vec<PathGlob>,
    has_glob: bool,
    ignore_case: bool,
    literal: bool,
    limit: usize,
    before: usize,
    after: usize,
    clamped: Vec<ClampNote>,
}

fn parse_args(args: &Value) -> Result<GrepArgs, String> {
    let pattern = match args.get("pattern").and_then(Value::as_str) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return Err("parameter 'pattern' must be a non-empty string".into()),
    };
    let ignore_case = match args.get("ignore_case") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err("parameter 'ignore_case' must be a boolean".into()),
    };
    let literal = match args.get("literal") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err("parameter 'literal' must be a boolean".into()),
    };
    let path = match args.get("path") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => Some(s.clone()),
        _ => return Err("parameter 'path' must be a string".into()),
    };

    let mut include = Vec::new();
    let mut exclude = Vec::new();
    let mut has_glob = false;
    match args.get("glob") {
        None | Some(Value::Null) => {}
        Some(Value::String(raw)) if raw.trim().is_empty() => {}
        Some(Value::String(raw)) => {
            has_glob = true;
            for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(neg) = part.strip_prefix('!') {
                    exclude.push(PathGlob::compile(neg)?);
                } else {
                    include.push(PathGlob::compile(part)?);
                }
            }
        }
        _ => return Err("parameter 'glob' must be a string".into()),
    }

    if !literal {
        if let Err(e) = regex::RegexBuilder::new(&pattern)
            .case_insensitive(ignore_case)
            .build()
        {
            return Err(format!(
                "invalid regular expression: {e}; pass literal: true for plain-text search"
            ));
        }
    }

    let mut clamped = Vec::new();
    let limit = clamp_i64(args, "limit", 1, MAX_GREP_LIMIT as i64, &mut clamped)?
        .map_or(DEFAULT_GREP_LIMIT, |v| v as usize);
    let before = clamp_i64(args, "before", 0, MAX_CONTEXT_LINES as i64, &mut clamped)?
        .map_or(0, |v| v as usize);
    let after = clamp_i64(args, "after", 0, MAX_CONTEXT_LINES as i64, &mut clamped)?
        .map_or(0, |v| v as usize);

    Ok(GrepArgs {
        pattern,
        path,
        include,
        exclude,
        has_glob,
        ignore_case,
        literal,
        limit,
        before,
        after,
        clamped,
    })
}

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let opts = match parse_args(&args) {
        Ok(o) => o,
        Err(e) => return ToolCallOutcome::err(e),
    };

    let search_root = match &opts.path {
        Some(p) => match resolve_path(&ctx.workspace_root, p) {
            Ok(resolved) => resolved,
            Err(e) => return ToolCallOutcome::err(e),
        },
        None => ctx.workspace_root.clone(),
    };

    if !search_root.exists() {
        return ToolCallOutcome::err(format!("path does not exist: {}", search_root.display()));
    }

    let workspace_root = ctx.workspace_root.clone();
    let enricher = Arc::clone(&ctx.bridges.scope_enricher);
    let cancel = ctx.cancel.clone();

    let res = tokio::task::spawn_blocking(move || {
        run_grep(&workspace_root, &search_root, &opts, enricher.as_ref(), &cancel)
    })
    .await;

    match res {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(e)) => ToolCallOutcome::err(e),
        Err(e) => ToolCallOutcome::err(format!("grep worker failed: {e}")),
    }
}

fn run_grep(
    workspace_root: &Path,
    search_root: &Path,
    opts: &GrepArgs,
    enricher: &dyn ScopeEnricher,
    cancel: &CancellationToken,
) -> Result<ToolCallOutcome, String> {
    let candidates = collect_candidates(workspace_root, search_root, opts, cancel)?;
    if candidates.is_empty() {
        let empty_reason = if opts.has_glob {
            Some("glob_no_files")
        } else {
            Some("no_files")
        };
        let out = GrepOutput {
            hits: Vec::new(),
            truncated: false,
            at_limit_cap: false,
            context_omitted: false,
            output_capped: false,
            empty_reason,
            clamped: opts.clamped.clone(),
        };
        return Ok(ToolCallOutcome::ok(
            "No files to search.",
            serde_json::to_value(out).unwrap(),
        ));
    }

    let matcher = RegexMatcherBuilder::new()
        .fixed_strings(opts.literal)
        .case_insensitive(opts.ignore_case)
        .build(&opts.pattern)
        .map_err(|e| format!("invalid pattern: {e}"))?;

    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .line_number(true)
        .before_context(opts.before)
        .after_context(opts.after)
        .build();

    let target = opts.limit + 1;
    let mut hits: Vec<RawHit> = Vec::new();
    for (abs_path, display) in &candidates {
        if cancel.is_cancelled() {
            return Err("grep cancelled".into());
        }
        if hits.len() >= target {
            break;
        }
        let remaining = target - hits.len();
        let mut sink = FileSink {
            abs_path: abs_path.clone(),
            display: display.clone(),
            remaining,
            cancel,
            pending_before: Vec::new(),
            hits: Vec::new(),
        };
        let _ = searcher.search_path(&matcher, abs_path, &mut sink);
        if cancel.is_cancelled() {
            return Err("grep cancelled".into());
        }
        hits.extend(sink.hits);
    }

    let mut truncated = hits.len() > opts.limit;
    if truncated {
        hits.truncate(opts.limit);
    }
    let at_limit_cap = truncated && opts.limit >= MAX_GREP_LIMIT;

    // Enrich kept hits with optional enclosing scope breadcrumbs (reading each matched file once).
    let mut file_cache: HashMap<PathBuf, Option<String>> = HashMap::new();
    for hit in &mut hits {
        let content_opt = file_cache
            .entry(hit.abs_path.clone())
            .or_insert_with(|| std::fs::read_to_string(&hit.abs_path).ok());
        if let Some(content) = content_opt.as_deref() {
            hit.scope = enricher.enclosing_scope(&hit.path, content, hit.line);
        }
    }

    let empty_reason = hits.is_empty().then_some("no_match");
    let with_context = opts.before > 0 || opts.after > 0;
    let mut context_omitted = false;
    let mut output_capped = false;

    let mut rows = build_rows(&hits, with_context);
    if with_context && serialized_bytes(&rows) > MAX_GREP_DATA_BYTES {
        context_omitted = true;
        truncated = true;
        rows = build_rows(&hits, false);
    }
    if serialized_bytes(&rows) > MAX_GREP_DATA_BYTES {
        while rows.len() > 1 && serialized_bytes(&rows) > MAX_GREP_DATA_BYTES {
            rows.pop();
        }
        output_capped = true;
        truncated = true;
    }

    let summary = if rows.is_empty() {
        format!("No matches for '{}'.", opts.pattern)
    } else {
        let mut lines: Vec<String> = rows
            .iter()
            .map(|r| match &r.scope {
                Some(sc) => format!("{}:{} [{}] {}", r.path, r.line, sc, r.text),
                None => format!("{}:{} {}", r.path, r.line, r.text),
            })
            .collect();
        if truncated {
            lines.push(format!("... (results truncated at {} hits)", rows.len()));
        }
        lines.join("\n")
    };

    let out = GrepOutput {
        hits: rows,
        truncated,
        at_limit_cap,
        context_omitted,
        output_capped,
        empty_reason,
        clamped: opts.clamped.clone(),
    };
    Ok(ToolCallOutcome::ok(
        summary,
        serde_json::to_value(out).unwrap(),
    ))
}

fn collect_candidates(
    workspace_root: &Path,
    search_root: &Path,
    opts: &GrepArgs,
    cancel: &CancellationToken,
) -> Result<Vec<(PathBuf, String)>, String> {
    if search_root.is_file() {
        let disp = display_path(workspace_root, search_root);
        let name = search_root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&disp);
        if glob_allows(name, &opts.include, &opts.exclude)
            || glob_allows(&disp, &opts.include, &opts.exclude)
        {
            return Ok(vec![(search_root.to_path_buf(), disp)]);
        }
        return Ok(Vec::new());
    }

    let mut builder = WalkBuilder::new(search_root);
    builder
        .hidden(false)
        .parents(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .ignore(true)
        .require_git(false);
    builder.filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        if entry.file_type().is_some_and(|ft| ft.is_dir()) {
            let name = entry.file_name().to_string_lossy();
            if name == ".git" || name == "node_modules" || name == ".litecode" {
                return false;
            }
        }
        true
    });

    let mut out = Vec::new();
    for entry in builder.build() {
        if cancel.is_cancelled() {
            return Err("grep cancelled".into());
        }
        let Ok(entry) = entry else {
            continue;
        };
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(search_root)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if !glob_allows(&rel, &opts.include, &opts.exclude) {
            continue;
        }
        let disp = display_path(workspace_root, entry.path());
        out.push((entry.path().to_path_buf(), disp));
    }
    out.sort_by(|a, b| path_sort_key(&a.1).cmp(&path_sort_key(&b.1)));
    Ok(out)
}

fn glob_allows(rel: &str, include: &[PathGlob], exclude: &[PathGlob]) -> bool {
    if exclude.iter().any(|g| g.matches(rel)) {
        return false;
    }
    if include.is_empty() {
        true
    } else {
        include.iter().any(|g| g.matches(rel))
    }
}

struct FileSink<'a> {
    abs_path: PathBuf,
    display: String,
    remaining: usize,
    cancel: &'a CancellationToken,
    pending_before: Vec<ContextLine>,
    hits: Vec<RawHit>,
}

impl Sink for FileSink<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _searcher: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        if self.cancel.is_cancelled() {
            return Ok(false);
        }
        let line = mat.line_number().unwrap_or(1) as u32;
        let text = cap_match_line(&String::from_utf8_lossy(mat.bytes()));
        let before = std::mem::take(&mut self.pending_before);
        self.hits.push(RawHit {
            abs_path: self.abs_path.clone(),
            path: self.display.clone(),
            line,
            text,
            before,
            after: Vec::new(),
            scope: None,
        });
        Ok(self.hits.len() < self.remaining)
    }

    fn context(
        &mut self,
        _searcher: &Searcher,
        ctx: &SinkContext<'_>,
    ) -> Result<bool, Self::Error> {
        if self.cancel.is_cancelled() {
            return Ok(false);
        }
        let line = ctx.line_number().unwrap_or(1) as u32;
        let text = cap_match_line(&String::from_utf8_lossy(ctx.bytes()));
        match ctx.kind() {
            grep::searcher::SinkContextKind::Before => {
                self.pending_before.push(ContextLine { line, text });
            }
            grep::searcher::SinkContextKind::After => {
                if let Some(last) = self.hits.last_mut() {
                    last.after.push(ContextLine { line, text });
                }
            }
            grep::searcher::SinkContextKind::Other => {}
        }
        Ok(true)
    }

    fn context_break(&mut self, _searcher: &Searcher) -> Result<bool, Self::Error> {
        self.pending_before.clear();
        Ok(true)
    }
}

fn cap_match_line(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    let mut chars = trimmed.chars();
    let kept: String = chars.by_ref().take(MAX_MATCH_LINE_CHARS).collect();
    let omitted = chars.count();
    if omitted > 0 {
        format!("{kept}... [+{omitted} chars]")
    } else {
        kept
    }
}

fn build_rows(hits: &[RawHit], with_context: bool) -> Vec<GrepHitRow> {
    hits.iter()
        .map(|h| {
            let text = if with_context && !(h.before.is_empty() && h.after.is_empty()) {
                format_context_block(h)
            } else {
                h.text.clone()
            };
            GrepHitRow {
                path: h.path.clone(),
                line: h.line,
                text,
                scope: h.scope.clone(),
            }
        })
        .collect()
}

fn format_context_block(hit: &RawHit) -> String {
    let mut out = String::new();
    for line in &hit.before {
        out.push_str(&format_block_row(line.line, '-', &line.text));
        out.push('\n');
    }
    out.push_str(&format_block_row(hit.line, ':', &hit.text));
    for line in &hit.after {
        out.push('\n');
        out.push_str(&format_block_row(line.line, '+', &line.text));
    }
    out
}

fn format_block_row(line: u32, marker: char, text: &str) -> String {
    if text.is_empty() {
        format!("{line}{marker}")
    } else {
        format!("{line}{marker} {text}")
    }
}

fn serialized_bytes(rows: &[GrepHitRow]) -> usize {
    serde_json::to_string(rows).map_or(0, |s| s.len())
}
