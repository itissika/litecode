use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grep::matcher::Matcher;
use grep::regex::{RegexMatcher, RegexMatcherBuilder};
use grep::searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkMatch};
use ignore::WalkBuilder;
use serde::Serialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::bridges::ScopeEnricher;
use crate::fs_util::{SearchExcludes, display_path, path_sort_key};
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::glob::{PathGlob, split_glob_list};
use crate::tools::{ClampNote, ToolContext, clamp_i64};

pub const DEFAULT_GREP_LIMIT: usize = 40;
pub const MAX_GREP_LIMIT: usize = 200;
pub const DEFAULT_GREP_FILES_LIMIT: usize = 200;
pub const MAX_GREP_FILES_LIMIT: usize = 500;
pub const MAX_CONTEXT_LINES: usize = 40;
pub const MAX_MATCH_LINE_CHARS: usize = 500;
/// ~8K tokens conservative serialized payload cap.
pub const MAX_GREP_DATA_BYTES: usize = 32_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutputMode {
    Content,
    Files,
}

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
struct GrepFileRow {
    path: String,
    match_count: usize,
}

#[derive(Serialize)]
struct GrepOutput {
    hits: Vec<GrepHitRow>,
    has_more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    empty_reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    clamped: Vec<ClampNote>,
}

#[derive(Serialize)]
struct GrepFilesOutput {
    files: Vec<GrepFileRow>,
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
        name: "grep".into(),
        title: "Search File Contents".into(),
        description: "Fast bounded content search respecting .gitignore. Returns hits sorted by path with optional context and enclosing scope.".into(),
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
                    "description": "Comma-separated include/exclude globs relative to path; supports {a,b} braces and '!' exclusion (e.g. '*.{ts,tsx},!*.test.*')."
                },
                "ignore_case": {
                    "type": "boolean",
                    "description": "Case-insensitive search (default: false)."
                },
                "literal": {
                    "type": "boolean",
                    "description": "Treat pattern as a literal string rather than regex (default: false)."
                },
                "no_ignore": {
                    "type": "boolean",
                    "description": "If true, search gitignored files and node_modules (default: false)."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum results to return (content: default 40, max: 200; files: default 200, max: 500)."
                },
                "output_mode": {
                    "type": "string",
                    "enum": ["content", "files"],
                    "description": "Result mode: 'content' (default, matching lines) or 'files' (deduplicated file list with match counts)."
                },
                "before": {
                    "type": "integer",
                    "description": "Context lines before each match (default: 0, max: 40)."
                },
                "after": {
                    "type": "integer",
                    "description": "Context lines after each match (default: 0, max: 40)."
                }
            },
            "required": ["pattern"],
            "additionalProperties": false
        }),
        output_schema: Some(json!({
            "oneOf": [
                {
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
                        "has_more": { "type": "boolean" },
                        "empty_reason": {
                            "type": "string",
                            "enum": ["no_match", "no_files", "glob_no_files", "not_found", "invalid_pattern", "invalid_glob", "outside_sandbox"]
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
                    "required": ["hits", "has_more"],
                    "additionalProperties": false
                },
                {
                    "type": "object",
                    "properties": {
                        "files": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "path": { "type": "string" },
                                    "match_count": { "type": "integer", "minimum": 1 }
                                },
                                "required": ["path", "match_count"],
                                "additionalProperties": false
                            }
                        },
                        "has_more": { "type": "boolean" },
                        "empty_reason": {
                            "type": "string",
                            "enum": ["no_match", "no_files", "glob_no_files", "not_found", "invalid_pattern", "invalid_glob", "outside_sandbox"]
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
                    "required": ["files", "has_more"],
                    "additionalProperties": false
                }
            ]
        })),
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
    no_ignore: bool,
    output_mode: OutputMode,
    limit: usize,
    before: usize,
    after: usize,
    clamped: Vec<ClampNote>,
}

