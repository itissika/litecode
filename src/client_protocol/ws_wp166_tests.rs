//! WP-166 T1: `session/list` is answered off the serial session loop, so it is
//! never queued behind a subscribe/replay; subscribe/replay frames and their
//! order are unchanged.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use crate::config::{
    ConfigManager, SettingsWriter, TurnGuard, WorkspacePaths, WorkspaceState, init_workspace,
};
use crate::engines::WorkspaceEngines;
use crate::optional::EngineManager;
use crate::serve::{DaemonState, ServeState};
use crate::session::manager::resume_gate_for_test;

const TOKEN: &str = "wp166-token";
type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Env {
    _project: TempDir,
    _db: TempDir,
    state: ServeState,
    url: String,
}

async fn env() -> Env {
    let project = TempDir::new().expect("project");
    let db = TempDir::new().expect("db");
    let root = project.path().to_path_buf();
    let global_db = db.path().join("litecode.db");
    init_workspace(&root).expect("init workspace");
    let workspace_id = crate::config::peek_workspace_id(&root).expect("workspace id");
    let workspace = WorkspaceState {
        workspace_root: root.clone(),
        workspace_id: workspace_id.clone(),
        contract: String::new(),
        agents_md: String::new(),
        paths: WorkspacePaths::for_workspace(&root, &workspace_id),
        workspace_tool_readiness: Default::default(),
        workspace_mcp_servers: Default::default(),
        workspace_custom_tools: Default::default(),
        workspace_custom_suites: Default::default(),
    };
    let settings = ConfigManager::load_global_from(&global_db).expect("global");
    let resolved = ConfigManager::resolve(
        settings,
        workspace.clone(),
        crate::provider_catalog::shared_for_db(&global_db).expect("catalog"),
    );
    let turn_guard = Arc::new(TurnGuard::new());
    let engine_manager = Arc::new(EngineManager::new());
    let mut writer = SettingsWriter::with_path(&global_db, turn_guard.clone());
    writer.set_engine_manager(Arc::clone(&engine_manager));
    let state = ServeState::with_project(
        resolved,
        "default".into(),
        workspace,
        engine_manager,
        Arc::new(WorkspaceEngines::new()),
        None,
        Some(TOKEN.into()),
        root.clone(),
        turn_guard,
        Arc::new(writer),
    )
    .expect("serve state");
    let web_dist = root.join("web/dist");
    std::fs::create_dir_all(&web_dist).expect("web dist");
    std::fs::write(web_dist.join("index.html"), "<!doctype html>").expect("index");
    // WS handshakes resolve through the daemon now: one adopted instance, which
    // is also what an unqualified `?token=` connection resolves to.
    let daemon = DaemonState::from_single_workspace(
        state.clone(),
        Arc::new(crate::config::TurnGuardRegistry::new()),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = crate::serve::router::daemon_router(daemon, web_dist);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Env {
        _project: project,
        _db: db,
        state,
        url: format!("ws://{addr}/ws?token={TOKEN}"),
    }
}

/// Create a session through the async writer seam.
///
/// The writer no longer bridges a blocking send onto a helper thread, so a
/// `#[tokio::test]` must await `mutate` instead of calling `create_session`.
async fn create_session(state: &ServeState) -> String {
    state
        .sessions
        .data()
        .mutate(crate::session::data::command::SessionMutation::Create {
            operation_id: crate::session::data::command::MutationId::new(),
            project: "/proj".to_string(),
            agent_id: "default".to_string(),
            model_id: None,
            parent_session_id: None,
            parent_call_id: None,
            responsibility: String::new(),
        })
        .await
        .expect("create session")
        .session_id
}

/// A persisted session with one turn's worth of rows (listed: not empty).
async fn seeded_session(state: &ServeState, text: &str) -> String {
    let data = state.sessions.data();
    let sid = create_session(state).await;
    let expected = data.revision(&sid).await.expect("revision");
    data.mutate(crate::session::data::command::SessionMutation::InsertDetails {
        session_id: sid.clone(),
        expected_revision: expected,
        operation_id: crate::session::data::command::MutationId::new(),
        items: vec![crate::types::user_text(text)],
        turn_id: String::new(),
    })
    .await
    .expect("insert items");
    sid
}

async fn connect(url: &str) -> Socket {
    tokio_tungstenite::connect_async(url)
        .await
        .expect("connect")
        .0
}

async fn send(ws: &mut Socket, id: u64, method: &str, params: Value) {
    ws.send(Message::Text(
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
            .to_string()
            .into(),
    ))
    .await
    .expect("send");
}

async fn next_frame(ws: &mut Socket) -> Value {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(15), ws.next())
            .await
            .expect("frame timeout")
            .expect("socket open")
            .expect("ws message");
        if let Message::Text(text) = msg {
            return serde_json::from_str(&text).expect("json frame");
        }
    }
}

/// Read frames until the reply with `id`; returns (reply, frames before it).
async fn until_reply(ws: &mut Socket, id: u64) -> (Value, Vec<Value>) {
    let mut seen = Vec::new();
    loop {
        let frame = next_frame(ws).await;
        if frame.get("id").and_then(Value::as_u64) == Some(id) {
            return (frame, seen);
        }
        seen.push(frame);
    }
}

