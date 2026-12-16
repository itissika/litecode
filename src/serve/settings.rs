//! Settings REST API, split by ownership domain.
//!
//! * [`daemon_router`] is mounted at `/api/settings` on [`DaemonState`]: every
//!   install-wide definition (providers, models, agents, web engines, log level,
//!   global custom tools/suites/MCP) plus the aggregated tool catalog.
//! * [`workspace_router`] is mounted per workspace: workspace files only
//!   (`tools.json`, `excludes.json`, `.litecode` custom tools/MCP).
//!
//! Scope is a URL dimension, never a `?scope=` query flag.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::config::schema::{
    AgentProfile, AvailableStatus, LogSettings, McpServerDefinition, ToolOrigin,
};
use litecode_retrieval::WorkspaceEnginesPatch;
use crate::config::{CommitAck, ConfigManager, DocId, ResolvedConfig, WorkspaceState};
use crate::mcp::{McpConnectionPool, McpRunState, McpServerSnapshot, McpToolSchema};
use crate::serve::daemon::{DaemonState, MountedWorkspace};
use crate::serve::state::ServeState;
use crate::tool::availability::{
    SCOPE_CORE, SCOPE_GLOBAL, SCOPE_WORKSPACE, WorkspaceTag, available_tools_payload_in,
    retain_scope,
};
use crate::workspace::filter::{
    WorkspaceExcludesFile, WorkspaceExcludesLists, WorkspaceExcludesView,
};

#[derive(Serialize)]
struct ApiOk<T: Serialize> {
    ok: bool,
    #[serde(flatten)]
    data: T,
}