enum ParseArgsError {
    Hard(String),
    Soft {
        output_mode: OutputMode,
        empty_reason: &'static str,
        notice: String,
        clamped: Vec<ClampNote>,
    },
}

fn parse_args(args: &Value) -> Result<GrepArgs, ParseArgsError> {
    let pattern = match args.get("pattern").and_then(Value::as_str) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return Err(ParseArgsError::Hard("parameter 'pattern' must be a non-empty string".into())),
    };
    let ignore_case = match args.get("ignore_case") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err(ParseArgsError::Hard("parameter 'ignore_case' must be a boolean".into())),
    };
    let literal = match args.get("literal") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err(ParseArgsError::Hard("parameter 'literal' must be a boolean".into())),
    };
    let no_ignore = match args.get("no_ignore") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err(ParseArgsError::Hard("parameter 'no_ignore' must be a boolean".into())),
    };
    let path = match args.get("path") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => Some(s.clone()),
        _ => return Err(ParseArgsError::Hard("parameter 'path' must be a string".into())),
    };
    let raw_glob = match args.get("glob") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) if raw.trim().is_empty() => None,
        Some(Value::String(raw)) => Some(raw.as_str()),
        _ => return Err(ParseArgsError::Hard("parameter 'glob' must be a string".into())),
    };
    let output_mode = match args.get("output_mode") {
        None | Some(Value::Null) => OutputMode::Content,
        Some(Value::String(s)) if s == "content" => OutputMode::Content,
        Some(Value::String(s)) if s == "files" => OutputMode::Files,
        _ => return Err(ParseArgsError::Hard("parameter 'output_mode' must be 'content' or 'files'".into())),
    };

    let mut clamped = Vec::new();
    let (default_lim, max_lim) = match output_mode {
        OutputMode::Content => (DEFAULT_GREP_LIMIT, MAX_GREP_LIMIT),
        OutputMode::Files => (DEFAULT_GREP_FILES_LIMIT, MAX_GREP_FILES_LIMIT),
    };
    let limit = clamp_i64(args, "limit", 1, max_lim as i64, &mut clamped)
        .map_err(ParseArgsError::Hard)?
        .map_or(default_lim, |v| v as usize);
    let before = clamp_i64(args, "before", 0, MAX_CONTEXT_LINES as i64, &mut clamped)
        .map_err(ParseArgsError::Hard)?
        .map_or(0, |v| v as usize);
    let after = clamp_i64(args, "after", 0, MAX_CONTEXT_LINES as i64, &mut clamped)
        .map_err(ParseArgsError::Hard)?
        .map_or(0, |v| v as usize);

    let mut include = Vec::new();
    let mut exclude = Vec::new();
    let mut has_glob = false;
    if let Some(raw) = raw_glob {
        has_glob = true;
        let parts = match split_glob_list(raw) {
            Ok(p) => p,
            Err(e) => {
                return Err(ParseArgsError::Soft {
                    output_mode,
                    empty_reason: "invalid_glob",
                    notice: e,
                    clamped,
                });
            }
        };
        for part in parts {
            let compiled = if let Some(neg) = part.strip_prefix('!') {
                PathGlob::compile(neg).map(|g| exclude.push(g))
            } else {
                PathGlob::compile(part).map(|g| include.push(g))
            };
            if let Err(e) = compiled {
                return Err(ParseArgsError::Soft {
                    output_mode,
                    empty_reason: "invalid_glob",
                    notice: e,
                    clamped,
                });
            }
        }
    }

    if !literal {
        if let Err(e) = regex::RegexBuilder::new(&pattern)
            .case_insensitive(ignore_case)
            .build()
        {
            return Err(ParseArgsError::Soft {
                output_mode,
                empty_reason: "invalid_pattern",
                notice: format_regex_error(&e.to_string()),
                clamped,
            });
        }
    }

    Ok(GrepArgs {
        pattern,
        path,
        include,
        exclude,
        has_glob,
        ignore_case,
        literal,
        no_ignore,
        output_mode,
        limit,
        before,
        after,
        clamped,
    })
}

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let opts = match parse_args(&args) {
        Ok(o) => o,
        Err(ParseArgsError::Hard(e)) => return ToolCallOutcome::err(e),
        Err(ParseArgsError::Soft {
            output_mode,
            empty_reason,
            notice,
            clamped,
        }) => {
            let payload = empty_grep_payload(output_mode, Some(empty_reason), Some(notice.clone()), clamped);
            return ToolCallOutcome::ok(notice, payload);
        }
    };

    let search_root = match &opts.path {
        Some(p) => match crate::fs_util::resolve_path_sandboxed(
            &ctx.workspace_root,
            p,
            ctx.config.sandbox,
        ) {
            Ok(resolved) => resolved,
            Err(e) => {
                let payload = empty_grep_payload(
                    opts.output_mode,
                    Some("outside_sandbox"),
                    Some(e.clone()),
                    opts.clamped,
                );
                return ToolCallOutcome::ok(e, payload);
            }
        },
        None => ctx.workspace_root.clone(),
    };

    if !search_root.exists() {
        let shown = display_path(&ctx.workspace_root, &search_root);
        let payload = empty_grep_payload(opts.output_mode, Some("not_found"), None, opts.clamped);
        return ToolCallOutcome::ok(format!("Path does not exist: {shown}"), payload);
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
        let payload = empty_grep_payload(opts.output_mode, empty_reason, None, opts.clamped.clone());
        return Ok(ToolCallOutcome::ok("No files to search.", payload));
    }

    let matcher = match RegexMatcherBuilder::new()
        .fixed_strings(opts.literal)
        .case_insensitive(opts.ignore_case)
        .build(&opts.pattern)
    {
        Ok(m) => m,
        Err(e) => {
            let msg = format_regex_error(&e.to_string());
            let payload = empty_grep_payload(
                opts.output_mode,
                Some("invalid_pattern"),
                Some(msg.clone()),
                opts.clamped.clone(),
            );
            return Ok(ToolCallOutcome::ok(msg, payload));
        }
    };

    if opts.output_mode == OutputMode::Files {
        return run_grep_files(&candidates, &matcher, opts, cancel);
    }

    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .line_number(true)
        .before_context(opts.before)
        .after_context(opts.after)
        .build();

    let target = opts.limit + 1;
    let trim_single_line = opts.before == 0 && opts.after == 0;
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
            trim_single_line,
            matcher: &matcher,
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

    let mut has_more = hits.len() > opts.limit;
    if has_more {
        hits.truncate(opts.limit);
    }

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
        has_more = true;
        rows = build_rows(&hits, false);
    }
    if serialized_bytes(&rows) > MAX_GREP_DATA_BYTES {
        while rows.len() > 1 && serialized_bytes(&rows) > MAX_GREP_DATA_BYTES {
            rows.pop();
        }
        output_capped = true;
        has_more = true;
    }

    let notice = match (context_omitted, output_capped) {
        (true, true) => Some("context omitted and hits capped to fit 32 KiB budget".to_string()),
        (true, false) => Some("context omitted to fit 32 KiB budget".to_string()),
        (false, true) => Some("hits capped to fit 32 KiB budget".to_string()),
        (false, false) => None,
    };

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
        if has_more {
            lines.push(format!("... (more matches beyond {} hits)", rows.len()));
        }
        lines.join("\n")
    };

    let out = GrepOutput {
        hits: rows,
        has_more,
        empty_reason,
        notice,
        clamped: opts.clamped.clone(),
    };
    Ok(ToolCallOutcome::ok(
        summary,
        serde_json::to_value(out).unwrap(),
    ))
}

