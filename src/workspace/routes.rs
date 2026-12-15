use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use litecode_retrieval::tools_config::{
    CliOverrides, read_global_tools_config, resolve_tools_config,
};
use litecode_retrieval::{
    CodeSearchToolArgs, CodeSearchToolOutput, LspEngineDetailView, LspInstallTaskView,
    RetrievalEngineDetailView, WorkspaceEnginesDetail,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::WorkspaceError;
use super::citations::{self, CitationQuery, MAX_CITATION_BATCH};
use super::git::{self, GitError};
use super::service::WorkspaceService;
use super::symbols::{self, MAX_SYMBOL_BATCH, SymbolRefQuery};
use super::tree::TreeEntry;
use crate::lsp::deps::probe_workspace_servers;
use crate::serve::state::ServeState;



#[derive(Clone)]
pub struct WorkspaceState {
    pub workspace: Arc<WorkspaceService>,
}

#[derive(Serialize)]
struct ApiOk<T: Serialize> {
    ok: bool,
    data: T,
}

#[derive(Serialize)]
struct ApiErr {
    ok: bool,
    error: String,
}

#[derive(Debug, Deserialize)]
pub struct TreeQuery {
    #[serde(default)]
    pub path: String,
    #[serde(default = "default_depth")]
    pub depth: usize,
    /// `1` / `true` → ancestor listing (`by_dir`) instead of one directory's `entries`.
    #[serde(default)]
    pub reveal: String,
}

fn default_depth() -> usize {
    1
}

fn reveal_requested(flag: &str) -> bool {
    flag == "1" || flag.eq_ignore_ascii_case("true")
}

#[derive(Debug, Deserialize)]
struct SqliteQuery {
    path: String,
    #[serde(default)]
    table: String,
    #[serde(default)]
    offset: u64,
}

#[derive(Debug, Deserialize)]
struct RevealBody {
    path: String,
}

#[derive(Debug, Deserialize)]
struct CitationsBody {
    refs: Vec<CitationQuery>,
}

#[derive(Serialize)]
struct CitationsData {
    refs: Vec<citations::CitationHit>,
}

#[derive(Debug, Deserialize)]
struct SymbolAtQuery {
    path: String,
    start: u32,
    end: u32,
}

#[derive(Debug, Deserialize)]
struct SymbolRefsBody {
    refs: Vec<SymbolRefQuery>,
}

#[derive(Serialize)]
struct SymbolsData {
    symbols: Vec<symbols::ListedSymbol>,
}

#[derive(Serialize)]
struct SymbolRefsData {
    refs: Vec<symbols::SymbolRefHit>,
}

#[derive(Debug, Deserialize)]
pub struct PathQuery {
    pub path: String,
    #[serde(default)]
    pub recursive: bool,
}

#[derive(Debug, Deserialize)]
pub struct MediaQuery {
    /// Any value asks for a real walk. The manual refresh must not trust the
    /// snapshot, even when nothing reported a change (a missed watcher event,
    /// or a watcher that never started).
    #[serde(default)]
    pub fresh: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MediaThumbQuery {
    pub path: String,
    #[serde(default)]
    pub w: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct FileBody {
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateFileBody {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct MkdirBody {
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct RenameBody {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Deserialize)]
pub struct CopyBody {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Serialize)]
struct RenameData {
    from: String,
    to: String,
}

#[derive(Serialize)]
struct TreeData {
    entries: Vec<TreeEntry>,
}

#[derive(Serialize)]
struct TreeRevealData {
    by_dir: std::collections::BTreeMap<String, Vec<TreeEntry>>,
}

#[derive(Debug, Deserialize)]
pub struct GlobQuery {
    #[serde(default)]
    pub pattern: String,
}

#[derive(Serialize)]
struct GlobData {
    entries: Vec<TreeEntry>,
    truncated: bool,
}

#[derive(Serialize)]
struct FileData {
    path: String,
    content: String,
}

#[derive(Serialize)]
struct PathData {
    path: String,
}

pub fn router() -> Router<ServeState> {
    Router::new()
        .route("/tree", get(get_tree))
        .route("/glob", get(get_glob))
        .route("/mention-paths", get(get_mention_paths))
        .route("/lsp/probe", get(get_lsp_probe))
        .route("/retrieval/refresh", post(post_retrieval_refresh))
        .route("/retrieval/search", post(post_retrieval_search))
        .route("/lsp/install", post(post_lsp_install))
        .route("/lsp/install/status", get(get_lsp_install_status))
        // One workspace engine status endpoint: `/engines/detail`. Install-wide
        // engines live on `GET /api/daemon/engines`.
        .route("/engines/detail", get(get_engines_detail))
        .route(
            "/file",
            get(get_file)
                .put(put_file)
                .post(post_file)
                .delete(delete_file),
        )
        .route("/mkdir", post(post_mkdir))
        .route("/rename", post(post_rename))
        .route("/copy", post(post_copy))
        .route("/blob", post(post_blob).put(put_blob))
        .route("/bytes", get(get_bytes))
        .route("/media", get(get_media))
        .route("/media/thumb", get(get_media_thumb))
        .route("/sqlite", get(get_sqlite))
        .route("/reveal", post(post_reveal))
        .route("/citations", post(post_citations))
        .route("/symbols", get(get_symbols))
        .route("/symbols/at", get(get_symbol_at))
        .route("/symbol-refs", post(post_symbol_refs))
        .route("/knowledge", get(get_knowledge))
        .route("/git/status", get(get_git_status))
        .route("/git/show", get(get_git_show))
        .route("/git/log", get(get_git_log))
        .route("/git/stage", post(post_git_stage))
        .route("/git/unstage", post(post_git_unstage))
        .route("/git/restore", post(post_git_restore))
        .route("/git/commit", post(post_git_commit))
        .route("/git/pull", post(post_git_pull))
        .route("/git/push", post(post_git_push))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LspProbeData {
    pub servers: Vec<crate::lsp::deps::LspServerProbe>,
}

#[derive(Debug, Deserialize)]
struct LspInstallBody {
    server_id: String,
}

#[derive(Debug, Deserialize)]
struct LspInstallStatusQuery {
    task_id: String,
}

async fn get_lsp_probe(State(state): State<ServeState>) -> Response {
    let root = state
        .runtime
        .read()
        .expect("runtime lock")
        .workspace_root()
        .to_path_buf();
    let servers = match tokio::task::spawn_blocking(move || probe_workspace_servers(&root)).await {
        Ok(servers) => servers,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiErr {
                    ok: false,
                    error: format!("LSP probe task failed: {err}"),
                }),
            )
                .into_response();
        }
    };
    Json(ApiOk {
        ok: true,
        data: LspProbeData { servers },
    })
    .into_response()
}

async fn get_engines_detail(State(state): State<ServeState>) -> Response {
    let root = {
        let rt = state.runtime.read().expect("runtime lock");
        rt.workspace_root().to_path_buf()
    };
    let global = read_global_tools_config();
    let eff = resolve_tools_config(
        &root,
        &CliOverrides {
            enable_lsp_auto_install: true,
            ..Default::default()
        },
    );
    let data = match crate::serve::engine_rpc::query_workspace_status(&root).await {
        Some(mut snap) => {
            snap.retrieval.global_enabled = global.retrieval.enabled;
            WorkspaceEnginesDetail {
                retrieval: snap.retrieval,
                lsp: snap.lsp,
            }
        }
        None => {
            let model_ready =
                litecode_retrieval::embedding_model_ready(eff.retrieval.model_dir.as_deref());
            let mut lsp = LspEngineDetailView::cold(eff.lsp.enabled);
            lsp.auto_install = eff.lsp.auto_install;
            WorkspaceEnginesDetail {
                retrieval: RetrievalEngineDetailView::cold(
                    eff.retrieval.enabled,
                    global.retrieval.enabled,
                    model_ready,
                ),
                lsp,
            }
        }
    };
    Json(ApiOk { ok: true, data }).into_response()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RefreshData {
    pub desired: bool,
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SessionSearchHitRow {
    pub line: u32,
    #[ts(type = "number")]
    pub seq: i64,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SessionSearchGroup {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_name: Option<String>,
    pub trashed: bool,
    #[ts(type = "number")]
    pub created_time: i64,
    #[ts(type = "number")]
    pub updated_time: i64,
    pub path: String,
    pub match_count: usize,
    pub hits: Vec<SessionSearchHitRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SessionSearchPage {
    pub groups: Vec<SessionSearchGroup>,
    pub offset: usize,
    pub next_offset: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct HumanSearchResponse {
    pub text: Vec<litecode_retrieval::SearchHit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic: Option<Vec<litecode_retrieval::SearchHit>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_page: Option<SessionSearchPage>,
}

async fn post_retrieval_refresh(State(state): State<ServeState>) -> Response {
    if state.turn_guard.is_turn_in_progress() {
        return (
            StatusCode::CONFLICT,
            Json(ApiErr {
                ok: false,
                error: "turn_in_progress".into(),
            }),
        )
            .into_response();
    }

    let rt = state.runtime.read().expect("runtime lock").clone();
    if let Err(err) = rt.ensure_builtin_core_running().await {
        return open_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    let raw = match rt
        .mcp_pool
        .call_running_tool(
            crate::mcp::BUILTIN_CORE_POOL_KEY,
            "engine_refresh",
            serde_json::json!({}),
            30,
        )
        .await
    {
        Ok(v) => v,
        Err(error) => return open_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let structured = raw
        .get("structuredContent")
        .cloned()
        .unwrap_or(serde_json::json!({}));
    let desired = structured
        .get("desired")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let mode = structured
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("reconcile")
        .to_string();
    let rt_lock = state.runtime.clone();
    let _ = tokio::task::spawn_blocking(move || {
        rt_lock
            .write()
            .expect("runtime lock")
            .sync_workspace_tool_readiness();
    })
    .await;
    Json(ApiOk {
        ok: true,
        data: RefreshData { desired, mode },
    })
    .into_response()
}

async fn post_retrieval_search(
    State(state): State<ServeState>,
    Json(body): Json<litecode_retrieval::code_search::HumanSearchRequest>,
) -> Response {
    if !state.sessions.is_startup_settled() {
        state.sessions.mark_startup_settled();
    }
    let rt = state.runtime.read().expect("runtime lock").clone();
    let root = rt.workspace_root().to_path_buf();
    if body.query.trim().is_empty() {
        return open_error(StatusCode::BAD_REQUEST, "query is required".into());
    }
    if body.corpus.trim().eq_ignore_ascii_case("session") {
        return match search_sessions_via_mind(&state, &body).await {
            Ok(page) => Json(ApiOk {
                ok: true,
                data: HumanSearchResponse {
                    text: Vec::new(),
                    semantic: None,
                    session_page: Some(page),
                },
            })
            .into_response(),
            Err(e) => open_error(StatusCode::INTERNAL_SERVER_ERROR, e),
        };
    }

    let semantic = if body.include_semantic
        && rt
            .mcp_pool
            .snapshot(crate::mcp::BUILTIN_CORE_POOL_KEY)
            .await
            .status
            == crate::mcp::McpRunState::Running
    {
        let include_pattern = body
            .include
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let tool_args = CodeSearchToolArgs {
            query: body.query.clone(),
            include_pattern,
            limit: Some(body.top_k.unwrap_or(20).clamp(1, 30)),
            min_score: None,
        };
        let args = serde_json::to_value(&tool_args).expect("serialize CodeSearchToolArgs");
        match rt
            .mcp_pool
            .call_running_tool(crate::mcp::BUILTIN_CORE_POOL_KEY, "code_search", args, 15)
            .await
        {
            Ok(v) => {
                if let Some(sc) = v.get("structuredContent").cloned() {
                    match serde_json::from_value::<CodeSearchToolOutput>(sc) {
                        Ok(out) => Some(
                            out.hits
                                .into_iter()
                                .map(|h| litecode_retrieval::SearchHit {
                                    path: h.path,
                                    start_line: h.start_line,
                                    end_line: h.end_line,
                                    summary: h.snippet,
                                    score: h.dense_similarity,
                                    dense_similarity: h.dense_similarity,
                                    lexical_match: h.via == "lexical" || h.via == "hybrid",
                                })
                                .collect(),
                        ),
                        Err(err) => {
                            tracing::warn!(%err, "code_search structuredContent parse failed");
                            None
                        }
                    }
                } else {
                    None
                }
            }
            Err(err) => {
                tracing::warn!(%err, "code_search MCP call failed");
                None
            }
        }
    } else {
        None
    };

    let req = body.clone();
    match tokio::task::spawn_blocking(move || {
        litecode_retrieval::code_search::human_search(&root, &req, semantic)
    })
    .await
    {
        Ok(Ok(res)) => Json(ApiOk {
            ok: true,
            data: HumanSearchResponse {
                text: res.text,
                semantic: res.semantic,
                session_page: None,
            },
        })
        .into_response(),
        Ok(Err(e)) => open_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("search task join: {e}"),
        ),
    }
}

async fn search_sessions_via_mind(
    state: &ServeState,
    body: &litecode_retrieval::code_search::HumanSearchRequest,
) -> std::result::Result<SessionSearchPage, String> {
    #[derive(serde::Deserialize)]
    struct MindHit {
        #[serde(default)]
        session_id: String,
        #[serde(default)]
        trashed: bool,
        #[serde(default)]
        created_at: String,
        #[serde(default)]
        updated_at: String,
        #[serde(default)]
        line: u32,
        #[serde(default)]
        seq: i64,
        #[serde(default)]
        summary: String,
    }
    #[derive(serde::Deserialize)]
    struct MindSearchData {
        #[serde(default)]
        hits: Vec<MindHit>,
        #[serde(default)]
        has_more: bool,
    }

    let rt = state.runtime.read().expect("runtime lock").clone();
    rt.ensure_builtin_mind_running()
        .await
        .map_err(|e| e.to_string())?;

    let offset = body.offset.unwrap_or(0);
    let limit = body.top_k.unwrap_or(50).clamp(1, 50);
    let args = serde_json::json!({
        "query": body.query,
        "offset": offset,
        "limit": limit,
        "include_semantic": body.include_semantic,
    });
    let raw = rt
        .mcp_pool
        .call_running_tool_with_meta(
            crate::mcp::BUILTIN_MIND_POOL_KEY,
            "session_search",
            args,
            None,
            30,
        )
        .await
        .map_err(|e| e.to_string())?;

    let structured = raw
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let data: MindSearchData =
        serde_json::from_value(structured).map_err(|e| format!("parse mind session_search: {e}"))?;

    let returned_count = data.hits.len();
    let mut group_order: Vec<String> = Vec::new();
    let mut groups_map: std::collections::HashMap<String, SessionSearchGroup> =
        std::collections::HashMap::new();

    let parse_ms = |s: &str| {
        chrono::DateTime::parse_from_rfc3339(s)
            .map(|dt| dt.timestamp_millis())
            .unwrap_or(0)
    };
    for hit in data.hits {
        let sid = hit.session_id;
        if sid.is_empty() {
            continue;
        }
        let created_time = parse_ms(&hit.created_at);
        let updated_time = parse_ms(&hit.updated_at);
        let entry = groups_map.entry(sid.clone()).or_insert_with(|| {
            group_order.push(sid.clone());
            SessionSearchGroup {
                bot_name: state
                    .service
                    .bot_owner_for_session(&sid)
                    .map(|owner| owner.name),
                trashed: hit.trashed,
                created_time,
                updated_time,
                path: format!(".litecode/sessions/{sid}.txt"),
                match_count: 0,
                hits: Vec::new(),
                session_id: sid,
            }
        });
        entry.match_count += 1;
        entry.hits.push(SessionSearchHitRow {
            line: hit.line,
            seq: hit.seq,
            summary: hit.summary,
        });
    }

    let groups: Vec<SessionSearchGroup> = group_order
        .into_iter()
        .filter_map(|sid| groups_map.remove(&sid))
        .collect();

    Ok(SessionSearchPage {
        groups,
        offset,
        next_offset: offset.saturating_add(returned_count),
        has_more: data.has_more,
    })
}

async fn post_lsp_install(
    State(state): State<ServeState>,
    Json(body): Json<LspInstallBody>,
) -> Response {
    if state.turn_guard.is_turn_in_progress() {
        return (
            StatusCode::CONFLICT,
            Json(ApiErr {
                ok: false,
                error: "turn_in_progress".into(),
            }),
        )
            .into_response();
    }

    if let Ok(task) = crate::serve::engine_rpc::start_lsp_install(&body.server_id).await {
        return Json(ApiOk {
            ok: true,
            data: task,
        })
        .into_response();
    }

    let rt = state.runtime.read().expect("runtime lock").clone();
    if let Err(err) = rt.ensure_builtin_core_running().await {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ApiErr {
                ok: false,
                error: format!("litecode-tools lsp_install unavailable: {err}"),
            }),
        )
            .into_response();
    }
    let server_id = body.server_id.clone();
    match rt
        .mcp_pool
        .call_running_tool(
            crate::mcp::BUILTIN_CORE_POOL_KEY,
            "lsp_install",
            serde_json::json!({ "server_id": server_id }),
            15,
        )
        .await
    {
        Ok(val) => {
            let payload = val.get("structuredContent").cloned().unwrap_or(val);
            let task = serde_json::from_value::<LspInstallTaskView>(payload).unwrap_or(
                LspInstallTaskView {
                    task_id: body.server_id.clone(),
                    server_id: body.server_id.clone(),
                    status: "installing".to_string(),
                    error: None,
                    progress: None,
                },
            );
            Json(ApiOk {
                ok: true,
                data: task,
            })
            .into_response()
        }
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ApiErr {
                ok: false,
                error: format!("litecode-tools lsp_install unavailable: {e}"),
            }),
        )
            .into_response(),
    }
}

async fn get_lsp_install_status(
    State(state): State<ServeState>,
    Query(query): Query<LspInstallStatusQuery>,
) -> Response {
    let task = match crate::serve::engine_rpc::query_lsp_install_status(&query.task_id).await {
        Some(t) => Some(t),
        None => {
            let root = state.runtime.read().expect("runtime lock").workspace_root().to_path_buf();
            crate::serve::engine_rpc::query_workspace_status(&root)
                .await
                .and_then(|snap| snap.lsp.installs.get(&query.task_id).cloned())
        }
    };
    match task {
        Some(data) => Json(ApiOk { ok: true, data }).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(ApiErr {
                ok: false,
                error: format!("task not found: {}", query.task_id),
            }),
        )
            .into_response(),
    }
}

fn open_error(status: StatusCode, msg: String) -> Response {
    (
        status,
        Json(ApiErr {
            ok: false,
            error: msg,
        }),
    )
        .into_response()
}

async fn get_tree(State(state): State<ServeState>, Query(query): Query<TreeQuery>) -> Response {
    let workspace = state.workspace.clone();
    let path = query.path;
    let depth = query.depth;
    let reveal = reveal_requested(&query.reveal);
    match tokio::task::spawn_blocking(move || {
        if reveal {
            workspace
                .tree_reveal(&path)
                .map(std::ops::ControlFlow::Break)
        } else {
            workspace
                .tree(&path, depth)
                .map(std::ops::ControlFlow::Continue)
        }
    })
    .await
    {
        Ok(Ok(std::ops::ControlFlow::Continue(entries))) => Json(ApiOk {
            ok: true,
            data: TreeData { entries },
        })
        .into_response(),
        Ok(Ok(std::ops::ControlFlow::Break(layers))) => {
            let by_dir = layers.into_iter().collect();
            Json(ApiOk {
                ok: true,
                data: TreeRevealData { by_dir },
            })
            .into_response()
        }
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("tree task join: {e}"),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct MentionPathsQuery {
    #[serde(default)]
    q: String,
}

#[derive(Serialize)]
struct MentionPathsData {
    entries: Vec<crate::workspace::path_index::MentionPath>,
}

async fn get_mention_paths(
    State(state): State<ServeState>,
    Query(query): Query<MentionPathsQuery>,
) -> Response {
    let index = Arc::clone(&state.ide.path_index);
    let q = query.q;
    match tokio::task::spawn_blocking(move || index.mention_paths(&q)).await {
        Ok(entries) => Json(ApiOk {
            ok: true,
            data: MentionPathsData { entries },
        })
        .into_response(),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("mention paths task join: {e}"),
        ),
    }
}

async fn get_glob(State(state): State<ServeState>, Query(query): Query<GlobQuery>) -> Response {
    let workspace = state.workspace.clone();
    let pattern = query.pattern;
    match tokio::task::spawn_blocking(move || workspace.glob(&pattern)).await {
        Ok(Ok(listing)) => Json(ApiOk {
            ok: true,
            data: GlobData {
                entries: listing.entries,
                truncated: listing.truncated,
            },
        })
        .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("glob task join: {e}"),
        ),
    }
}

async fn get_file(State(state): State<ServeState>, Query(query): Query<PathQuery>) -> Response {
    let workspace = state.workspace.clone();
    let path = query.path;
    match tokio::task::spawn_blocking(move || workspace.read_file(&path)).await {
        Ok(Ok((path, content))) => Json(ApiOk {
            ok: true,
            data: FileData { path, content },
        })
        .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("file task join: {e}"),
        ),
    }
}

async fn get_bytes(State(state): State<ServeState>, Query(query): Query<PathQuery>) -> Response {
    let workspace = state.workspace.clone();
    let path = query.path;
    match tokio::task::spawn_blocking(move || workspace.read_preview_bytes(&path)).await {
        Ok(Ok((_path, mime, bytes))) => (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "private, no-store"),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("bytes task join: {e}"),
        ),
    }
}

async fn get_media(State(state): State<ServeState>, Query(query): Query<MediaQuery>) -> Response {
    let workspace = state.workspace.clone();
    let fresh = query.fresh.is_some();
    match tokio::task::spawn_blocking(move || {
        if fresh {
            workspace.invalidate_media();
        }
        workspace.list_media()
    })
    .await
    {
        // The Arc keeps the walk off the request path; the body is serialized
        // from an owned copy because the envelope owns its data.
        Ok(Ok(listing)) => Json(ApiOk {
            ok: true,
            data: (*listing).clone(),
        })
        .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("media task join: {e}"),
        ),
    }
}

