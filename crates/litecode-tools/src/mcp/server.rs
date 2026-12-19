use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use litecode_codemode::{
    CODE_TOOL_NAME, CodeHost, CodeModeRunner, CodeToolSpec, MediaPayload, NestedOutcome,
    build_surface_with_suites,
};
use litecode_retrieval::code_search::{CodeEngineFacts, code_corpus_progress, probe_embedding_model};
use litecode_retrieval::lap::canon_abs_lossy;
use litecode_retrieval::{
    EmbedWorkerView, EngineStatusSnapshot, LspEngineDetailView, RetrievalEngineDetailView,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::bridges::{Bridges, LightweightScopeEnricher, LspBridge, ScopeEnricher};
use crate::config::{
    CliOverrides, ENGINE_PROTOCOL_VERSION, EffectiveToolsConfig, SandboxMode,
    embedding_model_ready, is_unsafe_index_root, read_global_tools_config,
    resolve_global_tools_config, resolve_tools_config,
};
use crate::daemon::{EnginePool, SharedEngineClient};
use crate::fs_util::{normalize_lexical, strip_verbatim};
use crate::jobs::JobRegistry;
use crate::mcp::protocol::{
    ClientCapabilities, ContentBlock, ERR_INTERNAL, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST,
    ERR_METHOD_NOT_FOUND, ERR_PARSE, ERR_RESOURCE_NOT_FOUND, JsonRpcError, PROTOCOL_VERSION,
    RequestId, ResourceDefinition, ResourceTemplateDefinition, ToolAnnotations, ToolCallOutcome,
    ToolDefinition, jsonrpc_error, jsonrpc_notification, jsonrpc_request, jsonrpc_result,
};
use crate::tools::{ToolContext, ToolRegistry};

pub const URI_JOBS_LIST: &str = "tools://jobs";
pub const URI_JOB_PREFIX: &str = "tools://jobs/";
pub const URI_ENGINE_STATUS: &str = "tools://engine/status";
pub const URI_ENGINE_CONFIG: &str = "tools://engine/config";
pub const URI_KNOWLEDGE_INDEX: &str = "tools://knowledge/index";
const DEFAULT_TAIL_MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerMode {
    RunCode,
    Direct,
}

#[derive(Debug, Clone)]
pub enum WorkspacePolicy {
    /// Fixed workspace pinned via `--workspace` / `LITECODE_WORKSPACE`.
    Pinned(PathBuf),
    /// Stateless multi-workspace mode; workspace resolved per call (or legacy `roots/list`).
    Dynamic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceParamMode {
    Omitted,
    Optional,
    Required,
}

#[derive(Clone)]
pub struct ServerConfig {
    pub workspace: WorkspacePolicy,
    pub mode: ServerMode,
    pub overrides: CliOverrides,
    pub spill_dir: Option<PathBuf>,
}

struct PendingRoots {
    in_flight: Mutex<bool>,
    done: Notify,
}

impl PendingRoots {
    fn new() -> Self {
        Self {
            in_flight: Mutex::new(false),
            done: Notify::new(),
        }
    }

    fn begin(&self) {
        *self.in_flight.lock().unwrap_or_else(|e| e.into_inner()) = true;
    }

    fn finish(&self) {
        *self.in_flight.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.done.notify_waiters();
    }

    async fn wait_if_in_flight(&self, timeout: Duration) {
        let notified = self.done.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !*self.in_flight.lock().unwrap_or_else(|e| e.into_inner()) {
            return;
        }
        let _ = tokio::time::timeout(timeout, notified).await;
    }
}

#[derive(Clone)]
pub struct ClientRequester {
    tx: mpsc::UnboundedSender<Value>,
    pending: Arc<Mutex<HashMap<RequestId, oneshot::Sender<Result<Value, JsonRpcError>>>>>,
    next_id: Arc<AtomicU64>,
    client_caps: Arc<RwLock<ClientCapabilities>>,
}

impl ClientRequester {
    fn new(
        tx: mpsc::UnboundedSender<Value>,
        pending: Arc<Mutex<HashMap<RequestId, oneshot::Sender<Result<Value, JsonRpcError>>>>>,
        client_caps: Arc<RwLock<ClientCapabilities>>,
    ) -> Self {
        Self {
            tx,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            client_caps,
        }
    }

    pub fn client_capabilities(&self) -> ClientCapabilities {
        self.client_caps
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub async fn request(
        &self,
        method: &str,
        params: Value,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<Value, String> {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let id = RequestId::String(format!("srv-{seq}"));
        let (resp_tx, resp_rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), resp_tx);

        let frame = jsonrpc_request(id.clone(), method, params);
        if self.tx.send(frame).is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err("transport closed".into());
        }

        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err("cancelled".into())
            }
            outcome = tokio::time::timeout(timeout, resp_rx) => match outcome {
                Ok(Ok(Ok(value))) => Ok(value),
                Ok(Ok(Err(rpc_err))) => Err(format!("client RPC error {}: {}", rpc_err.code, rpc_err.message)),
                Ok(Err(_)) => Err("client response channel dropped".into()),
                Err(_) => {
                    self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    Err(format!("client request '{method}' timed out"))
                }
            }
        }
    }

    pub async fn fetch_workspace_roots(&self) -> Vec<PathBuf> {
        if !self.client_capabilities().roots {
            return Vec::new();
        }
        let cancel = CancellationToken::new();
        let Ok(val) = self
            .request("roots/list", json!({}), &cancel, Duration::from_secs(3))
            .await
        else {
            return Vec::new();
        };
        let Some(roots) = val.get("roots").and_then(Value::as_array) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for root in roots {
            let Some(uri) = root.get("uri").and_then(Value::as_str) else {
                continue;
            };
            if let Some(path) = file_uri_to_path(uri) {
                out.push(normalize_lexical(&path));
            }
        }
        out
    }
}

pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let parsed = url::Url::parse(uri).ok()?;
    if parsed.scheme() != "file" {
        return None;
    }
    parsed.to_file_path().ok()
}

#[derive(Clone)]
pub struct ResourceNotifier {
    tx: mpsc::UnboundedSender<Value>,
    subs: Arc<Mutex<HashSet<String>>>,
}

impl ResourceNotifier {
    fn new(tx: mpsc::UnboundedSender<Value>, subs: Arc<Mutex<HashSet<String>>>) -> Self {
        Self { tx, subs }
    }

    pub fn notify_uri(&self, uri: &str) {
        if self
            .subs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(uri)
        {
            let _ = self.tx.send(jsonrpc_notification(
                "notifications/resources/updated",
                json!({ "uri": uri }),
            ));
        }
    }

    pub fn notify_tools_list_changed(&self) {
        let _ = self.tx.send(jsonrpc_notification(
            "notifications/tools/list_changed",
            json!({}),
        ));
    }
}

