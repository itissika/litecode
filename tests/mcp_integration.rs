//! Typical MCP host path against `tests/fixtures/mock_mcp_server.py`:
//!
//! Settings start (async hop) →schemas for the LLM list →sync `Tool::call`
//! from a current-thread runtime (the turn) →hub I/O.
//!
//! Direct `McpStdioClient` tests cover the JSON-RPC codec only.

use std::collections::HashMap;
use std::sync::Arc;

use litecode::mcp::{McpClient, McpConnectionPool, McpStdioClient};
use litecode::tool::Tool;
use litecode::tools::mcp_tool::{McpServerConnection, McpTool};
use litecode::types::ToolSignalLevel;

fn mock_command() -> (String, Vec<String>) {
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/mock_mcp_server.py");
    ("python3".to_string(), vec![script.display().to_string()])
}

fn stdio_client() -> McpStdioClient {
    let (cmd, args) = mock_command();
    McpStdioClient::new(&cmd, &args, &HashMap::new(), None).expect("spawn mock mcp server")
}

fn mcp_client() -> McpClient {
    McpClient::Stdio(stdio_client())
}

fn mock_def() -> litecode::config::schema::McpServerDefinition {
    let (command, args) = mock_command();
    litecode::config::schema::McpServerDefinition {
        command,
        args,
        env: HashMap::new(),
        transport: litecode::config::schema::McpTransport::Stdio,
        ..Default::default()
    }
}

/// initialize happens exactly once per connection and flips `needs_initialize`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initialize_is_single_shot_per_connection() {
    let mut client = mcp_client();
    assert!(client.needs_initialize(), "fresh client needs initialize");
    client.initialize().await.expect("initialize succeeds");
    assert!(
        !client.needs_initialize(),
        "needs_initialize must be false after one successful initialize"
    );
    // A second initialize is a no-op guard (client stays initialized).
    client.initialize().await.expect("idempotent initialize");
    assert!(!client.needs_initialize());
}

/// `tools/call` round-trips through the mock server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_tool_round_trips() {
    let mut client = mcp_client();
    client.initialize().await.expect("initialize");
    let out = client
        .call_tool("echo", serde_json::json!({"greeting": "hello"}))
        .await
        .expect("echo call");
    let text = out["content"][0]["text"]
        .as_str()
        .expect("mock echo returns text content");
    assert!(
        text.contains("hello"),
        "echo must reflect arguments, got: {text}"
    );
}

/// Pool reuses the same live client for the same server key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pool_reuses_live_client_for_same_key() {
    let (cmd, args) = mock_command();
    let pool = Arc::new(McpConnectionPool::new());
    let a = pool
        .get_or_create("mock", &cmd, &args, &HashMap::new())
        .await
        .expect("first get");
    let b = pool
        .get_or_create("mock", &cmd, &args, &HashMap::new())
        .await
        .expect("second get");
    assert!(Arc::ptr_eq(&a, &b), "pool must reuse the cached client");
    assert!(
        pool.child_alive("mock").await,
        "cached client must be alive"
    );
}

/// When the server process crashes, the pool drops the dead client and rebuilds
/// a fresh one on the next call (2.10 crash-removal).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pool_rebuilds_after_crash() {
    let (cmd, args) = mock_command();
    let pool = Arc::new(McpConnectionPool::new());
    let client = pool
        .get_or_create("mock", &cmd, &args, &HashMap::new())
        .await
        .expect("initial get");

    pool.kill_child("mock").await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        !pool.child_alive("mock").await,
        "cached client must be detected dead after process kill"
    );

    // Next get_or_create drops the dead entry and returns a fresh live client.
    let rebuilt = pool
        .get_or_create("mock", &cmd, &args, &HashMap::new())
        .await
        .expect("rebuilt get");
    assert!(
        !Arc::ptr_eq(&client, &rebuilt),
        "a dead client must be replaced, not reused"
    );
    assert!(
        pool.child_alive("mock").await,
        "rebuilt client must be alive"
    );
}

