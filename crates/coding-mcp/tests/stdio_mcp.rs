use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio_util::sync::CancellationToken;

use coding_mcp::bridges::{BoxFuture, Bridges, FileDiagnostic, LspBridge};
use coding_mcp::mcp::server::{McpServer, ServerConfig};

fn bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_coding-mcp"))
}

struct StdioHarness {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl StdioHarness {
    async fn spawn(workspace: &Path, extra_args: &[&str]) -> Self {
        let mut cmd = Command::new(bin_path());
        cmd.arg("--workspace")
            .arg(workspace)
            .args(extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().expect("spawn coding-mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    async fn send(&mut self, msg: &Value) {
        let mut line = serde_json::to_string(msg).unwrap();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn recv(&mut self) -> Value {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(10), self.stdout.read_line(&mut line))
            .await
            .expect("timed out waiting for server line")
            .expect("read stdout");
        assert!(n > 0, "server closed stdout unexpectedly");
        serde_json::from_str(line.trim()).expect("valid JSON-RPC frame")
    }

    async fn initialize(&mut self, caps: Value) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": caps,
                "clientInfo": { "name": "test-client", "version": "0.1.0" }
            }
        }))
        .await;
        let resp = self.recv().await;
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }))
        .await;
        resp
    }

    async fn call_tool(&mut self, id: i64, name: &str, args: Value) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        }))
        .await;
        loop {
            let msg = self.recv().await;
            if msg.get("id") == Some(&json!(id)) {
                return msg;
            }
        }
    }

    async fn shutdown(mut self) {
        drop(self.stdin);
        let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
    }
}

#[tokio::test]
async fn initialize_and_tools_list_conformance() {
    let dir = TempDir::new().unwrap();
    let mut h = StdioHarness::spawn(dir.path(), &[]).await;
    let init = h.initialize(json!({})).await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "coding-mcp");

    h.send(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
        .await;
    let list = h.recv().await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "read",
            "write",
            "apply_edits",
            "glob",
            "grep",
            "exec",
            "stop",
            "wait",
            "go_to_definition",
            "find_references",
            "hover",
            "diagnostics",
            "document_symbol",
            "workspace_symbol",
            "go_to_implementation",
        ]
    );
    for tool in tools {
        assert!(tool["inputSchema"].is_object(), "{tool}");
        assert!(tool["outputSchema"].is_object(), "{tool}");
        let ann = &tool["annotations"];
        assert!(ann["readOnlyHint"].is_boolean(), "{tool}");
        assert!(ann["destructiveHint"].is_boolean(), "{tool}");
        assert!(ann["idempotentHint"].is_boolean(), "{tool}");
    }
    h.shutdown().await;

    // `--lsp off` exposes only the core 7 tools.
    let mut h_off = StdioHarness::spawn(dir.path(), &["--lsp", "off"]).await;
    h_off.initialize(json!({})).await;
    h_off
        .send(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }))
        .await;
    let list_off = h_off.recv().await;
    let names_off: Vec<&str> = list_off["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names_off,
        vec!["read", "write", "apply_edits", "glob", "grep", "exec", "stop", "wait"]
    );
    h_off.shutdown().await;
}

