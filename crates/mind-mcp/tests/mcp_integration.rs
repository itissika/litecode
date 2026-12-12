use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as TokioBufReader, duplex};

use mind_mcp::mcp::resources::{
    URI_KNOWLEDGE_INDEX, URI_MEMORY_CURRENT, URI_PLAN_ACTIVE, URI_TODO_CURRENT,
};
use mind_mcp::mcp::server::{McpServer, ServerConfig};
use mind_mcp::memory::{
    MEMORY_MAX_ENTRIES, MEMORY_MAX_TEXT_CHARS, MEMORY_MAX_TOTAL_CHARS, MemoryUpsertRequest,
    SessionMemory,
};

struct Harness {
    writer: tokio::io::DuplexStream,
    reader: TokioBufReader<tokio::io::DuplexStream>,
    server_task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Harness {
    fn spawn(cfg: ServerConfig) -> Self {
        let (c2s_client, c2s_server) = duplex(256 * 1024);
        let (s2c_server, s2c_client) = duplex(256 * 1024);
        let server = McpServer::new(cfg);
        let server_task = tokio::spawn(async move {
            server
                .serve(TokioBufReader::new(c2s_server), s2c_server)
                .await
        });
        Self {
            writer: c2s_client,
            reader: TokioBufReader::new(s2c_client),
            server_task,
        }
    }

    async fn send(&mut self, msg: Value) {
        let mut line = serde_json::to_string(&msg).unwrap();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    async fn recv(&mut self) -> Value {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(5), self.reader.read_line(&mut line))
            .await
            .expect("timed out waiting for server frame")
            .unwrap();
        assert!(n > 0, "server closed output stream unexpectedly");
        serde_json::from_str(line.trim()).unwrap()
    }

    async fn recv_until_id(&mut self, expected_id: i64) -> (Value, Vec<Value>) {
        let mut extras = Vec::new();
        loop {
            let msg = self.recv().await;
            if msg.get("id").and_then(Value::as_i64) == Some(expected_id)
                && (msg.get("result").is_some() || msg.get("error").is_some())
            {
                return (msg, extras);
            }
            extras.push(msg);
        }
    }

    async fn initialize(&mut self, caps: Value) -> Value {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": caps,
                "clientInfo": { "name": "test-client", "version": "1.0" }
            }
        }))
        .await;
        let (resp, _) = self.recv_until_id(1).await;
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        }))
        .await;
        resp
    }

    async fn shutdown(self) {
        drop(self.writer);
        tokio::time::timeout(Duration::from_secs(5), self.server_task)
            .await
            .expect("server_task failed to exit cleanly on EOF")
            .unwrap()
            .unwrap();
    }
}

