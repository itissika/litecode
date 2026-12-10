use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use litecode_lsp::{
    DiagnosticItem, FileDiagnostic, LocationItem, LspIpcServer, LspQueryRequest, LspQueryResponse,
    LspWorkspaceHandler, SymbolItem,
};
use litecode_retrieval::{
    CodeSearchHit, CodeSearchRequest, CodeSearchResponse, RetrievalIpcServer,
    RetrievalWorkspaceHandler,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio_util::sync::CancellationToken;

fn bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_coding-mcp"))
}

struct StdioClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl StdioClient {
    async fn spawn(workspace: &Path, args: &[&str], envs: &[(&str, &str)]) -> Self {
        let mut cmd = Command::new(bin_path());
        cmd.arg("--workspace")
            .arg(workspace)
            .args(args)
            .env_remove("LITECODE_LSP_IPC_ADDR")
            .env_remove("LITECODE_RETRIEVAL_IPC_ADDR")
            .env_remove("LITECODE_ENGINE_IPC_TOKEN")
            .env("LITECODE_ENGINE_IPC_DISCOVERY", workspace.join("no-disc.json"))
            .env(
                "LITECODE_RETRIEVAL_IPC_DISCOVERY",
                workspace.join("no-ret-disc.json"),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (k, v) in envs {
            cmd.env(k, v);
        }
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
            .expect("timeout waiting for server")
            .expect("read line");
        assert!(n > 0, "server closed stdout");
        serde_json::from_str(line.trim()).expect("valid json")
    }

    async fn initialize(&mut self) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "phase1b-test", "version": "0.1.0" }
            }
        }))
        .await;
        let resp = self.recv().await;
        assert_eq!(resp["result"]["protocolVersion"], "2025-06-18");
        self.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
    }

    async fn list_tools(&mut self, id: i64) -> Vec<Value> {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": "tools/list" }))
            .await;
        self.recv().await["result"]["tools"]
            .as_array()
            .unwrap()
            .clone()
    }

    async fn call(&mut self, id: i64, name: &str, args: Value) -> Value {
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

struct FakeLspHandler {
    post_write_counts: Mutex<HashMap<String, usize>>,
}

impl LspWorkspaceHandler for FakeLspHandler {
    fn post_write<'a>(
        &'a self,
        _workspace_root: &'a Path,
        file_path: &'a Path,
        _content: Option<&'a str>,
        _cancel: &'a CancellationToken,
    ) -> litecode_lsp::ipc::BoxFuture<'a, Vec<FileDiagnostic>> {
        let name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        *self
            .post_write_counts
            .lock()
            .unwrap()
            .entry(name.clone())
            .or_insert(0) += 1;
        let diags = if name == "broken.rs" {
            vec![FileDiagnostic::lsp_error("broken.rs:L1: expected `;`")]
        } else {
            Vec::new()
        };
        Box::pin(std::future::ready(diags))
    }

    fn query<'a>(
        &'a self,
        _workspace_root: &'a Path,
        req: LspQueryRequest,
        _cancel: &'a CancellationToken,
    ) -> litecode_lsp::ipc::BoxFuture<'a, litecode_lsp::Result<LspQueryResponse>> {
        let resp = match req {
            LspQueryRequest::GoToDefinition { .. }
            | LspQueryRequest::FindReferences { .. }
            | LspQueryRequest::GoToImplementation { .. } => LspQueryResponse::Locations {
                locations: vec![LocationItem {
                    path: "src/lib.rs".into(),
                    line: 10,
                    character: 5,
                    end_line: Some(10),
                    end_character: Some(12),
                }],
                state: "ready".into(),
                truncated: false,
                content_modified: false,
            },
            LspQueryRequest::Hover { .. } => LspQueryResponse::Hover {
                markdown: "```rust\nfn answer() -> i32\n```".into(),
                state: "ready".into(),
                content_modified: false,
            },
            LspQueryRequest::Diagnostics { .. } => LspQueryResponse::Diagnostics {
                items: vec![DiagnosticItem {
                    severity: "error".into(),
                    path: "broken.rs".into(),
                    line: 1,
                    character: 12,
                    message: "expected `;`".into(),
                }],
                state: "ready".into(),
                truncated: false,
                content_modified: false,
            },
            LspQueryRequest::DocumentSymbol { .. } => LspQueryResponse::Symbols {
                symbols: vec![SymbolItem {
                    name: "answer".into(),
                    kind: "Function".into(),
                    line: 1,
                    character: 1,
                    end_line: Some(3),
                    end_character: Some(1),
                    path: None,
                }],
                state: "ready".into(),
                truncated: false,
                content_modified: false,
            },
            LspQueryRequest::WorkspaceSymbol { query, .. } => LspQueryResponse::Symbols {
                symbols: vec![SymbolItem {
                    name: query,
                    kind: "Struct".into(),
                    line: 5,
                    character: 1,
                    end_line: None,
                    end_character: None,
                    path: Some("src/lib.rs".into()),
                }],
                state: "ready".into(),
                truncated: false,
                content_modified: false,
            },
        };
        Box::pin(std::future::ready(Ok(resp)))
    }
}