/// Catalog enable + agent bind →`build_tool_list` advertises
/// `mcp_<server>_<tool>` and `Tool::call` still uses the raw server name.
#[tokio::test(flavor = "current_thread")]
async fn catalog_and_bind_exposes_echo_and_round_trips() {
    use litecode::config::TurnGuard;
    use litecode::config::resolved::{WorkspaceState, resolve};
    use litecode::config::schema::{
        AgentProfile, AgentToolBinding, GlobalSettings, McpServerDefinition,
    };
    use litecode::engines::WorkspaceEngines;
    use litecode::ide_base::IdeBaseHandle;
    use litecode::optional::EngineManager;
    use litecode::runtime::RuntimeHandle;
    use litecode::session::manager::SessionManager;
    use litecode::tool::registry::build_tool_list;

    let (command, args) = mock_command();
    let mut global = GlobalSettings::default();
    global.mcp_servers.insert(
        "mock".into(),
        McpServerDefinition {
            command,
            args,
            env: HashMap::new(),
            transport: litecode::config::schema::McpTransport::Stdio,
            ..Default::default()
        },
    );
    let mut bindings = HashMap::new();
    bindings.insert(
        "mcp_mock".into(),
        AgentToolBinding {
            enabled: true,
            preset: None,
            allowed_tools: Some(vec!["echo".into()]),
        },
    );
    global.agents.insert(
        "default".into(),
        AgentProfile {
            tools: bindings,
            ..Default::default()
        },
    );

    let ws = tempfile::TempDir::new().expect("ws");
    let resolved = resolve(
        global,
        WorkspaceState::new(ws.path()),
        litecode::provider_catalog::shared_for_db(&ws.path().join("global.db")).expect("catalog"),
    );

    let workspace_engines = WorkspaceEngines::new();
    let ide = IdeBaseHandle::open(ws.path(), Arc::new(workspace_engines.clone())).expect("ide");
    let runtime = RuntimeHandle::new(
        resolved.clone(),
        "default".into(),
        WorkspaceState::new(ws.path()),
        Arc::new(EngineManager::new()),
        Arc::new(workspace_engines),
        ide,
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        ws.path().join("global.db"),
    );

    let permission = litecode::permission::PermissionEngine::resolver(resolved, "default", 0);
    let ctx = litecode::context_pipeline::Context {
        cwd: ws.path().to_path_buf(),
        workspace_paths: litecode::config::WorkspacePaths::for_legacy_root(ws.path()),
        agents_md: None,
        claude_md: None,
    };
    let host = Arc::new(litecode::tools::code::CodeToolHost::new(
        permission,
        ctx,
        "default",
        std::sync::Arc::new(litecode::permission::RecordingPermissionSink::from_reply(
            true, false,
        )),
        ws.path().join(".litecode"),
        None,
    ));

    let tools = build_tool_list(
        &runtime,
        "default",
        0,
        tokio_util::sync::CancellationToken::new(),
        "test-parent-session",
        Arc::new(SessionManager::new_for_test(
            Arc::new(TurnGuard::new()),
            String::new(),
        )),
        Some(host),
    )
    .await
    .expect("build tool list");
    assert_eq!(tools.len(), 1, "code-only mode exposes run_code only");
    assert!(tools[0].is_code_transport());
    let names: Vec<String> = tools[0]
        .code_bindings()
        .expect("run_code bindings")
        .iter()
        .cloned()
        .collect();
    assert!(
        names.contains(&"mock.echo".to_string()),
        "LLM list must use symmetric server namespace, got {names:?}"
    );
    assert!(
        !names.contains(&"echo".to_string()),
        "raw MCP name must not be advertised, got {names:?}"
    );
    assert!(
        !names.contains(&"crash".to_string()) && !names.contains(&"mock.crash".to_string()),
        "MCP allowlist must hide unselected tools, got {names:?}"
    );
    assert!(
        !names.iter().any(|n| n == "mcp_mock"),
        "catalog id must not be advertised as a tool, got {names:?}"
    );

    let result = tools[0]
        .execute(
            serde_json::json!({
                "code": r#"inspect(await tools.mock.echo({ greeting: "from-list" }));"#
            }),
            litecode::tool::trait_::ToolExecutionContext {
                path_mode: litecode::workspace::ToolPathMode::Safe,
                workspace_root: ws.path().to_path_buf(),
                call_id: "call_mcp_code".into(),
                cancel: tokio_util::sync::CancellationToken::new(),
                output_limit: 8000,
                session_id: "test-parent-session".into(),
                session: None,
            },
        )
        .await;
    assert_eq!(
        result.level,
        ToolSignalLevel::Ok,
        "listed MCP tool call failed: {}",
        result.content
    );
    assert!(
        result.content.contains("from-list"),
        "got content={}",
        result.content
    );
}

