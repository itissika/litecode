//! Structured LSP operations (7 Code tools) and Warm+Error-only write feedback.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::error::{Error, Result};
use crate::format::{
    DiagnosticItem, LocationItem, MAX_DIAGNOSTIC_ITEMS, MAX_LOCATIONS, MAX_SYMBOLS, SymbolItem,
    extract_diagnostic_items, extract_hover_markdown, extract_location_items, extract_symbol_items,
    format_line_label,
};
use crate::hub::{LspDiagFeedback, LspHub, LspToolOutput};
use crate::lap::{canon_abs_lossy, is_under, strip_verbatim};
use crate::server::{IndexReadiness, index_degraded_message};
use crate::server_map::{program_from_command, server_command_for_ext};
use crate::status::{LspInstanceStatus, LspLifecycle};

pub const LSP_ERROR_CODE: &str = "lsp_error";
pub const LSP_ERROR_MESSAGE: &str =
    "LSP reported errors in this file. Safe to ignore if intentional — fix when convenient.";

pub const LSP_TOOL_NAMES: &[&str] = &[
    "go_to_definition",
    "find_references",
    "hover",
    "diagnostics",
    "document_symbol",
    "workspace_symbol",
    "go_to_implementation",
];

/// Write/edit post-hook diagnostic (Warm + Error only; empty vec = silence).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiagnostic {
    pub code: String,
    pub severity: String,
    pub message: String,
    pub text: String,
}

impl FileDiagnostic {
    pub fn lsp_error(block: impl Into<String>) -> Self {
        Self {
            code: LSP_ERROR_CODE.to_string(),
            severity: "warning".to_string(),
            message: LSP_ERROR_MESSAGE.to_string(),
            text: block.into(),
        }
    }
}

/// 1-based line and UTF-16 character requests for the 7 structured LSP operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum LspQueryRequest {
    GoToDefinition {
        path: PathBuf,
        line: u32,
        character: u32,
    },
    FindReferences {
        path: PathBuf,
        line: u32,
        character: u32,
    },
    GoToImplementation {
        path: PathBuf,
        line: u32,
        character: u32,
    },
    Hover {
        path: PathBuf,
        line: u32,
        character: u32,
    },
    Diagnostics {
        path: PathBuf,
    },
    DocumentSymbol {
        path: PathBuf,
    },
    WorkspaceSymbol {
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<PathBuf>,
    },
}

impl LspQueryRequest {
    pub fn hub_action(&self) -> &'static str {
        match self {
            Self::GoToDefinition { .. } => "goToDefinition",
            Self::FindReferences { .. } => "findReferences",
            Self::GoToImplementation { .. } => "goToImplementation",
            Self::Hover { .. } => "hover",
            Self::Diagnostics { .. } => "diagnostics",
            Self::DocumentSymbol { .. } => "documentSymbol",
            Self::WorkspaceSymbol { .. } => "workspaceSymbol",
        }
    }

    pub fn file_path(&self) -> Option<&Path> {
        match self {
            Self::GoToDefinition { path, .. }
            | Self::FindReferences { path, .. }
            | Self::GoToImplementation { path, .. }
            | Self::Hover { path, .. }
            | Self::Diagnostics { path }
            | Self::DocumentSymbol { path } => Some(path.as_path()),
            Self::WorkspaceSymbol { path, .. } => path.as_deref(),
        }
    }
}

/// Typed structured result matching the 7 LSP tool schemas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LspQueryResponse {
    Locations {
        locations: Vec<LocationItem>,
        state: String,
        truncated: bool,
        content_modified: bool,
    },
    Hover {
        markdown: String,
        state: String,
        content_modified: bool,
    },
    Diagnostics {
        items: Vec<DiagnosticItem>,
        state: String,
        truncated: bool,
        content_modified: bool,
    },
    Symbols {
        symbols: Vec<SymbolItem>,
        state: String,
        truncated: bool,
        content_modified: bool,
    },
}

/// Resolve `raw_path` (relative or absolute) under `workspace_root` and require an existing file.
pub fn resolve_in_workspace(workspace_root: &Path, raw_path: &Path) -> Result<PathBuf> {
    let raw_str = raw_path.to_string_lossy();
    let trimmed = raw_str.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput("path must be a non-empty string".into()));
    }
    let root = canon_abs_lossy(workspace_root);
    let candidate = if Path::new(trimmed).is_absolute() {
        PathBuf::from(trimmed)
    } else {
        root.join(trimmed)
    };
    let resolved = canon_abs_lossy(&candidate);
    if !is_under(&resolved, &root) {
        return Err(Error::InvalidInput(format!(
            "path '{}' escapes workspace root '{}'",
            trimmed,
            root.display()
        )));
    }
    if !resolved.exists() {
        return Err(Error::InvalidInput(format!(
            "file not found: {trimmed} (resolved under workspace {})",
            root.display()
        )));
    }
    if !resolved.is_file() {
        return Err(Error::InvalidInput(format!(
            "lsp requires a real source file, got '{trimmed}'"
        )));
    }
    Ok(resolved)
}