async fn get_media_thumb(
    State(state): State<ServeState>,
    Query(query): Query<MediaThumbQuery>,
) -> Response {
    let workspace = state.workspace.clone();
    let MediaThumbQuery { path, w } = query;
    let edge = w.unwrap_or(320);
    match tokio::task::spawn_blocking(move || workspace.media_thumbnail(&path, edge)).await {
        Ok(Ok((_path, thumb))) => (
            [
                (header::CONTENT_TYPE, thumb.mime),
                (header::CACHE_CONTROL, "private, max-age=86400, immutable"),
            ],
            thumb.bytes,
        )
            .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("media thumb task join: {e}"),
        ),
    }
}

async fn get_sqlite(State(state): State<ServeState>, Query(query): Query<SqliteQuery>) -> Response {
    let workspace = state.workspace.clone();
    let SqliteQuery {
        path,
        table,
        offset,
    } = query;
    match tokio::task::spawn_blocking(move || workspace.sqlite_preview(&path, &table, offset)).await
    {
        Ok(Ok((path, preview))) => {
            let mut data = serde_json::to_value(&preview).unwrap_or_default();
            if let Some(obj) = data.as_object_mut() {
                obj.insert("path".to_string(), serde_json::Value::String(path));
            }
            Json(ApiOk { ok: true, data }).into_response()
        }
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("sqlite task join: {e}"),
        ),
    }
}

