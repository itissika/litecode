//! Bridge-level probes: the production `run_code` path with a real schema-driven `CodeSurface`.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::config::resolved::{WorkspaceState, resolve_without_catalog};
use crate::config::schema::GlobalSettings;
use crate::context_pipeline::Context;
use crate::permission::{PermissionEngine, deny_permission_sink};
use crate::tool::trait_::ToolExecutionContext;
use crate::tool::write_lock::WorkspaceWriteLock;
use crate::tool::{DynamicCodeSpec, Tool};
use crate::tools::code::{CodeTool, CodeToolHost};
use crate::types::{ToolCallResult, ToolErrorKind};

fn allow_engine(root: &Path) -> PermissionEngine {
    let resolved = resolve_without_catalog(GlobalSettings::default(), WorkspaceState::new(root));
    PermissionEngine::resolver(resolved, "default", 0)
}

fn context(root: &Path) -> Context {
    Context {
        cwd: root.to_path_buf(),
        workspace_paths: crate::config::WorkspacePaths::for_legacy_root(root),
        agents_md: None,
        claude_md: None,
    }
}

fn execution(root: &Path) -> ToolExecutionContext {
    ToolExecutionContext {
        path_mode: crate::workspace::ToolPathMode::All,
        workspace_root: root.to_path_buf(),
        call_id: "probe-run".into(),
        cancel: CancellationToken::new(),
        output_limit: usize::MAX,
        session_id: "probe-session".into(),
        session: None,
    }
}

async fn run_program(root: &Path, bundle: Vec<Arc<dyn Tool>>, code: &str) -> ToolCallResult {
    let host = Arc::new(CodeToolHost::new(
        allow_engine(root),
        context(root),
        "default",
        deny_permission_sink(),
        root.join(".litecode"),
        Arc::new(WorkspaceWriteLock::new()),
        None,
    ));
    let tool = CodeTool::new(bundle, host);
    tool.execute(json!({ "code": code }), execution(root)).await
}

struct MockDynamicTool {
    name: &'static str,
    description: &'static str,
    input_schema: Value,
    runs: Arc<AtomicUsize>,
    handler: Arc<dyn Fn(Value) -> ToolCallResult + Send + Sync>,
}

impl MockDynamicTool {
    fn new(
        name: &'static str,
        input_schema: Value,
        handler: impl Fn(Value) -> ToolCallResult + Send + Sync + 'static,
    ) -> (Arc<Self>, Arc<AtomicUsize>) {
        let runs = Arc::new(AtomicUsize::new(0));
        let tool = Arc::new(Self {
            name,
            description: "mock mcp tool",
            input_schema,
            runs: Arc::clone(&runs),
            handler: Arc::new(handler),
        });
        (tool, runs)
    }
}

impl Tool for MockDynamicTool {
    fn name(&self) -> &str {
        self.name
    }

    fn dynamic_code_spec(&self) -> Option<DynamicCodeSpec> {
        Some(DynamicCodeSpec {
            description: self.description.to_string(),
            input_schema: self.input_schema.clone(),
            output_schema: None,
        })
    }

    fn execute(
        &self,
        input: Value,
        _execution: ToolExecutionContext,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolCallResult> + Send + '_>> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let result = (self.handler)(input);
        Box::pin(async move { result })
    }
}

fn mock_coding_read() -> (Arc<MockDynamicTool>, Arc<AtomicUsize>) {
    MockDynamicTool::new(
        "coding.read",
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "start_line": { "type": "integer" },
                "limit": { "type": "integer" }
            },
            "required": ["path"],
            "additionalProperties": false
        }),
        |input| {
            let path = input["path"].as_str().unwrap_or("");
            ToolCallResult::ok("ok").with_data(json!({
                "path": path,
                "start_line": 1,
                "lines": [{ "line": 1, "text": "hello" }],
                "total_lines": 1,
                "has_more": false
            }))
        },
    )
}

#[test]
fn run_code_schema_has_no_timeout_knob() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (read_tool, _) = mock_coding_read();
    let host = Arc::new(CodeToolHost::new(
        allow_engine(root),
        context(root),
        "default",
        deny_permission_sink(),
        root.join(".litecode"),
        Arc::new(WorkspaceWriteLock::new()),
        None,
    ));
    let tool = CodeTool::new(vec![read_tool], host);
    let spec = tool.transport_spec(&context(root)).expect("run_code spec");
    let properties = spec.input_schema["properties"]
        .as_object()
        .expect("properties");
    assert_eq!(
        properties.keys().map(String::as_str).collect::<Vec<_>>(),
        ["code"]
    );
    assert_eq!(spec.input_schema["required"], json!(["code"]));
    assert_eq!(spec.input_schema["additionalProperties"], json!(false));
    assert!(!spec.input_schema.to_string().contains("timeout"));
}