struct FakeRetrievalHandler {
    notified_paths: Mutex<Vec<PathBuf>>,
}

impl RetrievalWorkspaceHandler for FakeRetrievalHandler {
    fn search<'a>(
        &'a self,
        _workspace_root: &'a Path,
        req: CodeSearchRequest,
        _cancel: &'a CancellationToken,
    ) -> litecode_retrieval::ipc::BoxFuture<'a, litecode_retrieval::Result<CodeSearchResponse>> {
        let resp = CodeSearchResponse {
            hits: vec![CodeSearchHit {
                path: "src/lib.rs".into(),
                anchor_line: 10,
                start_line: 8,
                end_line: 14,
                symbol: Some("fn answer".into()),
                via: "both".into(),
                dense_similarity: 0.91,
                text: format!("matched query: {}", req.query),
                snippet: "pub fn answer() -> i32 { 42 }".into(),
            }],
            sync_pct: Some(100),
        };
        Box::pin(std::future::ready(Ok(resp)))
    }

    fn notify_fs_changes<'a>(
        &'a self,
        _workspace_root: &'a Path,
        paths: Vec<PathBuf>,
        _deleted: bool,
    ) -> litecode_retrieval::ipc::BoxFuture<'a, ()> {
        self.notified_paths.lock().unwrap().extend(paths);
        Box::pin(std::future::ready(()))
    }
}