struct DirectToolHost {
    registry: Arc<ToolRegistry>,
    workspace_root: PathBuf,
    session_id: Option<String>,
    config: EffectiveToolsConfig,
    bridges: Bridges,
    engine: Arc<SharedEngineClient>,
    jobs: Arc<JobRegistry>,
    notifier: ResourceNotifier,
}

impl CodeHost for DirectToolHost {
    fn has_tool(&self, tool_name: &str) -> bool {
        self.registry.has_tool(tool_name)
    }

    fn call_tool<'a>(
        &'a self,
        tool_name: &'a str,
        arguments_json: String,
        _seq: u64,
        cancel: CancellationToken,
        _pause: litecode_codemode::ptc::BudgetPause,
    ) -> litecode_codemode::runner::BoxFuture<'a, NestedOutcome> {
        let name = tool_name.to_string();
        let registry = Arc::clone(&self.registry);
        let workspace_root = self.workspace_root.clone();
        let config = self.config.clone();
        let session_id = self.session_id.clone();
        let bridges = self.bridges.clone();
        let engine = Arc::clone(&self.engine);
        let jobs = Arc::clone(&self.jobs);
        let notifier = self.notifier.clone();
        Box::pin(async move {
            let args: Value = match serde_json::from_str(&arguments_json) {
                Ok(v) => v,
                Err(e) => return NestedOutcome::error("invalid_args", e.to_string(), false),
            };
            let ctx = ToolContext {
                workspace_root,
                session_id,
                config,
                bridges,
                engine,
                jobs,
                notifier,
                cancel,
            };
            match registry.call(&name, args, ctx).await {
                Ok(outcome) => outcome_to_nested(&name, outcome),
                Err(rpc_err) => NestedOutcome::error("invalid_args", rpc_err.message, false),
            }
        })
    }
}

fn split_codemode_sidecar(tool_name: &str, mut data: Value) -> (Value, Option<Value>) {
    let Some(obj) = data.as_object_mut() else {
        return (data, None);
    };
    let mut meta = serde_json::Map::new();
    for key in ["clamped", "empty_reason", "content_modified", "truncated_lines", "omitted_issues"] {
        if let Some(val) = obj.remove(key) {
            meta.insert(key.to_string(), val);
        }
    }
    if tool_name != "read"
        && let Some(val) = obj.remove("notice")
    {
        meta.insert("notice".to_string(), val);
    }
    if tool_name == "write"
        && let Some(val) = obj.remove("diagnostics")
    {
        meta.insert("diagnostics".to_string(), val);
    }
    if tool_suite(tool_name) == "lsp" {
        obj.remove("status");
        if obj.remove("has_more").and_then(|v| v.as_bool()) == Some(true) {
            meta.insert("results_truncated".to_string(), Value::Bool(true));
        }
    }
    if tool_name == "code_search" {
        obj.remove("status");
        if let Some(hits) = obj.get_mut("hits").and_then(Value::as_array_mut) {
            for hit in hits {
                if let Some(hit_obj) = hit.as_object_mut() {
                    hit_obj.remove("via");
                    hit_obj.remove("dense_similarity");
                }
            }
        }
    }
    if tool_name == "apply_edits"
        && let Some(results) = obj.get_mut("results").and_then(Value::as_array_mut)
    {
        let mut meta_results = Vec::with_capacity(results.len());
        let mut any_diags = false;
        for item in results.iter_mut() {
            let mut m = serde_json::Map::new();
            if let Some(item_obj) = item.as_object_mut() {
                if let Some(path) = item_obj.get("path").cloned() {
                    m.insert("path".to_string(), path);
                }
                if let Some(diags) = item_obj.remove("diagnostics") {
                    if diags.as_array().is_some_and(|a| !a.is_empty()) {
                        any_diags = true;
                    }
                    m.insert("diagnostics".to_string(), diags);
                }
            }
            meta_results.push(Value::Object(m));
        }
        if any_diags {
            meta.insert("results".to_string(), Value::Array(meta_results));
        }
    }
    let metadata = if meta.is_empty() {
        None
    } else {
        Some(Value::Object(meta))
    };
    (data, metadata)
}

fn prune_schema_object(tool_name: &str, schema: &mut Value) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };
    if let Some(props) = obj.get_mut("properties").and_then(Value::as_object_mut) {
        for key in ["clamped", "empty_reason", "content_modified", "truncated_lines", "omitted_issues"] {
            props.remove(key);
        }
        if tool_name != "read" {
            props.remove("notice");
        }
        if tool_name == "write" {
            props.remove("diagnostics");
        }
        if tool_suite(tool_name) == "lsp" {
            props.remove("status");
            props.remove("has_more");
        }
        if tool_name == "code_search" {
            props.remove("status");
            if let Some(hit_schema) = props
                .get_mut("hits")
                .and_then(Value::as_object_mut)
                .and_then(|h| h.get_mut("items"))
                .and_then(Value::as_object_mut)
            {
                if let Some(hit_props) = hit_schema
                    .get_mut("properties")
                    .and_then(Value::as_object_mut)
                {
                    hit_props.remove("via");
                    hit_props.remove("dense_similarity");
                }
                if let Some(req) = hit_schema
                    .get_mut("required")
                    .and_then(Value::as_array_mut)
                {
                    req.retain(|v| !matches!(v.as_str(), Some("via" | "dense_similarity")));
                }
            }
        }
        if tool_name == "apply_edits"
            && let Some(item_props) = props
                .get_mut("results")
                .and_then(Value::as_object_mut)
                .and_then(|r| r.get_mut("items"))
                .and_then(Value::as_object_mut)
                .and_then(|i| i.get_mut("properties"))
                .and_then(Value::as_object_mut)
        {
            item_props.remove("diagnostics");
        }
    }
    if tool_suite(tool_name) == "lsp"
        && let Some(req) = obj.get_mut("required").and_then(Value::as_array_mut)
    {
        req.retain(|v| !matches!(v.as_str(), Some("status" | "has_more")));
    }
    for branch_key in ["oneOf", "anyOf"] {
        if let Some(variants) = obj.get_mut(branch_key).and_then(Value::as_array_mut) {
            for variant in variants {
                prune_schema_object(tool_name, variant);
            }
        }
    }
}

fn outcome_to_nested(tool_name: &str, outcome: ToolCallOutcome) -> NestedOutcome {
    let mut texts = Vec::new();
    let mut media = Vec::new();
    for block in outcome.content {
        match block {
            ContentBlock::Text { text } => texts.push(text),
            ContentBlock::Image { data, mime_type } => {
                media.push(MediaPayload {
                    kind: "image".into(),
                    mime_type,
                    data_base64: data,
                    width: None,
                    height: None,
                    origin_path: None,
                    page_count: None,
                    duration_secs: None,
                    estimated_tokens: None,
                });
            }
        }
    }
    let joined = texts.join("\n");
    if outcome.is_error {
        return NestedOutcome::error("tool_error", joined, false);
    }
    let raw = outcome
        .structured_content
        .unwrap_or_else(|| json!({ "text": "" }));
    let (data, metadata) = split_codemode_sidecar(tool_name, raw);
    let mut res = NestedOutcome::ok(joined, data);
    res.metadata = metadata;
    res.media = media;
    res
}

