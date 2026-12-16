use std::path::PathBuf;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use litecode_tools::config::{CliOverrides, SandboxMode};
use litecode_tools::mcp::server::{McpServer, ServerConfig, ServerMode};

async fn rpc_exchange(
    mode: ServerMode,
    workspace: PathBuf,
    overrides: CliOverrides,
    requests: Vec<Value>,
) -> Vec<Value> {
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_io);
    let (cli_r, mut cli_w) = tokio::io::split(client_io);

    let server = McpServer::new(ServerConfig {
        workspace_root: workspace,
        workspace_explicit: true,
        mode,
        overrides,
        spill_dir: None,
    });
    let srv_handle = tokio::spawn(async move {
        let _ = server.serve(BufReader::new(srv_r), srv_w).await;
    });

    let mut out = Vec::new();
    let mut reader = BufReader::new(cli_r);
    for req in requests {
        let mut line = serde_json::to_string(&req).unwrap();
        line.push('\n');
        cli_w.write_all(line.as_bytes()).await.unwrap();
        cli_w.flush().await.unwrap();
        if req.get("id").is_some() {
            let mut resp_line = String::new();
            reader.read_line(&mut resp_line).await.unwrap();
            let v: Value = serde_json::from_str(resp_line.trim()).unwrap();
            out.push(v);
        }
    }
    let _ = cli_w.shutdown().await;
    drop(cli_w);
    drop(reader);
    let _ = srv_handle.await;
    out
}

#[tokio::test]
async fn run_code_mode_exposes_only_run_code_and_executes_flat_tools() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("hello.txt"), "alpha\nbeta\ngamma\n").unwrap();

    let responses = rpc_exchange(
        ServerMode::RunCode,
        dir.path().to_path_buf(),
        CliOverrides {
            disable_lsp: true,
            disable_code_search: true,
            ..Default::default()
        },
        vec![
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1.0" } }
            }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "run_code",
                    "arguments": {
                        "code": "const r = await tools.read({ path: 'hello.txt' }); inspect(r.lines.map(l => l.text).join(','));"
                    }
                }
            }),
        ],
    )
    .await;

    let tools = responses[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "run_code");
    let desc = tools[0]["description"].as_str().unwrap();
    assert!(desc.contains("read(args:"), "SDK must expose flat tools.read");
    assert!(!desc.contains("code_search("), "disabled code_search must be omitted");

    let call_res = &responses[2]["result"];
    assert_eq!(call_res["isError"], false);
    let text = call_res["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("alpha,beta,gamma"), "got: {text}");
}

#[tokio::test]
async fn direct_mode_enforces_workspace_sandbox_and_hides_code_search_without_model() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("secret.txt");
    std::fs::write(&outside_file, "secret").unwrap();

    // Point model_dir to an empty dir via workspace tools.json so model is strictly absent.
    std::fs::create_dir_all(dir.path().join(".litecode")).unwrap();
    let empty_model = dir.path().join("no_model");
    std::fs::create_dir_all(&empty_model).unwrap();
    std::fs::write(
        dir.path().join(".litecode").join("tools.json"),
        json!({
            "retrieval": { "enabled": true, "model_dir": empty_model.display().to_string() },
            "lsp": { "enabled": false }
        })
        .to_string(),
    )
    .unwrap();

    let responses = rpc_exchange(
        ServerMode::Direct,
        dir.path().to_path_buf(),
        CliOverrides {
            sandbox: Some(SandboxMode::Workspace),
            ..Default::default()
        },
        vec![
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "read",
                    "arguments": { "path": outside_file.display().to_string() }
                }
            }),
        ],
    )
    .await;

    let tools = responses[0]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"read"));
    assert!(names.contains(&"knowledge_list"));
    assert!(
        !names.contains(&"code_search"),
        "code_search must be stripped when model is absent"
    );

    assert_eq!(responses[1]["result"]["isError"], true);
    let err = responses[1]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(err.contains("sandbox"), "expected sandbox error, got: {err}");
}

