use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use litecode_codemode::{
    CODE_TOOL_NAME, CodeHost, CodeModeRunner, CodeToolSpec, MediaPayload, NestedOutcome,
    build_surface_with_suites,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::bridges::Bridges;
use litecode_retrieval::code_search::{CodeEngineFacts, code_corpus_progress};
use litecode_retrieval::{
    EmbedWorkerView, EngineStatusSnapshot, LspEngineDetailView, RetrievalEngineDetailView,
};

use crate::config::{
    CliOverrides, ENGINE_PROTOCOL_VERSION, EffectiveToolsConfig, embedding_model_ready,
    is_unsafe_index_root, read_global_tools_config, resolve_tools_config,
};
use crate::daemon::SharedEngineClient;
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

#[derive(Clone)]
pub struct ServerConfig {
    pub workspace_root: PathBuf,
    pub workspace_explicit: bool,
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

    pub async fn fetch_workspace_root(&self) -> Option<PathBuf> {
        if !self.client_capabilities().roots {
            return None;
        }
        let cancel = CancellationToken::new();
        let val = self
            .request("roots/list", json!({}), &cancel, Duration::from_secs(3))
            .await
            .ok()?;
        let roots = val.get("roots")?.as_array()?;
        for root in roots {
            let Some(uri) = root.get("uri").and_then(Value::as_str) else {
                continue;
            };
            if let Some(path) = file_uri_to_path(uri) {
                return Some(path);
            }
        }
        None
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
    workspace_root: Arc<RwLock<PathBuf>>,
    workspace_bound: Arc<AtomicBool>,
    session_id: Option<String>,
    overrides: CliOverrides,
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
        let ws_lock = Arc::clone(&self.workspace_root);
        let ws_bound = Arc::clone(&self.workspace_bound);
        let overrides = self.overrides.clone();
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
            let current_root = ws_lock.read().unwrap_or_else(|e| e.into_inner()).clone();
            if name == "set_workspace" {
                return match crate::tools::set_workspace::resolve_workspace_arg(&current_root, &args) {
                    Ok(new_root) => {
                        *ws_lock.write().unwrap_or_else(|e| e.into_inner()) = new_root.clone();
                        engine.set_workspace_root(new_root.clone());
                        ws_bound.store(true, Ordering::Release);
                        let ws_str = new_root.display().to_string();
                        NestedOutcome::ok(
                            format!("Activated workspace: {ws_str}"),
                            json!({ "workspace": ws_str }),
                        )
                    }
                    Err(e) => NestedOutcome::error("invalid_args", e, false),
                };
            }
            let config = resolve_tools_config(&current_root, &overrides);
            let ctx = ToolContext {
                workspace_root: current_root,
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
        "read" | "write" | "apply_edits" | "stat" | "set_workspace" => "files",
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

        let workspace_root = Arc::new(RwLock::new(self.config.workspace_root.clone()));
        let workspace_bound = Arc::new(AtomicBool::new(self.config.workspace_explicit));
        let client_caps = Arc::new(RwLock::new(ClientCapabilities::default()));
        let in_flight: Arc<Mutex<HashMap<RequestId, CancellationToken>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let pending_outgoing: Arc<
            Mutex<HashMap<RequestId, oneshot::Sender<Result<Value, JsonRpcError>>>>,
        > = Arc::new(Mutex::new(HashMap::new()));
        let pending_roots = Arc::new(PendingRoots::new());
        let subscriptions: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
        let notifier = ResourceNotifier::new(out_tx.clone(), Arc::clone(&subscriptions));

        let engine = Arc::new(SharedEngineClient::new(
            self.config.workspace_root.clone(),
            self.config.overrides.clone(),
        ));
        let mut bridges = Bridges::default();
        bridges.lsp = Arc::clone(&engine) as Arc<dyn crate::bridges::LspBridge>;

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
                            let instructions = match self.config.mode {
                                ServerMode::RunCode => {
                                    "Unified litecode-tools MCP server (run_code mode). Call run_code with async TS/JS using tools.* and inspect(...)."
                                }
                                ServerMode::Direct => {
                                    "Unified litecode-tools MCP server (direct mode)."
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
                            let ws = Arc::clone(&workspace_root);
                            let ws_bound = Arc::clone(&workspace_bound);
                            let roots_gate = Arc::clone(&pending_roots);
                            let tx = out_tx.clone();
                            let overrides = self.config.overrides.clone();
                            let spill_dir = self.config.spill_dir.clone();
                            let mode = self.config.mode;
                            tokio::spawn(async move {
                                roots_gate.wait_if_in_flight(Duration::from_secs(2)).await;
                                let root = ws.read().unwrap_or_else(|e| e.into_inner()).clone();
                                let eff = resolve_tools_config(&root, &overrides);
                                let code_search_ready =
                                    embedding_model_ready(&eff) && !is_unsafe_index_root(&root);
                                let include_set_workspace = !ws_bound.load(Ordering::Acquire);
                                let registry = ToolRegistry::from_config_with_options(
                                    &eff,
                                    code_search_ready,
                                    include_set_workspace,
                                );
                                let defs: Vec<ToolDefinition> = match mode {
                                    ServerMode::Direct => registry.definitions().to_vec(),
                                    ServerMode::RunCode => {
                                        let spill_ws = spill_dir.or_else(|| Some(root.clone()));
                                        match build_codemode_runner(
                                            &registry,
                                            spill_ws,
                                            eff.max_output_bytes,
                                        ) {
                                            Some(runner) => vec![ToolDefinition {
                                                name: CODE_TOOL_NAME.into(),
                                                title: "Run Code".into(),
                                                description: runner.description(),
                                                input_schema: CodeModeRunner::input_schema(),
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
                            let templates = vec![ResourceTemplateDefinition {
                                uri_template: "tools://jobs/{job_id}".into(),
                                name: "job-tail".into(),
                                title: "Background Job Output Tail".into(),
                                description:
                                    "Recent stdout/stderr tail and status for one background job."
                                        .into(),
                                mime_type: "application/json".into(),
                            }];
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
                            let eng = Arc::clone(&engine);
                            let ws = Arc::clone(&workspace_root);
                            let overrides = self.config.overrides.clone();
                            let tx = out_tx.clone();
                            let cancel = CancellationToken::new();
                            tokio::spawn(async move {
                                let root = ws.read().unwrap_or_else(|e| e.into_inner()).clone();
                                let response = match uri.as_str() {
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
                                                u,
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
                                        let eff = resolve_tools_config(&root, &overrides);
                                        resource_ok(
                                            req_id,
                                            URI_ENGINE_CONFIG,
                                            serde_json::to_string(&eff).unwrap_or_default(),
                                        )
                                    }
                                    URI_ENGINE_STATUS => {
                                        let eff = resolve_tools_config(&root, &overrides);
                                        let global = read_global_tools_config();
                                        let payload = match eng.status(&cancel).await {
                                            Ok(v) => v,
                                            Err(_) => {
                                                let model = litecode_retrieval::probe_embedding_model();
                                                let model_ready = litecode_retrieval::embedding_model_ready(
                                                    eff.retrieval.model_dir.as_deref(),
                                                );
                                                let progress = code_corpus_progress(
                                                    &root,
                                                    CodeEngineFacts {
                                                        desired: eff.retrieval.enabled && model_ready,
                                                        state: None,
                                                        model_ready,
                                                    },
                                                );
                                                let mut retrieval = RetrievalEngineDetailView::cold(
                                                    eff.retrieval.enabled,
                                                    global.retrieval.enabled,
                                                    model_ready,
                                                );
                                                retrieval.sync_pct = progress.percent();
                                                retrieval.total = progress.clone();
                                                retrieval.code = progress;
                                                let mut lsp = LspEngineDetailView::cold(eff.lsp.enabled);
                                                lsp.auto_install = eff.lsp.auto_install;
                                                let snapshot = EngineStatusSnapshot {
                                                    protocol_version: ENGINE_PROTOCOL_VERSION,
                                                    daemon_pid: 0,
                                                    embedding_model: model,
                                                    embed_worker: EmbedWorkerView {
                                                        alive: false,
                                                        pid: None,
                                                    },
                                                    retrieval,
                                                    lsp,
                                                };
                                                serde_json::to_value(snapshot).unwrap_or(Value::Null)
                                            }
                                        };
                                        resource_ok(
                                            req_id,
                                            URI_ENGINE_STATUS,
                                            serde_json::to_string(&payload).unwrap_or_default(),
                                        )
                                    }
                                    URI_KNOWLEDGE_INDEX => {
                                        let text = tokio::task::spawn_blocking(move || {
                                            let payload =
                                                crate::tools::knowledge::index_resource_json(&root);
                                            serde_json::to_string(&payload).unwrap_or_default()
                                        })
                                        .await
                                        .unwrap_or_else(|_| "{}".into());
                                        resource_ok(req_id, URI_KNOWLEDGE_INDEX, text)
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
                                        uri,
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
                            let bridges = bridges.clone();
                            let eng = Arc::clone(&engine);
                            let ws = Arc::clone(&workspace_root);
                            let ws_bound = Arc::clone(&workspace_bound);
                            let tx = out_tx.clone();
                            let flight_map = Arc::clone(&in_flight);
                            let roots_gate = Arc::clone(&pending_roots);
                            let notif = notifier.clone();
                            let mode = self.config.mode;
                            let overrides = self.config.overrides.clone();
                            let spill_dir = self.config.spill_dir.clone();

                            tokio::spawn(async move {
                                roots_gate.wait_if_in_flight(Duration::from_secs(2)).await;

                                let response = match parse_tool_call(&params) {
                                    Ok((name, args, session_id)) => {
                                        let root =
                                            ws.read().unwrap_or_else(|e| e.into_inner()).clone();
                                        let eff = resolve_tools_config(&root, &overrides);
                                        let code_search_ready = embedding_model_ready(&eff) && !is_unsafe_index_root(&root);
                                        let include_set_workspace =
                                            !ws_bound.load(Ordering::Acquire);
                                        let registry = Arc::new(
                                            ToolRegistry::from_config_with_options(
                                                &eff,
                                                code_search_ready,
                                                include_set_workspace,
                                            ),
                                        );

                                        let call_res = if mode == ServerMode::RunCode
                                            && name == CODE_TOOL_NAME
                                        {
                                            execute_run_code(
                                                args,
                                                registry,
                                                Arc::clone(&ws),
                                                Arc::clone(&ws_bound),
                                                session_id,
                                                overrides,
                                                eff,
                                                bridges,
                                                eng,
                                                jobs,
                                                notif,
                                                spill_dir,
                                                cancel.clone(),
                                            )
                                            .await
                                        } else if mode == ServerMode::Direct && name == "engine_reconcile" {
                                            match eng.reconcile(&cancel).await {
                                                Ok(v) => {
                                                    notif.notify_uri(URI_ENGINE_STATUS);
                                                    notif.notify_tools_list_changed();
                                                    Ok(ToolCallOutcome::ok(v.to_string(), v))
                                                }
                                                Err(e) => Ok(ToolCallOutcome::err(e.to_string())),
                                            }
                                        } else if mode == ServerMode::Direct && name == "engine_refresh" {
                                            match eng.refresh_retrieval(&cancel).await {
                                                Ok(v) => Ok(ToolCallOutcome::ok(v.to_string(), v)),
                                                Err(e) => Ok(ToolCallOutcome::err(e.to_string())),
                                            }
                                        } else if mode == ServerMode::Direct && name == "lsp_install" {
                                            match args
                                                .get("server_id")
                                                .and_then(Value::as_str)
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty())
                                            {
                                                Some(server_id) => {
                                                    match eng.install_lsp(server_id, &cancel).await {
                                                        Ok(v) => Ok(ToolCallOutcome::ok(v.to_string(), v)),
                                                        Err(e) => Ok(ToolCallOutcome::err(e.to_string())),
                                                    }
                                                }
                                                None => Ok(ToolCallOutcome::err("missing server_id")),
                                            }
                                        } else if mode == ServerMode::Direct
                                            && name == "set_workspace"
                                            && include_set_workspace
                                        {
                                            match crate::tools::set_workspace::resolve_workspace_arg(
                                                &root, &args,
                                            ) {
                                                Ok(new_root) => {
                                                    *ws.write().unwrap_or_else(|e| e.into_inner()) =
                                                        new_root.clone();
                                                    eng.set_workspace_root(new_root.clone());
                                                    ws_bound.store(true, Ordering::Release);
                                                    notif.notify_tools_list_changed();
                                                    let ws_str = new_root.display().to_string();
                                                    Ok(ToolCallOutcome::ok(
                                                        format!("Activated workspace: {ws_str}"),
                                                        json!({ "workspace": ws_str }),
                                                    ))
                                                }
                                                Err(e) => Ok(ToolCallOutcome::err(e)),
                                            }
                                        } else if mode == ServerMode::Direct {
                                            let ctx = ToolContext {
                                                workspace_root: root,
                                                session_id,
                                                config: eff,
                                                bridges,
                                                engine: eng,
                                                jobs,
                                                notifier: notif,
                                                cancel: cancel.clone(),
                                            };
                                            registry.call(&name, args, ctx).await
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
                            if requester.client_capabilities().roots {
                                pending_roots.begin();
                                let req_handle = requester.clone();
                                let ws = Arc::clone(&workspace_root);
                                let ws_bound = Arc::clone(&workspace_bound);
                                let gate = Arc::clone(&pending_roots);
                                let eng = Arc::clone(&engine);
                                tokio::spawn(async move {
                                    if let Some(root) = req_handle.fetch_workspace_root().await {
                                        *ws.write().unwrap_or_else(|e| e.into_inner()) =
                                            root.clone();
                                        eng.set_workspace_root(root);
                                        ws_bound.store(true, Ordering::Release);
                                    }
                                    gate.finish();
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

#[allow(clippy::too_many_arguments)]
async fn execute_run_code(
    args: Value,
    registry: Arc<ToolRegistry>,
    workspace_root: Arc<RwLock<PathBuf>>,
    workspace_bound: Arc<AtomicBool>,
    session_id: Option<String>,
    overrides: CliOverrides,
    config: EffectiveToolsConfig,
    bridges: Bridges,
    engine: Arc<SharedEngineClient>,
    jobs: Arc<JobRegistry>,
    notifier: ResourceNotifier,
    spill_dir: Option<PathBuf>,
    cancel: CancellationToken,
) -> Result<ToolCallOutcome, JsonRpcError> {
    let code = match litecode_codemode::require_nonempty_string(&args, "code") {
        Ok(c) => c.to_string(),
        Err(e) => return Ok(ToolCallOutcome::err(e)),
    };
    let current_root = workspace_root
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let spill_ws = spill_dir.or_else(|| Some(current_root));
    let Some(runner) = build_codemode_runner(&registry, spill_ws, config.max_output_bytes) else {
        return Ok(ToolCallOutcome::err(
            "run_code is unavailable because no tools are enabled",
        ));
    };
    let host: Arc<dyn CodeHost> = Arc::new(DirectToolHost {
        registry,
        workspace_root,
        workspace_bound,
        session_id,
        overrides,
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