fn base_config(ws: &Path) -> ServerConfig {
    ServerConfig {
        workspace_root: ws.to_path_buf(),
        session_id: Some("sess-alpha-0001".into()),
        sessions_db: None,
        state_dir: None,
        embed_ipc: None,
        embed_token: None,
    }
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

#[test]
fn unit_memory_contract_limits_and_dedup() {
    let mut mem = SessionMemory::default();
    let r1 = mem.apply_upsert(
        &[MemoryUpsertRequest {
            id: None,
            text: "use pnpm".into(),
        }],
        1,
    );
    assert_eq!(r1.added, ["m1"]);

    let r2 = mem.apply_upsert(
        &[MemoryUpsertRequest {
            id: None,
            text: "  USE PNPM  ".into(),
        }],
        2,
    );
    assert!(r2.added.is_empty());
    assert_eq!(r2.updated, ["m1"]);

    let too_long = "x".repeat(MEMORY_MAX_TEXT_CHARS + 1);
    let r3 = mem.apply_upsert(
        &[
            MemoryUpsertRequest {
                id: None,
                text: " ".into(),
            },
            MemoryUpsertRequest {
                id: None,
                text: too_long,
            },
        ],
        3,
    );
    assert_eq!(r3.rejected.len(), 2);
    assert_eq!(r3.rejected[0].reason, "empty_text");
    assert_eq!(r3.rejected[1].reason, "text_too_long");

    let mut full = SessionMemory::default();
    let batch: Vec<_> = (0..=MEMORY_MAX_ENTRIES)
        .map(|i| MemoryUpsertRequest {
            id: None,
            text: format!("note {i}"),
        })
        .collect();
    let rf = full.apply_upsert(&batch, 1);
    assert_eq!(rf.added.len(), MEMORY_MAX_ENTRIES);
    assert_eq!(rf.rejected[0].reason, "limit_exceeded");

    let mut char_cap = SessionMemory::default();
    let batch2: Vec<_> = (0..21)
        .map(|i| MemoryUpsertRequest {
            id: None,
            text: format!("{i:0>200}"),
        })
        .collect();
    let rc = char_cap.apply_upsert(&batch2, 1);
    assert_eq!(char_cap.total_chars(), MEMORY_MAX_TOTAL_CHARS);
    assert_eq!(rc.rejected[0].reason, "limit_exceeded");
}

#[tokio::test]
async fn initialize_tools_list_and_resources_list_conformance() {
    let ws = TempDir::new().unwrap();
    let mut h = Harness::spawn(base_config(ws.path()));
    let init = h.initialize(json!({})).await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["capabilities"]["resources"]["subscribe"], true);

    h.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }))
        .await;
    let (tools_resp, _) = h.recv_until_id(2).await;
    let tools = tools_resp["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
        "knowledge_list",
        "knowledge_check",
        "knowledge_refs",
        "knowledge_create",
        "plan_create",
        "plan_finish",
        "todo_write",
        "memory_list",
        "memory_upsert",
        "memory_delete",
        "ask_user",
        "session_search",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
    for t in tools {
        assert!(t["inputSchema"].is_object());
        assert!(t["outputSchema"].is_object());
        assert!(t["annotations"]["readOnlyHint"].is_boolean());
    }

    h.send(json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list", "params": {} }))
        .await;
    let (res_resp, _) = h.recv_until_id(3).await;
    let uris: Vec<&str> = res_resp["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert_eq!(
        uris,
        vec![
            URI_TODO_CURRENT,
            URI_PLAN_ACTIVE,
            URI_MEMORY_CURRENT,
            URI_KNOWLEDGE_INDEX
        ]
    );
    h.shutdown().await;
}

#[tokio::test]
async fn todo_and_memory_push_resource_updated_notifications() {
    let ws = TempDir::new().unwrap();
    let mut h = Harness::spawn(base_config(ws.path()));
    h.initialize(json!({})).await;

    // Subscribe to todo & memory resources.
    h.send(json!({ "jsonrpc": "2.0", "id": 10, "method": "resources/subscribe", "params": { "uri": URI_TODO_CURRENT } })).await;
    let (sub1, _) = h.recv_until_id(10).await;
    assert!(sub1.get("result").is_some());

    h.send(json!({ "jsonrpc": "2.0", "id": 11, "method": "resources/subscribe", "params": { "uri": URI_MEMORY_CURRENT } })).await;
    let (sub2, _) = h.recv_until_id(11).await;
    assert!(sub2.get("result").is_some());

    // Write todos -> pushes notifications/resources/updated.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "tools/call",
        "params": {
            "name": "todo_write",
            "arguments": {
                "todos": [
                    { "content": "design schema", "status": "completed" },
                    { "content": "implement server", "status": "in_progress" }
                ]
            }
        }
    }))
    .await;
    let (call_resp, extras) = h.recv_until_id(12).await;
    let sc = &call_resp["result"]["structuredContent"];
    assert_eq!(sc["total"], 2);
    assert_eq!(sc["cleared"], false);
    assert!(
        extras.iter().any(|m| {
            m["method"] == "notifications/resources/updated"
                && m["params"]["uri"] == URI_TODO_CURRENT
        }),
        "expected resource updated notification, got {extras:?}"
    );

    // Read resource back.
    h.send(json!({ "jsonrpc": "2.0", "id": 13, "method": "resources/read", "params": { "uri": URI_TODO_CURRENT } })).await;
    let (read_resp, _) = h.recv_until_id(13).await;
    let body: Value =
        serde_json::from_str(read_resp["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["todos"].as_array().unwrap().len(), 2);

    // Complete all todos -> auto-clear!
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 14,
        "method": "tools/call",
        "params": {
            "name": "todo_write",
            "arguments": {
                "todos": [
                    { "content": "design schema", "status": "completed" },
                    { "content": "implement server", "status": "completed" }
                ]
            }
        }
    }))
    .await;
    let (clear_resp, extras2) = h.recv_until_id(14).await;
    assert_eq!(clear_resp["result"]["structuredContent"]["cleared"], true);
    assert!(
        extras2
            .iter()
            .any(|m| m["params"]["uri"] == URI_TODO_CURRENT)
    );

    h.send(json!({ "jsonrpc": "2.0", "id": 15, "method": "resources/read", "params": { "uri": URI_TODO_CURRENT } })).await;
    let (read_cleared, _) = h.recv_until_id(15).await;
    let body2: Value =
        serde_json::from_str(read_cleared["result"]["contents"][0]["text"].as_str().unwrap())
            .unwrap();
    assert!(body2["todos"].as_array().unwrap().is_empty());

    // Memory upsert -> pushes notification, then unsubscribe silences subsequent delete.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 16,
        "method": "tools/call",
        "params": {
            "name": "memory_upsert",
            "arguments": { "entries": [{ "text": "always run cargo test" }] }
        }
    }))
    .await;
    let (mem_up, extras3) = h.recv_until_id(16).await;
    assert_eq!(mem_up["result"]["structuredContent"]["added"], json!(["m1"]));
    assert!(
        extras3
            .iter()
            .any(|m| m["params"]["uri"] == URI_MEMORY_CURRENT)
    );

    h.send(json!({ "jsonrpc": "2.0", "id": 17, "method": "resources/unsubscribe", "params": { "uri": URI_MEMORY_CURRENT } })).await;
    let _ = h.recv_until_id(17).await;

    h.send(json!({
        "jsonrpc": "2.0",
        "id": 18,
        "method": "tools/call",
        "params": {
            "name": "memory_delete",
            "arguments": { "ids": ["m1"] }
        }
    }))
    .await;
    let (mem_del, extras4) = h.recv_until_id(18).await;
    assert_eq!(
        mem_del["result"]["structuredContent"]["deleted"],
        json!(["m1"])
    );
    assert!(
        !extras4
            .iter()
            .any(|m| m["params"]["uri"] == URI_MEMORY_CURRENT),
        "unsubscribed URI must not notify"
    );

    h.shutdown().await;
}