#[tokio::test]
async fn two_mcp_frontends_share_single_engine_daemon_pid() {
    use tokio::process::Command;

    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let disc_dir = tempfile::tempdir().unwrap();
    let disc_path = disc_dir.path().join("tools-engine.json");
    let bin = env!("CARGO_BIN_EXE_litecode-tools");

    async fn read_daemon_pid(
        bin: &str,
        workspace: &std::path::Path,
        disc_path: &std::path::Path,
    ) -> (u64, tokio::process::Child, tokio::process::ChildStdin) {
        let mut child = Command::new(bin)
            .args(["--mode", "direct", "--workspace"])
            .arg(workspace)
            .env("LITECODE_TOOLS_ENGINE_DISCOVERY", disc_path)
            .env("LITECODE_ENGINE_IDLE_SECS", "2")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn litecode-tools");

        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);

        for req in [
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1.0" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "resources/read",
                "params": { "uri": "tools://engine/status" }
            }),
        ] {
            let mut line = serde_json::to_string(&req).unwrap();
            line.push('\n');
            stdin.write_all(line.as_bytes()).await.unwrap();
            stdin.flush().await.unwrap();
            let mut resp = String::new();
            reader.read_line(&mut resp).await.unwrap();
            if req["id"] == 2 {
                let v: Value = serde_json::from_str(resp.trim()).unwrap();
                let text = v["result"]["contents"][0]["text"].as_str().unwrap();
                let status: Value = serde_json::from_str(text).unwrap();
                let pid = status["daemon_pid"]
                    .as_u64()
                    .unwrap_or_else(|| panic!("expected daemon_pid in {status}"));
                return (pid, child, stdin);
            }
        }
        unreachable!()
    }

    let (pid_a, mut child_a, stdin_a) = read_daemon_pid(bin, dir_a.path(), &disc_path).await;
    let (pid_b, mut child_b, stdin_b) = read_daemon_pid(bin, dir_b.path(), &disc_path).await;
    assert_eq!(
        pid_a, pid_b,
        "two independent MCP frontends must share one singleton engine-daemon PID"
    );

    drop(stdin_a);
    drop(stdin_b);
    let _ = child_a.wait().await;
    let _ = child_b.wait().await;
}

async fn run_session_with_explicit(
    workspace: PathBuf,
    workspace_explicit: bool,
    mode: ServerMode,
    overrides: CliOverrides,
    requests: Vec<Value>,
) -> Vec<Value> {
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_io);
    let (cli_r, mut cli_w) = tokio::io::split(client_io);

    let server = McpServer::new(ServerConfig {
        workspace_root: workspace,
        workspace_explicit,
        mode,
        overrides,
        spill_dir: None,
    });
    let srv_handle = tokio::spawn(async move {
        let _ = server.serve(BufReader::new(srv_r), srv_w).await;
    });

    let mut out = Vec::new();
    let mut reader = BufReader::new(cli_r);
    for req in requests {
        let mut line = serde_json::to_string(&req).unwrap();
        line.push('\n');
        cli_w.write_all(line.as_bytes()).await.unwrap();
        cli_w.flush().await.unwrap();
        if req.get("id").is_some() {
            let mut resp_line = String::new();
            reader.read_line(&mut resp_line).await.unwrap();
            let v: Value = serde_json::from_str(resp_line.trim()).unwrap();
            out.push(v);
        }
    }
    let _ = cli_w.shutdown().await;
    drop(cli_w);
    drop(reader);
    let _ = srv_handle.await;
    out
}

#[tokio::test]
async fn set_workspace_exposed_only_when_unbound_and_switches_in_run_code() {
    let initial_dir = tempfile::tempdir().unwrap();
    let target_dir = tempfile::tempdir().unwrap();
    std::fs::write(target_dir.path().join("marker.txt"), "activated-ok\n").unwrap();

    // Explicit workspace: set_workspace must NOT appear in SDK.
    let explicit_res = run_session_with_explicit(
        initial_dir.path().to_path_buf(),
        true,
        ServerMode::RunCode,
        CliOverrides {
            sandbox: Some(SandboxMode::Workspace),
            disable_code_search: true,
            ..Default::default()
        },
        vec![
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1.0" } }
            }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
        ],
    )
    .await;
    let explicit_desc = explicit_res[1]["result"]["tools"][0]["description"]
        .as_str()
        .unwrap();
    assert!(!explicit_desc.contains("set_workspace("));
    assert!(
        explicit_desc.contains("type "),
        "shared types should be hoisted in slimmed TS SDK"
    );
    assert!(
        explicit_desc.len() < 13_500,
        "slimmed TS SDK should be compact, got {} bytes",
        explicit_desc.len()
    );

    // Unbound workspace with no roots: set_workspace appears and works inside run_code.
    let target_str = target_dir.path().to_string_lossy().replace('\\', "/");
    let unbound_res = run_session_with_explicit(
        initial_dir.path().to_path_buf(),
        false,
        ServerMode::RunCode,
        CliOverrides {
            sandbox: Some(SandboxMode::Workspace),
            disable_code_search: true,
            ..Default::default()
        },
        vec![
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1.0" } }
            }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "run_code",
                    "arguments": {
                        "code": format!(
                            "await tools.set_workspace({{ path: {target_str:?} }}); const r = await tools.read({{ path: 'marker.txt' }}); inspect(r.lines[0].text);"
                        )
                    }
                }
            }),
        ],
    )
    .await;
    let unbound_desc = unbound_res[1]["result"]["tools"][0]["description"]
        .as_str()
        .unwrap();
    assert!(unbound_desc.contains("set_workspace("));
    let call_text = unbound_res[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        call_text.contains("activated-ok"),
        "expected activated-ok, got: {call_text}"
    );
}

