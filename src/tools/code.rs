use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use litecode_codemode::ptc::{BudgetPause, FailureKind};
use litecode_codemode::{
    CodeHost, CodeModeRunner, CodeSurface, MediaPayload, NestedDiagnostic, NestedOutcome,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::context_pipeline::Context;
use crate::permission::{AskPrompt, AskReply, PermissionEngine, PermissionSink};
use crate::tool::Tool;
use crate::tool::executor::{ToolCallOrigin, ToolCaller, execute_tool_call};
use crate::tool::outcome;
use crate::tool::trait_::ToolExecutionContext;
use crate::types::{
    FunctionToolCall, MediaArtifact, MediaKind, MediaSource, ToolCallResult, ToolErrorKind,
    ToolOutputPart, ToolSignalLevel,
};

pub use litecode_codemode::{
    CODE_TOOL_NAME, DEFAULT_RUN_TIMEOUT_MS, MAX_CODE_OUTPUT_BYTES, MAX_RUN_TIMEOUT_MS,
    MAX_RUN_WALL_TIMEOUT_MS, RUN_CODE_VIEW_MAX_BYTES,
};

pub struct CodeToolHost {
    permission: PermissionEngine,
    ctx: Context,
    agent_name: String,
    permission_sink: Arc<dyn PermissionSink>,
    data_root: std::path::PathBuf,
    session: Option<crate::session::SessionDataReader>,
    mcp_pool: Option<Arc<crate::mcp::McpConnectionPool>>,
}

impl CodeToolHost {
    pub fn new(
        permission: PermissionEngine,
        ctx: Context,
        agent_name: impl Into<String>,
        permission_sink: Arc<dyn PermissionSink>,
        data_root: std::path::PathBuf,
        session: Option<crate::session::SessionDataReader>,
    ) -> Self {
        Self {
            permission,
            ctx,
            agent_name: agent_name.into(),
            permission_sink,
            data_root,
            session,
            mcp_pool: None,
        }
    }

    pub fn with_mcp_pool(mut self, mcp_pool: Arc<crate::mcp::McpConnectionPool>) -> Self {
        self.mcp_pool = Some(mcp_pool);
        self
    }

    fn sink(&self) -> Arc<dyn PermissionSink> {
        Arc::clone(&self.permission_sink)
    }

    async fn run_nested(
        &self,
        bundle: &[Arc<dyn Tool>],
        call: &FunctionToolCall,
        session_id: &str,
        cancel: CancellationToken,
        parent_call_id: &str,
        sink: &dyn PermissionSink,
    ) -> ToolCallResult {
        execute_tool_call(
            call,
            bundle,
            &self.permission,
            &self.ctx,
            session_id,
            &self.agent_name,
            sink,
            cancel,
            &self.data_root,
            self.session.clone(),
            ToolCallOrigin {
                caller: ToolCaller::Code {
                    parent_call_id: parent_call_id.to_string(),
                },
                code_names: Arc::from([]),
            },
        )
        .await
    }
}

struct PausingSink {
    inner: Arc<dyn PermissionSink>,
    pause: BudgetPause,
}

impl PermissionSink for PausingSink {
    fn ask(&self, prompt: &AskPrompt<'_>, cancel: &CancellationToken) -> AskReply {
        let _guard = self.pause.pause_human();
        self.inner.ask(prompt, cancel)
    }
}

struct KernelCodeHost {
    bundle: Arc<Vec<Arc<dyn Tool>>>,
    host: Arc<CodeToolHost>,
    session_id: String,
    parent_call_id: String,
}

impl CodeHost for KernelCodeHost {
    fn has_tool(&self, tool_name: &str) -> bool {
        self.bundle.iter().any(|t| t.name() == tool_name)
    }

    fn call_tool<'a>(
        &'a self,
        tool_name: &'a str,
        arguments_json: String,
        seq: u64,
        cancel: CancellationToken,
        pause: BudgetPause,
    ) -> litecode_codemode::runner::BoxFuture<'a, NestedOutcome> {
        let tool_name = tool_name.to_string();
        let bundle = Arc::clone(&self.bundle);
        let host = Arc::clone(&self.host);
        let session_id = self.session_id.clone();
        let parent_call_id = self.parent_call_id.clone();
        Box::pin(async move {
            let call = FunctionToolCall {
                arguments: arguments_json,
                call_id: format!("{parent_call_id}:code:{seq}"),
                namespace: None,
                name: tool_name,
                id: None,
                status: None,
            };
            let sink = PausingSink {
                inner: host.sink(),
                pause,
            };
            let result = host
                .run_nested(
                    bundle.as_slice(),
                    &call,
                    &session_id,
                    cancel,
                    &parent_call_id,
                    &sink,
                )
                .await;
            tool_result_to_nested(result)
        })
    }
}