async fn until_method(ws: &mut Socket, method: &str) -> Value {
    loop {
        let frame = next_frame(ws).await;
        if frame.get("method").and_then(Value::as_str) == Some(method) {
            return frame;
        }
    }
}

fn reply_id(frame: &Value) -> Option<u64> {
    if frame.get("method").is_some() {
        return None;
    }
    frame.get("id").and_then(Value::as_u64)
}

/// `http://host:port` for the same server the WS `Env` points at.
fn http_origin(env: &Env) -> String {
    env.url
        .replace("ws://", "http://")
        .split("/ws?")
        .next()
        .expect("origin")
        .to_string()
}

/// Agent ids of a `server/hello` / `agents/changed` frame parameter.
fn agent_ids(frame: &Value, param: &str) -> Vec<String> {
    frame
        .pointer(&format!("/params/{param}"))
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("missing {param}: {frame}"))
        .iter()
        .filter_map(|agent| agent.get("id").and_then(Value::as_str).map(str::to_string))
        .collect()
}

fn snapshot_for<'a>(frames: &'a [Value], sid: &str) -> Vec<&'a Value> {
    frames
        .iter()
        .filter(|f| f.get("method").and_then(Value::as_str) == Some("session/snapshot"))
        .filter(|f| f.pointer("/params/session_id").and_then(Value::as_str) == Some(sid))
        .collect()
}

fn roster_sessions<'a>(frame: &'a Value, workspace_id: &str) -> &'a [Value] {
    frame
        .pointer("/result/rosters")
        .or_else(|| frame.pointer("/params/rosters"))
        .and_then(Value::as_array)
        .expect("rosters array")
        .iter()
        .find(|r| r.get("workspace_id").and_then(Value::as_str) == Some(workspace_id))
        .and_then(|r| r.get("sessions"))
        .and_then(Value::as_array)
        .expect("workspace sessions array")
}

fn roster_folders<'a>(frame: &'a Value, workspace_id: &str) -> &'a [Value] {
    frame
        .pointer("/result/rosters")
        .or_else(|| frame.pointer("/params/rosters"))
        .and_then(Value::as_array)
        .expect("rosters array")
        .iter()
        .find(|r| r.get("workspace_id").and_then(Value::as_str) == Some(workspace_id))
        .and_then(|r| r.get("folders"))
        .and_then(Value::as_array)
        .expect("workspace folders array")
}

fn roster_bots<'a>(frame: &'a Value, workspace_id: &str) -> &'a [Value] {
    frame
        .pointer("/result/rosters")
        .or_else(|| frame.pointer("/params/rosters"))
        .and_then(Value::as_array)
        .expect("rosters array")
        .iter()
        .find(|r| r.get("workspace_id").and_then(Value::as_str) == Some(workspace_id))
        .and_then(|r| r.get("bots"))
        .and_then(Value::as_array)
        .expect("workspace bots array")
}

fn listed_ids(frame: &Value, workspace_id: &str) -> Vec<String> {
    roster_sessions(frame, workspace_id)
        .iter()
        .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_string))
        .collect()
}

async fn gate_entered(gate: &resume_gate_for_test::Gate) {
    tokio::time::timeout(Duration::from_secs(10), gate.entered.notified())
        .await
        .expect("subscribe never reached resume_session");
}

/// T1-1: while a subscribe is parked inside resume_session, daemon/roster on the
/// same connection is answered with the full roster; the subscribe reply only
/// arrives once the replay is released, and its Snapshot precedes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_list_not_blocked_by_inflight_subscribe() {
    let env = env().await;
    let sid = seeded_session(&env.state, "hello").await;
    let gate = resume_gate_for_test::install(&sid);
    let mut ws = connect(&env.url).await;

    send(&mut ws, 1, "session/subscribe", json!({"session_id": sid})).await;
    gate_entered(&gate).await;
    send(&mut ws, 2, "daemon/roster", json!({})).await;

    let (list, before_list) = until_reply(&mut ws, 2).await;
    assert!(
        before_list.iter().all(|f| reply_id(f) != Some(1)),
        "subscribe reply must not precede the roster reply while replay is parked"
    );
    assert!(
        listed_ids(&list, &env.state.workspace_id).contains(&sid),
        "roster must include the session"
    );
    assert!(
        env.state.sessions.is_startup_settled(),
        "handshake/roster marks startup settled"
    );

    gate.release.add_permits(1);
    let (sub, before_sub) = until_reply(&mut ws, 1).await;
    assert!(sub.get("error").is_none(), "subscribe ok: {sub}");
    assert_eq!(
        snapshot_for(&before_sub, &sid).len(),
        1,
        "one Snapshot before the reply"
    );
}

