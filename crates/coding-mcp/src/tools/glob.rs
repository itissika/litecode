use std::path::Path;

use glob::{MatchOptions, Pattern};
use ignore::WalkBuilder;
use serde::Serialize;
use serde_json::{Value, json};

use crate::fs_util::{display_path, resolve_path, sort_paths_deterministically};
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::{ClampNote, ToolContext, clamp_i64};

pub const DEFAULT_GLOB_LIMIT: usize = 1_000;
pub const MAX_GLOB_LIMIT: usize = 5_000;

#[derive(Serialize)]
struct GlobOutput {
    paths: Vec<String>,
    total: usize,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    empty_reason: Option<&'static str>,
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
                    "minimum": 1,
                    "maximum": MAX_GLOB_LIMIT,
                    "description": "Maximum number of paths to return (default: 1000, max: 5000)."
                },
                "no_ignore": {
                    "type": "boolean",
                    "description": "If true, include gitignored files (default: false)."
                }
            },
            "required": ["pattern"],
            "additionalProperties": false
        }),
        output_schema: json!({
            "type": "object",
            "properties": {
                "paths": {
                    "type": "array",
                    "items": { "type": "string" }
                },
                "total": { "type": "integer", "minimum": 0 },
                "truncated": { "type": "boolean" },
                "empty_reason": { "type": "string", "enum": ["no_match"] },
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
            "required": ["paths", "total", "truncated"],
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

pub struct PathGlob {
    raw: String,
    primary: Pattern,
    stripped_doublestar: Option<Pattern>,
    basename_only: bool,
}

impl PathGlob {
    pub fn compile(raw: &str) -> Result<Self, String> {
        let norm = normalize_glob(raw);
        if norm.is_empty() {
            return Err("glob pattern must not be empty".into());
        }
        let primary = Pattern::new(&norm).map_err(|e| format!("invalid glob '{raw}': {e}"))?;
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

    pub fn matches(&self, rel_slash: &str) -> bool {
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

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let pattern = match args.get("pattern").and_then(Value::as_str) {
        Some(p) if !p.trim().is_empty() => p.to_string(),
        _ => return ToolCallOutcome::err("parameter 'pattern' must be a non-empty string"),
    };
    if pattern_reaches_parent(&pattern) {
        return ToolCallOutcome::err(format!(
            "pattern '{pattern}' reaches outside the search directory"
        ));
    }
    let matcher = match PathGlob::compile(&pattern) {
        Ok(m) => m,
        Err(e) => return ToolCallOutcome::err(e),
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

    let search_root = match args.get("path") {
        None | Some(Value::Null) => ctx.workspace_root.clone(),
        Some(Value::String(s)) if s.trim().is_empty() => ctx.workspace_root.clone(),
        Some(Value::String(s)) => match resolve_path(&ctx.workspace_root, s) {
            Ok(p) => p,
            Err(e) => return ToolCallOutcome::err(e),
        },
        _ => return ToolCallOutcome::err("parameter 'path' must be a string"),
    };

    if !search_root.exists() {
        return ToolCallOutcome::err(format!("path does not exist: {}", search_root.display()));
    }
    if !search_root.is_dir() {
        return ToolCallOutcome::err(format!(
            "path is not a directory: {}",
            search_root.display()
        ));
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
    let truncated = total > limit;
    if truncated {
        hits.truncate(limit);
    }
    let empty_reason = hits.is_empty().then_some("no_match");

    let summary = if hits.is_empty() {
        format!("No files matched '{pattern}'.")
    } else if truncated {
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
        truncated,
        empty_reason,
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
    builder.filter_entry(move |entry| {
        if entry.depth() == 0 {
            return true;
        }
        if entry.file_type().is_some_and(|ft| ft.is_dir()) {
            let name = entry.file_name().to_string_lossy();
            if name == ".git" {
                return false;
            }
            if skip_noisy && (name == "node_modules" || name == ".litecode") {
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