fn tool_result_to_nested(result: ToolCallResult) -> NestedOutcome {
    let is_cancelled = result
        .error
        .as_ref()
        .is_some_and(|e| e.kind == ToolErrorKind::Cancelled);
    let is_error = result.error.is_some() || result.level == ToolSignalLevel::Error;
    let error_code = if is_error {
        result.error_code.clone().or_else(|| {
            result
                .error
                .as_ref()
                .map(|e| outcome::error_kind_code(e.kind))
        })
    } else {
        None
    };
    let error_message = result
        .error
        .as_ref()
        .map(|e| e.message.clone())
        .filter(|m| !m.is_empty());
    let retryable = result.error.as_ref().is_some_and(|e| e.retryable);
    let diagnostics = result
        .diagnostics
        .iter()
        .map(|d| NestedDiagnostic {
            code: d.code.clone(),
            severity: format!("{:?}", d.severity).to_lowercase(),
            message: d.message.clone(),
            details: d.details.clone(),
        })
        .collect();
    let media = if !is_error {
        extract_media_payloads(result.parts)
    } else {
        Vec::new()
    };
    NestedOutcome {
        is_error,
        is_cancelled,
        error_code,
        error_message,
        error_details: result.error_details,
        retryable,
        content: result.content,
        data: result.data,
        metadata: result.metadata,
        diagnostics,
        media,
    }
}

fn extract_media_payloads(parts: Vec<ToolOutputPart>) -> Vec<MediaPayload> {
    let mut out = Vec::new();
    for part in parts {
        let ToolOutputPart::Media { artifact } = part else {
            continue;
        };
        let Some((mime, b64)) = media_source_to_base64(&artifact) else {
            continue;
        };
        out.push(MediaPayload {
            kind: artifact.kind.as_str().to_string(),
            mime_type: mime,
            data_base64: b64,
            width: artifact.width,
            height: artifact.height,
            origin_path: artifact.origin_path,
            page_count: artifact.page_count,
            duration_secs: artifact.duration_secs.map(|d| d.max(0.0) as u32),
            estimated_tokens: artifact.estimated_tokens.map(|t| t as u64),
        });
    }
    out
}

fn media_source_to_base64(artifact: &MediaArtifact) -> Option<(String, String)> {
    match &artifact.source {
        MediaSource::Url { url } => {
            let rest = url.strip_prefix("data:")?;
            let (meta, data) = rest.split_once(";base64,")?;
            let mime = if meta.is_empty() {
                artifact.mime_type.clone()
            } else {
                meta.to_string()
            };
            Some((mime, data.to_string()))
        }
        MediaSource::LocalFile { path } => {
            let bytes = std::fs::read(path).ok()?;
            let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes);
            Some((artifact.mime_type.clone(), b64))
        }
        MediaSource::MediaRef { .. } => None,
    }
}

fn payloads_to_parts(payloads: Vec<MediaPayload>) -> Vec<ToolOutputPart> {
    payloads
        .into_iter()
        .map(|p| {
            let kind = match p.kind.as_str() {
                "pdf" | "document" => MediaKind::Pdf,
                "video" => MediaKind::Video,
                "audio" => MediaKind::Audio,
                _ => MediaKind::Image,
            };
            let byte_len = (p.data_base64.len() * 3) / 4;
            ToolOutputPart::Media {
                artifact: MediaArtifact {
                    kind,
                    mime_type: p.mime_type.clone(),
                    source: MediaSource::Url {
                        url: format!("data:{};base64,{}", p.mime_type, p.data_base64),
                    },
                    byte_len: Some(byte_len as u64),
                    origin_path: p.origin_path,
                    width: p.width,
                    height: p.height,
                    page_count: p.page_count,
                    duration_secs: p.duration_secs.map(|d| d as f64),
                    fps: None,
                    detail: None,
                    media_resolution: None,
                    estimated_tokens: p.estimated_tokens.map(|t| t as usize),
                },
            }
        })
        .collect()
}

pub struct CodeTool {
    bundle: Arc<Vec<Arc<dyn Tool>>>,
    surface: Arc<CodeSurface>,
    host: Arc<CodeToolHost>,
    run_timeout_ms: u64,
    wall_timeout_ms: u64,
}

impl CodeTool {
    pub fn from_surface(
        bundle: Vec<Arc<dyn Tool>>,
        surface: Arc<CodeSurface>,
        host: Arc<CodeToolHost>,
    ) -> Self {
        Self {
            bundle: Arc::new(bundle),
            surface,
            host,
            run_timeout_ms: DEFAULT_RUN_TIMEOUT_MS,
            wall_timeout_ms: MAX_RUN_WALL_TIMEOUT_MS,
        }
    }