/// `execute` must return a pending future so a caller timeout can fire while
/// the hub call is still running.
#[tokio::test(flavor = "current_thread")]
async fn execute_stays_pending_while_hang_blocks_on_hub() {
    use std::time::{Duration, Instant};

    let pool = Arc::new(McpConnectionPool::new());
    let def = mock_def();
    pool.start("mock", &def, None).await.expect("start");

    let tool = McpTool::new(
        "mock",
        "hang".into(),
        serde_json::json!({"type": "object", "properties": {}}),
        McpServerConnection {
            tool_name: "hang".into(),
            server_name: "mock".into(),
            def,
            cwd: None,
            pool: Arc::clone(&pool),
        },
    );

    let started = Instant::now();
    let raced = tokio::time::timeout(
        Duration::from_secs(1),
        tool.execute(
            serde_json::json!({}),
            litecode::tool::trait_::ToolExecutionContext {
                path_mode: litecode::workspace::ToolPathMode::Safe,
                workspace_root: std::path::PathBuf::from("."),
                call_id: "call_hang".into(),
                cancel: tokio_util::sync::CancellationToken::new(),
                output_limit: 8000,
                session_id: String::new(),
                session: None,
            },
        ),
    )
    .await;
    let elapsed = started.elapsed();
    pool.stop("mock").await;

    assert!(
        raced.is_err(),
        "execute must stay pending so a caller timeout can fire, got {raced:?} after {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "caller timeout did not fire ahead of the hub timeout: {elapsed:?}"
    );
}


#[tokio::test]
async fn concurrent_coding_policy_pool_keys_never_kill_each_other() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ws = dir.path();
    std::fs::create_dir_all(ws.join(".litecode/plan")).unwrap();

    let all_defs = litecode::mcp::builtin_mcp_server_defs(
        ws,
        &litecode::mcp::BuiltinMcpEndpoints {
            coding_policy: litecode::config::schema::ToolPreset::All,
            plan_mode: false,
            ..Default::default()
        },
    );
    let safe_defs = litecode::mcp::builtin_mcp_server_defs(
        ws,
        &litecode::mcp::BuiltinMcpEndpoints {
            coding_policy: litecode::config::schema::ToolPreset::Safe,
            plan_mode: false,
            ..Default::default()
        },
    );
    let plan_defs = litecode::mcp::builtin_mcp_server_defs(
        ws,
        &litecode::mcp::BuiltinMcpEndpoints {
            coding_policy: litecode::config::schema::ToolPreset::Safe,
            plan_mode: true,
            ..Default::default()
        },
    );

    let (all_key, all_def) = all_defs.get("coding").cloned().expect("coding-mcp binary");
    let (safe_key, safe_def) = safe_defs.get("coding").cloned().expect("coding-mcp binary");
    let (plan_key, plan_def) = plan_defs.get("coding").cloned().expect("coding-mcp binary");
    assert_ne!(all_key, safe_key);
    assert_ne!(all_key, plan_key);
    assert_ne!(safe_key, plan_key);

    let pool = Arc::new(McpConnectionPool::new());
    pool.start(&all_key, &all_def, Some(ws.to_path_buf()))
        .await
        .expect("start all");

    // Spawn a background job on `all`.
    let exec_res = pool
        .call_running_tool_with_meta(
            &all_key,
            "exec",
            serde_json::json!({ "cmd": "sleep 20", "background": true }),
            Some(serde_json::json!({ "session_id": "sess-all" })),
            15,
        )
        .await
        .expect("bg exec on all");
    let job_id = exec_res["structuredContent"]["job_id"]
        .as_str()
        .expect("job_id")
        .to_string();

    // Starting `safe` and `plan` concurrently must NOT kill `all` or its background job.
    pool.start(&safe_key, &safe_def, Some(ws.to_path_buf()))
        .await
        .expect("start safe");
    pool.start(&plan_key, &plan_def, Some(ws.to_path_buf()))
        .await
        .expect("start plan");

    assert!(pool.child_alive(&all_key).await, "all server must stay alive");
    assert!(pool.child_alive(&safe_key).await, "safe server must stay alive");
    assert!(pool.child_alive(&plan_key).await, "plan server must stay alive");

    let snap = litecode::serve::mcp_projection::read_coding_jobs_snapshot(&pool, "sess-all").await;
    assert!(
        snap.jobs.iter().any(|j| j.id == job_id),
        "all background job must survive starting safe/plan: {:?}",
        snap.jobs
    );

    // `plan` rejects writes outside `.litecode/plan`, while `all` allows them.
    let plan_write = pool
        .call_running_tool(
            &plan_key,
            "write",
            serde_json::json!({ "path": "outside.txt", "content": "nope" }),
            15,
        )
        .await
        .expect("plan write call");
    assert_eq!(plan_write["isError"], true);
    assert!(!ws.join("outside.txt").exists());

    let all_write = pool
        .call_running_tool(
            &all_key,
            "write",
            serde_json::json!({ "path": "allowed.txt", "content": "ok" }),
            15,
        )
        .await
        .expect("all write call");
    assert_eq!(all_write["isError"], false);
    assert_eq!(std::fs::read_to_string(ws.join("allowed.txt")).unwrap(), "ok");

    let _ = litecode::serve::mcp_projection::stop_coding_job(&pool, &job_id).await;
    pool.stop_all().await;
}