#[tokio::test]
async fn plan_create_and_ask_user_elicitation_roundtrip_and_cancel() {
    let ws = TempDir::new().unwrap();
    let mut h = Harness::spawn(base_config(ws.path()));
    h.initialize(json!({ "elicitation": {} })).await;

    h.send(json!({ "jsonrpc": "2.0", "id": 20, "method": "resources/subscribe", "params": { "uri": URI_PLAN_ACTIVE } })).await;
    let _ = h.recv_until_id(20).await;

    // 1. plan_create declined -> no file created.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 21,
        "method": "tools/call",
        "params": { "name": "plan_create", "arguments": { "summary": "risky rewrite" } }
    }))
    .await;
    let elicit_req = h.recv().await;
    assert_eq!(elicit_req["method"], "elicitation/create");
    h.send(json!({
        "jsonrpc": "2.0",
        "id": elicit_req["id"],
        "result": {
            "action": "accept",
            "content": { "approved": false, "opinion": "too broad" }
        }
    }))
    .await;
    let (rej_resp, _) = h.recv_until_id(21).await;
    assert_eq!(rej_resp["result"]["structuredContent"]["approved"], false);
    assert_eq!(
        rej_resp["result"]["structuredContent"]["opinion"],
        "too broad"
    );
    assert!(!ws.path().join(".litecode/plan").exists());

    // 2. plan_create approved -> file created + resource updated.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 22,
        "method": "tools/call",
        "params": { "name": "plan_create", "arguments": { "summary": "add mind-mcp" } }
    }))
    .await;
    let elicit_req2 = h.recv().await;
    assert_eq!(elicit_req2["method"], "elicitation/create");
    h.send(json!({
        "jsonrpc": "2.0",
        "id": elicit_req2["id"],
        "result": {
            "action": "accept",
            "content": { "approved": true, "opinion": "ship it" }
        }
    }))
    .await;
    let (ok_resp, extras) = h.recv_until_id(22).await;
    assert_eq!(ok_resp["result"]["structuredContent"]["approved"], true);
    let rel_path = ok_resp["result"]["structuredContent"]["plan_path"]
        .as_str()
        .unwrap();
    assert!(ws.path().join(rel_path).is_file());
    assert!(extras.iter().any(|m| m["params"]["uri"] == URI_PLAN_ACTIVE));

    // Read mind://plan/active.
    h.send(json!({ "jsonrpc": "2.0", "id": 23, "method": "resources/read", "params": { "uri": URI_PLAN_ACTIVE } })).await;
    let (plan_read, _) = h.recv_until_id(23).await;
    let plan_json: Value =
        serde_json::from_str(plan_read["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(plan_json["active_plan"]["path"], rel_path);

    // Finish plan.
    h.send(json!({ "jsonrpc": "2.0", "id": 24, "method": "tools/call", "params": { "name": "plan_finish", "arguments": {} } })).await;
    let (fin_resp, extras_fin) = h.recv_until_id(24).await;
    assert_eq!(fin_resp["result"]["structuredContent"]["cleared"], true);
    assert!(
        extras_fin
            .iter()
            .any(|m| m["params"]["uri"] == URI_PLAN_ACTIVE)
    );

    // 3. ask_user roundtrip with single-select + free text.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 25,
        "method": "tools/call",
        "params": {
            "name": "ask_user",
            "arguments": {
                "summary": "Pick storage",
                "questions": [{
                    "id": "db",
                    "prompt": "Which database?",
                    "options": [
                        { "id": "sqlite", "label": "SQLite" },
                        { "id": "pg", "label": "PostgreSQL" }
                    ]
                }]
            }
        }
    }))
    .await;
    let ask_req = h.recv().await;
    assert_eq!(ask_req["method"], "elicitation/create");
    h.send(json!({
        "jsonrpc": "2.0",
        "id": ask_req["id"],
        "result": {
            "action": "accept",
            "content": { "db": "sqlite", "db__free_text": "WAL mode" }
        }
    }))
    .await;
    let (ask_resp, _) = h.recv_until_id(25).await;
    let asc = &ask_resp["result"]["structuredContent"];
    assert_eq!(asc["outcome"], "answered");
    assert_eq!(asc["answers"][0]["selected"], json!(["sqlite"]));
    assert_eq!(asc["answers"][0]["free_text"], "WAL mode");

    // 4. notifications/cancelled cancels an in-flight ask_user without killing server.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 26,
        "method": "tools/call",
        "params": {
            "name": "ask_user",
            "arguments": {
                "questions": [{
                    "id": "q",
                    "prompt": "Wait forever?",
                    "options": [{ "id": "a", "label": "A" }, { "id": "b", "label": "B" }]
                }]
            }
        }
    }))
    .await;
    let pending_elicit = h.recv().await;
    assert_eq!(pending_elicit["method"], "elicitation/create");
    h.send(json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": 26, "reason": "user aborted" }
    }))
    .await;

    // Server must remain alive and respond to ping immediately.
    h.send(json!({ "jsonrpc": "2.0", "id": 27, "method": "ping", "params": {} }))
        .await;
    let (pong, _) = h.recv_until_id(27).await;
    assert_eq!(pong["result"], json!({}));

    h.shutdown().await;
}