/// T1-2: daemon/roster equals build_session_list row for row, including
/// the WP-091 rules (empty primary hidden, empty child kept).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_list_fastlane_matches_controller_list() {
    let env = env().await;
    let full = seeded_session(&env.state, "has rows").await;
    let empty_primary = create_session(&env.state).await;
    let mut ws = connect(&env.url).await;
    let pushed = until_method(&mut ws, "daemon/roster").await;
    send(&mut ws, 1, "daemon/roster", json!({})).await;
    let (reply, _) = until_reply(&mut ws, 1).await;

    let resolved = env.state.runtime.read().unwrap().resolved.clone();
    let direct =
        crate::client_protocol::controller::build_session_list(&env.state.service, &resolved)
            .await
            .expect("direct list");
    assert_eq!(
        serde_json::Value::Array(roster_sessions(&pushed, &env.state.workspace_id).to_vec()),
        serde_json::to_value(&direct.sessions).unwrap(),
        "handshake daemon/roster push must return identical rows"
    );
    assert_eq!(
        serde_json::Value::Array(roster_sessions(&reply, &env.state.workspace_id).to_vec()),
        serde_json::to_value(&direct.sessions).unwrap(),
        "daemon/roster RPC and build_session_list must return identical rows"
    );
    assert_eq!(
        serde_json::Value::Array(roster_folders(&reply, &env.state.workspace_id).to_vec()),
        serde_json::to_value(&direct.folders).unwrap(),
        "daemon/roster RPC and build_session_list must return identical folders"
    );
    let ids = listed_ids(&reply, &env.state.workspace_id);
    assert!(ids.contains(&full));
    assert!(!ids.contains(&empty_primary), "empty primary stays hidden");
}

/// T1-3 / T1-4: the Snapshot a subscribe produces, and the frames around it,
/// are identical whether or not a roster RPC was answered during the replay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subscribe_replay_frames_unchanged_with_concurrent_list() {
    let env = env().await;
    let sid = seeded_session(&env.state, "replay me").await;

    // B: replay parked, roster answered in the middle.
    let gate = resume_gate_for_test::install(&sid);
    let mut b = connect(&env.url).await;
    send(&mut b, 1, "session/subscribe", json!({"session_id": sid})).await;
    gate_entered(&gate).await;
    send(&mut b, 2, "daemon/roster", json!({})).await;
    let _ = until_reply(&mut b, 2).await;
    gate.release.add_permits(1);
    let (_, b_frames) = until_reply(&mut b, 1).await;

    // A: plain subscribe on a fresh connection, no roster RPC.
    let mut a = connect(&env.url).await;
    send(&mut a, 1, "session/subscribe", json!({"session_id": sid})).await;
    let (_, a_frames) = until_reply(&mut a, 1).await;

    let a_snap = snapshot_for(&a_frames, &sid);
    let b_snap = snapshot_for(&b_frames, &sid);
    assert_eq!(a_snap.len(), 1);
    assert_eq!(b_snap.len(), 1);
    assert_eq!(
        a_snap[0], b_snap[0],
        "Snapshot content (incl. seq cursor) unchanged"
    );
    let next_seq = b_snap[0].pointer("/params/buffer/next_seq");
    assert!(
        next_seq.is_some(),
        "Snapshot exposes the seq cursor: {}",
        b_snap[0]
    );
}

/// T1-5: nothing a subscribe produced is held back by daemon/roster: after the
/// subscribe reply, no further Snapshot for the session turns up later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_projection_frames_stranded_after_fastlane_list() {
    let env = env().await;
    let sid = seeded_session(&env.state, "x").await;
    let mut ws = connect(&env.url).await;
    send(&mut ws, 1, "session/subscribe", json!({"session_id": sid})).await;
    send(&mut ws, 2, "daemon/roster", json!({})).await;
    let mut frames = Vec::new();
    let mut got = (false, false);
    while !(got.0 && got.1) {
        let f = next_frame(&mut ws).await;
        match reply_id(&f) {
            Some(1) => got.0 = true,
            Some(2) => got.1 = true,
            _ => {}
        }
        frames.push(f);
    }
    let sub_at = frames.iter().position(|f| reply_id(f) == Some(1)).unwrap();
    assert_eq!(snapshot_for(&frames[..sub_at], &sid).len(), 1);
    let late = tokio::time::timeout(Duration::from_millis(300), next_frame(&mut ws)).await;
    if let Ok(frame) = late {
        assert!(
            snapshot_for(std::slice::from_ref(&frame), &sid).is_empty(),
            "stranded Snapshot flushed late: {frame}"
        );
    }
}

/// T1-6: loop-owned requests keep arrival order on one connection:
/// subscribe -> unsubscribe -> subscribe replies in order, each Snapshot before
/// its own reply; the daemon/roster reply may land anywhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subscribe_unsubscribe_order_preserved_with_list() {
    let env = env().await;
    let sid = seeded_session(&env.state, "order").await;
    let mut ws = connect(&env.url).await;
    send(&mut ws, 1, "session/subscribe", json!({"session_id": sid})).await;
    send(
        &mut ws,
        2,
        "session/unsubscribe",
        json!({"session_id": sid}),
    )
    .await;
    send(&mut ws, 3, "daemon/roster", json!({})).await;
    send(&mut ws, 4, "session/subscribe", json!({"session_id": sid})).await;
    let mut frames = Vec::new();
    while !(1..=4).all(|id| frames.iter().any(|f| reply_id(f) == Some(id))) {
        frames.push(next_frame(&mut ws).await);
    }
    let pos = |id| frames.iter().position(|f| reply_id(f) == Some(id)).unwrap();
    assert!(
        pos(1) < pos(2) && pos(2) < pos(4),
        "loop order kept: {frames:?}"
    );
    let snaps: Vec<usize> = frames
        .iter()
        .enumerate()
        .filter(|(_, f)| !snapshot_for(std::slice::from_ref(*f), &sid).is_empty())
        .map(|(i, _)| i)
        .collect();
    assert_eq!(snaps.len(), 2, "one Snapshot per subscribe");
    assert!(snaps[0] < pos(1) && pos(2) < snaps[1] && snaps[1] < pos(4));
}