    #[doc(hidden)]
    pub fn with_run_timeout(mut self, timeout: Duration) -> Self {
        self.run_timeout_ms = timeout.as_millis().clamp(1, MAX_RUN_TIMEOUT_MS as u128) as u64;
        self
    }

    #[doc(hidden)]
    pub fn with_wall_timeout(mut self, timeout: Duration) -> Self {
        self.wall_timeout_ms = timeout
            .as_millis()
            .clamp(1, MAX_RUN_WALL_TIMEOUT_MS as u128) as u64;
        self
    }

    pub fn new(bundle: Vec<Arc<dyn Tool>>, host: Arc<CodeToolHost>) -> Self {
        let surface = Arc::new(
            crate::tool::project::build_surface_from_tools(&bundle)
                .expect("test code bundle must match the JS SDK contract"),
        );
        Self::from_surface(bundle, surface, host)
    }

    async fn execute_code(&self, input: Value, execution: ToolExecutionContext) -> ToolCallResult {
        if self.surface.sdk.is_empty() || self.bundle.is_empty() {
            return ToolCallResult::error_with_kind(
                ToolErrorKind::Internal,
                "run_code is unavailable because its code surface failed admission",
                false,
            );
        }
        let code = match crate::tool::require_nonempty_string(&input, "code") {
            Ok(code) => code.to_string(),
            Err(error) => {
                return ToolCallResult::error_with_kind(ToolErrorKind::InvalidInput, error, false);
            }
        };

        let (exec_bundle, exec_surface) = match self
            .resolve_lazy_external_mcp(&code, &execution.workspace_root)
            .await
        {
            Ok(Some((bundle, surface))) => (Arc::new(bundle), surface),
            Ok(None) => (Arc::clone(&self.bundle), Arc::clone(&self.surface)),
            Err(message) => {
                return ToolCallResult::error_with_kind(ToolErrorKind::Internal, message, true);
            }
        };

        let runner = CodeModeRunner::new(exec_surface)
            .with_run_timeout_ms(self.run_timeout_ms)
            .with_wall_timeout_ms(self.wall_timeout_ms)
            .with_spill_workspace(Some(execution.workspace_root.clone()));

        let kernel_host: Arc<dyn CodeHost> = Arc::new(KernelCodeHost {
            bundle: exec_bundle,
            host: Arc::clone(&self.host),
            session_id: execution.session_id.clone(),
            parent_call_id: execution.call_id.clone(),
        });

        let out = runner.execute(code, kernel_host, execution.cancel).await;
        let parts = payloads_to_parts(out.media);

        let mut result = if let Some(failure) = out.failure {
            let kind = if let Some(code) = failure.code.as_deref() {
                outcome::kind_for_code(code)
            } else {
                match failure.kind {
                    FailureKind::Syntax => ToolErrorKind::InvalidInput,
                    FailureKind::Timeout => ToolErrorKind::Timeout,
                    FailureKind::Cancelled => ToolErrorKind::Cancelled,
                    FailureKind::OutputLimit => ToolErrorKind::OutputLimit,
                    FailureKind::IllegalOutput => ToolErrorKind::InvalidOutput,
                    _ => ToolErrorKind::Internal,
                }
            };
            let mut err = ToolCallResult::error_with_kind(kind, out.content, failure.retryable);
            err.error_code = failure.code;
            err
        } else {
            ToolCallResult::ok(out.content)
        };
        result.parts = parts;
        result.data = out.data;
        result
    }