#[tokio::test]
async fn elicitation_fallback_when_client_lacks_capability() {
    let ws = TempDir::new().unwrap();
    let mut h = Harness::spawn(base_config(ws.path()));
    h.initialize(json!({})).await;

    h.send(json!({
        "jsonrpc": "2.0",
        "id": 30,
        "method": "tools/call",
        "params": {
            "name": "ask_user",
            "arguments": {
                "questions": [{
                    "id": "q",
                    "prompt": "Pick one",
                    "options": [{ "id": "a", "label": "A" }, { "id": "b", "label": "B" }]
                }]
            }
        }
    }))
    .await;
    let (ask_resp, _) = h.recv_until_id(30).await;
    assert_eq!(ask_resp["result"]["isError"], false);
    assert_eq!(
        ask_resp["result"]["structuredContent"]["outcome"],
        "unsupported"
    );

    h.send(json!({
        "jsonrpc": "2.0",
        "id": 31,
        "method": "tools/call",
        "params": { "name": "plan_create", "arguments": { "summary": "fallback plan" } }
    }))
    .await;
    let (plan_resp, _) = h.recv_until_id(31).await;
    assert_eq!(plan_resp["result"]["structuredContent"]["approved"], true);
    assert_eq!(
        plan_resp["result"]["structuredContent"]["fallback"],
        "no_elicitation"
    );
    let p = plan_resp["result"]["structuredContent"]["plan_path"]
        .as_str()
        .unwrap();
    assert!(ws.path().join(p).is_file());

    h.shutdown().await;
}