#[tokio::test]
async fn host_bridge_routes_elicitation_by_session_id_and_projection_pushes_live() {
    use std::time::{Duration, Instant};
    use litecode::mcp::{McpElicitationRequest, McpElicitationResponse, McpHostBridge, McpRoot};
    use litecode::runtime::observer::InternalEvent;
    use litecode::session::{SessionManager, SessionService};

    struct RecordingBridge {
        seen: std::sync::Mutex<Vec<(String, Option<String>)>>,
        ws: std::path::PathBuf,
    }
    impl McpHostBridge for RecordingBridge {
        fn list_roots<'a>(
            &'a self,
            _server_id: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<McpRoot>> + Send + 'a>> {
            let uri = format!("file://{}", self.ws.display());
            Box::pin(async move {
                vec![McpRoot {
                    uri,
                    name: Some("ws".into()),
                }]
            })
        }
        fn handle_elicitation(
            &self,
            req: McpElicitationRequest,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = McpElicitationResponse> + Send + '_>>
        {
            self.seen
                .lock()
                .unwrap()
                .push((req.server_id.clone(), req.session_id.clone()));
            Box::pin(async {
                McpElicitationResponse::accept(serde_json::json!({ "approved": true }))
            })
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let ws = dir.path();
    std::fs::create_dir_all(ws.join(".litecode")).unwrap();
    let sessions = Arc::new(SessionManager::new_for_test(Arc::new(litecode::config::TurnGuard::new()), ws.join(".litecode/sessions.db").display().to_string()));
    let service = Arc::new(SessionService::new(Arc::clone(&sessions)));
    let sid_a = sessions
        .open_session(&ws.display().to_string(), "default", None)
        .await
        .unwrap();
    let sid_b = sessions
        .open_session(&ws.display().to_string(), "default", None)
        .await
        .unwrap();
    let mut rx_a = sessions.subscribe(&sid_a).expect("sub a");
    let mut rx_b = sessions.subscribe(&sid_b).expect("sub b");

    let bridge = Arc::new(RecordingBridge {
        seen: std::sync::Mutex::new(Vec::new()),
        ws: ws.to_path_buf(),
    });
    let pool = Arc::new(McpConnectionPool::new());
    pool.set_host_bridge(Arc::clone(&bridge) as Arc<dyn McpHostBridge>);
    let bridge_task =
        litecode::serve::mcp_projection::spawn_mcp_projection_bridge(Arc::clone(&pool), Arc::clone(&service));

    let defs = litecode::mcp::builtin_mcp_server_defs(ws, &litecode::mcp::BuiltinMcpEndpoints::default());
    let (mind_key, mind_def) = defs.get("mind").cloned().expect("mind-mcp binary");
    pool.start(&mind_key, &mind_def, Some(ws.to_path_buf()))
        .await
        .expect("start mind-mcp");

    for sid in [&sid_a, &sid_b] {
        for kind in ["todo", "plan", "memory"] {
            pool.subscribe_resource(&mind_key, &format!("mind://sessions/{sid}/{kind}"))
                .await
                .expect("subscribe");
        }
    }

    // Trigger elicitation from two sessions concurrently via `plan_create`.
    let (res_a, res_b) = tokio::join!(
        pool.call_running_tool_with_meta(
            &mind_key,
            "plan_create",
            serde_json::json!({ "summary": "plan A" }),
            Some(serde_json::json!({ "session_id": sid_a })),
            15,
        ),
        pool.call_running_tool_with_meta(
            &mind_key,
            "plan_create",
            serde_json::json!({ "summary": "plan B" }),
            Some(serde_json::json!({ "session_id": sid_b })),
            15,
        ),
    );
    let plan_a = res_a.expect("plan A")["structuredContent"]["plan_path"]
        .as_str()
        .expect("plan A path")
        .to_string();
    let plan_b = res_b.expect("plan B")["structuredContent"]["plan_path"]
        .as_str()
        .expect("plan B path")
        .to_string();
    assert_ne!(plan_a, plan_b);

    // HostBridge must have received both exact session_ids.
    let seen = bridge.seen.lock().unwrap().clone();
    assert!(
        seen.iter().any(|(_, s)| s.as_deref() == Some(sid_a.as_str())),
        "bridge must receive sid_a elicitation: {seen:?}"
    );
    assert!(
        seen.iter().any(|(_, s)| s.as_deref() == Some(sid_b.as_str())),
        "bridge must receive sid_b elicitation: {seen:?}"
    );

    // Trigger live todo_write on sid_a and verify projection pushes to sid_a only.
    pool.call_running_tool_with_meta(
        &mind_key,
        "todo_write",
        serde_json::json!({ "todos": [{ "content": "live push check", "status": "in_progress" }] }),
        Some(serde_json::json!({ "session_id": sid_a })),
        15,
    )
    .await
    .expect("todo_write");

    let mut saw_todo_a = false;
    let mut saw_plan_a = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !(saw_todo_a && saw_plan_a) {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(500), rx_a.recv()).await {
            match env.event {
                InternalEvent::TodoProgress { items, .. }
                    if items.iter().any(|t| t.content == "live push check") =>
                {
                    saw_todo_a = true;
                }
                InternalEvent::PlanChanged { active_plan_path }
                    if active_plan_path.as_deref() == Some(plan_a.as_str()) =>
                {
                    saw_plan_a = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_todo_a, "expected live TodoProgress projection on sid_a");
    assert!(saw_plan_a, "expected live PlanChanged projection on sid_a");

    // Verify sid_b received its own PlanChanged and did NOT receive sid_a's todo.
    let mut saw_plan_b = false;
    let deadline_b = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline_b && !saw_plan_b {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(400), rx_b.recv()).await {
            match env.event {
                InternalEvent::PlanChanged { active_plan_path }
                    if active_plan_path.as_deref() == Some(plan_b.as_str()) =>
                {
                    saw_plan_b = true;
                }
                InternalEvent::TodoProgress { items, .. } => {
                    assert!(
                        !items.iter().any(|t| t.content == "live push check"),
                        "sid_a todo must not leak to sid_b"
                    );
                }
                _ => {}
            }
        }
    }
    assert!(saw_plan_b, "expected live PlanChanged projection on sid_b");

    // Verify hydrate helper reads live mind snapshot cleanly.
    let snap_a = litecode::serve::mcp_projection::read_mind_session_snapshot(&pool, &sid_a).await;
    assert_eq!(snap_a.active_plan_path.as_deref(), Some(plan_a.as_str()));
    assert!(snap_a.todos.iter().any(|t| t.content == "live push check"));

    bridge_task.abort();
    pool.stop_all().await;
}
