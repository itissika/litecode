use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use super::WorkspaceError;
use super::citations::{self, CitationQuery, MAX_CITATION_BATCH};
use super::git::{self, GitError};
use super::service::WorkspaceService;
use super::symbols::{self, MAX_SYMBOL_BATCH, SymbolRefQuery};
use super::tree::TreeEntry;
use crate::lsp::deps::probe_workspace_servers;
use crate::serve::state::ServeState;

static INSTALL_TASKS: std::sync::LazyLock<Mutex<HashMap<String, InstallTask>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Debug, Clone, Serialize)]
struct InstallTask {
    task_id: String,
    server_id: String,
    status: String,
    error: Option<String>,
    progress: Option<InstallProgress>,
}

#[derive(Debug, Clone, Serialize)]
struct InstallProgress {
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
}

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

#[derive(Serialize)]
struct LspProbeData {
    servers: Vec<crate::lsp::deps::LspServerProbe>,
}

#[derive(Serialize)]
struct EnginesDetailData {
    retrieval: serde_json::Value,
    lsp: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct LspInstallBody {
    server_id: String,
}

#[derive(Serialize)]
struct LspInstallData {
    task_id: String,
    status: String,
    progress: Option<InstallProgress>,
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
    let (root, global_enabled) = {
        let rt = state.runtime.read().expect("runtime lock");
        (
            rt.workspace_root().to_path_buf(),
            rt.resolved.global_retrieval_enabled(),
        )
    };
    let engines = state.ide.engines.clone();
    let detail = match tokio::task::spawn_blocking(move || {
        engines.engines_detail_view(&root, global_enabled)
    })
    .await
    {
        Ok(detail) => detail,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiErr {
                    ok: false,
                    error: format!("engine detail task failed: {err}"),
                }),
            )
                .into_response();
        }
    };
    Json(ApiOk {
        ok: true,
        data: EnginesDetailData {
            retrieval: detail
                .get("retrieval")
                .cloned()
                .unwrap_or(serde_json::json!({})),
            lsp: detail.get("lsp").cloned().unwrap_or(serde_json::json!({})),
        },
    })
    .into_response()
}

#[derive(Serialize)]
struct RefreshData {
    desired: bool,
    mode: crate::engines::RefreshAcceptedMode,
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

    // Never hold `state.runtime.write()` across disk/IPC work (`request_refresh`),
    // otherwise `/health` and WS handlers reading `state.runtime` can stall.
    let resolved = state.runtime.read().expect("runtime lock").resolved.clone();
    let engines = state.workspace_engines.clone();
    let accepted = match tokio::task::spawn_blocking(move || engines.request_refresh(&resolved))
        .await
    {
        Ok(Ok(accepted)) => accepted,
        Ok(Err(error)) => {
            return open_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string());
        }
        Err(error) => {
            return open_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("refresh task join: {error}"),
            );
        }
    };
    let rt = state.runtime.clone();
    let _ = tokio::task::spawn_blocking(move || {
        rt.write()
            .expect("runtime lock")
            .sync_workspace_tool_readiness();
    })
    .await;
    Json(ApiOk {
        ok: true,
        data: RefreshData {
            desired: accepted.desired,
            mode: accepted.mode,
        },
    })
    .into_response()
}

