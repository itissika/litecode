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
        }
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

        let runner = CodeModeRunner::new(Arc::clone(&self.surface))
            .with_run_timeout_ms(self.run_timeout_ms)
            .with_wall_timeout_ms(self.wall_timeout_ms)
            .with_spill_workspace(Some(execution.workspace_root.clone()));

        let kernel_host: Arc<dyn CodeHost> = Arc::new(KernelCodeHost {
            bundle: Arc::clone(&self.bundle),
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