#[tokio::test]
async fn read_write_text_binary_and_png_image() {
    let dir = TempDir::new().unwrap();
    let mut h = StdioHarness::spawn(dir.path(), &[]).await;
    h.initialize(json!({})).await;

    // Text write with auto-created parent dirs.
    let w = h
        .call_tool(
            10,
            "write",
            json!({ "path": "nested/dir/sample.txt", "content": "line1\nline2\nline3\nline4\n" }),
        )
        .await;
    assert_eq!(w["result"]["isError"], false);
    assert_eq!(w["result"]["structuredContent"]["path"], "nested/dir/sample.txt");
    assert!(w["result"]["structuredContent"].get("diagnostics").is_none());

    // Paged read.
    let r = h
        .call_tool(
            11,
            "read",
            json!({ "path": "nested/dir/sample.txt", "offset": 2, "limit": 2 }),
        )
        .await;
    let sc = &r["result"]["structuredContent"];
    assert_eq!(sc["kind"], "text");
    assert_eq!(sc["offset"], 2);
    assert_eq!(sc["total_lines"], 4);
    assert_eq!(sc["has_more"], true);
    assert_eq!(sc["lines"].as_array().unwrap().len(), 2);
    assert_eq!(sc["lines"][0]["text"], "line2");

    // Base64 binary roundtrip with NUL bytes.
    let raw_bin: Vec<u8> = vec![0x00, 0x01, 0x7f, 0x80, 0xfe, 0xff, b'A', 0x00];
    let b64 = STANDARD.encode(&raw_bin);
    let wb = h
        .call_tool(
            12,
            "write",
            json!({ "path": "blob.bin", "content": b64, "encoding": "base64" }),
        )
        .await;
    assert_eq!(wb["result"]["isError"], false);
    assert_eq!(wb["result"]["structuredContent"]["bytes"], raw_bin.len());

    let rb = h
        .call_tool(
            13,
            "read",
            json!({ "path": "blob.bin", "encoding": "base64" }),
        )
        .await;
    assert_eq!(rb["result"]["structuredContent"]["kind"], "binary");
    let decoded = STANDARD
        .decode(rb["result"]["structuredContent"]["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(decoded, raw_bin);

    // Default utf8 read on binary returns non-fatal metadata instead of erroring.
    let rb_meta = h
        .call_tool(130, "read", json!({ "path": "blob.bin" }))
        .await;
    assert_eq!(rb_meta["result"]["isError"], false, "{rb_meta}");
    assert_eq!(rb_meta["result"]["structuredContent"]["kind"], "binary");
    assert_eq!(rb_meta["result"]["structuredContent"]["encoding"], "none");
    assert_eq!(rb_meta["result"]["structuredContent"]["data"], "");
    assert_eq!(rb_meta["result"]["structuredContent"]["bytes"], raw_bin.len());
    assert!(
        rb_meta["result"]["structuredContent"]["notice"]
            .as_str()
            .unwrap_or("")
            .contains("Binary file"),
        "{rb_meta}"
    );

    // Text read >64 KiB stops early at line boundary with has_more=true.
    let big_content = (1..=800)
        .map(|i| format!("line_{i:04}: {}", "x".repeat(120)))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(dir.path().join("big.txt"), &big_content).unwrap();
    let rbig = h.call_tool(131, "read", json!({ "path": "big.txt" })).await;
    assert_eq!(rbig["result"]["isError"], false, "{rbig}");
    let sc_big = &rbig["result"]["structuredContent"];
    assert_eq!(sc_big["has_more"], true);
    assert_eq!(sc_big["total_lines"], 800);
    let first_count = sc_big["lines"].as_array().unwrap().len();
    assert!(first_count > 100 && first_count < 800, "first_count={first_count}");
    let rbig2 = h
        .call_tool(
            132,
            "read",
            json!({ "path": "big.txt", "offset": first_count + 1 }),
        )
        .await;
    assert_eq!(rbig2["result"]["structuredContent"]["has_more"], false);
    assert_eq!(
        rbig2["result"]["structuredContent"]["lines"].as_array().unwrap().len(),
        800 - first_count
    );

    // Minimal valid 1x1 PNG image (IHDR with 1x1 dims).
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    h.call_tool(
        14,
        "write",
        json!({ "path": "pixel.png", "content": png_b64, "encoding": "base64" }),
    )
    .await;
    let ri = h
        .call_tool(15, "read", json!({ "path": "pixel.png" }))
        .await;
    assert_eq!(ri["result"]["isError"], false);
    let blocks = ri["result"]["content"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "image");
    assert_eq!(blocks[0]["mimeType"], "image/png");
    assert_eq!(blocks[0]["data"], png_b64);
    assert_eq!(ri["result"]["structuredContent"]["kind"], "image");
    assert_eq!(ri["result"]["structuredContent"]["width"], 1);
    assert_eq!(ri["result"]["structuredContent"]["height"], 1);

    h.shutdown().await;
}

#[tokio::test]
async fn apply_edits_batch_resilience_crlf_bom_and_diagnostics() {
    let dir = TempDir::new().unwrap();
    let f1 = dir.path().join("a.rs");
    let f2 = dir.path().join("b.py");
    std::fs::write(&f1, "\u{feff}fn alpha() {}\r\nfn beta() {}\r\nfn alpha_two() {}\r\n").unwrap();
    std::fs::write(
        &f2,
        "def run():\n    x = 1\n    y = 2\n    return x + y\n",
    )
    .unwrap();

    let mut h = StdioHarness::spawn(dir.path(), &[]).await;
    h.initialize(json!({})).await;

    let resp = h
        .call_tool(
            20,
            "apply_edits",
            json!({
                "edits": [
                    { "path": "a.rs", "old_string": "fn alpha() {}", "new_string": "fn alpha_v2() {}" },
                    { "path": "a.rs", "old_string": "fn betta() {}", "new_string": "fn nope() {}" },
                    { "path": "b.py", "old_string": "def run():\n  x = 1", "new_string": "def run():\n    x = 9" },
                    { "path": "missing.rs", "old_string": "a", "new_string": "b" },
                    { "path": "a.rs", "old_string": "fn beta() {}", "new_string": "fn beta_v2() {}" },
                    { "path": "b.py", "old_string": "    return x + y", "new_string": "    return x * y" }
                ]
            }),
        )
        .await;

    assert_eq!(resp["result"]["isError"], false);
    let sc = &resp["result"]["structuredContent"];
    assert_eq!(sc["ok"], false);
    assert_eq!(sc["applied"], 3);
    assert_eq!(sc["total"], 6);
    let results = sc["results"].as_array().unwrap();
    assert_eq!(results.len(), 6);
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["ok"], false);
    assert_eq!(results[1]["reason"], "no_match");
    assert!(results[1]["detail"].as_str().unwrap().contains("closest match is at line 2"));
    assert_eq!(results[2]["ok"], false);
    assert_eq!(results[2]["reason"], "invalid_args");
    assert!(results[2]["detail"].as_str().unwrap().contains("leading/trailing whitespace"));
    assert_eq!(results[3]["ok"], false);
    assert_eq!(results[3]["reason"], "not_found");
    assert_eq!(results[4]["ok"], true);
    assert_eq!(results[5]["ok"], true);

    // Verify valid edits persisted AND BOM + CRLF preserved.
    let f1_after = std::fs::read_to_string(&f1).unwrap();
    assert_eq!(
        f1_after,
        "\u{feff}fn alpha_v2() {}\r\nfn beta_v2() {}\r\nfn alpha_two() {}\r\n"
    );
    let f2_after = std::fs::read_to_string(&f2).unwrap();
    assert!(f2_after.contains("return x * y"));

    h.shutdown().await;
}

#[tokio::test]
async fn glob_and_grep_with_gitignore_and_scopes() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join(".gitignore"), "ignored.rs\n").unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("ignored.rs"), "fn needle_hidden() {}\n").unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub struct Engine {\n    val: i32,\n}\nimpl Engine {\n    pub fn compute(&self) -> i32 {\n        let needle_target = self.val;\n        needle_target\n    }\n}\n",
    )
    .unwrap();

    let mut h = StdioHarness::spawn(dir.path(), &[]).await;
    h.initialize(json!({})).await;

    let g = h
        .call_tool(30, "glob", json!({ "pattern": "**/*.rs" }))
        .await;
    let paths: Vec<&str> = g["result"]["structuredContent"]["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(paths, vec!["src/lib.rs"]);

    let gr = h
        .call_tool(31, "grep", json!({ "pattern": "needle_target" }))
        .await;
    let hits = gr["result"]["structuredContent"]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["path"], "src/lib.rs");
    assert_eq!(hits[0]["line"], 6);
    let scope = hits[0]["scope"].as_str().unwrap();
    assert!(scope.contains("impl Engine") && scope.contains("fn compute"), "{scope}");

    h.shutdown().await;
}