#[tokio::test]
async fn max_output_bytes_caps_run_code_response() {
    let dir = tempfile::tempdir().unwrap();
    let res = run_session_with_explicit(
        dir.path().to_path_buf(),
        true,
        ServerMode::RunCode,
        CliOverrides {
            disable_code_search: true,
            max_output_bytes: Some(2048),
            ..Default::default()
        },
        vec![
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1.0" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "run_code",
                    "arguments": {
                        "code": "for (let i = 0; i < 200; i++) inspect('line-' + i + '-' + 'x'.repeat(60));"
                    }
                }
            }),
        ],
    )
    .await;
    let text = res[1]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.len() <= 2048,
        "output exceeded max_output_bytes=2048: {} bytes",
        text.len()
    );
}

#[tokio::test]
async fn readonly_soft_failures_stat_excludes_and_knowledge_audit_never_abort_batch() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".litecode")).unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::create_dir_all(dir.path().join("dev/huge")).unwrap();
    std::fs::create_dir_all(dir.path().join("knowledge")).unwrap();
    std::fs::write(
        dir.path().join(".litecode/excludes.json"),
        r#"{"search_exclude": ["dev"]}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/demo.rs"),
        "pub fn active_fn() {}\n// FIND_ME\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("dev/huge/noise.rs"),
        "// FIND_ME should be pruned by search_exclude\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("knowledge/sample.md"),
        "```node\nnode : sample\nstatus : enabled\nsummary : sample\n```\nSee [OldSym](src/demo.rs#active_fn).\n",
    )
    .unwrap();

    let code = r#"
const [rMiss, rDir, rOk, gMiss, glMiss, glExact, gSearch, gFiles, st, kRefMiss, kAll, kSingle, kMiss] = await Promise.all([
  tools.read({ path: "no_such_file.rs" }),
  tools.read({ path: "src" }),
  tools.read({ path: "src/demo.rs", start_line: 1, limit: 5 }),
  tools.grep({ pattern: "FIND_ME", path: "no_such_dir" }),
  tools.glob({ pattern: "**/*.rs", path: "no_such_dir" }),
  tools.glob({ pattern: "src/demo.rs", no_ignore: true }),
  tools.grep({ pattern: "FIND_ME" }),
  tools.grep({ pattern: "FIND_ME", output_mode: "files" }),
  tools.stat({ paths: ["src/demo.rs", "src", "no_such_file.rs", "../escape.rs"] }),
  tools.knowledge_refs({ key: "nonexistent-node" }),
  tools.knowledge_check({}),
  tools.knowledge_check({ path: "sample" }),
  tools.knowledge_check({ path: "missing-key" }),
]);
inspect({
  rMiss: { kind: rMiss.kind, reason: rMiss.reason },
  rDir: { kind: rDir.kind, reason: rDir.reason },
  rStart: rOk.start_line,
  gMissLen: gMiss.hits.length,
  glMissLen: glMiss.paths.length,
  glExact: glExact.paths,
  gSearchPaths: gSearch.hits.map(h => h.path),
  gHasMore: gSearch.has_more,
  gFiles: gFiles.files,
  statKinds: st.entries.map(e => [e.path, e.exists, e.kind]),
  statMtimeZ: typeof st.entries[0].mtime === "string" && st.entries[0].mtime.endsWith("Z"),
  kRefFound: [kRefMiss.found, kRefMiss.reason],
  kAllCodes: kAll.issues.map(i => i.code).sort(),
  kSingleCodes: kSingle.issues.map(i => i.code).sort(),
  kMissChecked: kMiss.checked,
});
"#;

    let res = run_session_with_explicit(
        dir.path().to_path_buf(),
        true,
        ServerMode::RunCode,
        CliOverrides {
            sandbox: Some(SandboxMode::Workspace),
            disable_code_search: true,
            ..Default::default()
        },
        vec![
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1.0" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "run_code",
                    "arguments": { "code": code }
                }
            }),
        ],
    )
    .await;

    assert!(
        res[1]["result"]["isError"] != Value::Bool(true),
        "batch must not fail: {}",
        res[1]
    );
    let text = res[1]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("\"kind\":\"unavailable\""), "{text}");
    assert!(text.contains("\"reason\":\"not_found\""), "{text}");
    assert!(text.contains("\"reason\":\"is_directory\""), "{text}");
    assert!(text.contains("\"rStart\":1"), "{text}");
    assert!(text.contains("\"gMissLen\":0"), "{text}");
    assert!(text.contains("\"glMissLen\":0"), "{text}");
    assert!(text.contains("path does not exist"), "{text}");
    assert!(text.contains("\"gHasMore\":false"), "{text}");
    assert!(text.contains("src/demo.rs,1"), "{text}");
    assert!(text.contains("\"statMtimeZ\":true"), "{text}");
    assert!(text.contains("src/demo.rs"), "{text}");
    assert!(!text.contains("dev/huge/noise.rs"), "search_exclude failed: {text}");
    assert!(text.contains("outside_sandbox"), "{text}");
    assert!(text.contains("label_symbol_mismatch"), "{text}");
    assert!(text.contains("orphan_node"), "{text}");
    assert!(text.contains("\"kSingleCodes\":[\"label_symbol_mismatch\"]"), "{text}");
    assert!(text.contains("\"kMissChecked\":0"), "{text}");
}