#[derive(Serialize)]
struct ApiErr {
    ok: bool,
    error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RevisionBody {
    #[ts(type = "number")]
    pub revision: u64,
    pub docs: Vec<DocId>,
}

#[derive(Deserialize)]
struct AgentBody {
    #[serde(flatten)]
    profile: AgentProfile,
}

#[derive(Deserialize)]
struct LogBody {
    level: Option<String>,
}

#[derive(Serialize)]
struct AgentListItem {
    id: String,
    role: crate::config::schema::AgentRole,
    description: String,
    allowed_subagents: Vec<String>,
    /// Every agent the settings surface can show is a built-in spec (I2). The
    /// flag exists so the Agents UI never keeps its own id list.
    builtin: bool,
}

#[derive(Serialize)]
struct AgentsListBody {
    agents: Vec<AgentListItem>,
}

/// One agent plus its provenance. `builtin` is a sibling of the profile so the
/// wire shape stays `{ builtin, role, model_ref, ... }` (W8 depends on it).
#[derive(Serialize)]
struct AgentDetailBody {
    builtin: bool,
    #[serde(flatten)]
    profile: AgentProfile,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct McpServersBody {
    pub servers: Vec<McpServerItem>,
}

// ---------------------------------------------------------------------------
// Daemon surface
// ---------------------------------------------------------------------------

pub fn daemon_router() -> Router<DaemonState> {
    Router::new()
        .route("/", get(get_settings))
        .route("/llm", get(get_llm))
        .route(
            "/providers/{id}/key",
            put(put_provider_key).delete(delete_provider_key),
        )
        .route("/custom-providers", post(post_custom_provider))
        .route(
            "/custom-providers/{id}",
            put(put_custom_provider).delete(delete_custom_provider),
        )
        // The model ref travels in the body, never in the path: a ref carries two
        // slashes (`commandcode/deepseek/deepseek-v4-flash`).
        .route("/models/enabled", put(put_model_enabled))
        .route("/agents", get(list_agents))
        .route("/agents/{id}", get(get_agent).put(put_agent))
        .route("/available-tools", get(get_available_tools))
        .route("/mcp-servers", get(list_global_mcp_servers))
        .route(
            "/mcp-servers/{id}",
            get(get_global_mcp_server)
                .put(put_global_mcp_server)
                .delete(delete_global_mcp_server),
        )
        .route("/mcp-servers/{id}/probe", post(start_global_mcp_server))
        .route("/mcp-servers/{id}/start", post(start_global_mcp_server))
        .route("/mcp-servers/{id}/stop", post(stop_global_mcp_server))
        .route(
            "/mcp-servers/{id}/restart",
            post(restart_global_mcp_server),
        )
        .route("/log", get(get_log).put(put_log))
        .route("/layer", get(get_global_layer))
        .route("/layer/models", put(put_global_layer_models))
        .route("/layer/rules", post(post_global_rule))
        .route("/layer/rules/{id}", delete(delete_global_rule))
        .route("/layer/skills", get(get_global_skills).post(post_global_skill))
        .route("/layer/skills/{id}", delete(delete_global_skill))
        .route("/layer/plugins/{id}/enabled", put(put_global_plugin_enabled))
        // An unknown settings path is an API 404, not a static-file response. The
        // SPA fallback (`ServeDir`) answers 405 for POST/PUT/DELETE, which would
        // turn a removed route into a misleading "wrong method" error.
        .fallback(unknown_endpoint)
        // Scope is a URL dimension now: a stale `?scope=` caller would otherwise
        // hit the global handler and silently mutate install-wide state.
        .layer(middleware::from_fn(reject_scope_query))
}

/// Fail loud on the deleted `?scope=` flag instead of acting on the wrong scope.
async fn reject_scope_query(request: Request, next: Next) -> Response {
    let has_scope = request.uri().query().is_some_and(|query| {
        query.split('&').any(|pair| {
            let key = pair.split('=').next().unwrap_or_default();
            key == "scope" || key == "%73cope"
        })
    });
    if has_scope {
        return (
            StatusCode::BAD_REQUEST,
            Json(ApiErr {
                ok: false,
                error: "scope_query_removed: use /api/workspaces/{id}/settings/* for workspace scope"
                    .to_string(),
            }),
        )
            .into_response();
    }
    next.run(request).await
}

// ---------------------------------------------------------------------------
// Workspace surface
// ---------------------------------------------------------------------------

pub fn workspace_router() -> Router<ServeState> {
    Router::new()
        .route("/engines", get(get_engines).put(put_engines))
        .route("/excludes", get(get_excludes).put(put_excludes))
        .route("/layer", get(get_workspace_layer))
        .route("/layer/models", put(put_workspace_layer_models))
        .route("/layer/rules", post(post_workspace_rule))
        .route("/layer/rules/{id}", delete(delete_workspace_rule))
        .route("/layer/skills", get(get_workspace_skills).post(post_workspace_skill))
        .route("/layer/skills/{id}", delete(delete_workspace_skill))
        .route("/layer/plugins/{id}/enabled", put(put_workspace_plugin_enabled))
        .route("/mcp-servers", get(list_workspace_mcp_servers))
        .route(
            "/mcp-servers/{id}",
            get(get_workspace_mcp_server)
                .put(put_workspace_mcp_server)
                .delete(delete_workspace_mcp_server),
        )
        .route("/mcp-servers/{id}/probe", post(start_workspace_mcp_server))
        .route("/mcp-servers/{id}/start", post(start_workspace_mcp_server))
        .route("/mcp-servers/{id}/stop", post(stop_workspace_mcp_server))
        .route(
            "/mcp-servers/{id}/restart",
            post(restart_workspace_mcp_server),
        )
        .fallback(unknown_endpoint)
}

async fn unknown_endpoint() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(ApiErr {
            ok: false,
            error: "unknown settings endpoint".to_string(),
        }),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Global (daemon) handlers
// ---------------------------------------------------------------------------

/// Install-wide view: every workspace overlay is empty here, so a global tool
/// card can never be shadowed by whichever workspace happened to answer.
fn daemon_global_resolved(daemon: &DaemonState) -> crate::types::Result<ResolvedConfig> {
    let settings = daemon.settings_writer.load_settings()?;
    let catalog = daemon.settings_writer.catalog()?;
    Ok(ConfigManager::resolve(
        settings,
        empty_workspace_layer(daemon),
        catalog,
    ))
}

fn empty_workspace_layer(daemon: &DaemonState) -> WorkspaceState {
    let root = daemon
        .mounted_workspaces()
        .first()
        .map(|mounted| mounted.root().to_path_buf())
        .or_else(|| daemon.db_path.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    WorkspaceState::new(root)
}

/// The default mount's workspace layer: global deletes ask it whether a
/// workspace override keeps a binding alive.
fn default_workspace_layer(daemon: &DaemonState) -> WorkspaceState {
    daemon
        .default_workspace_id
        .as_deref()
        .and_then(|id| daemon.get_mounted(id))
        .map(|mounted| {
            mounted
                .state
                .runtime
                .read()
                .expect("runtime lock")
                .workspace
                .clone()
        })
        .unwrap_or_else(|| empty_workspace_layer(daemon))
}

/// Global MCP definitions are process-wide, but their process lives in a pool
/// owned by a workspace. The default mount is the host (it always exists).
struct McpHost {
    pool: Arc<McpConnectionPool>,
    root: PathBuf,
}

fn default_mcp_host(daemon: &DaemonState) -> Option<McpHost> {
    let mounted: Arc<MountedWorkspace> = daemon
        .default_workspace_id
        .as_deref()
        .and_then(|id| daemon.get_mounted(id))
        .or_else(|| daemon.mounted_workspaces().first().cloned())?;
    let pool = Arc::clone(&mounted.state.runtime.read().expect("runtime lock").mcp_pool);
    Some(McpHost {
        pool,
        root: mounted.root().to_path_buf(),
    })
}

fn no_mcp_host() -> Response {
    (
        StatusCode::CONFLICT,
        Json(ApiErr {
            ok: false,
            error: "no_workspace_mounted".to_string(),
        }),
    )
        .into_response()
}

async fn get_settings(State(daemon): State<DaemonState>) -> Response {
    match daemon.settings_writer.summary() {
        Ok(summary) => ok_json(summary),
        Err(e) => settings_error(e),
    }
}

/// The single LLM projection: catalog providers/models + credential state.
async fn get_llm(State(daemon): State<DaemonState>) -> Response {
    match daemon.settings_writer.llm_view() {
        Ok(view) => ok_json(view),
        Err(e) => settings_error(e),
    }
}

#[derive(Deserialize)]
struct ProviderKeyBody {
    api_key: String,
}

/// 404 unless the provider is declared in the catalog.
///
/// The catalog is the only place provider identity comes from, so an unknown id
/// is a not-found rather than a validation error.
fn require_catalog_provider(daemon: &DaemonState, provider_id: &str) -> Option<Response> {
    match daemon.settings_writer.catalog() {
        Ok(catalog) if catalog.provider(provider_id).is_some() => None,
        Ok(_) => Some(
            (
                StatusCode::NOT_FOUND,
                Json(ApiErr {
                    ok: false,
                    error: format!(
                        "provider '{provider_id}' is not declared in the provider catalog"
                    ),
                }),
            )
                .into_response(),
        ),
        Err(error) => Some(settings_error(error)),
    }
}

async fn put_provider_key(
    State(daemon): State<DaemonState>,
    AxumPath(provider_id): AxumPath<String>,
    Json(body): Json<ProviderKeyBody>,
) -> Response {
    if let Some(response) = require_catalog_provider(&daemon, &provider_id) {
        return response;
    }
    match daemon
        .settings_writer
        .write_provider_key(&provider_id, &body.api_key)
    {
        Ok(ack) => {
            daemon.settings_writer.reload_all_global(&ack.docs);
            daemon.sync_loaded_session_models(&ack.docs).await;
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn delete_provider_key(
    State(daemon): State<DaemonState>,
    AxumPath(provider_id): AxumPath<String>,
) -> Response {
    if let Some(response) = require_catalog_provider(&daemon, &provider_id) {
        return response;
    }
    match daemon.settings_writer.delete_provider_key(&provider_id) {
        Ok(ack) => {
            daemon.settings_writer.reload_all_global(&ack.docs);
            daemon.sync_loaded_session_models(&ack.docs).await;
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

/// 409 on an id that is already taken; everything else is the writer's call.
async fn post_custom_provider(
    State(daemon): State<DaemonState>,
    Json(body): Json<crate::provider_catalog::CustomProviderInput>,
) -> Response {
    let provider_id = body.provider_id();
    match daemon.settings_writer.catalog() {
        Ok(catalog) if catalog.provider(&provider_id).is_some() => {
            return (
                StatusCode::CONFLICT,
                Json(ApiErr {
                    ok: false,
                    error: format!("provider '{provider_id}' already exists"),
                }),
            )
                .into_response();
        }
        Ok(_) => {}
        Err(error) => return settings_error(error),
    }
    match daemon.settings_writer.add_custom_provider(&body) {
        Ok(ack) => {
            daemon.settings_writer.reload_all_global(&ack.docs);
            daemon.sync_loaded_session_models(&ack.docs).await;
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

/// Only custom providers can be edited; a seed id is a not-found.
async fn put_custom_provider(
    State(daemon): State<DaemonState>,
    AxumPath(provider_id): AxumPath<String>,
    Json(body): Json<crate::provider_catalog::CustomProviderUpdate>,
) -> Response {
    let declared = match daemon.settings_writer.catalog() {
        Ok(catalog) => catalog.provider(&provider_id).is_some(),
        Err(error) => return settings_error(error),
    };
    if !crate::provider_catalog::is_custom_provider_id(&provider_id) || !declared {
        return not_found(format!("custom provider '{provider_id}' does not exist"));
    }
    match daemon
        .settings_writer
        .update_custom_provider(&provider_id, &body)
    {
        Ok(ack) => {
            daemon.settings_writer.reload_all_global(&ack.docs);
            daemon.sync_loaded_session_models(&ack.docs).await;
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

/// Only custom providers can be deleted; a seed id is a not-found.
async fn delete_custom_provider(
    State(daemon): State<DaemonState>,
    AxumPath(provider_id): AxumPath<String>,
) -> Response {
    let declared = match daemon.settings_writer.catalog() {
        Ok(catalog) => catalog.provider(&provider_id).is_some(),
        Err(error) => return settings_error(error),
    };
    if !crate::provider_catalog::is_custom_provider_id(&provider_id) || !declared {
        return not_found(format!("custom provider '{provider_id}' does not exist"));
    }
    match daemon.settings_writer.delete_custom_provider(&provider_id) {
        Ok(ack) => {
            daemon.settings_writer.reload_all_global(&ack.docs);
            daemon.sync_loaded_session_models(&ack.docs).await;
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

#[derive(Deserialize)]
struct ModelEnabledBody {
    /// `ref` is a Rust keyword, so the field is named for the wire contract.
    #[serde(rename = "ref")]
    reference: String,
    enabled: bool,
}

async fn put_model_enabled(
    State(daemon): State<DaemonState>,
    Json(body): Json<ModelEnabledBody>,
) -> Response {
    match daemon
        .settings_writer
        .set_model_enabled(&body.reference, body.enabled)
    {
        Ok(ack) => {
            daemon.settings_writer.reload_all_global(&ack.docs);
            daemon.sync_loaded_session_models(&ack.docs).await;
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn list_agents(State(daemon): State<DaemonState>) -> Response {
    match daemon.settings_writer.load_settings() {
        Ok(settings) => {
            let mut agents: Vec<AgentListItem> = settings
                .agents
                .iter()
                .map(|(id, profile)| AgentListItem {
                    id: id.clone(),
                    role: profile.role,
                    description: profile.description.clone(),
                    allowed_subagents: profile.allowed_subagents.clone(),
                    builtin: crate::config::global_db::is_builtin_agent(id),
                })
                .collect();
            agents.sort_by(|a, b| a.id.cmp(&b.id));
            ok_json(AgentsListBody { agents })
        }
        Err(e) => settings_error(e),
    }
}

/// The built-in spec is the only agent source, so an unknown id is a plain 404.
async fn get_agent(State(daemon): State<DaemonState>, AxumPath(id): AxumPath<String>) -> Response {
    let resolved = match daemon_global_resolved(&daemon) {
        Ok(resolved) => resolved,
        Err(e) => return settings_error(e),
    };
    match resolved.agents().get(&id).cloned() {
        Some(profile) => ok_json(AgentDetailBody {
            builtin: crate::config::global_db::is_builtin_agent(&id),
            profile,
        }),
        None => (
            StatusCode::NOT_FOUND,
            Json(ApiErr {
                ok: false,
                error: format!("agent not found: {id}"),
            }),
        )
            .into_response(),
    }
}

async fn put_agent(
    State(daemon): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<AgentBody>,
) -> Response {
    let resolved = match daemon_global_resolved(&daemon) {
        Ok(resolved) => resolved,
        Err(e) => return settings_error(e),
    };
    // An agent must point at a model that exists and whose provider has a key.
    // This is the strict half of the rule: a turn would hard-fail anyway, so the
    // write fails first with an actionable message.
    let model_ref = body.profile.model_ref.trim().to_string();
    if !model_ref.is_empty() && resolved.model_for_agent_ref(&model_ref).is_none() {
        return validation_error(crate::types::LitecodeError::Config(format!(
            "model '{model_ref}' is not selectable: add the provider API key in Settings → Providers, \
             or pick a model declared in the provider catalog"
        )));
    }
    match daemon.settings_writer.write_agent(&id, body.profile) {
        Ok(ack) => {
            daemon.settings_writer.reload_all_global(&ack.docs);
            daemon.sync_loaded_session_models(&ack.docs).await;
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

fn mcp_available_status(status: McpRunState) -> AvailableStatus {
    match status {
        McpRunState::Running => AvailableStatus::Ready,
        McpRunState::Starting => AvailableStatus::Warming,
        McpRunState::Error => AvailableStatus::Down,
        McpRunState::Stopped => AvailableStatus::Disabled,
    }
}

/// The aggregated catalog: `core` + `global` once, then one `workspace` block
/// per mounted workspace.
async fn get_available_tools(State(daemon): State<DaemonState>) -> Response {
    let global_resolved = match daemon_global_resolved(&daemon) {
        Ok(resolved) => resolved,
        Err(e) => return settings_error(e),
    };
    let mut global_statuses = HashMap::new();
    if let Some(host) = default_mcp_host(&daemon) {
        let mut keys: Vec<(String, String)> = global_resolved
            .mcp_servers()
            .keys()
            .map(|id| (id.clone(), global_pool_key(id)))
            .collect();
        keys.sort();
        for (server_id, key) in keys {
            let snapshot = host.pool.snapshot(&key).await;
            let catalog_id = crate::config::global_db::tools::mcp_catalog_id(&server_id);
            global_statuses.insert(catalog_id, mcp_available_status(snapshot.status));
        }
    }
    let mut payload = available_tools_payload_in(&global_resolved, global_statuses, None);
    // Workspace cards are re-emitted per workspace below, so the global block
    // keeps only the two install-wide layers.
    payload.tools.retain(|tool| {
        matches!(
            tool.origin_scope.as_deref(),
            Some(SCOPE_CORE) | Some(SCOPE_GLOBAL)
        )
    });

    for mounted in daemon.mounted_workspaces() {
        let workspace_id = mounted.workspace_id().to_string();
        let root = mounted.root().to_path_buf();
        let workspace_name =
            crate::config::global_db::default_display_name(&root.to_string_lossy());
        let is_default = daemon.default_workspace_id.as_deref() == Some(workspace_id.as_str());
        // Workspace `.litecode` files change outside the Settings writer (human
        // edit / another process), so refresh before projecting.
        let (resolved, mcp_pool) = {
            let mut runtime = mounted.state.runtime.write().expect("runtime lock");
            runtime.sync_workspace_tool_readiness();
            (runtime.resolved.clone(), Arc::clone(&runtime.mcp_pool))
        };
        let mut statuses = HashMap::new();
        // Global MCP cards take their status from the default mount, which owns
        // the process the other workspaces proxy through.
        let mut server_keys: Vec<(String, String)> = resolved
            .mcp_servers()
            .keys()
            .map(|id| (id.clone(), resolved.mcp_pool_key(id)))
            .filter(|(_, key)| key.starts_with("workspace:") || is_default)
            .collect();
        server_keys.sort();
        for (server_id, key) in server_keys {
            let snapshot = mcp_pool.snapshot(&key).await;
            let catalog_id = crate::config::global_db::tools::mcp_catalog_id(&server_id);
            if key.starts_with("global:") {
                if is_default {
                    statuses.insert(catalog_id, mcp_available_status(snapshot.status));
                }
                continue;
            }
            statuses.insert(catalog_id, mcp_available_status(snapshot.status));
        }
        let mut scoped = available_tools_payload_in(
            &resolved,
            statuses,
            Some(WorkspaceTag {
                workspace_id: &workspace_id,
                workspace_name: &workspace_name,
            }),
        );
        retain_scope(&mut scoped, SCOPE_WORKSPACE);
        payload.tools.extend(scoped.tools);
        payload.code_rejections.extend(scoped.code_rejections);
        payload.catalog_errors.extend(scoped.catalog_errors);
    }
    ok_json(payload)
}

// ---------------------------------------------------------------------------
// Global MCP servers (definitions here, process in the default mount's pool)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct McpServerItem {
    pub id: String,
    pub origin: ToolOrigin,
    #[serde(flatten)]
    pub def: McpServerDefinition,
    pub status: McpRunState,
    pub tools: Vec<McpToolSchema>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct McpProbeResult {
    pub ready: bool,
    pub status: McpRunState,
    pub tools: Vec<McpToolSchema>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn global_pool_key(id: &str) -> String {
    format!("global:{id}")
}

fn workspace_pool_key(id: &str) -> String {
    format!("workspace:{id}")
}

fn mcp_item(
    id: String,
    origin: ToolOrigin,
    def: McpServerDefinition,
    snap: McpServerSnapshot,
) -> McpServerItem {
    McpServerItem {
        id,
        origin,
        def,
        status: snap.status,
        tools: snap.tools,
        error: snap.error,
    }
}

async fn list_global_mcp_servers(State(daemon): State<DaemonState>) -> Response {
    let defs = match daemon.settings_writer.list_mcp_servers() {
        Ok(defs) => defs,
        Err(e) => return settings_error(e),
    };
    let Some(host) = default_mcp_host(&daemon) else {
        return no_mcp_host();
    };
    let snaps = host.pool.snapshots().await;
    let servers = defs
        .into_iter()
        .map(|(id, def)| {
            let snap = snaps
                .get(&global_pool_key(&id))
                .cloned()
                .unwrap_or_default();
            mcp_item(id, ToolOrigin::Global, def, snap)
        })
        .collect();
    ok_json(McpServersBody { servers })
}

async fn get_global_mcp_server(
    State(daemon): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let def = match daemon.settings_writer.get_mcp_server(&id) {
        Ok(Some(def)) => def,
        Ok(None) => return not_found(format!("MCP server not found: {id}")),
        Err(e) => return settings_error(e),
    };
    let Some(host) = default_mcp_host(&daemon) else {
        return no_mcp_host();
    };
    let snap = host.pool.snapshot(&global_pool_key(&id)).await;
    ok_json(mcp_item(id, ToolOrigin::Global, def, snap))
}

async fn put_global_mcp_server(
    State(daemon): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<McpServerDefinition>,
) -> Response {
    match daemon.settings_writer.write_mcp_server(&id, body) {
        Ok(ack) => {
            daemon.settings_writer.reload_all_global(&ack.docs);
            daemon.sync_loaded_session_models(&ack.docs).await;
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn delete_global_mcp_server(
    State(daemon): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let workspace = default_workspace_layer(&daemon);
    match daemon.settings_writer.delete_mcp_server(&id, &workspace) {
        Ok(ack) => {
            let key = global_pool_key(&id);
            for mounted in daemon.mounted_workspaces() {
                let pool = mounted
                    .state
                    .runtime
                    .read()
                    .expect("runtime lock")
                    .mcp_pool
                    .clone();
                pool.stop(&key).await;
            }
            daemon.settings_writer.reload_all_global(&ack.docs);
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn start_global_mcp_server(
    State(daemon): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(host) = default_mcp_host(&daemon) else {
        return no_mcp_host();
    };
    let def = match daemon.settings_writer.get_mcp_server(&id) {
        Ok(Some(def)) => def,
        Ok(None) => return not_found(format!("MCP server not found: {id}")),
        Err(e) => return settings_error(e),
    };
    let key = global_pool_key(&id);
    let cwd = Some(host.root.clone());
    mcp_lifecycle_result(host.pool.start(&key, &def, cwd).await, &key, &host.pool).await
}

async fn restart_global_mcp_server(
    State(daemon): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(host) = default_mcp_host(&daemon) else {
        return no_mcp_host();
    };
    let def = match daemon.settings_writer.get_mcp_server(&id) {
        Ok(Some(def)) => def,
        Ok(None) => return not_found(format!("MCP server not found: {id}")),
        Err(e) => return settings_error(e),
    };
    let key = global_pool_key(&id);
    for mounted in daemon.mounted_workspaces() {
        let pool = mounted
            .state
            .runtime
            .read()
            .expect("runtime lock")
            .mcp_pool
            .clone();
        if !Arc::ptr_eq(&pool, &host.pool) {
            pool.stop(&key).await;
        }
    }
    let cwd = Some(host.root.clone());
    mcp_lifecycle_result(
        host.pool.restart(&key, &def, cwd).await,
        &key,
        &host.pool,
    )
    .await
}

async fn stop_global_mcp_server(
    State(daemon): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(host) = default_mcp_host(&daemon) else {
        return no_mcp_host();
    };
    let key = global_pool_key(&id);
    for mounted in daemon.mounted_workspaces() {
        let pool = mounted
            .state
            .runtime
            .read()
            .expect("runtime lock")
            .mcp_pool
            .clone();
        pool.stop(&key).await;
    }
    let snap = host.pool.snapshot(&key).await;
    ok_json(McpProbeResult {
        ready: false,
        status: snap.status,
        tools: snap.tools,
        error: snap.error,
    })
}

async fn get_log(State(daemon): State<DaemonState>) -> Response {
    match daemon.settings_writer.load_settings() {
        Ok(settings) => ok_json(settings.log),
        Err(e) => settings_error(e),
    }
}

async fn put_log(State(daemon): State<DaemonState>, Json(body): Json<LogBody>) -> Response {
    match daemon
        .settings_writer
        .write_log(LogSettings { level: body.level })
    {
        Ok(ack) => {
            daemon.settings_writer.reload_all_global(&ack.docs);
            daemon.sync_loaded_session_models(&ack.docs).await;
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

// ---------------------------------------------------------------------------
// Workspace handlers
// ---------------------------------------------------------------------------

fn workspace_root(state: &ServeState) -> PathBuf {
    state
        .runtime
        .read()
        .expect("runtime lock")
        .workspace_root()
        .to_path_buf()
}

fn mcp_pool(state: &ServeState) -> Arc<McpConnectionPool> {
    Arc::clone(&state.runtime.read().expect("runtime lock").mcp_pool)
}

async fn list_workspace_mcp_servers(State(state): State<ServeState>) -> Response {
    let root = workspace_root(&state);
    let defs = match state.settings_writer.list_workspace_mcp_servers(&root) {
        Ok(defs) => defs,
        Err(e) => return settings_error(e),
    };
    let pool = mcp_pool(&state);
    let snaps = pool.snapshots().await;
    let servers = defs
        .into_iter()
        .map(|(id, def)| {
            let snap = snaps
                .get(&workspace_pool_key(&id))
                .cloned()
                .unwrap_or_default();
            mcp_item(id, ToolOrigin::Workspace, def, snap)
        })
        .collect();
    ok_json(McpServersBody { servers })
}

async fn get_workspace_mcp_server(
    State(state): State<ServeState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let root = workspace_root(&state);
    let def = match state.settings_writer.get_workspace_mcp_server(&root, &id) {
        Ok(Some(def)) => def,
        Ok(None) => return not_found(format!("MCP server not found: {id}")),
        Err(e) => return settings_error(e),
    };
    let snap = mcp_pool(&state)
        .snapshot(&workspace_pool_key(&id))
        .await;
    ok_json(mcp_item(id, ToolOrigin::Workspace, def, snap))
}

async fn put_workspace_mcp_server(
    State(state): State<ServeState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<McpServerDefinition>,
) -> Response {
    let root = workspace_root(&state);
    match state
        .settings_writer
        .write_workspace_mcp_server(&root, &id, body)
    {
        Ok(ack) => {
            reload_workspace_after_write(&state, &ack, "MCP server write");
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn delete_workspace_mcp_server(
    State(state): State<ServeState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let root = workspace_root(&state);
    let key = workspace_pool_key(&id);
    mcp_pool(&state).stop(&key).await;
    match state.settings_writer.delete_workspace_mcp_server(&root, &id) {
        Ok(ack) => {
            reload_workspace_after_write(&state, &ack, "MCP server delete");
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn start_workspace_mcp_server(
    State(state): State<ServeState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let root = workspace_root(&state);
    let def = match state.settings_writer.get_workspace_mcp_server(&root, &id) {
        Ok(Some(def)) => def,
        Ok(None) => return not_found(format!("MCP server not found: {id}")),
        Err(e) => return settings_error(e),
    };
    let key = workspace_pool_key(&id);
    let pool = mcp_pool(&state);
    mcp_lifecycle_result(
        pool.start(&key, &def, Some(root)).await,
        &key,
        &pool,
    )
    .await
}

async fn restart_workspace_mcp_server(
    State(state): State<ServeState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let root = workspace_root(&state);
    let def = match state.settings_writer.get_workspace_mcp_server(&root, &id) {
        Ok(Some(def)) => def,
        Ok(None) => return not_found(format!("MCP server not found: {id}")),
        Err(e) => return settings_error(e),
    };
    let key = workspace_pool_key(&id);
    let pool = mcp_pool(&state);
    mcp_lifecycle_result(
        pool.restart(&key, &def, Some(root)).await,
        &key,
        &pool,
    )
    .await
}

async fn stop_workspace_mcp_server(
    State(state): State<ServeState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let key = workspace_pool_key(&id);
    let pool = mcp_pool(&state);
    pool.stop(&key).await;
    let snap = pool.snapshot(&key).await;
    ok_json(McpProbeResult {
        ready: false,
        status: snap.status,
        tools: snap.tools,
        error: snap.error,
    })
}

async fn mcp_lifecycle_result(
    result: crate::types::Result<Vec<McpToolSchema>>,
    key: &str,
    pool: &Arc<McpConnectionPool>,
) -> Response {
    let snap = pool.snapshot(key).await;
    match result {
        Ok(schemas) => ok_json(McpProbeResult {
            ready: true,
            status: snap.status,
            tools: schemas,
            error: None,
        }),
        Err(e) => ok_json(McpProbeResult {
            ready: false,
            status: snap.status,
            tools: vec![],
            error: Some(e.to_string()),
        }),
    }
}

async fn get_excludes(State(state): State<ServeState>) -> Response {
    let root = workspace_root(&state);
    match state.settings_writer.get_excludes(&root) {
        Ok(file) => ok_json(WorkspaceExcludesView::from_file(&file)),
        Err(e) => settings_error(e),
    }
}

async fn put_excludes(
    State(state): State<ServeState>,
    Json(body): Json<WorkspaceExcludesLists>,
) -> Response {
    let root = workspace_root(&state);
    let file = WorkspaceExcludesFile {
        version: 1,
        files_exclude: body.files_exclude,
        search_exclude: body.search_exclude,
        watcher_exclude: body.watcher_exclude,
        code_index_extensions: body.code_index_extensions,
        git_ignore: body.git_ignore,
        explorer_git_ignore: body.explorer_git_ignore,
    };
    match state.settings_writer.write_excludes(&root, file) {
        Ok(ack) => {
            reload_workspace_after_write(&state, &ack, "excludes write");
            notify_core_reconcile(&state).await;
            match state.settings_writer.get_excludes(&root) {
                Ok(saved) => ok_json(WorkspaceExcludesView::from_file(&saved)),
                Err(e) => settings_error(e),
            }
        }
        Err(e) => settings_write_error(e),
    }
}

async fn get_engines(State(state): State<ServeState>) -> Response {
    let root = workspace_root(&state);
    match state.settings_writer.get_engines(&root) {
        Ok(file) => ok_json(file),
        Err(e) => settings_error(e),
    }
}

async fn put_engines(
    State(state): State<ServeState>,
    Json(body): Json<WorkspaceEnginesPatch>,
) -> Response {
    let root = workspace_root(&state);
    match state.settings_writer.write_engines(&root, body) {
        Ok(ack) => {
            reload_workspace_after_write(&state, &ack, "engines write");
            let _ = crate::serve::engine_rpc::reconcile_workspace(&root).await;
            notify_core_reconcile(&state).await;
            ok_json(revision_body(ack))
        }
        Err(e) => settings_write_error(e),
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn revision_body(ack: CommitAck) -> RevisionBody {
    RevisionBody {
        revision: ack.generation,
        docs: ack.docs,
    }
}

async fn notify_core_reconcile(state: &ServeState) {
    let rt = state.runtime.read().expect("runtime lock").clone();
    if rt
        .mcp_pool
        .snapshot(crate::mcp::BUILTIN_CORE_POOL_KEY)
        .await
        .status
        == crate::mcp::McpRunState::Running
    {
        let _ = rt
            .mcp_pool
            .call_running_tool(
                crate::mcp::BUILTIN_CORE_POOL_KEY,
                "engine_reconcile",
                serde_json::json!({}),
                15,
            )
            .await;
    }
}

/// Workspace commits answer their own runtime: the global domain is untouched.
fn reload_workspace_after_write(state: &ServeState, ack: &CommitAck, what: &str) {
    let mut runtime = state.runtime.write().expect("runtime lock");
    let plan = DocId::apply_plan(&ack.docs);
    if let Err(e) = runtime.apply_workspace(&ack.docs) {
        tracing::warn!(error = %e, "{what}: runtime apply failed");
    }
    if plan.reload_workspace {
        // The write was accepted, so no turn is running in this workspace: disk
        // is the tool-definition truth and this is a safe reload point.
        runtime.sync_workspace_tool_readiness();
    }
}

fn ok_json<T: Serialize>(data: T) -> Response {
    Json(ApiOk { ok: true, data }).into_response()
}

fn not_found(error: String) -> Response {
    (StatusCode::NOT_FOUND, Json(ApiErr { ok: false, error })).into_response()
}

fn turn_blocked() -> Response {
    (
        StatusCode::CONFLICT,
        Json(ApiErr {
            ok: false,
            error: "turn_in_progress".into(),
        }),
    )
        .into_response()
}

fn settings_write_error(err: crate::types::LitecodeError) -> Response {
    if matches!(&err, crate::types::LitecodeError::Config(msg) if msg == "turn_in_progress") {
        return turn_blocked();
    }
    if matches!(&err, crate::types::LitecodeError::Config(_)) {
        return validation_error(err);
    }
    settings_error(err)
}

fn validation_error(err: crate::types::LitecodeError) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(ApiErr {
            ok: false,
            error: err.to_string(),
        }),
    )
        .into_response()
}

fn settings_error(err: crate::types::LitecodeError) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ApiErr {
            ok: false,
            error: err.to_string(),
        }),
    )
        .into_response()
}


// ---- Isomorphic Declarative Layer API (Global & Workspace) ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LayerRuleItem {
    pub id: String,
    pub path: String,
    pub paths: Vec<String>,
    pub always: bool,
    pub source: crate::config::layer::LayerSource,
    pub overridden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LayerSkillItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub path: String,
    pub source: crate::config::layer::LayerSource,
    pub overridden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LayerPluginItem {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub path: String,
    pub source: crate::config::layer::LayerSource,
    pub mcp_count: usize,
    pub apps_count: usize,
    pub rules_count: usize,
    pub skills_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LayerErrorItem {
    pub source: String,
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LayerAgentInfo {
    pub id: String,
    pub role: String,
    pub description: String,
    pub model_ref: String,
    pub effective_model_ref: String,
    pub inherited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LayerResponse {
    pub scope: String,
    pub dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_dir: Option<String>,
    pub agents: Vec<LayerAgentInfo>,
    pub models: std::collections::BTreeMap<String, String>,
    pub effective_models: std::collections::BTreeMap<String, String>,
    pub extensions: Vec<crate::config::layer::ExtensionGroup>,
    pub rules: Vec<LayerRuleItem>,
    pub skills: Vec<LayerSkillItem>,
    pub plugins: Vec<LayerPluginItem>,
    pub errors: Vec<LayerErrorItem>,
}

fn build_layer_agents(
    layer_models: &std::collections::BTreeMap<String, String>,
    effective_models: &std::collections::BTreeMap<String, String>,
    is_workspace: bool,
) -> Vec<LayerAgentInfo> {
    crate::config::global_db::builtin_agents()
        .iter()
        .map(|spec| {
            let role = match spec.role {
                crate::config::schema::AgentRole::Primary => "primary",
                crate::config::schema::AgentRole::Subagent => "subagent",
            };
            let own = layer_models.get(spec.id).cloned().unwrap_or_default();
            let effective = effective_models.get(spec.id).cloned().unwrap_or_default();
            let inherited = is_workspace && own.is_empty() && !effective.is_empty();
            LayerAgentInfo {
                id: spec.id.to_string(),
                role: role.to_string(),
                description: spec.description.to_string(),
                model_ref: own,
                effective_model_ref: effective,
                inherited,
            }
        })
        .collect()
}

#[derive(Deserialize)]
struct LayerModelsBody {
    models: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct CreateRuleBody {
    id: String,
    #[serde(default)]
    paths: Vec<String>,
}

#[derive(Deserialize)]
struct CreateSkillBody {
    id: String,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
struct PluginEnabledBody {
    enabled: bool,
}

fn collect_layer_errors(res: &crate::config::layer::LayerLoadResult) -> Vec<LayerErrorItem> {
    let mut out = Vec::new();
    for e in &res.errors {
        out.push(LayerErrorItem {
            source: e.source.as_str().to_string(),
            path: e.path.clone(),
            message: e.message.clone(),
        });
    }
    for e in &res.app_errors {
        out.push(LayerErrorItem {
            source: e.source.clone(),
            path: e.file.clone(),
            message: e.message.clone(),
        });
    }
    out
}

async fn get_global_layer(State(daemon): State<DaemonState>) -> Response {
    let global_dir = crate::config::global_db::global_dir_for(daemon.settings_writer.db_path());
    let loaded = crate::config::layer::load_layer(
        &global_dir,
        crate::config::layer::LayerSource::Global,
    );
    let plugins = crate::config::layer::list_plugins(
        &global_dir,
        crate::config::layer::LayerSource::Global,
    )
    .into_iter()
    .map(|p| LayerPluginItem {
        id: p.id,
        name: p.name,
        enabled: p.enabled,
        path: p.path.display().to_string(),
        source: p.source,
        mcp_count: p.mcp_count,
        apps_count: p.apps_count,
        rules_count: p.rules_count,
        skills_count: p.skills_count,
    })
    .collect();

    let rules = loaded
        .config
        .rules
        .values()
        .map(|r| LayerRuleItem {
            id: r.id.clone(),
            path: r.path.display().to_string(),
            paths: r.paths.clone(),
            always: r.always,
            source: r.source,
            overridden: false,
        })
        .collect();

    let skills = loaded
        .config
        .skills
        .values()
        .map(|s| LayerSkillItem {
            id: s.id.clone(),
            name: s.name.clone(),
            description: s.description.clone(),
            path: s.path.display().to_string(),
            source: s.source,
            overridden: false,
        })
        .collect();

    let extensions = crate::config::layer::list_extensions(
        &global_dir,
        crate::config::layer::LayerSource::Global,
    );
    let agents = build_layer_agents(
        &loaded.config.settings.models,
        &loaded.config.settings.models,
        false,
    );

    ok_json(LayerResponse {
        scope: "global".to_string(),
        dir: global_dir.display().to_string(),
        global_dir: None,
        agents,
        models: loaded.config.settings.models.clone(),
        effective_models: loaded.config.settings.models.clone(),
        extensions,
        rules,
        skills,
        plugins,
        errors: collect_layer_errors(&loaded),
    })
}

async fn put_global_layer_models(
    State(daemon): State<DaemonState>,
    Json(body): Json<LayerModelsBody>,
) -> Response {
    let global_dir = crate::config::global_db::global_dir_for(daemon.settings_writer.db_path());
    if let Err(e) = crate::config::layer::write_layer_models(&global_dir, &body.models) {
        return settings_write_error(e);
    }
    daemon.settings_writer.notify_global_files_changed();
    ok_json(serde_json::json!({ "ok": true }))
}

async fn post_global_rule(
    State(daemon): State<DaemonState>,
    Json(body): Json<CreateRuleBody>,
) -> Response {
    let global_dir = crate::config::global_db::global_dir_for(daemon.settings_writer.db_path());
    match crate::config::layer::create_rule_template(&global_dir, &body.id, &body.paths) {
        Ok(path) => {
            daemon.settings_writer.notify_global_files_changed();
            ok_json(serde_json::json!({ "ok": true, "path": path.display().to_string() }))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn delete_global_rule(
    State(daemon): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let global_dir = crate::config::global_db::global_dir_for(daemon.settings_writer.db_path());
    match crate::config::layer::delete_rule(&global_dir, &id) {
        Ok(deleted) => {
            if deleted {
                daemon.settings_writer.notify_global_files_changed();
            }
            ok_json(serde_json::json!({ "ok": true, "deleted": deleted }))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn post_global_skill(
    State(daemon): State<DaemonState>,
    Json(body): Json<CreateSkillBody>,
) -> Response {
    let global_dir = crate::config::global_db::global_dir_for(daemon.settings_writer.db_path());
    match crate::config::layer::create_skill_template(&global_dir, &body.id, &body.description) {
        Ok(path) => {
            daemon.settings_writer.notify_global_files_changed();
            ok_json(serde_json::json!({ "ok": true, "path": path.display().to_string() }))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn delete_global_skill(
    State(daemon): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let global_dir = crate::config::global_db::global_dir_for(daemon.settings_writer.db_path());
    match crate::config::layer::delete_skill(&global_dir, &id) {
        Ok(deleted) => {
            if deleted {
                daemon.settings_writer.notify_global_files_changed();
            }
            ok_json(serde_json::json!({ "ok": true, "deleted": deleted }))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn put_global_plugin_enabled(
    State(daemon): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PluginEnabledBody>,
) -> Response {
    let global_dir = crate::config::global_db::global_dir_for(daemon.settings_writer.db_path());
    match crate::config::layer::set_plugin_enabled(&global_dir, &id, body.enabled) {
        Ok(()) => {
            daemon.settings_writer.notify_global_files_changed();
            ok_json(serde_json::json!({ "ok": true }))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn get_workspace_layer(State(state): State<ServeState>) -> Response {
    let global_dir = crate::config::global_db::global_dir_for(state.settings_writer.db_path());
    let ws_root = workspace_root(&state);
    let ws_dir = ws_root.join(".litecode");

    let global_loaded = crate::config::layer::load_layer(
        &global_dir,
        crate::config::layer::LayerSource::Global,
    );
    let ws_loaded = crate::config::layer::load_layer(
        &ws_dir,
        crate::config::layer::LayerSource::Workspace,
    );
    let merged = crate::config::layer::merge_layers(&global_loaded.config, &ws_loaded.config);

    let rules = merged
        .rules
        .values()
        .map(|r| LayerRuleItem {
            id: r.id.clone(),
            path: r.path.display().to_string(),
            paths: r.paths.clone(),
            always: r.always,
            source: r.source,
            overridden: r.source == crate::config::layer::LayerSource::Workspace
                && global_loaded.config.rules.contains_key(&r.id),
        })
        .collect();

    let skills = collect_workspace_skills(&global_loaded, &merged, &ws_dir);

    let mut plugins: Vec<LayerPluginItem> = Vec::new();
    for p in crate::config::layer::list_plugins(
        &global_dir,
        crate::config::layer::LayerSource::Global,
    )
    .into_iter()
    .chain(crate::config::layer::list_plugins(
        &ws_dir,
        crate::config::layer::LayerSource::Workspace,
    )) {
        plugins.push(LayerPluginItem {
            id: p.id,
            name: p.name,
            enabled: p.enabled,
            path: p.path.display().to_string(),
            source: p.source,
            mcp_count: p.mcp_count,
            apps_count: p.apps_count,
            rules_count: p.rules_count,
            skills_count: p.skills_count,
        });
    }

    let mut errors = collect_layer_errors(&global_loaded);
    errors.extend(collect_layer_errors(&ws_loaded));

    let mut extensions = crate::config::layer::list_extensions(
        &ws_dir,
        crate::config::layer::LayerSource::Workspace,
    );
    extensions.extend(crate::config::layer::list_extensions(
        &global_dir,
        crate::config::layer::LayerSource::Global,
    ));
    let agents = build_layer_agents(
        &ws_loaded.config.settings.models,
        &merged.settings.models,
        true,
    );

    ok_json(LayerResponse {
        scope: "workspace".to_string(),
        dir: ws_dir.display().to_string(),
        global_dir: Some(global_dir.display().to_string()),
        agents,
        models: ws_loaded.config.settings.models.clone(),
        effective_models: merged.settings.models.clone(),
        extensions,
        rules,
        skills,
        plugins,
        errors,
    })
}

fn collect_workspace_skills(
    global_loaded: &crate::config::layer::LayerLoadResult,
    merged: &crate::config::layer::LayerConfig,
    ws_dir: &std::path::Path,
) -> Vec<LayerSkillItem> {
    let mut skills_map = std::collections::BTreeMap::new();
    let readme_path = ws_dir.join("README.md");
    if readme_path.is_file() {
        skills_map.insert(
            "customize-litecode".to_string(),
            LayerSkillItem {
                id: "customize-litecode".into(),
                name: "customize-litecode".into(),
                description: "How to customize LiteCode (global & workspace settings.json, mcp.json, apps.json, rules, skills, plugins)".into(),
                path: readme_path.display().to_string(),
                source: crate::config::layer::LayerSource::Builtin,
                overridden: false,
            },
        );
    }
    for s in merged.skills.values() {
        skills_map.insert(
            s.id.clone(),
            LayerSkillItem {
                id: s.id.clone(),
                name: s.name.clone(),
                description: s.description.clone(),
                path: s.path.display().to_string(),
                source: s.source,
                overridden: s.source == crate::config::layer::LayerSource::Workspace
                    && global_loaded.config.skills.contains_key(&s.id),
            },
        );
    }
    skills_map.into_values().collect()
}

#[derive(Debug, Clone, Serialize)]
struct LayerSkillsResponse {
    skills: Vec<LayerSkillItem>,
}

/// Lightweight read-only skill list for the global layer (`GET /api/settings/layer/skills`).
async fn get_global_skills(State(daemon): State<DaemonState>) -> Response {
    let global_dir = crate::config::global_db::global_dir_for(daemon.settings_writer.db_path());
    let loaded = crate::config::layer::load_layer(
        &global_dir,
        crate::config::layer::LayerSource::Global,
    );
    let skills: Vec<LayerSkillItem> = loaded
        .config
        .skills
        .values()
        .map(|s| LayerSkillItem {
            id: s.id.clone(),
            name: s.name.clone(),
            description: s.description.clone(),
            path: s.path.display().to_string(),
            source: s.source,
            overridden: false,
        })
        .collect();
    ok_json(LayerSkillsResponse { skills })
}

/// Lightweight read-only merged skill list for a workspace (`GET /api/workspaces/{id}/settings/layer/skills`).
async fn get_workspace_skills(State(state): State<ServeState>) -> Response {
    let global_dir = crate::config::global_db::global_dir_for(state.settings_writer.db_path());
    let ws_root = workspace_root(&state);
    let ws_dir = ws_root.join(".litecode");
    let global_loaded = crate::config::layer::load_layer(
        &global_dir,
        crate::config::layer::LayerSource::Global,
    );
    let ws_loaded = crate::config::layer::load_layer(
        &ws_dir,
        crate::config::layer::LayerSource::Workspace,
    );
    let merged = crate::config::layer::merge_layers(&global_loaded.config, &ws_loaded.config);
    let skills = collect_workspace_skills(&global_loaded, &merged, &ws_dir);
    ok_json(LayerSkillsResponse { skills })
}

fn sync_workspace_layer_runtime(state: &ServeState) {
    state
        .runtime
        .write()
        .expect("runtime lock")
        .sync_workspace_tool_readiness();
}

async fn put_workspace_layer_models(
    State(state): State<ServeState>,
    Json(body): Json<LayerModelsBody>,
) -> Response {
    if state.turn_guard.is_turn_in_progress() {
        return turn_blocked();
    }
    let ws_dir = workspace_root(&state).join(".litecode");
    if let Err(e) = crate::config::layer::write_layer_models(&ws_dir, &body.models) {
        return settings_write_error(e);
    }
    sync_workspace_layer_runtime(&state);
    ok_json(serde_json::json!({ "ok": true }))
}

async fn post_workspace_rule(
    State(state): State<ServeState>,
    Json(body): Json<CreateRuleBody>,
) -> Response {
    if state.turn_guard.is_turn_in_progress() {
        return turn_blocked();
    }
    let ws_dir = workspace_root(&state).join(".litecode");
    match crate::config::layer::create_rule_template(&ws_dir, &body.id, &body.paths) {
        Ok(path) => {
            sync_workspace_layer_runtime(&state);
            ok_json(serde_json::json!({ "ok": true, "path": path.display().to_string() }))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn delete_workspace_rule(
    State(state): State<ServeState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if state.turn_guard.is_turn_in_progress() {
        return turn_blocked();
    }
    let ws_dir = workspace_root(&state).join(".litecode");
    match crate::config::layer::delete_rule(&ws_dir, &id) {
        Ok(deleted) => {
            if deleted {
                sync_workspace_layer_runtime(&state);
            }
            ok_json(serde_json::json!({ "ok": true, "deleted": deleted }))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn post_workspace_skill(
    State(state): State<ServeState>,
    Json(body): Json<CreateSkillBody>,
) -> Response {
    if state.turn_guard.is_turn_in_progress() {
        return turn_blocked();
    }
    let ws_dir = workspace_root(&state).join(".litecode");
    match crate::config::layer::create_skill_template(&ws_dir, &body.id, &body.description) {
        Ok(path) => {
            sync_workspace_layer_runtime(&state);
            ok_json(serde_json::json!({ "ok": true, "path": path.display().to_string() }))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn delete_workspace_skill(
    State(state): State<ServeState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if state.turn_guard.is_turn_in_progress() {
        return turn_blocked();
    }
    let ws_dir = workspace_root(&state).join(".litecode");
    match crate::config::layer::delete_skill(&ws_dir, &id) {
        Ok(deleted) => {
            if deleted {
                sync_workspace_layer_runtime(&state);
            }
            ok_json(serde_json::json!({ "ok": true, "deleted": deleted }))
        }
        Err(e) => settings_write_error(e),
    }
}

async fn put_workspace_plugin_enabled(
    State(state): State<ServeState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PluginEnabledBody>,
) -> Response {
    if state.turn_guard.is_turn_in_progress() {
        return turn_blocked();
    }
    let ws_dir = workspace_root(&state).join(".litecode");
    match crate::config::layer::set_plugin_enabled(&ws_dir, &id, body.enabled) {
        Ok(()) => {
            sync_workspace_layer_runtime(&state);
            ok_json(serde_json::json!({ "ok": true }))
        }
        Err(e) => settings_write_error(e),
    }
}