fn tool_suite(name: &str) -> &'static str {
    match name {
        "read" | "write" | "apply_edits" | "stat" => "files",
        "glob" | "grep" | "code_search" => "search",
        "exec" | "wait" | "stop" => "shell",
        "diagnostics"
        | "document_symbol"
        | "find_references"
        | "go_to_definition"
        | "go_to_implementation"
        | "hover"
        | "workspace_symbol" => "lsp",
        _ if name.starts_with("knowledge_") => "knowledge",
        _ => "core",
    }
}

fn build_codemode_runner(
    registry: &ToolRegistry,
    spill_workspace: Option<PathBuf>,
    max_output_bytes: Option<usize>,
) -> Option<CodeModeRunner> {
    let mut suites = std::collections::BTreeMap::new();
    let specs: Vec<CodeToolSpec> = registry
        .definitions()
        .iter()
        .map(|d| {
            suites.insert(d.name.clone(), tool_suite(&d.name).to_string());
            let output_schema = d.output_schema.clone().map(|mut s| {
                prune_schema_object(&d.name, &mut s);
                s
            });
            CodeToolSpec {
                name: d.name.clone(),
                description: d.description.clone(),
                input_schema: d.input_schema.clone(),
                output_schema,
                sdk_note: None,
            }
        })
        .collect();
    if specs.is_empty() {
        return None;
    }
    let surface = build_surface_with_suites(&specs, &suites).ok()?;
    let mut runner = CodeModeRunner::new(Arc::new(surface)).with_spill_workspace(spill_workspace);
    if let Some(max_bytes) = max_output_bytes {
        runner = runner.with_max_output_bytes(max_bytes);
    }
    Some(runner)
}

pub struct McpServer {
    config: ServerConfig,
    jobs: Arc<JobRegistry>,
}

impl McpServer {
    pub fn new(config: ServerConfig) -> Self {
        Self {
            config,
            jobs: Arc::new(JobRegistry::new()),
        }
    }