#[tokio::test]
async fn knowledge_tools_validate_symbols_lines_refs_and_push_updates() {
    let ws = TempDir::new().unwrap();
    std::fs::create_dir_all(ws.path().join("src")).unwrap();
    std::fs::write(
        ws.path().join("src/store.rs"),
        "pub struct Store;\nimpl Store {\n    pub fn save(&self) {}\n}\n",
    )
    .unwrap();
    std::fs::create_dir_all(ws.path().join("knowledge/arch")).unwrap();
    std::fs::write(
        ws.path().join("knowledge/arch/store.md"),
        "```node\nnode : store\nstatus : enabled\nsummary : Store invariants\n```\n\n\
         Valid symbol [Store.save](src/store.rs#Store::save), valid lines [L1-L4](src/store.rs#L1-L4), \
         bad symbol [missing](src/store.rs#Store::ghost), bad line [L99](src/store.rs#L99), \
         and missing node [nope](knowledge/arch/nope.md).\n",
    )
    .unwrap();

    let mut h = Harness::spawn(base_config(ws.path()));
    h.initialize(json!({})).await;

    h.send(json!({ "jsonrpc": "2.0", "id": 40, "method": "resources/subscribe", "params": { "uri": URI_KNOWLEDGE_INDEX } })).await;
    let _ = h.recv_until_id(40).await;

    h.send(json!({
        "jsonrpc": "2.0",
        "id": 41,
        "method": "tools/call",
        "params": { "name": "knowledge_check", "arguments": {} }
    }))
    .await;
    let (chk, _) = h.recv_until_id(41).await;
    let issues = chk["result"]["structuredContent"]["issues"]
        .as_array()
        .unwrap();
    let codes: Vec<&str> = issues
        .iter()
        .map(|i| i["code"].as_str().unwrap())
        .collect();
    assert!(codes.contains(&"missing_symbol"), "codes={codes:?}");
    assert!(codes.contains(&"line_out_of_range"), "codes={codes:?}");
    assert!(codes.contains(&"missing_file"), "codes={codes:?}");
    // Valid symbol Store.save & valid lines L1-L4 must NOT report issues.
    assert_eq!(issues.len(), 3, "issues={issues:?}");

    // knowledge_create pushes resource updated notification.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 42,
        "method": "tools/call",
        "params": {
            "name": "knowledge_create",
            "arguments": {
                "key": "auth-flow",
                "folder": "knowledge/arch",
                "summary": "Auth flow",
                "body": "Links [store](knowledge/arch/store.md)."
            }
        }
    }))
    .await;
    let (cr, extras) = h.recv_until_id(42).await;
    assert_eq!(
        cr["result"]["structuredContent"]["path"],
        "knowledge/arch/auth-flow.md"
    );
    assert!(
        extras
            .iter()
            .any(|m| m["params"]["uri"] == URI_KNOWLEDGE_INDEX)
    );

    // knowledge_refs verifies incoming/outgoing links.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 43,
        "method": "tools/call",
        "params": { "name": "knowledge_refs", "arguments": { "key": "store" } }
    }))
    .await;
    let (refs, _) = h.recv_until_id(43).await;
    assert_eq!(
        refs["result"]["structuredContent"]["incoming"][0]["key"],
        "auth-flow"
    );

    h.shutdown().await;
}