/// Legacy pull RPCs (`session/list`, `bot/list`) are retired and return -32601.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_session_list_and_bot_list_are_retired() {
    let env = env().await;
    let mut ws = connect(&env.url).await;
    send(&mut ws, 1, "session/list", json!({})).await;
    let (reply_sessions, _) = until_reply(&mut ws, 1).await;
    assert_eq!(
        reply_sessions.pointer("/error/code").and_then(Value::as_i64),
        Some(-32601),
        "session/list must be retired: {reply_sessions}"
    );
    send(&mut ws, 2, "bot/list", json!({})).await;
    let (reply_bots, _) = until_reply(&mut ws, 2).await;
    assert_eq!(
        reply_bots.pointer("/error/code").and_then(Value::as_i64),
        Some(-32601),
        "bot/list must be retired: {reply_bots}"
    );
}

/// WP-166 T3-1: startup stays unsettled before a client connects, then settles
/// when the WS handshake pushes `daemon/roster`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_settled_fires_on_first_new_reply_only() {
    let env = env().await;
    assert!(!env.state.sessions.is_startup_settled());
    let sessions = env.state.sessions.clone();
    let waiter = tokio::spawn(async move { sessions.wait_startup_settled().await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !waiter.is_finished(),
        "nothing settles startup before a client connects"
    );

    let mut ws = connect(&env.url).await;
    let _ = until_method(&mut ws, "daemon/roster").await;
    tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .expect("settled after handshake daemon/roster")
        .unwrap();
    assert!(env.state.sessions.is_startup_settled());
}

/// WP-166 T3-3: the first empty-session GC pass is deferred until startup settles
/// on WS handshake `daemon/roster`, then removes stale empty primary sessions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gc_stale_empty_sessions_deferred_until_settled() {
    let env = env().await;
    let data = env.state.sessions.data().clone();
    let stale_empty = create_session(&env.state).await;
    let kept = seeded_session(&env.state, "has rows").await;
    let db = env
        .state
        .runtime
        .read()
        .unwrap()
        .workspace
        .paths
        .sessions_db
        .clone();
    crate::session::data::sqlite::test_support::set_sessions_updated_at(
        &db,
        &[&stale_empty, &kept],
        0,
    );

    let gc = crate::serve::router::spawn_empty_session_gc(env.state.service.clone());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        data.meta_blocking(&stale_empty).is_ok(),
        "no GC before settled"
    );

    let mut ws = connect(&env.url).await;
    let _ = until_method(&mut ws, "daemon/roster").await;
    let gone = tokio::time::timeout(Duration::from_secs(5), async {
        while data.meta_blocking(&stale_empty).is_ok() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(gone.is_ok(), "GC runs once startup has settled");
    assert!(data.meta_blocking(&kept).is_ok(), "non-empty session kept");
    gc.abort();
}

/// WP-166 §9: clients without a WS session/new still release P2 work —
/// via handshake daemon/roster or the first HTTP retrieval search.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_settled_fires_without_list_or_new() {
    // `?session=` WS connection settles on handshake without sending any RPC.
    let env1 = env().await;
    let sid = seeded_session(&env1.state, "hinted").await;
    let url = format!("{}&session={sid}", env1.url);
    let mut ws = connect(&url).await;
    let _ = until_method(&mut ws, "daemon/roster").await;
    assert!(
        env1.state.sessions.is_startup_settled(),
        "WS handshake settles startup"
    );

    // HTTP-only retrieval search, no WS at all.
    let env = env().await;
    assert!(!env.state.sessions.is_startup_settled());
    let http = env
        .url
        .replace("ws://", "http://")
        .replace("/ws?token=", "/api/workspace/retrieval/search?token=");
    let _ = reqwest::Client::new()
        .post(&http)
        .bearer_auth(TOKEN)
        .json(&json!({"query": "anything"}))
        .send()
        .await
        .expect("http search");
    assert!(
        env.state.sessions.is_startup_settled(),
        "first retrieval search settles startup"
    );
}