    pub async fn serve<R, W>(self, reader: R, mut writer: W) -> std::io::Result<()>
    where
        R: AsyncBufRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
        let writer_task = tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                if let Ok(mut line) = serde_json::to_string(&msg) {
                    line.push('\n');
                    if writer.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                    if writer.flush().await.is_err() {
                        break;
                    }
                }
            }
        });

        let workspace_policy = self.config.workspace.clone();
        let client_roots: Arc<RwLock<Vec<PathBuf>>> = Arc::new(RwLock::new(Vec::new()));
        let client_caps = Arc::new(RwLock::new(ClientCapabilities::default()));
        let in_flight: Arc<Mutex<HashMap<RequestId, CancellationToken>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let pending_outgoing: Arc<
            Mutex<HashMap<RequestId, oneshot::Sender<Result<Value, JsonRpcError>>>>,
        > = Arc::new(Mutex::new(HashMap::new()));
        let pending_roots = Arc::new(PendingRoots::new());
        let subscriptions: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
        let notifier = ResourceNotifier::new(out_tx.clone(), Arc::clone(&subscriptions));

        let engine_pool = Arc::new(EnginePool::new(self.config.overrides.clone()));
        let scope_enricher: Arc<dyn ScopeEnricher> = Arc::new(LightweightScopeEnricher);

        {
            let sub_ref = Arc::clone(&subscriptions);
            let tx_ref = out_tx.clone();
            self.jobs.set_change_callback(Arc::new(move |job_id: &str| {
                let subs = sub_ref.lock().unwrap_or_else(|e| e.into_inner());
                if subs.contains(URI_JOBS_LIST) {
                    let _ = tx_ref.send(jsonrpc_notification(
                        "notifications/resources/updated",
                        json!({ "uri": URI_JOBS_LIST }),
                    ));
                }
                let item_uri = format!("{URI_JOB_PREFIX}{job_id}");
                if subs.contains(&item_uri) {
                    let _ = tx_ref.send(jsonrpc_notification(
                        "notifications/resources/updated",
                        json!({ "uri": item_uri }),
                    ));
                }
            }));
        }

        let requester = ClientRequester::new(
            out_tx.clone(),
            Arc::clone(&pending_outgoing),
            Arc::clone(&client_caps),
        );

        let mut lines = reader.lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    let _ = out_tx.send(jsonrpc_error(
                        None,
                        JsonRpcError::new(ERR_PARSE, format!("parse error: {e}")),
                    ));
                    continue;
                }
            };
            let Some(obj) = msg.as_object() else {
                let _ = out_tx.send(jsonrpc_error(
                    None,
                    JsonRpcError::new(ERR_INVALID_REQUEST, "JSON-RPC message must be an object"),
                ));
                continue;
            };

            if let Some(method) = obj.get("method").and_then(Value::as_str) {
                let id = obj.get("id").and_then(RequestId::from_value);
                let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

                if let Some(req_id) = id {
                    match method {
                        "initialize" => {
                            let caps = ClientCapabilities::from_initialize_params(&params);
                            *client_caps.write().unwrap_or_else(|e| e.into_inner()) = caps;
                            let instructions = match (&workspace_policy, self.config.mode) {
                                (WorkspacePolicy::Pinned(_), ServerMode::RunCode) => {
                                    "Unified litecode-tools MCP server (run_code mode, workspace pinned). Call run_code with async TS/JS using tools.* and inspect(...)."
                                }
                                (WorkspacePolicy::Dynamic, ServerMode::RunCode) => {
                                    "Unified litecode-tools MCP server (run_code mode, multi-workspace). Pass the target project directory in 'workspace' along with async TS/JS in 'code' using tools.* and inspect(...)."
                                }
                                (WorkspacePolicy::Pinned(_), ServerMode::Direct) => {
                                    "Unified litecode-tools MCP server (direct mode, workspace pinned)."
                                }
                                (WorkspacePolicy::Dynamic, ServerMode::Direct) => {
                                    "Unified litecode-tools MCP server (direct mode, multi-workspace). Pass the target project directory in 'workspace' on workspace-scoped tool calls."
                                }
                            };
                            let result = json!({
                                "protocolVersion": PROTOCOL_VERSION,
                                "capabilities": {
                                    "tools": { "listChanged": true },
                                    "resources": { "subscribe": true, "listChanged": false }
                                },
                                "serverInfo": {
                                    "name": "litecode-tools",
                                    "version": env!("CARGO_PKG_VERSION")
                                },
                                "instructions": instructions
                            });
                            let _ = out_tx.send(jsonrpc_result(req_id, result));
                        }
                        "ping" => {
                            let _ = out_tx.send(jsonrpc_result(req_id, json!({})));
                        }
                        "tools/list" => {
                            let policy = workspace_policy.clone();
                            let roots_ref = Arc::clone(&client_roots);
                            let roots_gate = Arc::clone(&pending_roots);
                            let tx = out_tx.clone();
                            let overrides = self.config.overrides.clone();
                            let spill_dir = self.config.spill_dir.clone();
                            let mode = self.config.mode;
                            tokio::spawn(async move {
                                roots_gate.wait_if_in_flight(Duration::from_secs(2)).await;
                                let roots = roots_ref
                                    .read()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .clone();
                                let default_root = default_workspace_root(&policy, &roots);
                                let (eff, code_search_ready) = match default_root.as_deref() {
                                    Some(root) => {
                                        let eff = resolve_tools_config(root, &overrides);
                                        let ready = embedding_model_ready(&eff)
                                            && !is_unsafe_index_root(root);
                                        (eff, ready)
                                    }
                                    None => {
                                        let eff = resolve_global_tools_config(&overrides);
                                        let ready = embedding_model_ready(&eff);
                                        (eff, ready)
                                    }
                                };
                                let registry = ToolRegistry::from_config(&eff, code_search_ready);
                                let ws_mode = workspace_param_mode(&policy, &roots);
                                let defs: Vec<ToolDefinition> = match mode {
                                    ServerMode::Direct => registry
                                        .definitions()
                                        .iter()
                                        .cloned()
                                        .map(|mut def| {
                                            if tool_requires_workspace(&def.name) {
                                                inject_workspace_schema(
                                                    &mut def.input_schema,
                                                    ws_mode,
                                                );
                                            }
                                            def
                                        })
                                        .collect(),
                                    ServerMode::RunCode => {
                                        let spill_ws = spill_dir.or(default_root);
                                        match build_codemode_runner(
                                            &registry,
                                            spill_ws,
                                            eff.max_output_bytes,
                                        ) {
                                            Some(runner) => vec![ToolDefinition {
                                                name: CODE_TOOL_NAME.into(),
                                                title: "Run Code".into(),
                                                description: runner.description(),
                                                input_schema: run_code_input_schema(ws_mode),
                                                output_schema: None,
                                                annotations: ToolAnnotations {
                                                    read_only_hint: eff.read_only,
                                                    destructive_hint: !eff.read_only,
                                                    idempotent_hint: false,
                                                    open_world_hint: true,
                                                },
                                            }],
                                            None => Vec::new(),
                                        }
                                    }
                                };
                                let _ = tx.send(jsonrpc_result(req_id, json!({ "tools": defs })));
                            });
                        }
                        "resources/list" => {
                            let resources = vec![
                                ResourceDefinition {
                                    uri: URI_JOBS_LIST.into(),
                                    name: "jobs".into(),
                                    title: "Background Command Jobs".into(),
                                    description: "Live and recently exited background shell jobs."
                                        .into(),
                                    mime_type: "application/json".into(),
                                },
                                ResourceDefinition {
                                    uri: URI_ENGINE_STATUS.into(),
                                    name: "engine-status".into(),
                                    title: "Shared Engine Status".into(),
                                    description: "Live LSP, Retrieval, and Embedding worker status."
                                        .into(),
                                    mime_type: "application/json".into(),
                                },
                                ResourceDefinition {
                                    uri: URI_ENGINE_CONFIG.into(),
                                    name: "engine-config".into(),
                                    title: "Effective Tools Configuration".into(),
                                    description: "Merged tools.json configuration for the workspace."
                                        .into(),
                                    mime_type: "application/json".into(),
                                },
                                ResourceDefinition {
                                    uri: URI_KNOWLEDGE_INDEX.into(),
                                    name: "knowledge-index".into(),
                                    title: "Workspace Knowledge Index".into(),
                                    description: "Knowledge graph summary for the active workspace."
                                        .into(),
                                    mime_type: "application/json".into(),
                                },
                            ];
                            let _ = out_tx
                                .send(jsonrpc_result(req_id, json!({ "resources": resources })));
                        }
                        "resources/templates/list" => {
                            let mut templates = vec![ResourceTemplateDefinition {
                                uri_template: "tools://jobs/{job_id}".into(),
                                name: "job-tail".into(),
                                title: "Background Job Output Tail".into(),
                                description:
                                    "Recent stdout/stderr tail and status for one background job."
                                        .into(),
                                mime_type: "application/json".into(),
                            }];
                            if matches!(workspace_policy, WorkspacePolicy::Dynamic) {
                                templates.push(ResourceTemplateDefinition {
                                    uri_template: "tools://engine/status{?workspace}".into(),
                                    name: "engine-status-workspace".into(),
                                    title: "Workspace Engine Status".into(),
                                    description:
                                        "Live LSP, Retrieval, and Embedding worker status for a specific workspace."
                                            .into(),
                                    mime_type: "application/json".into(),
                                });
                                templates.push(ResourceTemplateDefinition {
                                    uri_template: "tools://engine/config{?workspace}".into(),
                                    name: "engine-config-workspace".into(),
                                    title: "Workspace Tools Configuration".into(),
                                    description:
                                        "Merged tools.json configuration for a specific workspace."
                                            .into(),
                                    mime_type: "application/json".into(),
                                });
                                templates.push(ResourceTemplateDefinition {
                                    uri_template: "tools://knowledge/index{?workspace}".into(),
                                    name: "knowledge-index-workspace".into(),
                                    title: "Workspace Knowledge Index".into(),
                                    description:
                                        "Knowledge graph summary for a specific workspace.".into(),
                                    mime_type: "application/json".into(),
                                });
                            }
                            let _ = out_tx.send(jsonrpc_result(
                                req_id,
                                json!({ "resourceTemplates": templates }),
                            ));
                        }
                        "resources/read" => {
                            let uri = params
                                .get("uri")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let jobs = Arc::clone(&self.jobs);
                            let pool = Arc::clone(&engine_pool);
                            let policy = workspace_policy.clone();
                            let roots_ref = Arc::clone(&client_roots);
                            let roots_gate = Arc::clone(&pending_roots);
                            let overrides = self.config.overrides.clone();
                            let tx = out_tx.clone();
                            let cancel = CancellationToken::new();
                            tokio::spawn(async move {
                                roots_gate.wait_if_in_flight(Duration::from_secs(2)).await;
                                let roots = roots_ref
                                    .read()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .clone();
                                let (base_uri, query_ws) = parse_resource_uri(&uri);
                                let response = match base_uri {
                                    "" => jsonrpc_error(
                                        Some(req_id),
                                        JsonRpcError::new(
                                            ERR_INVALID_PARAMS,
                                            "missing or empty 'uri' parameter",
                                        ),
                                    ),
                                    URI_JOBS_LIST => {
                                        let text = serde_json::to_string(
                                            &json!({ "jobs": jobs.list_jobs() }),
                                        )
                                        .unwrap_or_default();
                                        resource_ok(req_id, &uri, text)
                                    }
                                    u if u.starts_with(URI_JOB_PREFIX) => {
                                        let job_id = &u[URI_JOB_PREFIX.len()..];
                                        match jobs.job_tail(job_id, DEFAULT_TAIL_MAX_BYTES) {
                                            Some(tail) => resource_ok(
                                                req_id,
                                                &uri,
                                                serde_json::to_string(&tail).unwrap_or_default(),
                                            ),
                                            None => jsonrpc_error(
                                                Some(req_id),
                                                JsonRpcError::new(
                                                    ERR_RESOURCE_NOT_FOUND,
                                                    format!("background job not found: {job_id}"),
                                                ),
                                            ),
                                        }
                                    }
                                    URI_ENGINE_CONFIG => {
                                        match resolve_optional_resource_workspace(
                                            &policy,
                                            &roots,
                                            query_ws.as_deref(),
                                            &overrides,
                                        ) {
                                            Ok(Some(root)) => {
                                                let eff = resolve_tools_config(&root, &overrides);
                                                resource_ok(
                                                    req_id,
                                                    &uri,
                                                    serde_json::to_string(&eff).unwrap_or_default(),
                                                )
                                            }
                                            Ok(None) => {
                                                let eff = resolve_global_tools_config(&overrides);
                                                resource_ok(
                                                    req_id,
                                                    &uri,
                                                    serde_json::to_string(&eff).unwrap_or_default(),
                                                )
                                            }
                                            Err(msg) => jsonrpc_error(
                                                Some(req_id),
                                                JsonRpcError::new(ERR_INVALID_PARAMS, msg),
                                            ),
                                        }
                                    }
                                    URI_ENGINE_STATUS => {
                                        match resolve_optional_resource_workspace(
                                            &policy,
                                            &roots,
                                            query_ws.as_deref(),
                                            &overrides,
                                        ) {
                                            Ok(Some(root)) => {
                                                let eff = resolve_tools_config(&root, &overrides);
                                                let global = read_global_tools_config();
                                                let eng = pool.for_workspace(root.clone());
                                                let payload = match eng.status(&cancel).await {
                                                    Ok(v) => v,
                                                    Err(_) => {
                                                        let model = probe_embedding_model();
                                                        let model_ready =
                                                            litecode_retrieval::embedding_model_ready(
                                                                eff.retrieval.model_dir.as_deref(),
                                                            );
                                                        let progress = code_corpus_progress(
                                                            &root,
                                                            CodeEngineFacts {
                                                                desired: eff.retrieval.enabled
                                                                    && model_ready,
                                                                state: None,
                                                                model_ready,
                                                            },
                                                        );
                                                        let mut retrieval =
                                                            RetrievalEngineDetailView::cold(
                                                                eff.retrieval.enabled,
                                                                global.retrieval.enabled,
                                                                model_ready,
                                                            );
                                                        retrieval.sync_pct = progress.percent();
                                                        retrieval.total = progress.clone();
                                                        retrieval.code = progress;
                                                        let mut lsp = LspEngineDetailView::cold(
                                                            eff.lsp.enabled,
                                                        );
                                                        lsp.auto_install = eff.lsp.auto_install;
                                                        let snapshot = EngineStatusSnapshot {
                                                            protocol_version:
                                                                ENGINE_PROTOCOL_VERSION,
                                                            daemon_pid: 0,
                                                            embedding_model: model,
                                                            embed_worker: EmbedWorkerView {
                                                                alive: false,
                                                                pid: None,
                                                            },
                                                            retrieval,
                                                            lsp,
                                                        };
                                                        serde_json::to_value(snapshot)
                                                            .unwrap_or(Value::Null)
                                                    }
                                                };
                                                resource_ok(
                                                    req_id,
                                                    &uri,
                                                    serde_json::to_string(&payload)
                                                        .unwrap_or_default(),
                                                )
                                            }
                                            Ok(None) => {
                                                let global = read_global_tools_config();
                                                let payload = match SharedEngineClient::global_status_if_running(&cancel).await {
                                                    Ok(Some(v)) => v,
                                                    _ => json!({
                                                        "protocol_version": ENGINE_PROTOCOL_VERSION,
                                                        "daemon_pid": 0,
                                                        "workspace": Value::Null,
                                                        "embedding_model": probe_embedding_model(),
                                                        "embed_worker": { "alive": false, "pid": Value::Null },
                                                        "retrieval_global_enabled": global.retrieval.enabled,
                                                        "lsp_global_enabled": global.lsp.enabled,
                                                    }),
                                                };
                                                resource_ok(
                                                    req_id,
                                                    &uri,
                                                    serde_json::to_string(&payload)
                                                        .unwrap_or_default(),
                                                )
                                            }
                                            Err(msg) => jsonrpc_error(
                                                Some(req_id),
                                                JsonRpcError::new(ERR_INVALID_PARAMS, msg),
                                            ),
                                        }
                                    }
                                    URI_KNOWLEDGE_INDEX => {
                                        match resolve_optional_resource_workspace(
                                            &policy,
                                            &roots,
                                            query_ws.as_deref(),
                                            &overrides,
                                        ) {
                                            Ok(Some(root)) => {
                                                let text = tokio::task::spawn_blocking(move || {
                                                    let payload =
                                                        crate::tools::knowledge::index_resource_json(
                                                            &root,
                                                        );
                                                    serde_json::to_string(&payload)
                                                        .unwrap_or_default()
                                                })
                                                .await
                                                .unwrap_or_else(|_| "{}".into());
                                                resource_ok(req_id, &uri, text)
                                            }
                                            Ok(None) => jsonrpc_error(
                                                Some(req_id),
                                                JsonRpcError::new(
                                                    ERR_INVALID_PARAMS,
                                                    "no default workspace bound; use tools://knowledge/index?workspace=<path>",
                                                ),
                                            ),
                                            Err(msg) => jsonrpc_error(
                                                Some(req_id),
                                                JsonRpcError::new(ERR_INVALID_PARAMS, msg),
                                            ),
                                        }
                                    }
                                    other => jsonrpc_error(
                                        Some(req_id),
                                        JsonRpcError::new(
                                            ERR_RESOURCE_NOT_FOUND,
                                            format!("unknown resource URI: {other}"),
                                        ),
                                    ),
                                };
                                let _ = tx.send(response);
                            });
                        }
                        "resources/subscribe" => {
                            match params.get("uri").and_then(Value::as_str) {
                                Some(uri)
                                    if matches!(
                                        parse_resource_uri(uri).0,
                                        URI_JOBS_LIST
                                            | URI_ENGINE_STATUS
                                            | URI_ENGINE_CONFIG
                                            | URI_KNOWLEDGE_INDEX
                                    ) || uri.starts_with(URI_JOB_PREFIX) =>
                                {
                                    subscriptions
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .insert(uri.to_string());
                                    let _ = out_tx.send(jsonrpc_result(req_id, json!({})));
                                }
                                Some(uri) => {
                                    let _ = out_tx.send(jsonrpc_error(
                                        Some(req_id),
                                        JsonRpcError::new(
                                            ERR_RESOURCE_NOT_FOUND,
                                            format!("unknown resource URI: {uri}"),
                                        ),
                                    ));
                                }
                                None => {
                                    let _ = out_tx.send(jsonrpc_error(
                                        Some(req_id),
                                        JsonRpcError::new(
                                            ERR_INVALID_PARAMS,
                                            "missing or empty 'uri' parameter",
                                        ),
                                    ));
                                }
                            }
                        }
                        "resources/unsubscribe" => {
                            match params.get("uri").and_then(Value::as_str) {
                                Some(uri) if !uri.is_empty() => {
                                    subscriptions
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .remove(uri);
                                    let _ = out_tx.send(jsonrpc_result(req_id, json!({})));
                                }
                                _ => {
                                    let _ = out_tx.send(jsonrpc_error(
                                        Some(req_id),
                                        JsonRpcError::new(
                                            ERR_INVALID_PARAMS,
                                            "missing or empty 'uri' parameter",
                                        ),
                                    ));
                                }
                            }
                        }
                        "tools/call" => {
                            let cancel = CancellationToken::new();
                            in_flight
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(req_id.clone(), cancel.clone());

                            let jobs = Arc::clone(&self.jobs);
                            let pool = Arc::clone(&engine_pool);
                            let enricher = Arc::clone(&scope_enricher);
                            let policy = workspace_policy.clone();
                            let roots_ref = Arc::clone(&client_roots);
                            let tx = out_tx.clone();
                            let flight_map = Arc::clone(&in_flight);
                            let roots_gate = Arc::clone(&pending_roots);
                            let notif = notifier.clone();
                            let mode = self.config.mode;
                            let overrides = self.config.overrides.clone();
                            let spill_dir = self.config.spill_dir.clone();

                            tokio::spawn(async move {
                                roots_gate.wait_if_in_flight(Duration::from_secs(2)).await;
                                let roots = roots_ref
                                    .read()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .clone();

                                let response = match parse_tool_call(&params) {
                                    Ok((name, args, session_id)) => {
                                        let call_res = if mode == ServerMode::RunCode
                                            && name == CODE_TOOL_NAME
                                        {
                                            execute_run_code(
                                                args,
                                                &policy,
                                                &roots,
                                                session_id,
                                                overrides,
                                                pool,
                                                enricher,
                                                jobs,
                                                notif,
                                                spill_dir,
                                                cancel.clone(),
                                            )
                                            .await
                                        } else if mode == ServerMode::Direct {
                                            execute_direct_call(
                                                &name,
                                                args,
                                                &policy,
                                                &roots,
                                                session_id,
                                                overrides,
                                                pool,
                                                enricher,
                                                jobs,
                                                notif,
                                                cancel.clone(),
                                            )
                                            .await
                                        } else {
                                            Err(JsonRpcError::new(
                                                ERR_INVALID_PARAMS,
                                                format!(
                                                    "server is in run_code mode; call '{CODE_TOOL_NAME}' instead of '{name}'"
                                                ),
                                            ))
                                        };

                                        match call_res {
                                            Ok(outcome) => match serde_json::to_value(outcome) {
                                                Ok(v) => jsonrpc_result(req_id.clone(), v),
                                                Err(e) => jsonrpc_error(
                                                    Some(req_id.clone()),
                                                    JsonRpcError::new(
                                                        ERR_INTERNAL,
                                                        format!(
                                                            "failed to serialize tool result: {e}"
                                                        ),
                                                    ),
                                                ),
                                            },
                                            Err(rpc_err) => {
                                                jsonrpc_error(Some(req_id.clone()), rpc_err)
                                            }
                                        }
                                    }
                                    Err(msg) => jsonrpc_error(
                                        Some(req_id.clone()),
                                        JsonRpcError::new(ERR_INVALID_PARAMS, msg),
                                    ),
                                };

                                flight_map
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&req_id);
                                if !cancel.is_cancelled() {
                                    let _ = tx.send(response);
                                }
                            });
                        }
                        _ => {
                            let _ = out_tx.send(jsonrpc_error(
                                Some(req_id),
                                JsonRpcError::new(
                                    ERR_METHOD_NOT_FOUND,
                                    format!("method not found: {method}"),
                                ),
                            ));
                        }
                    }
                } else {
                    match method {
                        "notifications/initialized" | "notifications/roots/list_changed" => {
                            if matches!(workspace_policy, WorkspacePolicy::Dynamic)
                                && requester.client_capabilities().roots
                            {
                                let is_update = method == "notifications/roots/list_changed";
                                pending_roots.begin();
                                let req_handle = requester.clone();
                                let roots_ref = Arc::clone(&client_roots);
                                let gate = Arc::clone(&pending_roots);
                                let notif = notifier.clone();
                                tokio::spawn(async move {
                                    let fetched = req_handle.fetch_workspace_roots().await;
                                    *roots_ref.write().unwrap_or_else(|e| e.into_inner()) = fetched;
                                    gate.finish();
                                    if is_update {
                                        notif.notify_tools_list_changed();
                                    }
                                });
                            }
                        }
                        "notifications/cancelled" => {
                            if let Some(target) =
                                params.get("requestId").and_then(RequestId::from_value)
                                && let Some(token) = in_flight
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get(&target)
                                    .cloned()
                            {
                                token.cancel();
                            }
                        }
                        _ => {}
                    }
                }
            } else if let Some(resp_id) = obj.get("id").and_then(RequestId::from_value)
                && let Some(tx) = pending_outgoing
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&resp_id)
            {
                if let Some(err_val) = obj.get("error") {
                    let parsed = serde_json::from_value::<JsonRpcError>(err_val.clone())
                        .unwrap_or_else(|_| JsonRpcError::new(-32000, err_val.to_string()));
                    let _ = tx.send(Err(parsed));
                } else {
                    let res_val = obj.get("result").cloned().unwrap_or(Value::Null);
                    let _ = tx.send(Ok(res_val));
                }
            }
        }

        let tokens: Vec<CancellationToken> = in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for token in tokens {
            token.cancel();
        }
        self.jobs.kill_all();

        drop(requester);
        drop(out_tx);
        let _ = tokio::time::timeout(Duration::from_secs(2), writer_task).await;
        Ok(())
    }
}