#[tokio::test]
async fn attach_lsp_and_retrieval_ipc_end_to_end() {
    let dir = TempDir::new().unwrap();
    let token = "test-shared-engine-token-123456";

    let lsp_handler = Arc::new(FakeLspHandler {
        post_write_counts: Mutex::new(HashMap::new()),
    });
    let lsp_server = LspIpcServer::bind_with_token(lsp_handler.clone(), token.to_string())
        .await
        .expect("bind lsp ipc");
    let lsp_addr = lsp_server.addr().to_string();

    let ret_handler = Arc::new(FakeRetrievalHandler {
        notified_paths: Mutex::new(Vec::new()),
    });
    let ret_server = RetrievalIpcServer::bind_with_token(ret_handler.clone(), token.to_string())
        .await
        .expect("bind retrieval ipc");
    let ret_addr = ret_server.addr().to_string();

    let mut client = StdioClient::spawn(
        dir.path(),
        &["--lsp-ipc", &lsp_addr, "--retrieval-ipc", &ret_addr],
        &[("LITECODE_ENGINE_IPC_TOKEN", token)],
    )
    .await;
    client.initialize().await;

    // All 15 tools advertised (7 core + 7 LSP + code_search).
    let tools = client.list_tools(2).await;
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 15, "{names:?}");
    assert!(names.contains(&"go_to_definition"));
    assert!(names.contains(&"workspace_symbol"));
    assert!(names.contains(&"code_search"));
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        if matches!(
            name,
            "go_to_definition"
                | "find_references"
                | "hover"
                | "diagnostics"
                | "document_symbol"
                | "workspace_symbol"
                | "go_to_implementation"
                | "code_search"
        ) {
            assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
            assert_eq!(tool["annotations"]["destructiveHint"], false, "{tool}");
            assert!(tool["inputSchema"].is_object());
            assert!(tool["outputSchema"].is_object());
        }
    }

    // Write broken.rs -> attaches Warm+Error diagnostics; clean.rs -> omits diagnostics.
    let w_bad = client
        .call(10, "write", json!({ "path": "broken.rs", "content": "let x = 1\nlet y = 2\n" }))
        .await;
    assert_eq!(w_bad["result"]["isError"], false);
    assert_eq!(
        w_bad["result"]["structuredContent"]["diagnostics"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let w_clean = client
        .call(11, "write", json!({ "path": "clean.rs", "content": "let ok = 1;\n" }))
        .await;
    assert_eq!(w_clean["result"]["isError"], false);
    assert!(w_clean["result"]["structuredContent"].get("diagnostics").is_none());

    // apply_edits with 2 hunks on broken.rs calls post_write ONCE more (total 2 for broken.rs).
    let ed = client
        .call(
            12,
            "apply_edits",
            json!({
                "edits": [
                    { "path": "broken.rs", "old_string": "let x = 1", "new_string": "let x = 10" },
                    { "path": "broken.rs", "old_string": "let y = 2", "new_string": "let y = 20" }
                ]
            }),
        )
        .await;
    assert_eq!(ed["result"]["isError"], false);
    let results = ed["result"]["structuredContent"]["results"].as_array().unwrap();
    assert!(results[0].get("diagnostics").is_none());
    assert_eq!(results[1]["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(
        *lsp_handler.post_write_counts.lock().unwrap().get("broken.rs").unwrap(),
        2
    );

    // Exercise all 7 LSP tools over IPC.
    for (idx, tool) in [
        "go_to_definition",
        "find_references",
        "go_to_implementation",
    ]
    .iter()
    .enumerate()
    {
        let r = client
            .call(
                20 + idx as i64,
                tool,
                json!({ "path": "broken.rs", "line": 1, "character": 1 }),
            )
            .await;
        assert_eq!(r["result"]["isError"], false, "{tool}: {r}");
        assert_eq!(
            r["result"]["structuredContent"]["locations"][0]["path"],
            "src/lib.rs"
        );
    }

    let hov = client
        .call(
            25,
            "hover",
            json!({ "path": "broken.rs", "line": 1, "character": 1 }),
        )
        .await;
    assert_eq!(hov["result"]["isError"], false);
    assert!(
        hov["result"]["structuredContent"]["markdown"]
            .as_str()
            .unwrap()
            .contains("fn answer")
    );

    let diag = client
        .call(26, "diagnostics", json!({ "path": "broken.rs" }))
        .await;
    assert_eq!(diag["result"]["isError"], false);
    assert_eq!(
        diag["result"]["structuredContent"]["items"][0]["severity"],
        "error"
    );

    let dsym = client
        .call(27, "document_symbol", json!({ "path": "broken.rs" }))
        .await;
    assert_eq!(dsym["result"]["isError"], false);
    assert_eq!(
        dsym["result"]["structuredContent"]["symbols"][0]["name"],
        "answer"
    );

    let wsym = client
        .call(28, "workspace_symbol", json!({ "query": "MyEngine" }))
        .await;
    assert_eq!(wsym["result"]["isError"], false);
    assert_eq!(
        wsym["result"]["structuredContent"]["symbols"][0]["name"],
        "MyEngine"
    );
    assert_eq!(
        wsym["result"]["structuredContent"]["symbols"][0]["path"],
        "src/lib.rs"
    );

    // Exercise code_search over Retrieval IPC.
    let cs = client
        .call(
            30,
            "code_search",
            json!({ "query": "compute answer", "top_k": 5 }),
        )
        .await;
    assert_eq!(cs["result"]["isError"], false, "{cs}");
    let sc = &cs["result"]["structuredContent"];
    assert_eq!(sc["sync_pct"], 100);
    assert_eq!(sc["hits"][0]["path"], "src/lib.rs");
    assert_eq!(sc["hits"][0]["via"], "both");

    // Verify write + apply_edits sent notify_fs_changes to RetrievalIpcServer.
    let deadline = Instant::now() + Duration::from_secs(2);
    while ret_handler.notified_paths.lock().unwrap().len() < 3 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        ret_handler.notified_paths.lock().unwrap().len() >= 3,
        "expected notify_fs_changes for write+apply_edits: {:?}",
        ret_handler.notified_paths.lock().unwrap()
    );

    client.shutdown().await;
    drop(lsp_server);
    drop(ret_server);
}

#[tokio::test]
async fn standalone_embed_mode_zero_cold_spawn_and_graceful_fallback() {
    let dir = TempDir::new().unwrap();
    let started = Instant::now();
    let mut client = StdioClient::spawn(dir.path(), &[], &[]).await;
    client.initialize().await;

    // Without retrieval IPC, code_search is omitted cleanly (14 tools: 7 core + 7 LSP).
    let tools = client.list_tools(2).await;
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 14, "{names:?}");
    assert!(!names.contains(&"code_search"));

    // Writing a file while LSP is cold must NOT cold-spawn and must omit diagnostics.
    let w = client
        .call(
            10,
            "write",
            json!({ "path": "note.unknownext", "content": "hello\n" }),
        )
        .await;
    assert_eq!(w["result"]["isError"], false);
    assert!(w["result"]["structuredContent"].get("diagnostics").is_none());
    assert!(started.elapsed() < Duration::from_secs(3));

    // Querying an unmapped extension returns clean Unavailable error (no panic/hang).
    let sym = client
        .call(11, "document_symbol", json!({ "path": "note.unknownext" }))
        .await;
    assert_eq!(sym["result"]["isError"], true);
    assert!(
        sym["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("no language server configured")
    );

    client.shutdown().await;
}