async fn get_symbols(State(state): State<ServeState>, Query(query): Query<PathQuery>) -> Response {
    let workspace = state.workspace.clone();
    let path = query.path;
    match tokio::task::spawn_blocking(move || {
        let (rel, content) = workspace.read_file(&path)?;
        let listed = symbols::list_file_symbols(&rel, &content);
        Ok::<_, WorkspaceError>((rel, listed))
    })
    .await
    {
        Ok(Ok((_, listed))) => Json(ApiOk {
            ok: true,
            data: SymbolsData { symbols: listed },
        })
        .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("symbols task join: {e}"),
        ),
    }
}

async fn get_symbol_at(
    State(state): State<ServeState>,
    Query(query): Query<SymbolAtQuery>,
) -> Response {
    let workspace = state.workspace.clone();
    match tokio::task::spawn_blocking(move || {
        let (rel, content) = workspace.read_file(&query.path)?;
        Ok::<_, WorkspaceError>(symbols::locate_symbol(
            &rel,
            &content,
            query.start,
            query.end,
        ))
    })
    .await
    {
        Ok(Ok(hit)) => Json(ApiOk {
            ok: true,
            data: hit,
        })
        .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("symbol-at task join: {e}"),
        ),
    }
}

/// `GET /api/workspace/knowledge`: the resident knowledge snapshot.
///
/// Never computes: it returns the last published snapshot (`ready: false`
/// while the first build is still running). Contract in
/// `docs/knowledge-references.md` §9.
async fn get_knowledge(State(state): State<ServeState>) -> Response {
    let _lap = crate::telemetry::latency::lap("knowledge_api.get");
    let root = state.workspace.sandbox().root().to_path_buf();
    let index = crate::knowledge::index::registered(&root)
        .unwrap_or_else(|| crate::knowledge::index::start(&root));
    Json(ApiOk {
        ok: true,
        data: index.snapshot().to_json(),
    })
    .into_response()
}