fn default_workspace_root(policy: &WorkspacePolicy, client_roots: &[PathBuf]) -> Option<PathBuf> {
    match policy {
        WorkspacePolicy::Pinned(root) => Some(root.clone()),
        WorkspacePolicy::Dynamic => client_roots.first().cloned(),
    }
}

fn workspace_param_mode(
    policy: &WorkspacePolicy,
    client_roots: &[PathBuf],
) -> WorkspaceParamMode {
    match policy {
        WorkspacePolicy::Pinned(_) => WorkspaceParamMode::Omitted,
        WorkspacePolicy::Dynamic if !client_roots.is_empty() => WorkspaceParamMode::Optional,
        WorkspacePolicy::Dynamic => WorkspaceParamMode::Required,
    }
}

fn tool_requires_workspace(name: &str) -> bool {
    !matches!(name, "stop" | "wait")
}

fn inject_workspace_schema(schema: &mut Value, mode: WorkspaceParamMode) {
    if mode == WorkspaceParamMode::Omitted {
        return;
    }
    let Some(obj) = schema.as_object_mut() else {
        return;
    };
    let desc = match mode {
        WorkspaceParamMode::Required => {
            "Absolute path to the target project workspace directory for this call."
        }
        WorkspaceParamMode::Optional => {
            "Optional path to the target project workspace directory for this call (defaults to client root)."
        }
        WorkspaceParamMode::Omitted => unreachable!(),
    };
    if let Some(props) = obj.get_mut("properties").and_then(Value::as_object_mut) {
        props.insert(
            "workspace".to_string(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": desc
            }),
        );
    }
    if mode == WorkspaceParamMode::Required {
        let req = obj
            .entry("required")
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(arr) = req.as_array_mut()
            && !arr.iter().any(|v| v.as_str() == Some("workspace"))
        {
            arr.insert(0, Value::String("workspace".to_string()));
        }
    }
}