#[tokio::test]
async fn session_search_readonly_sqlite_active_exclude_echo_filter_and_embed_attach() {
    let ws = TempDir::new().unwrap();
    let db_path = ws.path().join(".litecode").join("sessions.db");
    let (sid_active, _sid_past) = seed_sessions_db(&db_path);

    let mut cfg = base_config(ws.path());
    cfg.session_id = Some(sid_active.clone());
    cfg.sessions_db = Some(db_path.clone());
    let mut h = Harness::spawn(cfg);
    h.initialize(json!({})).await;

    // 1. Archived row in active session is searchable.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 50,
        "method": "tools/call",
        "params": { "name": "session_search", "arguments": { "query": "ARCHIVED_COMPACT_TOKEN" } }
    }))
    .await;
    let (r1, _) = h.recv_until_id(50).await;
    let sc1 = &r1["result"]["structuredContent"];
    assert_eq!(sc1["semantic"], false);
    assert_eq!(sc1["total"], 1);
    assert!(
        sc1["hits"][0]["summary"]
            .as_str()
            .unwrap()
            .contains("ARCHIVED_COMPACT_TOKEN")
    );

    // 2. Live window row in active session is EXCLUDED.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 51,
        "method": "tools/call",
        "params": { "name": "session_search", "arguments": { "query": "LIVE_WINDOW_TOKEN" } }
    }))
    .await;
    let (r2, _) = h.recv_until_id(51).await;
    assert_eq!(r2["result"]["structuredContent"]["total"], 0);

    // 3. Echo tool_result payload is FILTERED OUT.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 52,
        "method": "tools/call",
        "params": { "name": "session_search", "arguments": { "query": "ECHO_COPY_ONLY_PAYLOAD" } }
    }))
    .await;
    let (r3, _) = h.recv_until_id(52).await;
    assert_eq!(r3["result"]["structuredContent"]["total"], 0);

    // 4. Multiline line number alignment + limit clamp.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 53,
        "method": "tools/call",
        "params": {
            "name": "session_search",
            "arguments": { "query": "PAST_ORIGIN_MARKER", "limit": 500 }
        }
    }))
    .await;
    let (r4, _) = h.recv_until_id(53).await;
    let sc4 = &r4["result"]["structuredContent"];
    assert_eq!(sc4["total"], 1);
    // Line 1 = header `[s1 user]`, line 2 = `header line`, line 3 = `PAST_ORIGIN_MARKER...`.
    assert_eq!(sc4["hits"][0]["line"], 3);
    assert_eq!(sc4["clamped"][0]["parameter"], "limit");
    assert_eq!(sc4["clamped"][0]["applied"], 50);

    // 5. own_session restricts to calling session only.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 54,
        "method": "tools/call",
        "params": {
            "name": "session_search",
            "arguments": { "query": "PAST_ORIGIN_MARKER", "own_session": true }
        }
    }))
    .await;
    let (r5, _) = h.recv_until_id(54).await;
    assert_eq!(r5["result"]["structuredContent"]["total"], 0);

    h.shutdown().await;

    // 6. Optional EmbedBroker TCP attach -> semantic: true + `sem` hit.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let broker_thread = std::thread::spawn(move || {
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let req: Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(req["token"], "secret-tok");
            let resp = match req["method"].as_str().unwrap() {
                "handshake" => json!({
                    "kind": "handshake",
                    "info": {
                        "embedder_id": "mock-embed",
                        "inference_device": "cpu",
                        "pipeline_version": 1
                    }
                }),
                "embed_batch" => {
                    let texts = req["texts"].as_array().unwrap();
                    let vecs: Vec<Vec<f32>> = texts
                        .iter()
                        .map(|t| {
                            let s = t.as_str().unwrap();
                            if s.contains("semantic concept") || s.contains("PAST_ORIGIN_MARKER") {
                                vec![1.0, 0.0, 0.0]
                            } else {
                                vec![0.0, 1.0, 0.0]
                            }
                        })
                        .collect();
                    json!({ "kind": "embeddings", "vectors": vecs })
                }
                _ => json!({ "kind": "error", "message": "unknown" }),
            };
            let mut out = serde_json::to_string(&resp).unwrap();
            out.push('\n');
            stream.write_all(out.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
    });

    let mut sem_cfg = base_config(ws.path());
    sem_cfg.session_id = Some(sid_active);
    sem_cfg.sessions_db = Some(db_path);
    sem_cfg.embed_ipc = Some(addr);
    sem_cfg.embed_token = Some("secret-tok".into());
    let mut h_sem = Harness::spawn(sem_cfg);
    h_sem.initialize(json!({})).await;

    h_sem
        .send(json!({
            "jsonrpc": "2.0",
            "id": 55,
            "method": "tools/call",
            "params": { "name": "session_search", "arguments": { "query": "semantic concept" } }
        }))
        .await;
    let (r6, _) = h_sem.recv_until_id(55).await;
    let sc6 = &r6["result"]["structuredContent"];
    assert_eq!(sc6["semantic"], true);
    assert_eq!(sc6["total"], 1);
    assert_eq!(sc6["hits"][0]["via"], "sem");
    assert!(
        sc6["hits"][0]["summary"]
            .as_str()
            .unwrap()
            .contains("header line")
            || sc6["hits"][0]["summary"]
                .as_str()
                .unwrap()
                .contains("PAST_ORIGIN_MARKER")
    );

    h_sem.shutdown().await;
    let _ = broker_thread.join();
}