async fn post_retrieval_search(
    State(state): State<ServeState>,
    Json(body): Json<crate::engines::code_search::HumanSearchRequest>,
) -> Response {
    // WP-166 §9: HTTP-only clients never send session/list or session/new; the
    // first retrieval search releases P2 startup work (session-index tick, GC).
    if !state.sessions.is_startup_settled() {
        state.sessions.mark_startup_settled();
    }
    let root = state
        .runtime
        .read()
        .expect("runtime lock")
        .workspace_root()
        .to_path_buf();
    if body.query.trim().is_empty() {
        return open_error(StatusCode::BAD_REQUEST, "query is required".into());
    }
    if body.corpus.trim().eq_ignore_ascii_case("session") {
        return match search_sessions_via_mind_mcp(&state, &body).await {
            Ok(page) => Json(ApiOk {
                ok: true,
                data: crate::engines::HumanSearchResponse {
                    text: Vec::new(),
                    semantic: None,
                    session_page: Some(page),
                },
            })
            .into_response(),
            Err(e) => open_error(StatusCode::INTERNAL_SERVER_ERROR, e),
        };
    }
    let engines = state.workspace_engines.clone();
    match tokio::task::spawn_blocking(move || engines.human_search(&root, &body)).await {
        Ok(Ok(data)) => Json(ApiOk { ok: true, data }).into_response(),
        Ok(Err(e)) => open_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => open_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("search task join: {e}"),
        ),
    }
}