#[tokio::test]
async fn full_duplex_concurrency_and_per_request_cancellation() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("hello.txt"), "hi\n").unwrap();

    let mut h = StdioHarness::spawn(dir.path(), &[]).await;
    h.initialize(json!({})).await;

    // Fire slow exec (id=100) and fast read (id=101) simultaneously.
    let started = Instant::now();
    h.send(&json!({
        "jsonrpc": "2.0",
        "id": 100,
        "method": "tools/call",
        "params": { "name": "exec", "arguments": { "cmd": "sleep 10" } }
    }))
    .await;
    h.send(&json!({
        "jsonrpc": "2.0",
        "id": 101,
        "method": "tools/call",
        "params": { "name": "read", "arguments": { "path": "hello.txt" } }
    }))
    .await;

    // Fast read must finish immediately while slow exec is still running!
    let first = h.recv().await;
    assert_eq!(first["id"], 101, "expected fast read before slow exec: {first}");
    assert!(started.elapsed() < Duration::from_secs(4));

    // Cancel slow exec (id=100) via notifications/cancelled.
    h.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": 100, "reason": "test cancel" }
    }))
    .await;

    // Server must remain alive and serve subsequent requests promptly.
    let ping_res = h
        .call_tool(102, "exec", json!({ "cmd": "echo still_alive" }))
        .await;
    assert_eq!(ping_res["result"]["isError"], false);
    assert!(
        ping_res["result"]["structuredContent"]["output"]
            .as_str()
            .unwrap()
            .contains("still_alive")
    );
    assert!(started.elapsed() < Duration::from_secs(6));

    h.shutdown().await;
}