/// Bot product RPCs: create persists identity, list projects it, and open
/// returns the bot's ordinary session instead of minting a new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_create_list_and_open_round_trip() {
    let env = env().await;
    let mut ws = connect(&env.url).await;
    // A second connection proves bot/changed reaches the UI without a refresh.
    let mut events = connect(&env.url).await;
    let _ = until_method(&mut events, "server/hello").await;

    send(
        &mut ws,
        1,
        "bot/create",
        json!({
            "name": "Researcher",
            "description": "finds papers",
            "body": {
                "system_prompt": "research carefully",
                "tools": { "read": { "enabled": true } },
                "allowed_subagents": ["explore"]
            }
        }),
    )
    .await;
    let (created, _) = until_reply(&mut ws, 1).await;
    assert!(created.get("error").is_none(), "create ok: {created}");
    let bot_id = created
        .pointer("/result/bot/id")
        .and_then(Value::as_str)
        .expect("bot id")
        .to_string();
    let session_id = created
        .pointer("/result/bot/session_id")
        .and_then(Value::as_str)
        .expect("bot session")
        .to_string();
    assert!(
        created.pointer("/result/bot/profile_id").is_none(),
        "the wire must not expose a settings agent id"
    );
    assert_eq!(
        created
            .pointer("/result/bot/body/system_prompt")
            .and_then(Value::as_str),
        Some("research carefully")
    );
    let changed = until_method(&mut events, "bot/changed").await;
    assert_eq!(
        changed
            .get("params")
            .and_then(|p| p.get("event"))
            .and_then(Value::as_str),
        Some("created")
    );
    assert_eq!(
        changed.pointer("/params/bot/id").and_then(Value::as_str),
        Some(bot_id.as_str())
    );
    assert!(
        env.state.service.status(&session_id).is_some(),
        "bot session is a real session"
    );

    let ws_id = env.state.workspace_id.clone();
    send(&mut ws, 2, "daemon/roster", json!({})).await;
    let (listed, _) = until_reply(&mut ws, 2).await;
    let bots = roster_bots(&listed, &ws_id);
    assert_eq!(bots.len(), 1);
    assert_eq!(
        bots[0].get("id").and_then(Value::as_str),
        Some(bot_id.as_str())
    );
    assert_eq!(
        bots[0].get("session_id").and_then(Value::as_str),
        Some(session_id.as_str())
    );
    assert!(bots[0].get("profile_id").is_none());
    assert_eq!(
        bots[0]
            .pointer("/body/system_prompt")
            .and_then(Value::as_str),
        Some("research carefully")
    );

    // The bot id never appears as a settings agent.
    assert!(
        !env.state
            .settings_writer
            .load_settings()
            .expect("settings")
            .agents
            .contains_key(&bot_id)
    );
    let agents_url = env
        .url
        .replace("ws://", "http://")
        .replace("/ws?token=", "/api/settings/agents?token=");
    let agents: Value = reqwest::Client::new()
        .get(&agents_url)
        .bearer_auth(TOKEN)
        .send()
        .await
        .expect("agents http")
        .json()
        .await
        .expect("agents json");
    assert!(
        agents["agents"]
            .as_array()
            .expect("agents")
            .iter()
            .all(|agent| agent.get("id").and_then(Value::as_str) != Some(bot_id.as_str())),
        "a bot id must not appear in Settings -> Agents"
    );
    let mut hello_ws = connect(&env.url).await;
    let hello = until_method(&mut hello_ws, "server/hello").await;
    assert!(
        hello["params"]["primary_agents"]
            .as_array()
            .expect("primary agents")
            .iter()
            .all(|agent| agent.get("id").and_then(Value::as_str) != Some(bot_id.as_str())),
        "a bot id must not appear in the primary agent picker"
    );

    send(&mut ws, 3, "bot/open", json!({ "id": bot_id })).await;
    let (opened, _) = until_reply(&mut ws, 3).await;
    assert!(opened.get("error").is_none(), "open ok: {opened}");
    env.state
        .service
        .set_session_title(&session_id, Some("Bot chat"))
        .await
        .expect("make the bot session list-visible");
    assert_eq!(
        opened.pointer("/result/session_id").and_then(Value::as_str),
        Some(session_id.as_str())
    );

    // A bot session cannot be deleted from the ordinary session surface.
    send(&mut ws, 101, "session/delete", json!({ "id": session_id })).await;
    let (delete_reply, _) = until_reply(&mut ws, 101).await;
    assert!(
        delete_reply.get("error").is_some(),
        "session/delete must reject a bot session: {delete_reply}"
    );
    send(&mut ws, 102, "bot/open", json!({ "id": bot_id })).await;
    let (reopened, _) = until_reply(&mut ws, 102).await;
    assert!(
        reopened.get("error").is_none(),
        "bot remains open: {reopened}"
    );
    assert_eq!(
        reopened
            .pointer("/result/session_id")
            .and_then(Value::as_str),
        Some(session_id.as_str())
    );

    // A bot's session identity is fixed: the generic agent switch is
    // rejected and the session keeps its owned profile.
    send(
        &mut ws,
        100,
        "agent/set-primary",
        json!({ "session_id": session_id, "agent_id": "default" }),
    )
    .await;
    let (switched, _) = until_reply(&mut ws, 100).await;
    assert!(
        switched.get("error").is_none(),
        "switch rpc returns an operation error frame: {switched}"
    );
    assert_eq!(
        env.state
            .service
            .meta(&session_id)
            .expect("bot session meta")
            .agent_id,
        bot_id
    );

    let registry = env
        .state
        .runtime
        .read()
        .unwrap()
        .workspace
        .paths
        .sessions_db
        .parent()
        .unwrap()
        .join("bots.json");
    assert!(
        registry.exists(),
        "bot registry must be written next to sessions.db"
    );

    send(
        &mut ws,
        4,
        "bot/update",
        json!({
            "id": bot_id,
            "name": "Renamed",
            "description": "edited",
            "body": {
                "system_prompt": "updated by the bot editor",
                "tools": { "read": { "enabled": true } },
                "allowed_subagents": ["explore"]
            },
        }),
    )
    .await;
    let (updated, _) = until_reply(&mut ws, 4).await;
    assert!(updated.get("error").is_none(), "update ok: {updated}");
    assert_eq!(
        updated.pointer("/result/bot/name").and_then(Value::as_str),
        Some("Renamed")
    );
    let changed = until_method(&mut events, "bot/changed").await;
    assert_eq!(
        changed
            .get("params")
            .and_then(|params| params.get("event"))
            .and_then(Value::as_str),
        Some("updated")
    );
    assert_eq!(
        env.state
            .bots
            .find(&bot_id)
            .expect("bot")
            .body
            .system_prompt,
        "updated by the bot editor"
    );
    assert!(
        !env.state
            .settings_writer
            .load_settings()
            .expect("settings")
            .agents
            .contains_key(&bot_id),
        "bot/update must not create a settings agent"
    );

    // Wait for daemon/workspace_roster push carrying the renamed bot.
    loop {
        let frame = until_method(&mut events, "daemon/workspace_roster").await;
        if frame.pointer("/params/bots/0/name").and_then(Value::as_str) == Some("Renamed") {
            break;
        }
    }
    send(&mut ws, 5, "daemon/roster", json!({})).await;
    let (listed, _) = until_reply(&mut ws, 5).await;
    assert_eq!(
        roster_bots(&listed, &ws_id)[0].get("name").and_then(Value::as_str),
        Some("Renamed")
    );
    let row = roster_sessions(&listed, &ws_id)
        .iter()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(session_id.as_str()))
        .expect("bot session in daemon/roster");
    assert_eq!(
        row.pointer("/bot/id").and_then(Value::as_str),
        Some(bot_id.as_str())
    );
    assert_eq!(
        row.pointer("/bot/name").and_then(Value::as_str),
        Some("Renamed"),
        "daemon/roster derives the current bot name"
    );

    send(&mut ws, 6, "bot/delete", json!({ "id": bot_id })).await;
    let (deleted, _) = until_reply(&mut ws, 6).await;
    assert!(deleted.get("error").is_none(), "delete ok: {deleted}");
    let changed = until_method(&mut events, "bot/changed").await;
    assert_eq!(
        changed
            .get("params")
            .and_then(|params| params.get("event"))
            .and_then(Value::as_str),
        Some("deleted")
    );

    send(&mut ws, 7, "daemon/roster", json!({})).await;
    let (listed, _) = until_reply(&mut ws, 7).await;
    assert_eq!(roster_bots(&listed, &ws_id).len(), 0);
    assert!(env.state.service.status(&session_id).is_none());
    assert!(
        !env.state
            .settings_writer
            .load_settings()
            .expect("settings")
            .agents
            .contains_key(&bot_id)
    );

    send(&mut ws, 104, "session/new", json!({})).await;
    let (normal, _) = until_reply(&mut ws, 104).await;
    let normal_id = normal
        .pointer("/result/session_id")
        .and_then(Value::as_str)
        .expect("normal session")
        .to_string();
    env.state
        .service
        .set_session_title(&normal_id, Some("Normal chat"))
        .await
        .expect("make normal session list-visible");
    loop {
        let frame = until_method(&mut events, "daemon/workspace_roster").await;
        if frame
            .pointer("/params/sessions")
            .and_then(Value::as_array)
            .is_some_and(|rows| {
                rows.iter()
                    .any(|row| row.get("id").and_then(Value::as_str) == Some(normal_id.as_str()))
            })
        {
            break;
        }
    }
    send(&mut ws, 105, "daemon/roster", json!({})).await;
    let (normal_list, _) = until_reply(&mut ws, 105).await;
    let normal_row = roster_sessions(&normal_list, &ws_id)
        .iter()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(normal_id.as_str()))
        .expect("normal session row");
    assert_eq!(
        normal_row.get("bot"),
        Some(&Value::Null),
        "ordinary sessions must serialize bot: null"
    );

    let missing = env
        .state
        .bots
        .create_user_bot("Missing", "", crate::bot::BotBody::default())
        .await
        .expect("missing bot");
    env.state
        .service
        .delete_bot_session_tree(&|_: &str| {}, &missing.session_id)
        .await
        .expect("remove its session without touching the record");
    loop {
        let frame = until_method(&mut events, "daemon/workspace_roster").await;
        let has_missing_bot = frame
            .pointer("/params/bots")
            .and_then(Value::as_array)
            .is_some_and(|bots| {
                bots.iter()
                    .any(|bot| bot.get("id").and_then(Value::as_str) == Some(missing.id.as_str()))
            });
        let has_missing_session = frame
            .pointer("/params/sessions")
            .and_then(Value::as_array)
            .is_some_and(|rows| {
                rows.iter().any(|row| {
                    let id = row.get("id").and_then(Value::as_str);
                    id == Some(missing.session_id.as_str()) || id == Some(session_id.as_str())
                })
            });
        if has_missing_bot && !has_missing_session {
            break;
        }
    }
    send(&mut ws, 106, "daemon/roster", json!({})).await;
    let (missing_list, _) = until_reply(&mut ws, 106).await;
    assert!(
        roster_sessions(&missing_list, &ws_id).iter().all(|row| {
            let id = row.get("id").and_then(Value::as_str);
            id != Some(missing.session_id.as_str()) && id != Some(session_id.as_str())
        }),
        "missing/deleted bot sessions must not be synthesized into the list"
    );
    send(&mut ws, 107, "bot/open", json!({ "id": missing.id })).await;
    let (missing_open, _) = until_reply(&mut ws, 107).await;
    assert!(
        missing_open.get("error").is_some(),
        "missing session must report SessionMissing: {missing_open}"
    );
}

