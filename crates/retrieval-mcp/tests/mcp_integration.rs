use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use litecode_retrieval::{
    CodeSearchHit, CodeSearchRequest, CodeSearchResponse, RetrievalIpcServer,
    RetrievalWorkspaceHandler,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio_util::sync::CancellationToken;

struct FakeRetrievalHandler;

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
                symbol: Some("answer".into()),
                via: "dense".into(),
                dense_similarity: 0.91,
                text: format!("query={}", req.query),
                snippet: "pub fn answer() -> i32 { 42 }".into(),
            }],
            sync_pct: Some(100),
        };
        Box::pin(std::future::ready(Ok(resp)))
    }

    fn notify_fs_changes<'a>(
        &'a self,
        _workspace_root: &'a Path,
        _paths: Vec<PathBuf>,
        _deleted: bool,
    ) -> litecode_retrieval::ipc::BoxFuture<'a, ()> {
        Box::pin(std::future::ready(()))
    }
}

struct Harness {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Harness {
    async fn spawn(ws: &Path, extra_args: &[&str], token: Option<&str>) -> Self {
        let bin = env!("CARGO_BIN_EXE_retrieval-mcp");
        let mut cmd = Command::new(bin);
        cmd.arg("--workspace").arg(ws);
        for a in extra_args {
            cmd.arg(a);
        }
        if let Some(tok) = token {
            cmd.env(litecode_retrieval::ENV_ENGINE_IPC_TOKEN, tok);
        }
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = cmd.spawn().expect("spawn retrieval-mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self { child, stdin, stdout }
    }

    async fn send(&mut self, msg: &Value) {
        self.stdin
            .write_all(format!("{}\n", msg).as_bytes())
            .await
            .unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).await.unwrap();
        serde_json::from_str(&line).expect("valid json-rpc")
    }

    async fn init(&mut self) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0.1" }
            }
        }))
        .await;
        let _ = self.recv().await;
        self.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
    }

    async fn shutdown(mut self) {
        drop(self.stdin);
        let _ = self.child.wait().await;
    }
}

#[tokio::test]
async fn retrieval_mcp_serves_code_search_and_session_search() {
    let dir = tempfile::tempdir().unwrap();
    let token = "test-ret-token".to_string();
    let server = RetrievalIpcServer::bind_with_token(Arc::new(FakeRetrievalHandler), token.clone())
        .await
        .expect("bind retrieval ipc");
    let ret_addr = server.addr().to_string();

    let db_path = dir.path().join(".litecode").join("sessions.db");
    let (sid_active, _sid_past) = seed_sessions_db(&db_path);

    let mut h = Harness::spawn(
        dir.path(),
        &[
            "--retrieval-ipc",
            &ret_addr,
            "--sessions-db",
            db_path.to_str().unwrap(),
        ],
        Some(&token),
    )
    .await;
    h.init().await;

    h.send(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
        .await;
    let list = h.recv().await;
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["code_search", "session_search"]);

    // Exercise code_search with limit clamping
    h.send(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "code_search",
            "arguments": { "query": "compute answer", "limit": 99 }
        }
    }))
    .await;
    let cs = h.recv().await;
    let sc = &cs["result"]["structuredContent"];
    assert_eq!(sc["hits"][0]["path"], "src/lib.rs");
    assert_eq!(sc["hits"][0]["snippet"], "pub fn answer() -> i32 { 42 }");
    assert_eq!(sc["clamped"][0]["applied"], 30);

    // Exercise session_search with _meta.session_id: archived row searchable, live window excluded
    h.send(&json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "session_search",
            "arguments": { "query": "ARCHIVED_COMPACT_TOKEN" },
            "_meta": { "session_id": sid_active }
        }
    }))
    .await;
    let ss = h.recv().await;
    let ssc = &ss["result"]["structuredContent"];
    assert_eq!(ssc["total"], 1, "ss={ss}");

    h.send(&json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "session_search",
            "arguments": { "query": "LIVE_WINDOW_TOKEN" },
            "_meta": { "session_id": sid_active }
        }
    }))
    .await;
    let ss_live = h.recv().await;
    assert_eq!(ss_live["result"]["structuredContent"]["total"], 0);

    h.shutdown().await;
    server.shutdown();
}