#[tokio::test]
async fn exec_timeout_promotes_to_background_and_stop_kills_it() {
    let dir = TempDir::new().unwrap();
    let mut h = StdioHarness::spawn(dir.path(), &[]).await;
    h.initialize(json!({})).await;

    let res = h
        .call_tool(
            200,
            "exec",
            json!({ "cmd": "echo started; sleep 20", "timeout_ms": 300 }),
        )
        .await;
    assert_eq!(res["result"]["isError"], false);
    let sc = &res["result"]["structuredContent"];
    assert_eq!(sc["status"], "running");
    let job_id = sc["job_id"].as_str().expect("job_id").to_string();
    assert!(sc["output_file"].is_string());

    let stop = h.call_tool(201, "stop", json!({ "job_id": job_id })).await;
    assert_eq!(stop["result"]["isError"], false);
    assert_eq!(stop["result"]["structuredContent"]["stopped"], true);

    h.shutdown().await;
}

#[tokio::test]
async fn bidirectional_roots_updates_workspace_dynamically() {
    let initial_dir = tempfile::tempdir().unwrap();
    let roots_dir = tempfile::tempdir().unwrap();
    std::fs::write(roots_dir.path().join("hello.txt"), "from-roots").unwrap();

    let mut h = StdioHarness::spawn(initial_dir.path(), &[]).await;
    h.send(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": { "roots": { "listChanged": true } },
            "clientInfo": { "name": "test-client", "version": "0.1" }
        }
    })).await;
    let _ = h.recv().await;
    h.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
    h.send(&json!({ "jsonrpc": "2.0", "method": "notifications/roots/list_changed" })).await;

    let roots_req = h.recv().await;
    assert_eq!(roots_req["method"], "roots/list");
    h.send(&json!({
        "jsonrpc": "2.0",
        "id": roots_req["id"],
        "result": { "roots": [{ "uri": format!("file://{}", roots_dir.path().display()) }] }
    })).await;

    tokio::time::sleep(Duration::from_millis(80)).await;
    let res = h.call_tool(2, "read", json!({ "path": "hello.txt" })).await;
    assert_eq!(res["result"]["structuredContent"]["lines"][0]["text"], "from-roots");
    h.shutdown().await;
}

struct MockLspBridge {
    calls: Mutex<HashMap<PathBuf, usize>>,
}

impl LspBridge for MockLspBridge {
    fn is_enabled(&self) -> bool {
        true
    }

