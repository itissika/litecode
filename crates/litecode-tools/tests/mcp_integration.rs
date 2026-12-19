use std::path::PathBuf;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use litecode_tools::config::{CliOverrides, SandboxMode};
use litecode_tools::mcp::server::{McpServer, ServerConfig, ServerMode, WorkspacePolicy};

async fn rpc_exchange(
    mode: ServerMode,
    workspace: PathBuf,
    overrides: CliOverrides,
    requests: Vec<Value>,
) -> Vec<Value> {
    run_session_with_policy(WorkspacePolicy::Pinned(workspace), mode, overrides, requests).await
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
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "write",
                    "arguments": { "path": outside_file.display().to_string(), "content": "nope" }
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

    // Read-only tool enforces sandbox via soft unavailable payload (never leaks content).
    assert_eq!(responses[1]["result"]["isError"], false);
    assert_eq!(responses[1]["result"]["structuredContent"]["kind"], "unavailable");
    assert_eq!(responses[1]["result"]["structuredContent"]["reason"], "outside_sandbox");
    let read_notice = responses[1]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(read_notice.contains("sandbox"), "expected sandbox notice, got: {read_notice}");
    assert!(!read_notice.contains("top-secret"), "sandbox must not leak content: {read_notice}");

    // Write tool keeps hard isError=true on sandbox violation.
    assert_eq!(responses[2]["result"]["isError"], true);
    let write_err = responses[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(write_err.contains("sandbox"), "expected sandbox error, got: {write_err}");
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

async fn run_session_with_policy(
    workspace: WorkspacePolicy,
    mode: ServerMode,
    overrides: CliOverrides,
    requests: Vec<Value>,
) -> Vec<Value> {
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_io);
    let (cli_r, mut cli_w) = tokio::io::split(client_io);

    let server = McpServer::new(ServerConfig {
        workspace,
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
async fn pinned_mode_omits_workspace_param_and_rejects_escape() {
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    std::fs::write(ws_a.path().join("a.txt"), "from-a\n").unwrap();
    std::fs::write(ws_b.path().join("b.txt"), "from-b\n").unwrap();

    let ws_a_str = ws_a.path().to_string_lossy().replace('\\', "/");
    let ws_b_str = ws_b.path().to_string_lossy().replace('\\', "/");

    let res = run_session_with_policy(
        WorkspacePolicy::Pinned(ws_a.path().to_path_buf()),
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
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": { "roots": { "listChanged": true } },
                    "clientInfo": { "name": "test", "version": "1.0" }
                }
            }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized", "params": {} }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "run_code",
                    "arguments": {
                        "workspace": ws_b_str,
                        "code": "inspect(await tools.read({ path: 'b.txt' }));"
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "run_code",
                    "arguments": {
                        "workspace": ws_a_str,
                        "code": "const r = await tools.read({ path: 'a.txt' }); inspect(r.lines[0].text);"
                    }
                }
            }),
        ],
    )
    .await;

    let tool = &res[1]["result"]["tools"][0];
    let desc = tool["description"].as_str().unwrap();
    assert!(!desc.contains("set_workspace("));
    assert!(
        desc.contains("type "),
        "shared types should be hoisted in slimmed TS SDK"
    );
    assert!(
        desc.len() < 13_500,
        "slimmed TS SDK should be compact, got {} bytes",
        desc.len()
    );
    assert!(
        tool["inputSchema"]["properties"].get("workspace").is_none(),
        "pinned mode must omit workspace from run_code inputSchema"
    );

    assert_eq!(res[2]["result"]["isError"], json!(true));
    let escape_msg = res[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        escape_msg.contains("pinned"),
        "expected pinned rejection, got: {escape_msg}"
    );

    assert_eq!(res[3]["result"]["isError"], json!(false));
    let ok_msg = res[3]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(ok_msg.contains("from-a"), "expected from-a, got: {ok_msg}");
}