#[tokio::test]
async fn dotted_mcp_namespace_dispatches_and_returns_structured_data() {
    let dir = tempfile::tempdir().unwrap();
    let (read_tool, runs) = mock_coding_read();
    let result = run_program(
        dir.path(),
        vec![read_tool],
        r#"
        const out = await tools.coding.read({ path: "a.txt" });
        inspect({ path: out.path, line: out.lines[0].text });
        "#,
    )
    .await;
    assert!(result.error.is_none(), "{}", result.content);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert!(result.content.contains("a.txt"), "{}", result.content);
    assert!(result.content.contains("hello"), "{}", result.content);
}

#[tokio::test]
async fn unknown_argument_rejected_before_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let (read_tool, runs) = mock_coding_read();
    let result = run_program(
        dir.path(),
        vec![read_tool],
        r#"await tools.coding.read({ path: "a.txt", extra: 42 });"#,
    )
    .await;
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    assert!(result.content.contains("invalid_args"), "{}", result.content);
    assert!(result.content.contains("extra"), "{}", result.content);
}

#[tokio::test]
async fn tool_errors_throw_structured_error_in_js() {
    let dir = tempfile::tempdir().unwrap();
    let (failing, runs) = MockDynamicTool::new(
        "coding.write",
        json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"],
            "additionalProperties": false
        }),
        |_| ToolCallResult::error_with_kind(ToolErrorKind::NotFound, "missing parent dir", false),
    );
    let result = run_program(
        dir.path(),
        vec![failing],
        r#"
        try {
            await tools.coding.write({ path: "nope/a.txt" });
        } catch (err) {
            inspect({ code: err.code, message: err.message });
        }
        "#,
    )
    .await;
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert!(result.error.is_none(), "{}", result.content);
    assert!(result.content.contains("missing parent dir"), "{}", result.content);
}

#[tokio::test]
async fn generic_shape_reminders_surface_diagnostics_and_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let (edit_tool, _) = MockDynamicTool::new(
        "coding.apply_edits",
        json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"],
            "additionalProperties": false
        }),
        |_| {
            ToolCallResult::ok("ok").with_data(json!({
                "path": "src/main.rs",
                "diagnostics": [
                    { "severity": "error", "line": 12, "message": "mismatched types" }
                ],
                "truncated": true
            }))
        },
    );
    let result = run_program(
        dir.path(),
        vec![edit_tool],
        r#"
        const r = await tools.coding.apply_edits({ path: "src/main.rs" });
        inspect(r.path);
        "#,
    )
    .await;
    assert!(result.error.is_none(), "{}", result.content);
    assert!(
        result.content.contains("mismatched types") || result.content.contains("diagnostics"),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn multiple_mcp_servers_share_symmetric_tools_namespace() {
    let dir = tempfile::tempdir().unwrap();
    let (coding_read, r1) = mock_coding_read();
    let (mind_mem, r2) = MockDynamicTool::new(
        "mind.memory_list",
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        |_| ToolCallResult::ok("ok").with_data(json!({ "items": ["fact-1"] })),
    );
    let (third_party, r3) = MockDynamicTool::new(
        "github.list_issues",
        json!({
            "type": "object",
            "properties": { "repo": { "type": "string" } },
            "required": ["repo"],
            "additionalProperties": false
        }),
        |input| ToolCallResult::ok("ok").with_data(json!({ "repo": input["repo"], "count": 3 })),
    );
    let result = run_program(
        dir.path(),
        vec![coding_read, mind_mem, third_party],
        r#"
        const [a, b, c] = await Promise.all([
            tools.coding.read({ path: "x.rs" }),
            tools.mind.memory_list({}),
            tools.github.list_issues({ repo: "litecode" }),
        ]);
        inspect({ a: a.path, b: b.items[0], c: c.count });
        "#,
    )
    .await;
    assert!(result.error.is_none(), "{}", result.content);
    assert_eq!(r1.load(Ordering::SeqCst), 1);
    assert_eq!(r2.load(Ordering::SeqCst), 1);
    assert_eq!(r3.load(Ordering::SeqCst), 1);
    assert!(result.content.contains("fact-1"), "{}", result.content);
    assert!(result.content.contains("3"), "{}", result.content);
}