fn format_regex_error(raw: &str) -> String {
    let detail = raw
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("syntax error");
    format!("invalid regular expression ({detail}); pass literal: true for plain-text search")
}

fn empty_grep_payload(
    mode: OutputMode,
    empty_reason: Option<&'static str>,
    notice: Option<String>,
    clamped: Vec<ClampNote>,
) -> Value {
    match mode {
        OutputMode::Content => serde_json::to_value(GrepOutput {
            hits: Vec::new(),
            has_more: false,
            empty_reason,
            notice,
            clamped,
        })
        .unwrap(),
        OutputMode::Files => serde_json::to_value(GrepFilesOutput {
            files: Vec::new(),
            has_more: false,
            empty_reason,
            notice,
            clamped,
        })
        .unwrap(),
    }
}

struct CountSink<'a> {
    count: usize,
    cancel: &'a CancellationToken,
}

impl Sink for CountSink<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _searcher: &Searcher, _mat: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        if self.cancel.is_cancelled() {
            return Ok(false);
        }
        self.count += 1;
        Ok(true)
    }
}

fn run_grep_files(
    candidates: &[(PathBuf, String)],
    matcher: &RegexMatcher,
    opts: &GrepArgs,
    cancel: &CancellationToken,
) -> Result<ToolCallOutcome, String> {
    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .line_number(false)
        .build();
    let target = opts.limit + 1;
    let mut files: Vec<GrepFileRow> = Vec::new();
    for (abs_path, display) in candidates {
        if cancel.is_cancelled() {
            return Err("grep cancelled".into());
        }
        if files.len() >= target {
            break;
        }
        let mut sink = CountSink { count: 0, cancel };
        let _ = searcher.search_path(matcher, abs_path, &mut sink);
        if cancel.is_cancelled() {
            return Err("grep cancelled".into());
        }
        if sink.count > 0 {
            files.push(GrepFileRow {
                path: display.clone(),
                match_count: sink.count,
            });
        }
    }
    let has_more = files.len() > opts.limit;
    if has_more {
        files.truncate(opts.limit);
    }
    let empty_reason = files.is_empty().then_some("no_match");
    let summary = if files.is_empty() {
        format!("No matches for '{}'.", opts.pattern)
    } else {
        let mut lines: Vec<String> = files
            .iter()
            .map(|f| format!("{} ({})", f.path, f.match_count))
            .collect();
        if has_more {
            lines.push(format!("... (more files beyond {})", files.len()));
        }
        lines.join("\n")
    };
    let out = GrepFilesOutput {
        files,
        has_more,
        empty_reason,
        notice: None,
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
        .git_ignore(!opts.no_ignore)
        .git_global(!opts.no_ignore)
        .git_exclude(!opts.no_ignore)
        .ignore(!opts.no_ignore)
        .require_git(false);
    let skip_noisy = !opts.no_ignore;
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
            if name == ".git" || name == ".litecode" {
                return false;
            }
            if skip_noisy && name == "node_modules" {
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
    trim_single_line: bool,
    matcher: &'a RegexMatcher,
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
        let bytes = mat.bytes();
        let text = match std::str::from_utf8(bytes) {
            Ok(valid) => {
                let range = self
                    .matcher
                    .find(bytes)
                    .ok()
                    .flatten()
                    .map(|m| (m.start(), m.end()));
                cap_match_line_centered(valid, range, self.trim_single_line)
            }
            Err(_) => {
                let lossy = String::from_utf8_lossy(bytes);
                cap_match_line_centered(&lossy, None, self.trim_single_line)
            }
        };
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
        let text = cap_match_line_centered(&String::from_utf8_lossy(ctx.bytes()), None, false);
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

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn cap_match_line_centered(
    raw: &str,
    match_byte_range: Option<(usize, usize)>,
    trim: bool,
) -> String {
    let line = raw.trim_end_matches(['\r', '\n']);
    let (text, range) = if trim {
        let trimmed_start = line.trim_start();
        let leading = line.len() - trimmed_start.len();
        let trimmed = trimmed_start.trim_end();
        let adjusted = match_byte_range.map(|(s, e)| {
            let ns = s.saturating_sub(leading).min(trimmed.len());
            let ne = e.saturating_sub(leading).min(trimmed.len()).max(ns);
            (ns, ne)
        });
        (trimmed, adjusted)
    } else {
        (line, match_byte_range)
    };

    if text.len() <= MAX_MATCH_LINE_CHARS || text.chars().nth(MAX_MATCH_LINE_CHARS).is_none() {
        return text.to_string();
    }

    let Some((raw_start, raw_end)) = range else {
        let mut chars = text.chars();
        let kept: String = chars.by_ref().take(MAX_MATCH_LINE_CHARS).collect();
        let omitted = chars.count();
        return format!("{kept}... [+{omitted} chars]");
    };

    let m_start = floor_char_boundary(text, raw_start.min(text.len()));
    let m_end = ceil_char_boundary(text, raw_end.clamp(m_start, text.len()));
    let match_chars = text[m_start..m_end].chars().count();
    let rem = MAX_MATCH_LINE_CHARS.saturating_sub(match_chars);
    let mut left_want = rem / 2;
    let right_want = rem - left_want;
    let avail_after = text[m_end..].chars().take(right_want).count();
    if avail_after < right_want {
        left_want += right_want - avail_after;
    }

    let win_start = if left_want == 0 {
        m_start
    } else {
        let mut start = 0;
        for (seen, (byte_idx, _)) in text[..m_start].char_indices().rev().enumerate() {
            start = byte_idx;
            if seen + 1 == left_want {
                break;
            }
        }
        start
    };

    let win_end = text[win_start..]
        .char_indices()
        .nth(MAX_MATCH_LINE_CHARS)
        .map_or(text.len(), |(rel, _)| win_start + rel);

    let kept = &text[win_start..win_end];
    let left_omitted = if win_start > 0 {
        text[..win_start].chars().count()
    } else {
        0
    };
    let right_omitted = if win_end < text.len() {
        text[win_end..].chars().count()
    } else {
        0
    };

    match (left_omitted > 0, right_omitted > 0) {
        (true, true) => format!("[+{left_omitted} chars] ...{kept}... [+{right_omitted} chars]"),
        (true, false) => format!("[+{left_omitted} chars] ...{kept}"),
        (false, true) => format!("{kept}... [+{right_omitted} chars]"),
        (false, false) => kept.to_string(),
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

#[cfg(test)]
mod tests {
    use super::{MAX_MATCH_LINE_CHARS, cap_match_line_centered};

    #[test]
    fn cap_match_line_centers_on_deep_match() {
        let prefix = "a".repeat(2000);
        let needle = ".settings-card{display:flex}";
        let suffix = "b".repeat(2000);
        let line = format!("{prefix}{needle}{suffix}");
        let start = prefix.len();
        let end = start + needle.len();

        let out = cap_match_line_centered(&line, Some((start, end)), true);
        assert!(out.contains(needle), "{out}");
        assert!(out.starts_with("[+"), "{out}");
        assert!(out.ends_with("chars]"), "{out}");
    }

    #[test]
    fn cap_match_line_handles_end_match_and_utf8() {
        let prefix = "汉".repeat(700);
        let needle = "目标token";
        let line = format!("{prefix}{needle}");
        let start = prefix.len();
        let end = line.len();

        let out = cap_match_line_centered(&line, Some((start, end)), true);
        assert!(out.contains(needle), "{out}");
        assert!(out.starts_with("[+"), "{out}");
        assert!(!out.ends_with("chars]"), "{out}");
    }

    #[test]
    fn cap_match_line_trims_only_when_requested() {
        let line = "      <div className=\"settings-card\">   \n";
        assert_eq!(
            cap_match_line_centered(line, Some((22, 35)), true),
            "<div className=\"settings-card\">"
        );
        assert_eq!(
            cap_match_line_centered(line, Some((22, 35)), false),
            "      <div className=\"settings-card\">   "
        );
        assert_eq!(MAX_MATCH_LINE_CHARS, 500);
    }
}