/// 1-based UTF-16 `character` must lie on the line (caret after last char OK).
pub fn validate_position_on_file(file_path: &Path, line: u32, character: u32) -> Result<()> {
    if line == 0 {
        return Err(Error::InvalidInput("line must be >= 1 (1-indexed)".into()));
    }
    if character == 0 {
        return Err(Error::InvalidInput(
            "character must be >= 1 (1-indexed)".into(),
        ));
    }
    let content = std::fs::read_to_string(file_path).map_err(|e| {
        Error::InvalidInput(format!(
            "cannot read {} as UTF-8 to validate position: {e}",
            file_path.display()
        ))
    })?;
    let lines: Vec<&str> = content.lines().collect();
    if line as usize > lines.len() {
        return Err(Error::InvalidInput(format!(
            "line {line} out of range for {} ({} lines)",
            file_path.display(),
            lines.len()
        )));
    }
    let source_line = lines[(line as usize) - 1];
    let utf16_len = source_line.encode_utf16().count() as u32;
    if character > utf16_len + 1 {
        return Err(Error::InvalidInput(format!(
            "character {character} out of range on {} of {} (line UTF-16 length {utf16_len}; valid 1..={})",
            format_line_label(line, line),
            file_path.display(),
            utf16_len + 1
        )));
    }
    Ok(())
}

fn failed_server_detail(statuses: &[LspInstanceStatus], program: &str) -> Option<String> {
    statuses
        .iter()
        .find(|s| s.command.contains(program) && s.state == LspLifecycle::Failed)
        .map(|s| {
            s.last_error
                .clone()
                .unwrap_or_else(|| "language server failed".into())
        })
}

fn per_server_failure(hub: &LspHub, file_path: &Path) -> Option<String> {
    let ext = file_path.extension()?.to_str()?;
    let command = server_command_for_ext(ext)?;
    let program = program_from_command(&command);
    let detail = failed_server_detail(&hub.instance_statuses(), &program)?;
    Some(format!("LSP server for '{program}' failed: {detail}"))
}

fn empty_result_unavailable(
    readiness: IndexReadiness,
    degraded_reason: Option<&str>,
    subject: &str,
) -> Option<Error> {
    match readiness {
        IndexReadiness::Indexing => Some(Error::Unavailable(format!(
            "language server index is still building; {subject} would be inconclusive. Retry when indexing finishes."
        ))),
        IndexReadiness::Degraded => {
            Some(Error::Unavailable(index_degraded_message(degraded_reason)))
        }
        _ => None,
    }
}

pub fn shape_locations(out: LspToolOutput, roots: &[&Path]) -> Result<LspQueryResponse> {
    let mut locations = extract_location_items(&out.raw, roots);
    let truncated = locations.len() > MAX_LOCATIONS;
    if truncated {
        locations.truncate(MAX_LOCATIONS);
    }
    if locations.is_empty()
        && let Some(err) = empty_result_unavailable(
            out.readiness,
            out.degraded_reason.as_deref(),
            "no locations",
        )
    {
        return Err(err);
    }
    Ok(LspQueryResponse::Locations {
        locations,
        state: out.readiness.as_str().to_string(),
        truncated,
        content_modified: out.content_modified,
    })
}

pub fn shape_hover(out: LspToolOutput) -> Result<LspQueryResponse> {
    let markdown = extract_hover_markdown(&out.raw);
    let empty = markdown.trim().is_empty() || markdown == "No hover information available";
    if empty
        && let Some(err) = empty_result_unavailable(
            out.readiness,
            out.degraded_reason.as_deref(),
            "an empty hover",
        )
    {
        return Err(err);
    }
    let markdown = if empty { String::new() } else { markdown };
    Ok(LspQueryResponse::Hover {
        markdown,
        state: out.readiness.as_str().to_string(),
        content_modified: out.content_modified,
    })
}

pub fn shape_diagnostics(out: LspToolOutput, file_path: &str) -> Result<LspQueryResponse> {
    let mut items = extract_diagnostic_items(&out.raw, file_path);
    let truncated = items.len() > MAX_DIAGNOSTIC_ITEMS;
    if truncated {
        items.truncate(MAX_DIAGNOSTIC_ITEMS);
    }
    if items.is_empty()
        && let Some(err) = empty_result_unavailable(
            out.readiness,
            out.degraded_reason.as_deref(),
            "no diagnostics",
        )
    {
        return Err(err);
    }
    Ok(LspQueryResponse::Diagnostics {
        items,
        state: out.readiness.as_str().to_string(),
        truncated,
        content_modified: out.content_modified,
    })
}