async fn post_symbol_refs(
    State(state): State<ServeState>,
    Json(body): Json<SymbolRefsBody>,
) -> Response {
    if body.refs.len() > MAX_SYMBOL_BATCH {
        return open_error(
            StatusCode::BAD_REQUEST,
            format!("at most {MAX_SYMBOL_BATCH} symbol refs"),
        );
    }
    let workspace = state.workspace.clone();
    let refs = body.refs;
    match tokio::task::spawn_blocking(move || symbols::resolve_symbol_refs(&workspace, &refs)).await
    {
        Ok(hits) => Json(ApiOk {
            ok: true,
            data: SymbolRefsData { refs: hits },
        })
        .into_response(),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("symbol-refs task join: {e}"),
        ),
    }
}

async fn post_citations(
    State(state): State<ServeState>,
    Json(body): Json<CitationsBody>,
) -> Response {
    if body.refs.len() > MAX_CITATION_BATCH {
        return open_error(
            StatusCode::BAD_REQUEST,
            format!("at most {MAX_CITATION_BATCH} citations"),
        );
    }
    let workspace = state.workspace.clone();
    let refs = body.refs;
    match tokio::task::spawn_blocking(move || citations::resolve_citations(&workspace, &refs)).await
    {
        Ok(hits) => Json(ApiOk {
            ok: true,
            data: CitationsData { refs: hits },
        })
        .into_response(),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("citations task join: {e}"),
        ),
    }
}