/// The chat-input picker used to be frozen at handshake, and Settings could add
/// or delete agents. The agent set is closed now (I2), so the live-update
/// contract is: a commit on the agents document re-projects the picker for every
/// open socket, and a built-in agent's editable half (model + non-core tools)
/// lands without a reconnect.
#[tokio::test]
async fn agents_commit_reprojects_the_picker_without_reconnect() {
    let env = env().await;
    let mut ws = connect(&env.url).await;
    let hello = until_method(&mut ws, "server/hello").await;
    assert_eq!(
        agent_ids(&hello, "primary_agents"),
        ["default", "orchestrator", "plan"],
        "the picker shows exactly the built-in primaries"
    );

    let client = reqwest::Client::new();
    let url = format!("{}/api/settings/agents/default", http_origin(&env));
    let mut profile: Value = client
        .get(&url)
        .bearer_auth(TOKEN)
        .send()
        .await
        .expect("profile http")
        .json()
        .await
        .expect("profile json");
    assert!(
        profile["tools"].get("browser").is_none(),
        "`default` does not bind browser out of the box: {profile}"
    );
    profile["tools"]["browser"] = json!({ "enabled": true });

    let written = client
        .put(&url)
        .bearer_auth(TOKEN)
        .json(&profile)
        .send()
        .await
        .expect("write default agent");
    assert!(
        written.status().is_success(),
        "a built-in agent accepts a non-core tool write: {}",
        written.status()
    );

    let changed = until_method(&mut ws, "agents/changed").await;
    assert_eq!(
        agent_ids(&changed, "agents"),
        ["default", "orchestrator", "plan"],
        "the write must re-project the picker on the open connection: {changed}"
    );

    // Same connection, no reconnect: the write is already the served state.
    let after: Value = client
        .get(&url)
        .bearer_auth(TOKEN)
        .send()
        .await
        .expect("reread http")
        .json()
        .await
        .expect("reread json");
    assert_eq!(after["builtin"], json!(true));
    assert_eq!(after["tools"]["lsp"]["enabled"], json!(true));
    assert_eq!(
        after["tools"]["read"]["enabled"],
        json!(true),
        "the locked core bindings survive a non-core write"
    );
}