#[tokio::test]
async fn roots_list_dynamically_updates_workspace() {
    let ws1 = TempDir::new().unwrap();
    let ws2 = TempDir::new().unwrap();
    std::fs::create_dir_all(ws2.path().join("knowledge")).unwrap();
    std::fs::write(
        ws2.path().join("knowledge/from-root2.md"),
        "```node\nnode : from-root2\nstatus : enabled\nsummary : From root 2\n```\n\nBody.\n",
    )
    .unwrap();

    let mut h = Harness::spawn(base_config(ws1.path()));
    h.initialize(json!({ "roots": { "listChanged": true } })).await;

    let roots_req = h.recv().await;
    assert_eq!(roots_req["method"], "roots/list");
    let root2_uri = url::Url::from_directory_path(ws2.path()).unwrap().to_string();
    h.send(json!({
        "jsonrpc": "2.0",
        "id": roots_req["id"],
        "result": { "roots": [{ "uri": root2_uri, "name": "ws2" }] }
    }))
    .await;

    h.send(json!({
        "jsonrpc": "2.0",
        "id": 60,
        "method": "tools/call",
        "params": { "name": "knowledge_list", "arguments": {} }
    }))
    .await;
    let (list_resp, _) = h.recv_until_id(60).await;
    assert_eq!(list_resp["result"]["structuredContent"]["total"], 1);
    assert_eq!(
        list_resp["result"]["structuredContent"]["nodes"][0]["key"],
        "from-root2"
    );

    h.shutdown().await;
}

#[tokio::test]
async fn real_stdio_binary_end_to_end() {
    let ws = TempDir::new().unwrap();
    let bin = env!("CARGO_BIN_EXE_mind-mcp");
    let mut child = tokio::process::Command::new(bin)
        .arg("--workspace")
        .arg(ws.path())
        .arg("--session-id")
        .arg("stdio-e2e")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mind-mcp");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = TokioBufReader::new(child.stdout.take().unwrap());

    async fn send(stdin: &mut tokio::process::ChildStdin, val: Value) {
        let mut line = serde_json::to_string(&val).unwrap();
        line.push('\n');
        stdin.write_all(line.as_bytes()).await.unwrap();
        stdin.flush().await.unwrap();
    }

    async fn recv(stdout: &mut TokioBufReader<tokio::process::ChildStdout>) -> Value {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(5), stdout.read_line(&mut line))
            .await
            .expect("timeout")
            .unwrap();
        assert!(n > 0);
        serde_json::from_str(line.trim()).unwrap()
    }

    send(
        &mut stdin,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "e2e", "version": "1" } }
        }),
    )
    .await;
    let init = recv(&mut stdout).await;
    assert_eq!(init["result"]["serverInfo"]["name"], "mind-mcp");

    send(
        &mut stdin,
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized", "params": {} }),
    )
    .await;
    send(
        &mut stdin,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "resources/subscribe", "params": { "uri": URI_TODO_CURRENT } }),
    )
    .await;
    let sub = recv(&mut stdout).await;
    assert_eq!(sub["id"], 2);

    send(
        &mut stdin,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "todo_write",
                "arguments": { "todos": [{ "content": "verify binary", "status": "pending" }] }
            }
        }),
    )
    .await;
    let f1 = recv(&mut stdout).await;
    let f2 = recv(&mut stdout).await;
    let frames = [f1, f2];
    assert!(
        frames
            .iter()
            .any(|f| f.get("method").and_then(Value::as_str)
                == Some("notifications/resources/updated")),
        "expected resource notification, got {frames:?}"
    );
    assert!(
        frames
            .iter()
            .any(|f| f.get("id").and_then(Value::as_i64) == Some(3)),
        "expected tool response, got {frames:?}"
    );

    drop(stdin);
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("child exit timeout")
        .unwrap();
    assert!(status.success(), "mind-mcp exited with {status}");
}