async fn post_reveal(State(state): State<ServeState>, Json(body): Json<RevealBody>) -> Response {
    let workspace = state.workspace.clone();
    let path = body.path;
    match tokio::task::spawn_blocking(move || workspace.reveal_in_file_manager(&path)).await {
        Ok(Ok(())) => Json(ApiOk {
            ok: true,
            data: serde_json::json!({ "revealed": true }),
        })
        .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("reveal task join: {e}"),
        ),
    }
}

async fn put_file(
    State(state): State<ServeState>,
    Query(query): Query<PathQuery>,
    Json(body): Json<FileBody>,
) -> Response {
    let workspace = state.workspace.clone();
    let path_arg = query.path;
    let content = body.content;
    let content_for_write = content.clone();
    match tokio::task::spawn_blocking(move || workspace.write_file(&path_arg, &content_for_write))
        .await
    {
        Ok(Ok(path)) => Json(ApiOk {
            ok: true,
            data: PathData { path },
        })
        .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("put_file task join: {e}"),
        ),
    }
}

async fn post_file(State(state): State<ServeState>, Json(body): Json<CreateFileBody>) -> Response {
    let workspace = state.workspace.clone();
    let path_arg = body.path;
    let content = body.content;
    let content_for_write = content.clone();
    match tokio::task::spawn_blocking(move || workspace.create_file(&path_arg, &content_for_write))
        .await
    {
        Ok(Ok(path)) => (
            StatusCode::CREATED,
            Json(ApiOk {
                ok: true,
                data: PathData { path },
            }),
        )
            .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("post_file task join: {e}"),
        ),
    }
}