    /// Lazily start (or hot-restart on definition hash change) any enabled external MCP servers
    /// referenced as `tools.<server_id>.*` in `code`, building an ephemeral per-call surface
    /// without ever mutating the frozen LLM-facing `self.surface`.
    async fn resolve_lazy_external_mcp(
        &self,
        code: &str,
        workspace_root: &std::path::Path,
    ) -> std::result::Result<Option<(Vec<Arc<dyn Tool>>, Arc<CodeSurface>)>, String> {
        let Some(pool) = self.host.mcp_pool.as_ref() else {
            return Ok(None);
        };
        let referenced = extract_referenced_external_servers(code, &self.surface);
        if referenced.is_empty() {
            return Ok(None);
        }

        let live = load_live_external_mcp_servers(workspace_root);
        let active_keys: std::collections::HashSet<String> =
            live.values().map(|(key, _)| key.clone()).collect();
        pool.reconcile_external_servers(&active_keys).await;

        let mut dynamic_tools: Vec<Arc<dyn Tool>> = Vec::new();
        for server_id in referenced {
            let Some((pool_key, def)) = live.get(&server_id) else {
                continue;
            };
            let schemas = pool
                .start(pool_key, def, Some(workspace_root.to_path_buf()))
                .await
                .map_err(|err| format!("Failed to start external MCP server '{server_id}': {err}"))?;
            let mut seen = std::collections::HashSet::new();
            for schema in &schemas {
                if crate::config::global_db::tools::non_transport_name_rejection(&schema.name)
                    .is_some()
                    || !seen.insert(schema.name.clone())
                {
                    continue;
                }
                dynamic_tools.push(Arc::new(crate::tools::mcp_tool::McpTool::from_schema(
                    &server_id,
                    schema,
                    crate::tools::mcp_tool::McpServerConnection {
                        tool_name: schema.name.clone(),
                        server_name: pool_key.clone(),
                        def: def.clone(),
                        cwd: Some(workspace_root.to_path_buf()),
                        pool: Arc::clone(pool),
                    },
                )) as Arc<dyn Tool>);
            }
        }
        if dynamic_tools.is_empty() {
            return Ok(None);
        }

        let mut merged_bundle: Vec<Arc<dyn Tool>> = Vec::with_capacity(self.bundle.len() + dynamic_tools.len());
        merged_bundle.extend(self.bundle.iter().cloned());
        merged_bundle.extend(dynamic_tools);

        let projected = crate::tool::project::project_tools(merged_bundle);
        let Some(surface) = projected.code_surface else {
            return Ok(None);
        };
        Ok(Some((projected.code_tools, surface)))
    }
}

/// Extract candidate external MCP server namespace identifiers from `tools.<id>.`
/// (excluding tools/namespaces already present in the frozen Core surface).
fn extract_referenced_external_servers(code: &str, core_surface: &CodeSurface) -> Vec<String> {
    let mut existing_roots: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for key in core_surface.bindings.keys() {
        if let Some(root) = key.split('.').next() {
            existing_roots.insert(root);
        }
    }
    let bytes = code.as_bytes();
    let needle = b"tools.";
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut i = 0;
    while i + needle.len() < bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let prev_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'$' || bytes[i - 1] == b'.');
            if prev_ok {
                let start = i + needle.len();
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-')
                {
                    end += 1;
                }
                if end > start && end < bytes.len() && bytes[end] == b'.' {
                    let candidate = &code[start..end];
                    if !existing_roots.contains(candidate) && seen.insert(candidate.to_string()) {
                        out.push(candidate.to_string());
                    }
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Load enabled external MCP server definitions from disk (`Workspace > Global`),
/// respecting `disabled_plugins` and per-server `enabled` flags.
fn load_live_external_mcp_servers(
    workspace_root: &std::path::Path,
) -> std::collections::HashMap<String, (String, crate::config::schema::McpServerDefinition)> {
    use crate::config::global_db::{default_db_path, global_dir_for};
    use crate::config::layer::{LayerSource, load_layer};

    let mut merged = std::collections::HashMap::new();
    let global_dir = global_dir_for(&default_db_path());
    if global_dir.is_dir() {
        let global = load_layer(&global_dir, LayerSource::Global).config;
        for (id, def) in global.mcp_servers {
            if def.enabled {
                merged.insert(id.clone(), (format!("global:{id}"), def));
            }
        }
    }
    let ws_dir = workspace_root.join(".litecode");
    if ws_dir.is_dir() {
        let ws = load_layer(&ws_dir, LayerSource::Workspace).config;
        for (id, def) in ws.mcp_servers {
            if def.enabled {
                merged.insert(id.clone(), (format!("workspace:{id}"), def));
            } else {
                merged.remove(&id);
            }
        }
    }
    merged
}

impl Tool for CodeTool {
    fn name(&self) -> &str {
        CODE_TOOL_NAME
    }

    fn transport_spec(&self, _ctx: &Context) -> Option<crate::tool::TransportToolSpec> {
        let description = if self.surface.sdk.is_empty() {
            "run_code is unavailable because its code surface failed admission".to_string()
        } else {
            self.surface.sdk.clone()
        };
        Some(crate::tool::TransportToolSpec {
            description,
            input_schema: CodeModeRunner::input_schema(),
        })
    }

    fn code_bindings(&self) -> Option<Arc<[String]>> {
        Some(
            self.surface
                .tools
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .into(),
        )
    }

    fn is_code_transport(&self) -> bool {
        true
    }

    fn execute(
        &self,
        input: Value,
        execution: ToolExecutionContext,
    ) -> Pin<Box<dyn Future<Output = ToolCallResult> + Send + '_>> {
        Box::pin(self.execute_code(input, execution))
    }

    fn timeout(&self) -> Option<Duration> {
        None
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }
}

#[cfg(test)]
mod bridge_tests;