fn seed_sessions_db(db_path: &Path) -> (String, String) {
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let conn = Connection::open(db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE sessions (
            id TEXT PRIMARY KEY,
            project TEXT NOT NULL,
            agent_id TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            trashed_at INTEGER
        );
        CREATE TABLE transcript_items (
            session_id TEXT NOT NULL,
            seq INTEGER NOT NULL,
            item_type TEXT NOT NULL,
            kind TEXT NOT NULL,
            body TEXT,
            body_ref TEXT,
            created_at INTEGER NOT NULL,
            event_type TEXT NOT NULL,
            surface_op TEXT NOT NULL,
            state TEXT NOT NULL DEFAULT 'final',
            PRIMARY KEY (session_id, seq)
        );",
    )
    .unwrap();

    let now = chrono::Utc::now().timestamp_millis();
    let sid_active = "01JACTIVE00000000000000AAA1".to_string();
    let sid_past = "01JPAST0000000000000000BBB2".to_string();

    conn.execute(
        "INSERT INTO sessions (id, project, agent_id, created_at, updated_at, trashed_at)
         VALUES (?1, '/proj', 'default', ?2, ?3, NULL)",
        rusqlite::params![&sid_active, now - 60_000, now - 10_000],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO sessions (id, project, agent_id, created_at, updated_at, trashed_at)
         VALUES (?1, '/proj', 'default', ?2, ?3, NULL)",
        rusqlite::params![&sid_past, now - 120_000, now - 30_000],
    )
    .unwrap();

    let user_msg = |text: &str| {
        json!({
            "type": "message",
            "role": "user",
            "content": [{ "type": "input_text", "text": text }]
        })
        .to_string()
    };

    // Active session: seq 1 archived via compact replace, seq 3 live on surface.
    conn.execute(
        "INSERT INTO transcript_items (session_id, seq, item_type, kind, body, created_at, event_type, surface_op)
         VALUES (?1, 1, 'message', 'item/user', ?2, ?3, 'item', 'append')",
        rusqlite::params![&sid_active, user_msg("ARCHIVED_COMPACT_TOKEN old decision"), now - 50_000],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO transcript_items (session_id, seq, item_type, kind, body, created_at, event_type, surface_op)
         VALUES (?1, 2, 'compacted', 'compacted', ?2, ?3, 'compacted', '{\"op\":\"replace\",\"start\":1,\"end\":1}')",
        rusqlite::params![
            &sid_active,
            json!({ "from": 1, "to": 2, "summary": "[summary] earlier work" }).to_string(),
            now - 40_000
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO transcript_items (session_id, seq, item_type, kind, body, created_at, event_type, surface_op)
         VALUES (?1, 3, 'message', 'item/user', ?2, ?3, 'item', 'append')",
        rusqlite::params![&sid_active, user_msg("LIVE_WINDOW_TOKEN still visible"), now - 10_000],
    )
    .unwrap();

    // Past session: normal multiline user item + echo tool_call/tool_result pair.
    conn.execute(
        "INSERT INTO transcript_items (session_id, seq, item_type, kind, body, created_at, event_type, surface_op)
         VALUES (?1, 1, 'message', 'item/user', ?2, ?3, 'item', 'append')",
        rusqlite::params![
            &sid_past,
            user_msg("header line\nPAST_ORIGIN_MARKER exact match here\ntrailer line"),
            now - 100_000
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO transcript_items (session_id, seq, item_type, kind, body, created_at, event_type, surface_op)
         VALUES (?1, 2, 'function_call', 'item/tool_call', ?2, ?3, 'item', 'append')",
        rusqlite::params![
            &sid_past,
            json!({
                "type": "function_call",
                "call_id": "call-echo-1",
                "name": "session_search",
                "arguments": "{\"query\":\"ECHO_ONLY_TOKEN\"}"
            })
            .to_string(),
            now - 90_000
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO transcript_items (session_id, seq, item_type, kind, body, created_at, event_type, surface_op)
         VALUES (?1, 3, 'function_call_output', 'item/tool_result', ?2, ?3, 'item', 'append')",
        rusqlite::params![
            &sid_past,
            json!({
                "type": "function_call_output",
                "call_id": "call-echo-1",
                "output": "ECHO_COPY_ONLY_PAYLOAD copied from another session"
            })
            .to_string(),
            now - 89_000
        ],
    )
    .unwrap();

    (sid_active, sid_past)
}
