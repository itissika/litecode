use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BridgeError {
    InvalidInput(String),
    Unavailable(String),
    Cancelled(String),
    Internal(String),
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(m)
            | Self::Unavailable(m)
            | Self::Cancelled(m)
            | Self::Internal(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for BridgeError {}

/// Write/edit post-hook diagnostic (Warm + Error only; empty vec = silence, field omitted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiagnostic {
    pub code: String,
    pub severity: String,
    pub message: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspLocation {
    pub path: String,
    pub line: u32,
    pub character: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_character: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDiagnosticItem {
    pub path: String,
    pub line: u32,
    pub character: u32,
    pub severity: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspSymbolItem {
    pub name: String,
    pub kind: String,
    pub line: u32,
    pub character: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_character: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// 1-based line & UTF-16 character.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum LspQueryRequest {
    GoToDefinition { path: PathBuf, line: u32, character: u32 },
    FindReferences { path: PathBuf, line: u32, character: u32 },
    GoToImplementation { path: PathBuf, line: u32, character: u32 },
    Hover { path: PathBuf, line: u32, character: u32 },
    Diagnostics { path: PathBuf },
    DocumentSymbol { path: PathBuf },
    WorkspaceSymbol { query: String, path: Option<PathBuf> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LspQueryResponse {
    Locations {
        locations: Vec<LspLocation>,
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
        items: Vec<LspDiagnosticItem>,
        state: String,
        truncated: bool,
        content_modified: bool,
    },
    Symbols {
        symbols: Vec<LspSymbolItem>,
        state: String,
        truncated: bool,
        content_modified: bool,
    },
}

/// Pluggable LSP bridge aligned with Phase 1B `crates/litecode-lsp`.
pub trait LspBridge: Send + Sync {
    /// Controls whether the 7 LSP tools are advertised in `tools/list`.
    fn is_enabled(&self) -> bool {
        false
    }

    /// Syncs buffer (if Warm & covered) and returns Error-only diagnostics (empty = silence).
    fn on_file_written<'a>(
        &'a self,
        _path: &'a Path,
        _content: Option<&'a str>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Vec<FileDiagnostic>> {
        Box::pin(std::future::ready(Vec::new()))
    }

    fn query<'a>(
        &'a self,
        _req: LspQueryRequest,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LspQueryResponse, BridgeError>> {
        Box::pin(std::future::ready(Err(BridgeError::Unavailable(
            "LSP bridge not configured".into(),
        ))))
    }

    /// Update workspace root if MCP `roots/list` overrides the initial `--workspace`.
    fn set_workspace_root(&self, _root: PathBuf) {}

    /// Gracefully stop any embedded language servers on server shutdown.
    fn shutdown<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(std::future::ready(()))
    }
}

#[derive(Debug, Default)]
pub struct NoopLspBridge;

impl LspBridge for NoopLspBridge {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeSearchRequest {
    pub query: String,
    pub include_pattern: Option<String>,
    pub top_k: usize,
    pub min_score: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeSearchHit {
    pub path: String,
    pub anchor_line: u32,
    pub start_line: u32,
    pub end_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    pub via: String,
    pub dense_similarity: f64,
    pub text: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeSearchResponse {
    pub hits: Vec<CodeSearchHit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_pct: Option<u8>,
}

/// Pluggable retrieval bridge aligned with Phase 1B `crates/litecode-retrieval`.
pub trait RetrievalBridge: Send + Sync {
    /// Controls whether `code_search` is advertised in `tools/list`.
    fn is_enabled(&self) -> bool {
        false
    }

    fn search<'a>(
        &'a self,
        _req: CodeSearchRequest,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CodeSearchResponse, BridgeError>> {
        Box::pin(std::future::ready(Err(BridgeError::Unavailable(
            "retrieval bridge not configured".into(),
        ))))
    }

    fn notify_files_changed<'a>(
        &'a self,
        _paths: &'a [PathBuf],
        _deleted: bool,
    ) -> BoxFuture<'a, ()> {
        Box::pin(std::future::ready(()))
    }
}

#[derive(Debug, Default)]
pub struct NoopRetrievalBridge;

impl RetrievalBridge for NoopRetrievalBridge {}

/// Pluggable enclosing-scope enricher for `grep` hits.
pub trait ScopeEnricher: Send + Sync {
    fn enclosing_scope(&self, path: &str, content: &str, line_1based: u32) -> Option<String>;
}

/// Fast zero-C-dependency scope breadcrumb detector for common languages.
#[derive(Debug, Default)]
pub struct LightweightScopeEnricher;

impl ScopeEnricher for LightweightScopeEnricher {
    fn enclosing_scope(&self, path: &str, content: &str, line_1based: u32) -> Option<String> {
        if line_1based == 0 {
            return None;
        }
        let ext = Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())?;
        let target_idx = line_1based.saturating_sub(1) as usize;
        let lines: Vec<&str> = content.lines().collect();
        if target_idx >= lines.len() {
            return None;
        }
        match ext.as_str() {
            "py" => python_scope(&lines, target_idx),
            "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "go" | "java" | "cs" | "c"
            | "h" | "cc" | "cpp" | "cxx" | "hpp" => brace_scope(&ext, &lines, target_idx),
            _ => None,
        }
    }
}

fn python_scope(lines: &[&str], target_idx: usize) -> Option<String> {
    let target_line = lines[target_idx];
    let mut cur_indent = leading_indent(target_line);
    let mut chain = Vec::new();
    for (idx, &raw) in lines[..=target_idx].iter().enumerate().rev() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = leading_indent(raw);
        if idx < target_idx && indent >= cur_indent {
            continue;
        }
        if let Some(label) = parse_python_decl(trimmed) {
            chain.push(label);
            cur_indent = indent;
            if indent == 0 {
                break;
            }
        }
    }
    if chain.is_empty() {
        return None;
    }
    chain.reverse();
    Some(chain.join(" › "))
}

fn parse_python_decl(trimmed: &str) -> Option<String> {
    if let Some(rest) = trimmed
        .strip_prefix("async def ")
        .or_else(|| trimmed.strip_prefix("def "))
    {
        let name = take_ident(rest)?;
        return Some(format!("def {name}"));
    }
    if let Some(rest) = trimmed.strip_prefix("class ") {
        let name = take_ident(rest)?;
        return Some(format!("class {name}"));
    }
    None
}

fn brace_scope(ext: &str, lines: &[&str], target_idx: usize) -> Option<String> {
    let mut stack: Vec<(String, i32)> = Vec::new();
    let mut depth: i32 = 0;
    for (idx, &raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        let decl = if !trimmed.starts_with("//") && !trimmed.starts_with('*') {
            parse_brace_decl(ext, trimmed)
        } else {
            None
        };
        let opens = raw.bytes().filter(|&b| b == b'{').count() as i32;
        let closes = raw.bytes().filter(|&b| b == b'}').count() as i32;
        if let Some(label) = decl {
            let enter_depth = depth + 1;
            stack.push((label, enter_depth));
        }
        if idx == target_idx {
            if stack.is_empty() {
                return None;
            }
            return Some(
                stack
                    .iter()
                    .map(|(l, _)| l.as_str())
                    .collect::<Vec<_>>()
                    .join(" › "),
            );
        }
        depth = (depth + opens - closes).max(0);
        while stack.last().is_some_and(|(_, d)| depth < *d) {
            stack.pop();
        }
    }
    None
}

fn parse_brace_decl(ext: &str, trimmed: &str) -> Option<String> {
    if !trimmed.contains('{') && !trimmed.ends_with(')') && !trimmed.ends_with("where") {
        return None;
    }
    match ext {
        "rs" => {
            for kw in ["fn ", "struct ", "enum ", "trait ", "mod "] {
                if let Some(pos) = find_kw(trimmed, kw) {
                    let name = take_ident(&trimmed[pos + kw.len()..])?;
                    return Some(format!("{} {name}", kw.trim()));
                }
            }
            if let Some(pos) = find_kw(trimmed, "impl ") {
                let rest = trimmed[pos + 5..].trim();
                let header = rest.split('{').next().unwrap_or(rest).trim();
                let short = header.split_whitespace().take(3).collect::<Vec<_>>().join(" ");
                if !short.is_empty() {
                    return Some(format!("impl {short}"));
                }
            }
            None
        }
        "go" => {
            if let Some(rest) = trimmed.strip_prefix("func ") {
                let after_recv = if rest.starts_with('(') {
                    rest.split_once(')').map(|(_, r)| r.trim()).unwrap_or(rest)
                } else {
                    rest
                };
                let name = take_ident(after_recv)?;
                return Some(format!("func {name}"));
            }
            if let Some(rest) = trimmed.strip_prefix("type ") {
                let name = take_ident(rest)?;
                return Some(format!("type {name}"));
            }
            None
        }
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => {
            for kw in ["function ", "class ", "interface "] {
                if let Some(pos) = find_kw(trimmed, kw) {
                    let name = take_ident(&trimmed[pos + kw.len()..])?;
                    return Some(format!("{} {name}", kw.trim()));
                }
            }
            None
        }
        "java" | "cs" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" => {
            for kw in ["class ", "struct ", "interface ", "enum ", "namespace "] {
                if let Some(pos) = find_kw(trimmed, kw) {
                    let name = take_ident(&trimmed[pos + kw.len()..])?;
                    return Some(format!("{} {name}", kw.trim()));
                }
            }
            None
        }
        _ => None,
    }
}

fn find_kw(s: &str, kw: &str) -> Option<usize> {
    let mut offset = 0;
    while let Some(pos) = s[offset..].find(kw) {
        let abs = offset + pos;
        let before_ok = abs == 0
            || !s.as_bytes()[abs - 1].is_ascii_alphanumeric() && s.as_bytes()[abs - 1] != b'_';
        if before_ok {
            return Some(abs);
        }
        offset = abs + 1;
    }
    None
}

fn take_ident(s: &str) -> Option<&str> {
    let trimmed = s.trim_start();
    let end = trimmed
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    (end > 0).then(|| &trimmed[..end])
}

fn leading_indent(line: &str) -> usize {
    line.bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .map(|b| if b == b'\t' { 4 } else { 1 })
        .sum()
}

#[derive(Clone)]
pub struct Bridges {
    pub lsp: Arc<dyn LspBridge>,
    pub retrieval: Arc<dyn RetrievalBridge>,
    pub scope_enricher: Arc<dyn ScopeEnricher>,
}

impl Default for Bridges {
    fn default() -> Self {
        Self {
            lsp: Arc::new(NoopLspBridge),
            retrieval: Arc::new(NoopRetrievalBridge),
            scope_enricher: Arc::new(LightweightScopeEnricher),
        }
    }
}