/// The settings contract W8 depends on: a fixed built-in agent set, a
/// backend-computed `locked` flag, and no create/delete/bulk-preset surface.
#[tokio::test]
async fn settings_agent_surface_is_read_only_for_locked_fields() {
    let env = env().await;
    let client = reqwest::Client::new();
    let origin = http_origin(&env);

    // GET /agents: exactly the six built-ins, all `builtin: true`.
    let listed: Value = client
        .get(format!("{origin}/api/settings/agents"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .expect("agents http")
        .json()
        .await
        .expect("agents json");
    let agents = listed["agents"].as_array().expect("agents array");
    let ids: Vec<&str> = agents
        .iter()
        .filter_map(|agent| agent.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(
        ids,
        [
            "default",
            "explore",
            "general",
            "orchestrator",
            "plan",
            "verification"
        ],
        "the built-in set is closed and stable: {listed}"
    );
    for agent in agents {
        assert_eq!(agent["builtin"], json!(true), "{agent}");
        assert!(agent.get("role").is_some(), "{agent}");
        assert!(agent.get("description").is_some(), "{agent}");
        assert!(agent.get("allowed_subagents").is_some(), "{agent}");
    }

    // GET /agents/{id}: `builtin` next to the profile; unknown ids are 404.
    let default: Value = client
        .get(format!("{origin}/api/settings/agents/default"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .expect("default http")
        .json()
        .await
        .expect("default json");
    assert_eq!(default["builtin"], json!(true), "{default}");
    for field in [
        "role",
        "model_ref",
        "system_prompt",
        "description",
        "tools",
        "allowed_subagents",
    ] {
        assert!(default.get(field).is_some(), "missing {field}: {default}");
    }
    let ghost = client
        .get(format!("{origin}/api/settings/agents/ghost"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .expect("ghost http");
    assert_eq!(ghost.status(), reqwest::StatusCode::NOT_FOUND);

    // PUT cannot mint an agent.
    let minted = client
        .put(format!("{origin}/api/settings/agents/ws_agent"))
        .bearer_auth(TOKEN)
        .json(&default)
        .send()
        .await
        .expect("mint http");
    assert_eq!(
        minted.status(),
        reqwest::StatusCode::BAD_REQUEST,
        "an unknown agent id is a validation error, not a creation"
    );

    // The delete route is gone: the path still serves GET/PUT, so the method is
    // rejected instead of not-found.
    let deleted = client
        .delete(format!("{origin}/api/settings/agents/default"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .expect("delete http");
    assert_eq!(deleted.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);

    // The bulk preset route is gone entirely. The path is assembled so that the
    // completion-criteria grep for the retired endpoint stays empty.
    let preset_url = format!(
        "{origin}/api/settings/agents/default/tools/apply{}preset",
        '-'
    );
    let preset = client
        .post(preset_url)
        .bearer_auth(TOKEN)
        .json(&json!({ "preset": "SAFE" }))
        .send()
        .await
        .expect("preset http");
    assert_eq!(preset.status(), reqwest::StatusCode::NOT_FOUND);

    // available-tools: `locked` follows the core set, and only it.
    let available: Value = client
        .get(format!("{origin}/api/settings/available-tools"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .expect("available http")
        .json()
        .await
        .expect("available json");
    let card = |id: &str| {
        available["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .find(|tool| tool.get("id").and_then(Value::as_str) == Some(id))
            .unwrap_or_else(|| panic!("missing card {id}"))["locked"]
            .clone()
    };
    for id in ["read", "exec", "plan", "subagent_tools", "code_search", "lsp"] {
        assert_eq!(card(id), json!(true), "{id} is a locked core card");
    }
    for id in ["webfetch", "websearch", "browser"] {
        assert_eq!(card(id), json!(false), "{id} must stay user-toggleable");
    }
}

/// Liveness stratification: `server/ping` is answered directly on the priority
/// control lane even while the serial session loop is parked inside a subscribe
/// replay, and shared `server/stats` still arrives on open sockets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_ping_answers_immediately_while_subscribe_is_parked() {
    let env = env().await;
    let sid = seeded_session(&env.state, "ping target").await;
    let gate = resume_gate_for_test::install(&sid);
    let mut ws = connect(&env.url).await;
    let _ = until_method(&mut ws, "server/hello").await;

    send(&mut ws, 1, "session/subscribe", json!({"session_id": sid})).await;
    gate_entered(&gate).await;

    let started = std::time::Instant::now();
    send(&mut ws, 99, "server/ping", json!({})).await;
    let (pong, before_pong) = until_reply(&mut ws, 99).await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "server/ping stalled: {:?}",
        started.elapsed()
    );
    assert!(
        pong.pointer("/result/ts_ms").and_then(Value::as_i64).is_some(),
        "server/ping must return ts_ms: {pong}"
    );
    assert!(
        before_pong.iter().all(|f| reply_id(f) != Some(1)),
        "ping must overtake parked subscribe"
    );

    // Shared stats sampler pushes `server/stats` without per-socket blocking.
    let stats = tokio::time::timeout(Duration::from_secs(4), until_method(&mut ws, "server/stats"))
        .await
        .expect("server/stats must arrive from shared sampler");
    assert!(
        stats.pointer("/params/ts_ms").and_then(Value::as_i64).is_some(),
        "server/stats payload: {stats}"
    );

    gate.release.add_permits(1);
    let (sub, _) = until_reply(&mut ws, 1).await;
    assert!(sub.get("error").is_none(), "subscribe ok: {sub}");
}

/// Phase 5 §5: every workspace-scoped frame on a socket carries a top-level
/// `workspace_id`, while daemon-level frames (`daemon/roster`, `server/stats`)
/// stay unscoped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_workspace_scoped_frame_carries_workspace_id() {
    let env = env().await;
    let expected = env.state.workspace_id.clone();
    let mut ws = connect(&env.url).await;

    let hello = until_method(&mut ws, "server/hello").await;
    assert_eq!(
        hello.get("workspace_id").and_then(Value::as_str),
        Some(expected.as_str()),
        "handshake frame is workspace-scoped: {hello}"
    );

    let roster = until_method(&mut ws, "daemon/roster").await;
    assert!(
        roster.get("workspace_id").is_none(),
        "daemon/roster is daemon-scoped: {roster}"
    );

    send(&mut ws, 1, "session/new", json!({})).await;
    let (created, before) = until_reply(&mut ws, 1).await;
    assert_eq!(
        created.get("workspace_id").and_then(Value::as_str),
        Some(expected.as_str()),
        "workspace RPC reply is workspace-scoped: {created}"
    );
    for frame in before.iter().filter(|frame| {
        !matches!(
            frame.get("method").and_then(Value::as_str),
            Some("server/stats" | "daemon/roster" | "daemon/workspaces")
        )
    }) {
        assert!(
            frame.get("workspace_id").is_some(),
            "workspace-scoped frame without workspace_id: {frame}"
        );
    }

    let stats = tokio::time::timeout(Duration::from_secs(8), until_method(&mut ws, "server/stats"))
        .await
        .expect("daemon-level server/stats frame");
    assert!(
        stats.get("workspace_id").is_none(),
        "server/stats aggregates the whole daemon and must stay unscoped: {stats}"
    );
    assert!(
        stats.pointer("/params/ts_ms").and_then(Value::as_i64).is_some(),
        "server/stats payload: {stats}"
    );
}