#[tokio::test]
async fn dynamic_mode_requires_workspace_and_isolates_concurrent_calls() {
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    std::fs::write(ws_a.path().join("marker.txt"), "from-ws-a\n").unwrap();
    std::fs::write(ws_b.path().join("marker.txt"), "from-ws-b\n").unwrap();

    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_io);
    let (cli_r, mut cli_w) = tokio::io::split(client_io);

    let server = McpServer::new(ServerConfig {
        workspace: WorkspacePolicy::Dynamic,
        mode: ServerMode::RunCode,
        overrides: CliOverrides {
            disable_lsp: true,
            disable_code_search: true,
            ..Default::default()
        },
        spill_dir: None,
    });
    let srv_handle = tokio::spawn(async move {
        let _ = server.serve(BufReader::new(srv_r), srv_w).await;
    });

    let mut reader = BufReader::new(cli_r);
    async fn send(w: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>, msg: Value) {
        let mut line = serde_json::to_string(&msg).unwrap();
        line.push('\n');
        w.write_all(line.as_bytes()).await.unwrap();
        w.flush().await.unwrap();
    }
    async fn recv(r: &mut BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>) -> Value {
        let mut line = String::new();
        r.read_line(&mut line).await.unwrap();
        serde_json::from_str::<Value>(line.trim()).unwrap()
    }

    send(
        &mut cli_w,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1.0" } }
        }),
    )
    .await;
    let _ = recv(&mut reader).await;

    send(
        &mut cli_w,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    )
    .await;
    let list_resp = recv(&mut reader).await;
    let tool = &list_resp["result"]["tools"][0];
    assert!(!tool["description"].as_str().unwrap().contains("set_workspace("));
    assert!(tool["inputSchema"]["properties"].get("workspace").is_some());
    let reqs = tool["inputSchema"]["required"].as_array().unwrap();
    assert!(reqs.iter().any(|v| v == "workspace"));

    // Omitting workspace must error cleanly instead of probing cwd.
    send(
        &mut cli_w,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "run_code",
                "arguments": { "code": "inspect(await tools.stat({ paths: ['marker.txt'] }));" }
            }
        }),
    )
    .await;
    let missing_ws = recv(&mut reader).await;
    assert_eq!(missing_ws["result"]["isError"], json!(true));
    assert!(
        missing_ws["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("workspace")
    );

    // Fire two concurrent run_code calls targeting different workspaces before reading either response.
    let ws_a_str = ws_a.path().to_string_lossy().replace('\\', "/");
    let ws_b_str = ws_b.path().to_string_lossy().replace('\\', "/");
    send(
        &mut cli_w,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "run_code",
                "arguments": {
                    "workspace": ws_a_str,
                    "code": "await tools.wait({ timeout_ms: 40 }); const r = await tools.read({ path: 'marker.txt' }); inspect(r.lines[0].text);"
                }
            }
        }),
    )
    .await;
    send(
        &mut cli_w,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "run_code",
                "arguments": {
                    "workspace": ws_b_str,
                    "code": "const r = await tools.read({ path: 'marker.txt' }); inspect(r.lines[0].text);"
                }
            }
        }),
    )
    .await;

    let mut by_id = std::collections::HashMap::new();
    for _ in 0..2 {
        let resp = recv(&mut reader).await;
        by_id.insert(resp["id"].as_i64().unwrap(), resp);
    }
    assert!(
        by_id[&4]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("from-ws-a")
    );
    assert!(
        by_id[&5]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("from-ws-b")
    );

    let _ = cli_w.shutdown().await;
    drop(cli_w);
    drop(reader);
    let _ = srv_handle.await;
}