    fn on_file_written<'a>(
        &'a self,
        path: &'a Path,
        _content: Option<&'a str>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Vec<FileDiagnostic>> {
        let mut guard = self.calls.lock().unwrap();
        *guard.entry(path.to_path_buf()).or_insert(0) += 1;
        let diags = if path.file_name().and_then(|n| n.to_str()) == Some("bad.rs") {
            vec![FileDiagnostic {
                code: "lsp_error".into(),
                severity: "error".into(),
                message: "syntax error".into(),
                text: "bad.rs:1:1 error: syntax error".into(),
            }]
        } else {
            Vec::new()
        };
        Box::pin(std::future::ready(diags))
    }
}

#[tokio::test]
async fn lsp_bridge_called_once_per_modified_file_in_apply_edits() {
    let dir = TempDir::new().unwrap();
    let bad = dir.path().join("bad.rs");
    let ok = dir.path().join("ok.rs");
    std::fs::write(&bad, "let a = 1;\nlet b = 2;\n").unwrap();
    std::fs::write(&ok, "let c = 3;\n").unwrap();

    let lsp = Arc::new(MockLspBridge {
        calls: Mutex::new(HashMap::new()),
    });
    let mut bridges = Bridges::default();
    bridges.lsp = lsp.clone();

    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (s_read, s_write) = tokio::io::split(server_io);
    let (c_read, mut c_write) = tokio::io::split(client_io);

    let server = McpServer::new(ServerConfig {
        workspace_root: dir.path().to_path_buf(),
        bridges,
    });
    let server_task = tokio::spawn(async move { server.serve(BufReader::new(s_read), s_write).await });

    let mut reader = BufReader::new(c_read);
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "apply_edits",
            "arguments": {
                "edits": [
                    { "path": "bad.rs", "old_string": "let a = 1;", "new_string": "let a = 10;" },
                    { "path": "bad.rs", "old_string": "let b = 2;", "new_string": "let b = 20;" },
                    { "path": "ok.rs", "old_string": "let c = 3;", "new_string": "let c = 30;" }
                ]
            }
        }
    });
    let mut line = serde_json::to_string(&req).unwrap();
    line.push('\n');
    c_write.write_all(line.as_bytes()).await.unwrap();
    c_write.flush().await.unwrap();

    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).await.unwrap();
    let resp: Value = serde_json::from_str(resp_line.trim()).unwrap();
    assert_eq!(resp["result"]["isError"], false);
    let results = resp["result"]["structuredContent"]["results"]
        .as_array()
        .unwrap();
    assert!(results[0].get("diagnostics").is_none());
    assert_eq!(results[1]["diagnostics"].as_array().unwrap().len(), 1);
    assert!(results[2].get("diagnostics").is_none());

    // Confirm on_file_written was called ONCE for bad.rs despite two hunks!
    let calls = lsp.calls.lock().unwrap();
    assert_eq!(calls.values().sum::<usize>(), 2, "{calls:?}");

    drop(reader);
    drop(c_write);
    let _ = tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("server shuts down cleanly on EOF");
}