async fn delete_file(State(state): State<ServeState>, Query(query): Query<PathQuery>) -> Response {
    let workspace = state.workspace.clone();
    let path_arg = query.path;
    let recursive = query.recursive;
    match tokio::task::spawn_blocking(move || workspace.delete_path(&path_arg, recursive)).await {
        Ok(Ok(path)) => Json(ApiOk {
            ok: true,
            data: PathData { path },
        })
        .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("delete_file task join: {e}"),
        ),
    }
}

async fn post_mkdir(State(state): State<ServeState>, Json(body): Json<MkdirBody>) -> Response {
    let workspace = state.workspace.clone();
    let path_arg = body.path;
    match tokio::task::spawn_blocking(move || workspace.mkdir(&path_arg)).await {
        Ok(Ok(path)) => (
            StatusCode::CREATED,
            Json(ApiOk {
                ok: true,
                data: PathData { path },
            }),
        )
            .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("mkdir task join: {e}"),
        ),
    }
}

async fn post_rename(State(state): State<ServeState>, Json(body): Json<RenameBody>) -> Response {
    let workspace = state.workspace.clone();
    let from = body.from;
    let to = body.to;
    let overwrite = body.overwrite;
    match tokio::task::spawn_blocking(move || workspace.rename_path(&from, &to, overwrite)).await {
        Ok(Ok((from, to))) => Json(ApiOk {
            ok: true,
            data: RenameData { from, to },
        })
        .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("rename task join: {e}"),
        ),
    }
}