fn run_code_input_schema(mode: WorkspaceParamMode) -> Value {
    let mut schema = CodeModeRunner::input_schema();
    inject_workspace_schema(&mut schema, mode);
    schema
}

fn extract_workspace_arg(args: &Value) -> Result<(Option<String>, Value), String> {
    let Some(obj) = args.as_object() else {
        return Err("arguments must be a JSON object".into());
    };
    let mut clean = obj.clone();
    let ws = match clean.remove("workspace") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err("parameter 'workspace' must be a non-empty string".into());
            }
            Some(trimmed.to_string())
        }
        Some(_) => return Err("parameter 'workspace' must be a string".into()),
    };
    Ok((ws, Value::Object(clean)))
}

fn parse_workspace_path(raw: &str, base: Option<&Path>) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("parameter 'workspace' must be a non-empty string".into());
    }
    let abs = if trimmed.starts_with("file://") {
        let path = file_uri_to_path(trimmed)
            .ok_or_else(|| format!("invalid file URI for 'workspace': '{trimmed}'"))?;
        normalize_lexical(&path)
    } else {
        let candidate = PathBuf::from(trimmed);
        if candidate.is_absolute() {
            normalize_lexical(&candidate)
        } else if let Some(base_dir) = base {
            normalize_lexical(&base_dir.join(candidate))
        } else {
            return Err(
                "parameter 'workspace' must be an absolute directory path (server has no default workspace)"
                    .into(),
            );
        }
    };
    let meta = std::fs::metadata(&abs)
        .map_err(|e| format!("workspace path '{}' is not accessible: {e}", abs.display()))?;
    if !meta.is_dir() {
        return Err(format!(
            "workspace path '{}' is not a directory",
            abs.display()
        ));
    }
    Ok(abs)
}