#[tokio::test]
async fn coding_jobs_resource_subscribe_read_tail_and_stop() {
    let dir = TempDir::new().unwrap();
    let mut client = StdioHarness::spawn(dir.path(), &[]).await;
    client.initialize(json!({})).await;

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "resources/subscribe",
            "params": { "uri": "coding://jobs" }
        }))
        .await;
    let sub_resp = client.recv().await;
    assert_eq!(sub_resp["id"], 20);

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "exec",
                "arguments": { "cmd": "echo JOB_MARKER && sleep 30", "background": true },
                "_meta": { "session_id": "sess-jobs-1" }
            }
        }))
        .await;

    let mut saw_notify = false;
    let mut exec_resp = Value::Null;
    for _ in 0..4 {
        let frame = client.recv().await;
        if frame.get("method").and_then(Value::as_str) == Some("notifications/resources/updated")
            && frame["params"]["uri"] == "coding://jobs"
        {
            saw_notify = true;
        } else if frame.get("id").and_then(Value::as_i64) == Some(21) {
            exec_resp = frame;
        }
        if saw_notify && !exec_resp.is_null() {
            break;
        }
    }
    assert!(saw_notify, "expected notifications/resources/updated for coding://jobs");
    let job_id = exec_resp["result"]["structuredContent"]["job_id"]
        .as_str()
        .expect("job_id in structuredContent")
        .to_string();

    // Read coding://jobs list
    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "resources/read",
            "params": { "uri": "coding://jobs" }
        }))
        .await;
    let list_resp = loop {
        let f = client.recv().await;
        if f.get("id").and_then(Value::as_i64) == Some(22) {
            break f;
        }
    };
    let jobs_text = list_resp["result"]["contents"][0]["text"].as_str().unwrap();
    let jobs_json: Value = serde_json::from_str(jobs_text).unwrap();
    let jobs = jobs_json["jobs"].as_array().unwrap();
    assert!(
        jobs.iter()
            .any(|j| j["job_id"] == job_id && j["session_id"] == "sess-jobs-1" && j["alive"] == true),
        "coding://jobs must contain live job scoped to sess-jobs-1: {jobs:?}"
    );

    // Read coding://jobs/{job_id} tail
    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 23,
            "method": "resources/read",
            "params": { "uri": format!("coding://jobs/{job_id}") }
        }))
        .await;
    let tail_resp = loop {
        let f = client.recv().await;
        if f.get("id").and_then(Value::as_i64) == Some(23) {
            break f;
        }
    };
    let tail_text = tail_resp["result"]["contents"][0]["text"].as_str().unwrap();
    let tail_json: Value = serde_json::from_str(tail_text).unwrap();
    assert_eq!(tail_json["alive"], true);

    // Stop job
    let stop_resp = client.call_tool(24, "stop", json!({ "job_id": job_id })).await;
    assert_eq!(stop_resp["result"]["isError"], false, "stop must succeed: {stop_resp}");

    client.shutdown().await;
}


#[tokio::test]
async fn wait_sleep_and_background_job_and_clamp_boundaries() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("sample.txt"), "a\nb\nc\nmatch\nd\ne\n").unwrap();
    let mut h = StdioHarness::spawn(dir.path(), &["--lsp", "off"]).await;
    h.initialize(json!({})).await;

    // 1. Pure short sleep via coding.wait
    let sleep_res = h.call_tool(10, "wait", json!({ "seconds": 0.05 })).await;
    assert_eq!(sleep_res["result"]["isError"], json!(false), "{sleep_res}");
    assert_eq!(sleep_res["result"]["structuredContent"]["jobs"], json!([]));
    assert!(sleep_res["result"]["structuredContent"]["waited_ms"].as_u64().unwrap() >= 30);

    // 2. Background exec + wait on job_id
    let bg = h
        .call_tool(
            11,
            "exec",
            json!({ "cmd": "sleep 0.6 && echo wait_done_ok", "background": true }),
        )
        .await;
    assert_eq!(bg["result"]["isError"], json!(false), "{bg}");
    let job_id = bg["result"]["structuredContent"]["job_id"].as_str().unwrap().to_string();

    let waited = h
        .call_tool(
            12,
            "wait",
            json!({ "job_ids": [job_id], "mode": "all", "timeout_ms": 5000 }),
        )
        .await;
    assert_eq!(waited["result"]["isError"], json!(false), "{waited}");
    assert_eq!(waited["result"]["structuredContent"]["timed_out"], json!(false));
    let job_row = &waited["result"]["structuredContent"]["jobs"][0];
    assert_eq!(job_row["status"], json!("exited"));
    assert_eq!(job_row["exit_code"], json!(0));
    assert!(job_row["tail"].as_str().unwrap_or("").contains("wait_done_ok"));

    // 3. grep after > 10 clamps cleanly instead of erroring
    let gr = h
        .call_tool(
            13,
            "grep",
            json!({ "pattern": "match", "path": "sample.txt", "after": 12 }),
        )
        .await;
    assert_eq!(gr["result"]["isError"], json!(false), "{gr}");
    assert_eq!(gr["result"]["structuredContent"]["clamped"][0]["parameter"], json!("after"));
    assert_eq!(gr["result"]["structuredContent"]["clamped"][0]["applied"], json!(10));

    h.shutdown().await;
}