#[tokio::test]
async fn dynamic_mode_with_legacy_roots_defaults_and_confines_sandbox() {
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    let sub_a = ws_a.path().join("sub");
    std::fs::create_dir_all(&sub_a).unwrap();
    std::fs::write(ws_a.path().join("root.txt"), "root-a\n").unwrap();
    std::fs::write(sub_a.join("child.txt"), "child-a\n").unwrap();
    std::fs::write(ws_b.path().join("other.txt"), "other-b\n").unwrap();

    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_io);
    let (cli_r, mut cli_w) = tokio::io::split(client_io);

    let server = McpServer::new(ServerConfig {
        workspace: WorkspacePolicy::Dynamic,
        mode: ServerMode::RunCode,
        overrides: CliOverrides {
            sandbox: Some(SandboxMode::Workspace),
            disable_lsp: true,
            disable_code_search: true,
            ..Default::default()
        },
        spill_dir: None,
    });
    let srv_handle = tokio::spawn(async move {
        let _ = server.serve(BufReader::new(srv_r), srv_w).await;
    });

    let mut reader = BufReader::new(cli_r);
    let ws_a_uri = url::Url::from_directory_path(ws_a.path()).unwrap().to_string();

    for msg in [
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": { "roots": { "listChanged": true } },
                "clientInfo": { "name": "roots-client", "version": "1.0" }
            }
        }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized", "params": {} }),
    ] {
        let mut line = serde_json::to_string(&msg).unwrap();
        line.push('\n');
        cli_w.write_all(line.as_bytes()).await.unwrap();
    }
    cli_w.flush().await.unwrap();

    // Read initialize result + server-initiated roots/list request.
    let mut got_init = false;
    let mut answered_roots = false;
    while !(got_init && answered_roots) {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let msg: Value = serde_json::from_str(line.trim()).unwrap();
        if msg.get("id") == Some(&json!(1)) {
            got_init = true;
        } else if msg.get("method").and_then(Value::as_str) == Some("roots/list") {
            let reply = json!({
                "jsonrpc": "2.0",
                "id": msg["id"],
                "result": { "roots": [{ "uri": ws_a_uri, "name": "ws_a" }] }
            });
            let mut out = serde_json::to_string(&reply).unwrap();
            out.push('\n');
            cli_w.write_all(out.as_bytes()).await.unwrap();
            cli_w.flush().await.unwrap();
            answered_roots = true;
        }
    }

    let sub_a_str = sub_a.to_string_lossy().replace('\\', "/");
    let ws_b_str = ws_b.path().to_string_lossy().replace('\\', "/");
    for req in [
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "run_code",
                "arguments": { "code": "const r = await tools.read({ path: 'root.txt' }); inspect(r.lines[0].text);" }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "run_code",
                "arguments": {
                    "workspace": sub_a_str,
                    "code": "const r = await tools.read({ path: 'child.txt' }); inspect(r.lines[0].text);"
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "run_code",
                "arguments": {
                    "workspace": ws_b_str,
                    "code": "inspect(await tools.read({ path: 'other.txt' }));"
                }
            }
        }),
    ] {
        let mut line = serde_json::to_string(&req).unwrap();
        line.push('\n');
        cli_w.write_all(line.as_bytes()).await.unwrap();
        cli_w.flush().await.unwrap();
        let mut resp_line = String::new();
        reader.read_line(&mut resp_line).await.unwrap();
        let resp: Value = serde_json::from_str(resp_line.trim()).unwrap();
        match resp["id"].as_i64().unwrap() {
            2 => {
                let tool = &resp["result"]["tools"][0];
                assert!(tool["inputSchema"]["properties"].get("workspace").is_some());
                let reqs = tool["inputSchema"]["required"].as_array().unwrap();
                assert!(!reqs.iter().any(|v| v == "workspace"));
            }
            3 => {
                assert_eq!(resp["result"]["isError"], json!(false));
                assert!(resp["result"]["content"][0]["text"].as_str().unwrap().contains("root-a"));
            }
            4 => {
                assert_eq!(resp["result"]["isError"], json!(false));
                assert!(resp["result"]["content"][0]["text"].as_str().unwrap().contains("child-a"));
            }
            5 => {
                assert_eq!(resp["result"]["isError"], json!(true));
                assert!(
                    resp["result"]["content"][0]["text"]
                        .as_str()
                        .unwrap()
                        .contains("escapes declared client roots")
                );
            }
            other => panic!("unexpected id {other}"),
        }
    }

    let _ = cli_w.shutdown().await;
    drop(cli_w);
    drop(reader);
    let _ = srv_handle.await;
}

#[tokio::test]
async fn dynamic_direct_mode_workspace_param_and_resources() {
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    std::fs::write(ws_a.path().join("a.txt"), "direct-a\n").unwrap();
    std::fs::write(ws_b.path().join("b.txt"), "direct-b\n").unwrap();

    let ws_a_str = ws_a.path().to_string_lossy().replace('\\', "/");
    let ws_b_str = ws_b.path().to_string_lossy().replace('\\', "/");
    let ws_a_enc = ws_a_str.replace(':', "%3A").replace('/', "%2F");

    let res = run_session_with_policy(
        WorkspacePolicy::Dynamic,
        ServerMode::Direct,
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
                "params": { "name": "read", "arguments": { "workspace": ws_a_str, "path": "a.txt" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "read", "arguments": { "workspace": ws_b_str, "path": "b.txt" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "wait", "arguments": { "timeout_ms": 1 } }
            }),
            json!({ "jsonrpc": "2.0", "id": 6, "method": "resources/templates/list", "params": {} }),
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "resources/read",
                "params": { "uri": "tools://engine/config" }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "resources/read",
                "params": { "uri": "tools://knowledge/index" }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "resources/read",
                "params": { "uri": format!("tools://knowledge/index?workspace={ws_a_enc}") }
            }),
        ],
    )
    .await;

    let tools = res[1]["result"]["tools"].as_array().unwrap();
    let read_tool = tools.iter().find(|t| t["name"] == "read").unwrap();
    assert!(read_tool["inputSchema"]["required"].as_array().unwrap().iter().any(|v| v == "workspace"));
    let wait_tool = tools.iter().find(|t| t["name"] == "wait").unwrap();
    assert!(wait_tool["inputSchema"]["properties"].get("workspace").is_none());

    assert_eq!(res[2]["result"]["isError"], json!(false));
    assert!(res[2]["result"]["content"][0]["text"].as_str().unwrap().contains("direct-a"));
    assert_eq!(res[3]["result"]["isError"], json!(false));
    assert!(res[3]["result"]["content"][0]["text"].as_str().unwrap().contains("direct-b"));
    assert_eq!(res[4]["result"]["isError"], json!(false));

    let templates = res[5]["result"]["resourceTemplates"].as_array().unwrap();
    assert!(templates.iter().any(|t| t["uriTemplate"] == "tools://knowledge/index{?workspace}"));

    assert!(res[6].get("result").is_some());
    assert!(res[7].get("error").is_some(), "unbound tools://knowledge/index must fail instead of watching cwd");
    assert!(res[8].get("result").is_some(), "parameterized tools://knowledge/index?workspace=... should succeed");
}