pub fn shape_symbols(
    out: LspToolOutput,
    require_path: bool,
    roots: &[&Path],
) -> Result<LspQueryResponse> {
    let mut symbols = extract_symbol_items(&out.raw, require_path, roots);
    let truncated = symbols.len() > MAX_SYMBOLS;
    if truncated {
        symbols.truncate(MAX_SYMBOLS);
    }
    if symbols.is_empty()
        && let Some(err) = empty_result_unavailable(
            out.readiness,
            out.degraded_reason.as_deref(),
            "no symbols",
        )
    {
        return Err(err);
    }
    Ok(LspQueryResponse::Symbols {
        symbols,
        state: out.readiness.as_str().to_string(),
        truncated,
        content_modified: out.content_modified,
    })
}

/// Execute a structured LSP query against an active `LspHub`, honoring cancellation.
pub async fn execute_query_on_hub(
    hub: &std::sync::Arc<LspHub>,
    workspace_root: &Path,
    req: LspQueryRequest,
    cancel: &CancellationToken,
) -> Result<LspQueryResponse> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled("lsp query cancelled".into()));
    }
    let canon_root = canon_abs_lossy(workspace_root);
    let configured_root = hub
        .workspace_root()
        .map(|p| strip_verbatim(&p))
        .unwrap_or_else(|| strip_verbatim(workspace_root));
    let roots: [&Path; 2] = [canon_root.as_path(), configured_root.as_path()];

    if let LspQueryRequest::WorkspaceSymbol { query, path } = req {
        let query = query.trim();
        if query.is_empty() {
            return Err(Error::InvalidInput("query must be non-empty".into()));
        }
        let resolved_path = match path {
            Some(p) => Some(resolve_in_workspace(&canon_root, &p)?),
            None => None,
        };
        let fut = hub.workspace_symbol_outcome(query, resolved_path.as_deref());
        let out = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled("lsp query cancelled".into())),
            res = fut => res.map_err(|e| Error::Unavailable(e.to_string()))?,
        };
        return shape_symbols(out, true, &roots);
    }

    let action = req.hub_action();
    let raw_path = req.file_path().expect("non-workspace op has path").to_path_buf();
    let display_path = raw_path.to_string_lossy().replace('\\', "/");
    let file_path = resolve_in_workspace(&canon_root, &raw_path)?;

    if let Some(msg) = per_server_failure(hub, &file_path) {
        return Err(Error::Unavailable(msg));
    }

    let (line, character) = match &req {
        LspQueryRequest::GoToDefinition { line, character, .. }
        | LspQueryRequest::FindReferences { line, character, .. }
        | LspQueryRequest::GoToImplementation { line, character, .. }
        | LspQueryRequest::Hover { line, character, .. } => {
            validate_position_on_file(&file_path, *line, *character)?;
            (Some(*line as u64), Some(*character as u64))
        }
        LspQueryRequest::Diagnostics { .. } | LspQueryRequest::DocumentSymbol { .. } => (None, None),
        LspQueryRequest::WorkspaceSymbol { .. } => unreachable!(),
    };

    let fut = hub.tool_action_outcome(action, &file_path, line, character, None);
    let out = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(Error::Cancelled("lsp query cancelled".into())),
        res = fut => res.map_err(|e| Error::Unavailable(e.to_string()))?,
    };

    match req {
        LspQueryRequest::Hover { .. } => shape_hover(out),
        LspQueryRequest::Diagnostics { .. } => shape_diagnostics(out, &display_path),
        LspQueryRequest::DocumentSymbol { .. } => shape_symbols(out, false, &roots),
        LspQueryRequest::GoToDefinition { .. }
        | LspQueryRequest::FindReferences { .. }
        | LspQueryRequest::GoToImplementation { .. } => shape_locations(out, &roots),
        LspQueryRequest::WorkspaceSymbol { .. } => unreachable!(),
    }
}

/// Warm+Error-only write feedback invariant:
/// - Syncs document content into `hub` (if `is_warm && hub.file_has_lsp_coverage`).
/// - Returns Error diagnostics only. Cold, Warming, Failed, timeout, clean publish,
///   warnings-only, or uncovered paths return `Vec::new()` (silence).
pub async fn post_write_diagnostics_on_hub(
    hub: &std::sync::Arc<LspHub>,
    is_warm: bool,
    file_path: &Path,
    content: Option<&str>,
    cancel: &CancellationToken,
) -> Vec<FileDiagnostic> {
    if !is_warm || cancel.is_cancelled() {
        return Vec::new();
    }
    let path = if file_path.exists() {
        canon_abs_lossy(file_path)
    } else {
        strip_verbatim(file_path)
    };
    if !hub.file_has_lsp_coverage(&path) {
        return Vec::new();
    }
    if let Some(text) = content {
        let _ = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Vec::new(),
            res = hub.apply_document(&path, text) => res,
        };
    }
    let feedback = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Vec::new(),
        res = hub.file_error_diagnostics_feedback_ex(&path) => res,
    };
    match feedback {
        LspDiagFeedback::Errors(block) => vec![FileDiagnostic::lsp_error(block)],
        LspDiagFeedback::Unavailable(_) | LspDiagFeedback::Silence => Vec::new(),
    }
}