async fn search_sessions_via_mind_mcp(
    state: &ServeState,
    body: &crate::engines::code_search::HumanSearchRequest,
) -> std::result::Result<crate::engines::SessionSearchPage, String> {
    #[derive(serde::Deserialize)]
    struct MindHit {
        #[serde(default)]
        session: String,
        #[serde(default)]
        session_id: String,
        #[serde(default)]
        trashed: bool,
        #[serde(default)]
        created_time: i64,
        #[serde(default)]
        updated_time: i64,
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
        truncated: bool,
    }

    let rt = state.runtime.read().expect("runtime lock").clone();
    rt.ensure_builtin_retrieval_running()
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
            crate::mcp::BUILTIN_RETRIEVAL_POOL_KEY,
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
    let mut groups_map: std::collections::HashMap<String, crate::engines::SessionSearchGroup> =
        std::collections::HashMap::new();

    for hit in data.hits {
        let sid = if !hit.session_id.is_empty() {
            hit.session_id
        } else {
            hit.session
        };
        if sid.is_empty() {
            continue;
        }
        let entry = groups_map.entry(sid.clone()).or_insert_with(|| {
            group_order.push(sid.clone());
            crate::engines::SessionSearchGroup {
                bot_name: state
                    .service
                    .bot_owner_for_session(&sid)
                    .map(|owner| owner.name),
                trashed: hit.trashed,
                created_time: hit.created_time,
                updated_time: hit.updated_time,
                path: format!(".litecode/sessions/{sid}.txt"),
                match_count: 0,
                hits: Vec::new(),
                session_id: sid,
            }
        });
        entry.match_count += 1;
        entry.hits.push(crate::engines::SessionSearchHitRow {
            line: hit.line,
            seq: hit.seq,
            summary: hit.summary,
        });
    }

    let groups: Vec<crate::engines::SessionSearchGroup> = group_order
        .into_iter()
        .filter_map(|sid| groups_map.remove(&sid))
        .collect();

    Ok(crate::engines::SessionSearchPage {
        groups,
        offset,
        next_offset: offset.saturating_add(returned_count),
        has_more: data.truncated,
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

    let task_id = uuid::Uuid::new_v4().to_string();
    let server_id = body.server_id.clone();

    {
        let mut tasks = INSTALL_TASKS.lock().unwrap();
        if let Some(task) = tasks
            .values()
            .find(|task| task.server_id == server_id && task.status == "installing")
        {
            return Json(ApiOk {
                ok: true,
                data: LspInstallData {
                    task_id: task.task_id.clone(),
                    status: task.status.clone(),
                    progress: task.progress.clone(),
                },
            })
            .into_response();
        }
        tasks.insert(
            task_id.clone(),
            InstallTask {
                task_id: task_id.clone(),
                server_id: server_id.clone(),
                status: "installing".to_string(),
                error: None,
                progress: None,
            },
        );
    }

    let tid = task_id.clone();
    let tid_for_progress = tid.clone();
    let sid = server_id.clone();
    tokio::spawn(async move {
        let progress = std::sync::Arc::new(move |downloaded_bytes, total_bytes| {
            if let Ok(mut tasks) = INSTALL_TASKS.lock()
                && let Some(task) = tasks.get_mut(&tid_for_progress)
            {
                task.progress = Some(InstallProgress {
                    downloaded_bytes,
                    total_bytes,
                });
            }
        });
        let result = crate::lsp::install::install_server_to_lsp_dir(&sid, Some(progress)).await;
        let mut tasks = INSTALL_TASKS.lock().unwrap();
        if let Some(task) = tasks.get_mut(&tid) {
            match result {
                Ok(()) => task.status = "done".to_string(),
                Err(e) => {
                    task.status = "failed".to_string();
                    task.error = Some(e.to_string());
                }
            }
        }
    });

    Json(ApiOk {
        ok: true,
        data: LspInstallData {
            task_id,
            status: "installing".to_string(),
            progress: None,
        },
    })
    .into_response()
}

async fn get_lsp_install_status(Query(query): Query<LspInstallStatusQuery>) -> Response {
    let tasks = INSTALL_TASKS.lock().unwrap();
    match tasks.get(&query.task_id) {
        Some(task) => Json(serde_json::json!({
            "ok": true,
            "data": {
                "task_id": task.task_id,
                "server_id": task.server_id,
                "status": task.status,
                "error": task.error,
                "progress": task.progress,
            }
        }))
        .into_response(),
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
    entries: Vec<crate::engines::path_index::MentionPath>,
}

async fn get_mention_paths(
    State(state): State<ServeState>,
    Query(query): Query<MentionPathsQuery>,
) -> Response {
    let index = state.workspace_engines.path_index();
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
        Ok(Ok(path)) => {
            if let Ok(abs) = state.workspace.sandbox().resolve(&path) {
                state.ide.apply_document_if_ready(&abs, &content).await;
            }
            Json(ApiOk {
                ok: true,
                data: PathData { path },
            })
            .into_response()
        }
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
        Ok(Ok(path)) => {
            if let Ok(abs) = state.workspace.sandbox().resolve(&path) {
                state.ide.apply_document_if_ready(&abs, &content).await;
            }
            (
                StatusCode::CREATED,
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
            format!("post_file task join: {e}"),
        ),
    }
}

async fn delete_file(State(state): State<ServeState>, Query(query): Query<PathQuery>) -> Response {
    let workspace = state.workspace.clone();
    let path_arg = query.path;
    let recursive = query.recursive;
    match tokio::task::spawn_blocking(move || {
        let abs = workspace.sandbox().resolve(&path_arg).ok();
        let path = workspace.delete_path(&path_arg, recursive)?;
        Ok::<_, WorkspaceError>((path, abs))
    })
    .await
    {
        Ok(Ok((path, abs))) => {
            if let Some(abs) = abs {
                state.ide.sync_document_if_ready(&abs).await;
            }
            Json(ApiOk {
                ok: true,
                data: PathData { path },
            })
            .into_response()
        }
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
        Ok(Ok((from, to))) => {
            if let Ok(abs) = state.workspace.sandbox().resolve(&from) {
                state.ide.sync_document_if_ready(&abs).await;
            }
            if let Ok(abs) = state.workspace.sandbox().resolve(&to) {
                state.ide.sync_document_if_ready(&abs).await;
            }
            Json(ApiOk {
                ok: true,
                data: RenameData { from, to },
            })
            .into_response()
        }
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
        Ok(Ok(path)) => {
            if let Ok(abs) = state.workspace.sandbox().resolve(&path) {
                state.ide.sync_document_if_ready(&abs).await;
            }
            (
                StatusCode::CREATED,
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
            if let Ok(abs) = state.workspace.sandbox().resolve(&path) {
                if let Ok(text) = std::str::from_utf8(body) {
                    state.ide.apply_document_if_ready(&abs, text).await;
                } else {
                    state.ide.sync_document_if_ready(&abs).await;
                }
            }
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
