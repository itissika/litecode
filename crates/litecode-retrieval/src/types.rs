//! Feature-agnostic retrieval request, hit, and response wire types.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const DEFAULT_TOP_K: usize = 8;
pub const MAX_TOP_K: usize = 20;
pub const DEFAULT_MIN_SCORE: f64 = 0.80;

/// Raw ranked search hit produced by lexical or semantic retrieval engines.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SearchHit {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub summary: String,
    pub score: f64,
    #[serde(default)]
    pub dense_similarity: f64,
    #[serde(default)]
    pub lexical_match: bool,
}

/// Request payload shared across Retrieval IPC and `litecode-tools`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeSearchRequest {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_pattern: Option<String>,
    pub top_k: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_score: Option<f64>,
}

/// Shaped code search hit with anchor line, AST symbol breadcrumb, and bounded excerpt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

/// Response payload shared across Retrieval IPC and `litecode-tools`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeSearchResponse {
    pub hits: Vec<CodeSearchHit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}