async fn post_copy(State(state): State<ServeState>, Json(body): Json<CopyBody>) -> Response {
    let workspace = state.workspace.clone();
    let from = body.from;
    let to = body.to;
    let overwrite = body.overwrite;
    match tokio::task::spawn_blocking(move || workspace.copy_path(&from, &to, overwrite)).await {
        Ok(Ok(path)) => (
            StatusCode::CREATED,
            Json(ApiOk {
                ok: true,
                data: PathData { path },
            }),
        )
            .into_response(),
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("copy task join: {e}"),
        ),
    }
}

async fn post_blob(
    State(state): State<ServeState>,
    Query(query): Query<PathQuery>,
    body: Bytes,
) -> Response {
    write_blob(state, &query.path, &body, false).await
}

async fn put_blob(
    State(state): State<ServeState>,
    Query(query): Query<PathQuery>,
    body: Bytes,
) -> Response {
    write_blob(state, &query.path, &body, true).await
}

#[derive(Debug, Deserialize)]
struct GitPathsBody {
    pub paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct GitCommitBody {
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct GitLogQuery {
    pub limit: Option<usize>,
}

async fn git_blocking<T: Serialize + Send + 'static>(
    f: impl FnOnce() -> Result<T, GitError> + Send + 'static,
) -> Response {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(data)) => Json(ApiOk { ok: true, data }).into_response(),
        Ok(Err(e)) => git_error_response(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("git task join: {e}"),
        ),
    }
}

fn git_error_response(err: GitError) -> Response {
    (
        git::git_error_status(&err),
        Json(ApiErr {
            ok: false,
            error: err.to_string(),
        }),
    )
        .into_response()
}

async fn get_git_status(State(state): State<ServeState>) -> Response {
    let root = state.workspace.sandbox().root().to_path_buf();
    git_blocking(move || git::status(&root)).await
}

#[derive(Debug, Deserialize)]
struct GitShowQuery {
    path: String,
    rev: String,
}