fn paths_same_dir(a: &Path, b: &Path) -> bool {
    let ca = strip_verbatim(canon_abs_lossy(a));
    let cb = strip_verbatim(canon_abs_lossy(b));
    #[cfg(windows)]
    {
        ca.to_string_lossy()
            .eq_ignore_ascii_case(&cb.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        ca == cb
    }
}

fn path_within_dir(target: &Path, root: &Path) -> bool {
    let ct = strip_verbatim(canon_abs_lossy(target));
    let cr = strip_verbatim(canon_abs_lossy(root));
    #[cfg(windows)]
    {
        let t_str = ct.to_string_lossy().to_ascii_lowercase();
        let r_str = cr.to_string_lossy().to_ascii_lowercase();
        Path::new(&t_str).starts_with(Path::new(&r_str))
    }
    #[cfg(not(windows))]
    {
        ct.starts_with(&cr)
    }
}

fn resolve_call_workspace(
    policy: &WorkspacePolicy,
    client_roots: &[PathBuf],
    raw_arg: Option<&str>,
    overrides: &CliOverrides,
) -> Result<PathBuf, String> {
    match policy {
        WorkspacePolicy::Pinned(pinned) => {
            if let Some(raw) = raw_arg {
                let candidate = parse_workspace_path(raw, Some(pinned))?;
                if !paths_same_dir(&candidate, pinned) {
                    return Err(format!(
                        "workspace is pinned to '{}' by server startup (--workspace); cannot target '{}'",
                        pinned.display(),
                        candidate.display()
                    ));
                }
            }
            Ok(pinned.clone())
        }
        WorkspacePolicy::Dynamic => {
            let default_root = client_roots.first().map(PathBuf::as_path);
            let target = match raw_arg {
                Some(raw) => parse_workspace_path(raw, default_root)?,
                None => match default_root {
                    Some(r) => r.to_path_buf(),
                    None => {
                        return Err(
                            "missing required parameter 'workspace': pass an absolute project directory path"
                                .into(),
                        );
                    }
                },
            };
            let eff_sandbox = overrides
                .sandbox
                .unwrap_or_else(|| resolve_tools_config(&target, overrides).sandbox);
            if eff_sandbox == SandboxMode::Workspace
                && !client_roots.is_empty()
                && !client_roots.iter().any(|r| path_within_dir(&target, r))
            {
                return Err(format!(
                    "workspace '{}' escapes declared client roots under workspace sandbox",
                    target.display()
                ));
            }
            Ok(target)
        }
    }
}

fn resolve_optional_resource_workspace(
    policy: &WorkspacePolicy,
    client_roots: &[PathBuf],
    query_ws: Option<&str>,
    overrides: &CliOverrides,
) -> Result<Option<PathBuf>, String> {
    match policy {
        WorkspacePolicy::Pinned(_) => {
            resolve_call_workspace(policy, client_roots, query_ws, overrides).map(Some)
        }
        WorkspacePolicy::Dynamic => {
            if query_ws.is_none() && client_roots.is_empty() {
                Ok(None)
            } else {
                resolve_call_workspace(policy, client_roots, query_ws, overrides).map(Some)
            }
        }
    }
}

fn parse_resource_uri(uri: &str) -> (&str, Option<String>) {
    let Some((base, query)) = uri.split_once('?') else {
        return (uri, None);
    };
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "workspace"
            && !v.is_empty()
        {
            return (base, Some(percent_decode_utf8(v)));
        }
    }
    (base, None)
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_run_code(
    args: Value,
    policy: &WorkspacePolicy,
    client_roots: &[PathBuf],
    session_id: Option<String>,
    overrides: CliOverrides,
    engine_pool: Arc<EnginePool>,
    scope_enricher: Arc<dyn ScopeEnricher>,
    jobs: Arc<JobRegistry>,
    notifier: ResourceNotifier,
    spill_dir: Option<PathBuf>,
    cancel: CancellationToken,
) -> Result<ToolCallOutcome, JsonRpcError> {
    let (raw_ws, clean_args) = match extract_workspace_arg(&args) {
        Ok(v) => v,
        Err(e) => return Ok(ToolCallOutcome::err(e)),
    };
    if let Some(obj) = clean_args.as_object() {
        for key in obj.keys() {
            if key != "code" {
                return Ok(ToolCallOutcome::err(format!("unknown parameter '{key}'")));
            }
        }
    }
    let code = match litecode_codemode::require_nonempty_string(&clean_args, "code") {
        Ok(c) => c.to_string(),
        Err(e) => return Ok(ToolCallOutcome::err(e)),
    };
    let target_root = match resolve_call_workspace(policy, client_roots, raw_ws.as_deref(), &overrides)
    {
        Ok(r) => r,
        Err(e) => return Ok(ToolCallOutcome::err(e)),
    };

    let eff = resolve_tools_config(&target_root, &overrides);
    let code_search_ready = match policy {
        WorkspacePolicy::Pinned(_) => {
            embedding_model_ready(&eff) && !is_unsafe_index_root(&target_root)
        }
        WorkspacePolicy::Dynamic => embedding_model_ready(&eff),
    };
    let registry = Arc::new(ToolRegistry::from_config(&eff, code_search_ready));
    let spill_ws = spill_dir.or_else(|| Some(target_root.clone()));
    let Some(runner) = build_codemode_runner(&registry, spill_ws, eff.max_output_bytes) else {
        return Ok(ToolCallOutcome::err(
            "run_code is unavailable because no tools are enabled",
        ));
    };

    let engine = engine_pool.for_workspace(target_root.clone());
    let bridges = Bridges {
        lsp: Arc::clone(&engine) as Arc<dyn LspBridge>,
        scope_enricher,
    };
    let host: Arc<dyn CodeHost> = Arc::new(DirectToolHost {
        registry,
        workspace_root: target_root,
        session_id,
        config: eff,
        bridges,
        engine,
        jobs,
        notifier,
    });
    let out = runner.execute(code, host, cancel).await;
    let mut blocks = Vec::new();
    if !out.content.is_empty() {
        blocks.push(ContentBlock::Text { text: out.content });
    }
    for item in out.media {
        blocks.push(ContentBlock::Image {
            data: item.data_base64,
            mime_type: item.mime_type,
        });
    }
    if blocks.is_empty() {
        blocks.push(ContentBlock::Text {
            text: String::new(),
        });
    }
    Ok(ToolCallOutcome {
        content: blocks,
        structured_content: out.data,
        is_error: out.failure.is_some(),
    })
}

#[allow(clippy::too_many_arguments)]
async fn execute_direct_call(
    name: &str,
    args: Value,
    policy: &WorkspacePolicy,
    client_roots: &[PathBuf],
    session_id: Option<String>,
    overrides: CliOverrides,
    engine_pool: Arc<EnginePool>,
    scope_enricher: Arc<dyn ScopeEnricher>,
    jobs: Arc<JobRegistry>,
    notifier: ResourceNotifier,
    cancel: CancellationToken,
) -> Result<ToolCallOutcome, JsonRpcError> {
    let (raw_ws, clean_args) = match extract_workspace_arg(&args) {
        Ok(v) => v,
        Err(e) => return Ok(ToolCallOutcome::err(e)),
    };

    if !tool_requires_workspace(name) {
        let fallback_root = default_workspace_root(policy, client_roots).unwrap_or_default();
        let eff = if fallback_root.as_os_str().is_empty() {
            resolve_global_tools_config(&overrides)
        } else {
            resolve_tools_config(&fallback_root, &overrides)
        };
        let registry = ToolRegistry::from_config(&eff, false);
        let engine = engine_pool.for_workspace(fallback_root.clone());
        let bridges = Bridges {
            lsp: Arc::clone(&engine) as Arc<dyn LspBridge>,
            scope_enricher,
        };
        let ctx = ToolContext {
            workspace_root: fallback_root,
            session_id,
            config: eff,
            bridges,
            engine,
            jobs,
            notifier,
            cancel,
        };
        return registry.call(name, clean_args, ctx).await;
    }

    let target_root = match resolve_call_workspace(policy, client_roots, raw_ws.as_deref(), &overrides)
    {
        Ok(r) => r,
        Err(e) => return Ok(ToolCallOutcome::err(e)),
    };
    let engine = engine_pool.for_workspace(target_root.clone());

    if name == "engine_reconcile" {
        return match engine.reconcile(&cancel).await {
            Ok(v) => {
                notifier.notify_uri(URI_ENGINE_STATUS);
                notifier.notify_tools_list_changed();
                Ok(ToolCallOutcome::ok(v.to_string(), v))
            }
            Err(e) => Ok(ToolCallOutcome::err(e.to_string())),
        };
    }
    if name == "engine_refresh" {
        return match engine.refresh_retrieval(&cancel).await {
            Ok(v) => Ok(ToolCallOutcome::ok(v.to_string(), v)),
            Err(e) => Ok(ToolCallOutcome::err(e.to_string())),
        };
    }
    if name == "lsp_install" {
        return match clean_args
            .get("server_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(server_id) => match engine.install_lsp(server_id, &cancel).await {
                Ok(v) => Ok(ToolCallOutcome::ok(v.to_string(), v)),
                Err(e) => Ok(ToolCallOutcome::err(e.to_string())),
            },
            None => Ok(ToolCallOutcome::err("missing server_id")),
        };
    }

    let eff = resolve_tools_config(&target_root, &overrides);
    let code_search_ready = match policy {
        WorkspacePolicy::Pinned(_) => {
            embedding_model_ready(&eff) && !is_unsafe_index_root(&target_root)
        }
        WorkspacePolicy::Dynamic => embedding_model_ready(&eff),
    };
    let registry = ToolRegistry::from_config(&eff, code_search_ready);
    let bridges = Bridges {
        lsp: Arc::clone(&engine) as Arc<dyn LspBridge>,
        scope_enricher,
    };
    let ctx = ToolContext {
        workspace_root: target_root,
        session_id,
        config: eff,
        bridges,
        engine,
        jobs,
        notifier,
        cancel,
    };
    registry.call(name, clean_args, ctx).await
}

fn resource_ok(id: RequestId, uri: &str, text: String) -> Value {
    jsonrpc_result(
        id,
        json!({
            "contents": [{
                "uri": uri,
                "mimeType": "application/json",
                "text": text,
            }]
        }),
    )
}

fn parse_tool_call(params: &Value) -> Result<(String, Value, Option<String>), String> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing or empty 'name' parameter".to_string())?;
    let args = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(v @ Value::Object(_)) => v.clone(),
        Some(_) => return Err("'arguments' must be a JSON object".into()),
    };
    let session_id = params
        .get("_meta")
        .and_then(|m| m.get("session_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok((name.to_string(), args, session_id))
}