#[tokio::test]
async fn grep_braces_no_ignore_centered_truncation_and_trim() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    std::fs::create_dir(dir.path().join(".litecode")).unwrap();
    std::fs::write(dir.path().join(".gitignore"), "dist/\n").unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::create_dir_all(dir.path().join("dist")).unwrap();
    std::fs::write(dir.path().join(".litecode/secret.txt"), "needle_hit\n").unwrap();
    std::fs::write(
        dir.path().join("src/App.tsx"),
        "  export function App() {\n      return \"needle_hit\";\n  }\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/App.test.tsx"), "needle_hit\n").unwrap();
    std::fs::write(dir.path().join("src/style.css"), ".needle_hit { color: red; }\n").unwrap();
    std::fs::write(dir.path().join("src/note.md"), "needle_hit\n").unwrap();
    let minified = format!(
        "@font-face{{{}}}.needle_hit{{display:flex}}{}",
        "x".repeat(900),
        "y".repeat(900)
    );
    std::fs::write(dir.path().join("dist/bundle.css"), minified).unwrap();

    let mut h = StdioHarness::spawn(dir.path(), &[]).await;
    h.initialize(json!({})).await;

    // 1. Brace glob with exclusion matches tsx + css, skips test.tsx and md, trims single-line indent
    let res = h
        .call_tool(
            40,
            "grep",
            json!({
                "pattern": "needle_hit",
                "path": "src",
                "glob": "*.{tsx,css},!*.{test,spec}.tsx"
            }),
        )
        .await;
    assert_eq!(res["result"]["isError"], json!(false), "{res}");
    let hits = res["result"]["structuredContent"]["hits"].as_array().unwrap();
    let paths: Vec<&str> = hits.iter().map(|r| r["path"].as_str().unwrap()).collect();
    assert_eq!(paths, vec!["src/App.tsx", "src/style.css"]);
    assert_eq!(hits[0]["text"], json!("return \"needle_hit\";"));

    // 2. Context mode keeps leading indentation
    let ctx_res = h
        .call_tool(
            41,
            "grep",
            json!({ "pattern": "needle_hit", "path": "src/App.tsx", "before": 1 }),
        )
        .await;
    let ctx_text = ctx_res["result"]["structuredContent"]["hits"][0]["text"]
        .as_str()
        .unwrap();
    assert!(ctx_text.contains("2:       return \"needle_hit\";"), "{ctx_text}");

    // 3. Unclosed brace errors instead of silently returning empty
    let bad = h
        .call_tool(
            42,
            "grep",
            json!({ "pattern": "needle_hit", "glob": "*.{tsx,css" }),
        )
        .await;
    assert_eq!(bad["result"]["isError"], json!(true), "{bad}");

    // 4. no_ignore: true searches dist/ with centered truncation, still skips .litecode
    let dist = h
        .call_tool(
            43,
            "grep",
            json!({ "pattern": "needle_hit", "glob": "dist/*.css", "no_ignore": true }),
        )
        .await;
    assert_eq!(dist["result"]["isError"], json!(false), "{dist}");
    let dist_hits = dist["result"]["structuredContent"]["hits"].as_array().unwrap();
    assert_eq!(dist_hits.len(), 1);
    let dist_text = dist_hits[0]["text"].as_str().unwrap();
    assert!(dist_text.contains(".needle_hit{display:flex}"), "{dist_text}");
    assert!(dist_text.starts_with("[+"), "{dist_text}");

    let all_no_ignore = h
        .call_tool(44, "grep", json!({ "pattern": "needle_hit", "no_ignore": true }))
        .await;
    let all_paths: Vec<&str> = all_no_ignore["result"]["structuredContent"]["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap())
        .collect();
    assert!(all_paths.contains(&"dist/bundle.css"), "{all_paths:?}");
    assert!(!all_paths.iter().any(|p| p.contains(".litecode")), "{all_paths:?}");

    h.shutdown().await;
}