async fn get_git_show(
    State(state): State<ServeState>,
    Query(query): Query<GitShowQuery>,
) -> Response {
    let sandbox = state.workspace.sandbox().clone();
    git_blocking(move || git::show_blob(&sandbox, &query.rev, &query.path)).await
}

async fn get_git_log(
    State(state): State<ServeState>,
    Query(query): Query<GitLogQuery>,
) -> Response {
    let root = state.workspace.sandbox().root().to_path_buf();
    git_blocking(move || git::log(&root, query.limit)).await
}

async fn post_git_stage(
    State(state): State<ServeState>,
    Json(body): Json<GitPathsBody>,
) -> Response {
    let sandbox = state.workspace.sandbox().clone();
    git_blocking(move || git::stage(&sandbox, &body.paths)).await
}

async fn post_git_unstage(
    State(state): State<ServeState>,
    Json(body): Json<GitPathsBody>,
) -> Response {
    let sandbox = state.workspace.sandbox().clone();
    git_blocking(move || git::unstage(&sandbox, &body.paths)).await
}

async fn post_git_restore(
    State(state): State<ServeState>,
    Json(body): Json<GitPathsBody>,
) -> Response {
    let sandbox = state.workspace.sandbox().clone();
    git_blocking(move || git::restore(&sandbox, &body.paths)).await
}

async fn post_git_commit(
    State(state): State<ServeState>,
    Json(body): Json<GitCommitBody>,
) -> Response {
    let sandbox = state.workspace.sandbox().clone();
    git_blocking(move || git::commit(&sandbox, &body.message)).await
}

async fn post_git_pull(State(state): State<ServeState>) -> Response {
    let root = state.workspace.sandbox().root().to_path_buf();
    git_blocking(move || git::pull(&root)).await
}

async fn post_git_push(State(state): State<ServeState>) -> Response {
    let root = state.workspace.sandbox().root().to_path_buf();
    git_blocking(move || git::push(&root)).await
}

async fn write_blob(state: ServeState, path: &str, body: &Bytes, overwrite: bool) -> Response {
    let workspace = state.workspace.clone();
    let path_owned = path.to_string();
    let bytes = body.clone();
    match tokio::task::spawn_blocking(move || {
        workspace.write_file_bytes(&path_owned, &bytes, overwrite)
    })
    .await
    {
        Ok(Ok(path)) => {
            let status = if overwrite {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            (
                status,
                Json(ApiOk {
                    ok: true,
                    data: PathData { path },
                }),
            )
                .into_response()
        }
        Ok(Err(e)) => workspace_error(e),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("write_blob task join: {e}"),
        ),
    }
}

fn workspace_error(err: WorkspaceError) -> Response {
    let (status, msg) = match &err {
        WorkspaceError::Sandbox(super::sandbox::SandboxError::Escape) => {
            (StatusCode::FORBIDDEN, err.to_string())
        }
        WorkspaceError::Sandbox(super::sandbox::SandboxError::Invalid(_)) => {
            (StatusCode::BAD_REQUEST, err.to_string())
        }
        WorkspaceError::NotFound(_)
        | WorkspaceError::Sandbox(super::sandbox::SandboxError::NotFound(_)) => {
            (StatusCode::NOT_FOUND, err.to_string())
        }
        WorkspaceError::AlreadyExists(_) => (StatusCode::CONFLICT, err.to_string()),
        WorkspaceError::TooLarge | WorkspaceError::PreviewTooLarge => {
            (StatusCode::PAYLOAD_TOO_LARGE, err.to_string())
        }
        WorkspaceError::NotFile(_)
        | WorkspaceError::IsDir(_)
        | WorkspaceError::Tree(_)
        | WorkspaceError::InvalidMove(_)
        | WorkspaceError::NotSqlite
        | WorkspaceError::UnknownTable
        | WorkspaceError::PreviewOffset
        | WorkspaceError::Sqlite(_) => (StatusCode::BAD_REQUEST, err.to_string()),
        WorkspaceError::Binary | WorkspaceError::Utf16 | WorkspaceError::NotUtf8 => {
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, err.to_string())
        }
        WorkspaceError::RevealUnsupported => (StatusCode::NOT_IMPLEMENTED, err.to_string()),
        WorkspaceError::MediaUnsupported(_) => {
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, err.to_string())
        }
        WorkspaceError::RevealFailed(_) | WorkspaceError::MediaFailed(_) => {
            (StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
        }
        WorkspaceError::Sandbox(super::sandbox::SandboxError::Io(e)) | WorkspaceError::Io(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
        }
    };
    (
        status,
        Json(ApiErr {
            ok: false,
            error: msg,
        }),
    )
        .into_response()
}