#[tokio::test]
async fn max_output_bytes_caps_run_code_response() {
    let dir = tempfile::tempdir().unwrap();
    let res = run_session_with_policy(
        WorkspacePolicy::Pinned(dir.path().to_path_buf()),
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
const [
  rMiss, rDir, rOutside, rOk,
  gMiss, gBadRegex, gBadRegexFiles, gBadGlob, gOutside,
  glMiss, glBadBrace, glParent, glOutside, glExact,
  gSearch, gFiles, st, kRefMiss, kAll, kSingle, kMiss, kBadList, kBadCheck,
] = await Promise.all([
  tools.read({ path: "no_such_file.rs" }),
  tools.read({ path: "src" }),
  tools.read({ path: "../escape.rs" }),
  tools.read({ path: "src/demo.rs", start_line: 1, limit: 5 }),
  tools.grep({ pattern: "FIND_ME", path: "no_such_dir" }),
  tools.grep({ pattern: "unclosed(group" }),
  tools.grep({ pattern: "unclosed(group", output_mode: "files" }),
  tools.grep({ pattern: "FIND_ME", glob: "*.{rs" }),
  tools.grep({ pattern: "FIND_ME", path: "../escape" }),
  tools.glob({ pattern: "**/*.rs", path: "no_such_dir" }),
  tools.glob({ pattern: "*.{rs" }),
  tools.glob({ pattern: "../escape/*.rs" }),
  tools.glob({ pattern: "**/*.rs", path: "../escape" }),
  tools.glob({ pattern: "src/demo.rs", no_ignore: true }),
  tools.grep({ pattern: "FIND_ME" }),
  tools.grep({ pattern: "FIND_ME", output_mode: "files" }),
  tools.stat({ paths: ["src/demo.rs", "src", "no_such_file.rs", "../escape.rs"] }),
  tools.knowledge_refs({ key: "nonexistent-node" }),
  tools.knowledge_check({}),
  tools.knowledge_check({ path: "sample" }),
  tools.knowledge_check({ path: "missing-key" }),
  tools.knowledge_list({ path: "../escape" }),
  tools.knowledge_check({ path: "../escape" }),
]);
inspect({
  rMiss: { kind: rMiss.kind, reason: rMiss.reason },
  rDir: { kind: rDir.kind, reason: rDir.reason },
  rOutside: { kind: rOutside.kind, reason: rOutside.reason },
  rStart: rOk.start_line,
  gMissLen: gMiss.hits.length,
  gBadRegexLen: gBadRegex.hits.length,
  gBadRegexFilesLen: gBadRegexFiles.files.length,
  gBadGlobLen: gBadGlob.hits.length,
  gOutsideLen: gOutside.hits.length,
  glMissLen: glMiss.paths.length,
  glBadBrace: [glBadBrace.paths.length, glBadBrace.total],
  glParentLen: glParent.paths.length,
  glOutsideLen: glOutside.paths.length,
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
  kBadListLen: kBadList.nodes.length,
  kBadCheck: [kBadCheck.checked, kBadCheck.issues.length],
});
"#;

    let res = run_session_with_policy(
        WorkspacePolicy::Pinned(dir.path().to_path_buf()),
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
    assert!(text.contains("\"gBadRegexLen\":0"), "{text}");
    assert!(text.contains("\"gBadRegexFilesLen\":0"), "{text}");
    assert!(text.contains("\"gBadGlobLen\":0"), "{text}");
    assert!(text.contains("\"gOutsideLen\":0"), "{text}");
    assert!(text.contains("\"glBadBrace\":[0,0]"), "{text}");
    assert!(text.contains("\"glParentLen\":0"), "{text}");
    assert!(text.contains("\"glOutsideLen\":0"), "{text}");
    assert!(text.contains("\"kBadListLen\":0"), "{text}");
    assert!(text.contains("\"kBadCheck\":[0,0]"), "{text}");
    assert!(text.contains("pass literal: true"), "{text}");
    assert!(text.contains("invalid glob '*.{rs': unclosed '{'"), "{text}");
    assert!(text.contains("reaches outside the search directory"), "{text}");
    assert!(text.contains("invalid path `../escape`"), "{text}");
    assert!(!text.contains("has no field"), "must not trigger precheck field warnings: {text}");
}