#[tokio::test]
async fn multi_session_meta_session_id_isolation() {
    let dir = TempDir::new().unwrap();
    let mut h = Harness::spawn(base_config(dir.path()));
    h.initialize(json!({})).await;

    for uri in [
        "mind://sessions/sess-alpha/todo",
        "mind://sessions/sess-alpha/memory",
        "mind://sessions/sess-beta/todo",
        "mind://sessions/sess-beta/memory",
    ] {
        h.send(json!({
            "jsonrpc": "2.0",
            "id": 100,
            "method": "resources/subscribe",
            "params": { "uri": uri }
        }))
        .await;
        let _ = h.recv_until_id(100).await;
    }

    // Write distinct todos & memories for sess-alpha and sess-beta concurrently.
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 101,
        "method": "tools/call",
        "params": {
            "name": "todo_write",
            "arguments": { "todos": [{ "content": "alpha task", "status": "in_progress" }] },
            "_meta": { "session_id": "sess-alpha" }
        }
    }))
    .await;
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 102,
        "method": "tools/call",
        "params": {
            "name": "todo_write",
            "arguments": { "todos": [{ "content": "beta task", "status": "pending" }] },
            "_meta": { "session_id": "sess-beta" }
        }
    }))
    .await;
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 103,
        "method": "tools/call",
        "params": {
            "name": "memory_upsert",
            "arguments": { "entries": [{ "text": "alpha-only secret" }] },
            "_meta": { "session_id": "sess-alpha" }
        }
    }))
    .await;
    h.send(json!({
        "jsonrpc": "2.0",
        "id": 104,
        "method": "tools/call",
        "params": {
            "name": "memory_upsert",
            "arguments": { "entries": [{ "text": "beta-only secret" }] },
            "_meta": { "session_id": "sess-beta" }
        }
    }))
    .await;

    let mut seen_ids = std::collections::HashSet::new();
    let mut notified_uris = std::collections::HashSet::new();
    while seen_ids.len() < 4 {
        let f = h.recv().await;
        if let Some(id) = f.get("id").and_then(Value::as_i64) {
            assert_eq!(f["result"]["isError"], false, "tool {id} failed: {f}");
            seen_ids.insert(id);
        } else if f.get("method").and_then(Value::as_str) == Some("notifications/resources/updated") {
            if let Some(u) = f["params"]["uri"].as_str() {
                notified_uris.insert(u.to_string());
            }
        }
    }

    // Verify resources/read returns strictly isolated per-session state.
    for (req_id, uri, must_have, must_not_have) in [
        (201, "mind://sessions/sess-alpha/todo", "alpha task", "beta task"),
        (202, "mind://sessions/sess-beta/todo", "beta task", "alpha task"),
        (203, "mind://sessions/sess-alpha/memory", "alpha-only secret", "beta-only secret"),
        (204, "mind://sessions/sess-beta/memory", "beta-only secret", "alpha-only secret"),
    ] {
        h.send(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "resources/read",
            "params": { "uri": uri }
        }))
        .await;
        let (resp, _) = h.recv_until_id(req_id).await;
        let text = resp["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(text.contains(must_have), "{uri} missing '{must_have}': {text}");
        assert!(!text.contains(must_not_have), "{uri} leaked '{must_not_have}': {text}");
    }

    h.shutdown().await;
}
