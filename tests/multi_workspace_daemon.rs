//! Phase 1 multi-workspace daemon, end to end over a real axum HTTP + WS server.
//!
//! Everything here goes through `router::daemon_router` on a real TCP listener:
//! no handler is called directly, so the dispatch middleware, the X-Workspace-Id
//! resolution and the WS multiplexing control plane are all exercised as shipped.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use litecode::config::{SettingsWriter, TurnGuardRegistry, init_workspace, peek_workspace_id};
use litecode::optional::EngineManager;
use litecode::serve::router;
use litecode::serve::{DaemonState, ServeState};
use litecode::session::WorkspaceWriteLease;
use reqwest::Method;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Generous but bounded: every wait in this file is an event, never a race.
const FRAME_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a socket is watched when a frame is *expected to be absent*.
const QUIET_WINDOW: Duration = Duration::from_millis(1_500);

// ── HTTP ────────────────────────────────────────────────────────────────────

#[derive(Debug)]
struct Reply {
    status: u16,
    /// `X-Litecode-Workspace-Id` echo: the workspace the reply came from.
    workspace_tag: Option<String>,
    body: Value,
}

impl Reply {
    fn id(&self) -> &str {
        self.body["workspace_id"].as_str().unwrap_or_default()
    }

    fn error(&self) -> &str {
        self.body["error"].as_str().unwrap_or_default()
    }
}

#[derive(Clone)]
struct Api {
    base: String,
    client: reqwest::Client,
}

impl Api {
    fn new(addr: std::net::SocketAddr) -> Self {
        Self {
            base: format!("http://{addr}"),
            client: reqwest::Client::builder()
                .pool_max_idle_per_host(0)
                .build()
                .expect("http client"),
        }
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        workspace: Option<&str>,
        body: Option<Value>,
    ) -> Reply {
        let mut request = self.client.request(method, format!("{}{path}", self.base));
        if let Some(id) = workspace {
            request = request.header("x-workspace-id", id);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.expect("http request");
        let status = response.status().as_u16();
        let workspace_tag = response
            .headers()
            .get("x-litecode-workspace-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body = response.json::<Value>().await.unwrap_or(Value::Null);
        Reply {
            status,
            workspace_tag,
            body,
        }
    }

    async fn get(&self, path: &str) -> Reply {
        self.call(Method::GET, path, None, None).await
    }

    async fn get_as(&self, path: &str, workspace: &str) -> Reply {
        self.call(Method::GET, path, Some(workspace), None).await
    }

    async fn post(&self, path: &str, body: Value) -> Reply {
        self.call(Method::POST, path, None, Some(body)).await
    }

    async fn put(&self, path: &str, body: Value) -> Reply {
        self.call(Method::PUT, path, None, Some(body)).await
    }

    async fn patch(&self, path: &str, body: Value) -> Reply {
        self.call(Method::PATCH, path, None, Some(body)).await
    }

    async fn delete(&self, path: &str) -> Reply {
        self.call(Method::DELETE, path, None, None).await
    }
}

// ── WebSocket ───────────────────────────────────────────────────────────────

fn ws_url(addr: std::net::SocketAddr, query: &str) -> String {
    format!("ws://{addr}/ws{query}")
}

/// A WS handshake the daemon must refuse: the HTTP status and JSON error body
/// of the rejection, straight off the failed upgrade.
async fn ws_rejection(addr: std::net::SocketAddr, query: &str) -> (u16, Value) {
    match tokio_tungstenite::connect_async(ws_url(addr, query).as_str()).await {
        Ok((_, response)) => panic!(
            "handshake {query} must be rejected, got {:?}",
            response.status()
        ),
        Err(WsError::Http(response)) => {
            let status = response.status().as_u16();
            let body = response
                .body()
                .as_deref()
                .map(|raw| serde_json::from_slice::<Value>(raw).unwrap_or(Value::Null))
                .unwrap_or(Value::Null);
            (status, body)
        }
        Err(other) => panic!("unexpected handshake error for {query}: {other}"),
    }
}

async fn ws_connect(addr: std::net::SocketAddr, workspace_id: &str) -> Ws {
    let query = if workspace_id.is_empty() {
        String::new()
    } else {
        format!("?workspace_id={workspace_id}")
    };
    let url = ws_url(addr, &query);
    let (socket, response) = tokio_tungstenite::connect_async(url.as_str())
        .await
        .unwrap_or_else(|error| panic!("ws connect {workspace_id}: {error}"));
    assert_eq!(response.status().as_u16(), 101, "handshake must upgrade");
    socket
}

async fn next_frame(ws: &mut Ws, window: Duration) -> Option<Value> {
    let started = Instant::now();
    loop {
        let remaining = window.checked_sub(started.elapsed())?;
        let polled = tokio::time::timeout(remaining, ws.next()).await.ok()?;
        match polled? {
            Ok(Message::Text(text)) => {
                if let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) {
                    return Some(frame);
                }
            }
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_)) => {
                continue;
            }
            Ok(Message::Close(_)) | Err(_) => return None,
        }
    }
}

fn method_of(frame: &Value) -> &str {
    frame.get("method").and_then(Value::as_str).unwrap_or("")
}

fn frame_workspace(frame: &Value) -> &str {
    frame
        .get("workspace_id")
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// True once the peer closes, inside a bounded window.
async fn ws_closed(ws: &mut Ws, window: Duration) -> bool {
    let deadline = Instant::now() + window;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        match tokio::time::timeout(remaining, ws.next()).await {
            Ok(None) | Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) => return true,
            Ok(Some(Ok(_))) => continue,
            Err(_) => return false,
        }
    }
}

/// First frame with this method (the daemon mixes in stats, logs and telemetry).
async fn until_method(ws: &mut Ws, method: &str) -> Value {
    // One absolute deadline: periodic frames can never extend the wait.
    let deadline = Instant::now() + FRAME_TIMEOUT;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!("no frame '{method}' before timeout");
        };
        let Some(frame) = next_frame(ws, remaining).await else {
            panic!("no frame '{method}' before timeout (socket closed)");
        };
        if method_of(&frame) == method {
            return frame;
        }
    }
}

async fn until_workspace_method(ws: &mut Ws, method: &str, workspace_id: &str) -> Value {
    let deadline = Instant::now() + FRAME_TIMEOUT;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!("no frame '{method}' for {workspace_id} before timeout");
        };
        let Some(frame) = next_frame(ws, remaining).await else {
            panic!("no frame '{method}' for {workspace_id} before timeout (socket closed)");
        };
        if method_of(&frame) == method && frame_workspace(&frame) == workspace_id {
            return frame;
        }
    }
}

/// First frame of any method tagged with this workspace.
#[allow(dead_code)]
async fn until_frame_from(ws: &mut Ws, workspace_id: &str) -> Value {
    let deadline = Instant::now() + FRAME_TIMEOUT;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!("no frame tagged {workspace_id} before timeout");
        };
        let Some(frame) = next_frame(ws, remaining).await else {
            panic!("no frame tagged {workspace_id} before timeout (socket closed)");
        };
        if frame_workspace(&frame) == workspace_id {
            return frame;
        }
    }
}

/// Everything the socket says inside the window; used both for "must arrive"
/// and for "must not be duplicated".
async fn drain_for(ws: &mut Ws, window: Duration) -> Vec<Value> {
    let deadline = Instant::now() + window;
    let mut frames = Vec::new();
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        match next_frame(ws, remaining).await {
            Some(frame) => frames.push(frame),
            None => break,
        }
    }
    frames
}

/// `session/new` over the wire; returns the created session id.
async fn new_session(ws: &mut Ws) -> String {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "session/new", "params": {}});
    ws.send(Message::text(request.to_string()))
        .await
        .expect("send session/new");
    loop {
        let frame = next_frame(ws, FRAME_TIMEOUT)
            .await
            .expect("session/new reply");
        if frame.get("id").and_then(Value::as_u64) != Some(1) {
            continue;
        }
        if let Some(session_id) = frame.pointer("/result/session_id").and_then(Value::as_str) {
            return session_id.to_string();
        }
        panic!("session/new failed: {frame}");
    }
}

// ── Fixture ─────────────────────────────────────────────────────────────────

fn seed_global_db(db_path: &Path) {
    common::seed_test_catalog(db_path, common::TEST_CATALOG_ENDPOINT, 128_000);
    common::seed_global_db(db_path, &common::default_test_global());
}

fn make_workspace(dir: &Path, name: &str) -> (PathBuf, String) {
    let root = dir.join(name);
    std::fs::create_dir_all(&root).expect("workspace dir");
    init_workspace(&root).expect("init workspace");
    let workspace_id = peek_workspace_id(&root).expect("workspace identity");
    (root, workspace_id)
}

/// A real daemon (`daemon_mode = true`) behind a real axum listener, booted the
/// way `run_daemon` does: a permanent default workspace mounts first.
struct Env {
    _dir: TempDir,
    daemon: DaemonState,
    turn_guards: Arc<TurnGuardRegistry>,
    api: Api,
    addr: std::net::SocketAddr,
    root_default: PathBuf,
    default_id: String,
    root_a: PathBuf,
    root_b: PathBuf,
    root_c: PathBuf,
    root_d: PathBuf,
}

impl Env {
    async fn start() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("litecode.db");
        seed_global_db(&db_path);

        let turn_guards = Arc::new(TurnGuardRegistry::new());
        let engine_manager = Arc::new(EngineManager::new());
        let mut writer =
            SettingsWriter::with_registry(db_path.clone(), Arc::clone(&turn_guards));
        writer.set_engine_manager(Arc::clone(&engine_manager));
        let mut daemon = DaemonState::new(
            engine_manager,
            Arc::new(writer),
            Arc::clone(&turn_guards),
            None,
            db_path,
            None,
            true,
        );

        // ① the permanent default workspace, exactly like `run_daemon`.
        let (root_default, default_id) = make_workspace(dir.path(), "ws_default");
        daemon
            .mount_workspace(root_default.clone(), None)
            .unwrap_or_else(|error| panic!("mount default: {error:#}"));
        daemon.default_workspace_id = Some(default_id.clone());

        let web_dist = dir.path().join("web-dist");
        std::fs::create_dir_all(&web_dist).expect("web dist");
        std::fs::write(web_dist.join("index.html"), "<!DOCTYPE html><html></html>")
            .expect("index.html");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = router::daemon_router(daemon.clone(), web_dist);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let api = Api::new(addr);
        let mut ready = false;
        for _ in 0..200 {
            if api.get("/health").await.status == 200 {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(ready, "daemon never became ready");

        let (root_a, _) = make_workspace(dir.path(), "ws_a");
        let (root_b, _) = make_workspace(dir.path(), "ws_b");
        let (root_c, _) = make_workspace(dir.path(), "ws_c");
        let (root_d, _) = make_workspace(dir.path(), "ws_d");

        Self {
            _dir: dir,
            daemon,
            turn_guards,
            api,
            addr,
            root_default,
            default_id,
            root_a,
            root_b,
            root_c,
            root_d,
        }
    }

    async fn mount(&self, root: &Path) -> String {
        let reply = self
            .api
            .post(
                "/api/workspaces",
                json!({ "root": root.to_string_lossy() }),
            )
            .await;
        assert_eq!(reply.status, 200, "mount {}: {}", root.display(), reply.body);
        assert_eq!(reply.body["mounted"], json!(true));
        reply.id().to_string()
    }

    /// Mount straight through the daemon (no HTTP) and hand back the instance.
    /// The daemon keeps its own handle, so this clone stays valid.
    fn mounted(&self, root: &Path) -> ServeState {
        self.daemon
            .mount_workspace(root.to_path_buf(), None)
            .unwrap_or_else(|error| panic!("mount {}: {error:#}", root.display()))
            .state
            .clone()
    }

    fn write(&self, root: &Path, name: &str, contents: &str) {
        std::fs::write(root.join(name), contents).expect("write marker");
    }
}

// ── 0. Index residency LRU: cooling evicts, unmount forgets, broker lives ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_index_lru_cooling_and_broker_survives_unmount() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("litecode.db");
    seed_global_db(&db_path);

    let turn_guards = Arc::new(TurnGuardRegistry::new());
    let engine_manager = Arc::new(EngineManager::new());
    let mut writer = SettingsWriter::with_registry(db_path.clone(), Arc::clone(&turn_guards));
    writer.set_engine_manager(Arc::clone(&engine_manager));
    let daemon = DaemonState::new(
        engine_manager,
        Arc::new(writer),
        Arc::clone(&turn_guards),
        None,
        db_path,
        None,
        true,
    );
    daemon.set_index_lru_max_for_test(1);

    let (root_a, _) = make_workspace(dir.path(), "ws_lru_a");
    let (root_b, _) = make_workspace(dir.path(), "ws_lru_b");
    let id_a = daemon
        .mount_workspace(root_a, None)
        .expect("mount a")
        .workspace_id()
        .to_string();
    let id_b = daemon
        .mount_workspace(root_b, None)
        .expect("mount b")
        .workspace_id()
        .to_string();
    assert_eq!(daemon.mounted_count(), 2);
    // Both workspaces share one daemon-wide broker.
    assert!(daemon.engine_manager.embed_broker().is_some());

    daemon.touch_workspace_index(&id_a);
    assert!(daemon.hot_index_workspaces().contains(&id_a));
    daemon.touch_workspace_index(&id_b);
    daemon.cool_lru_workspaces(&id_b);

    let hot = daemon.hot_index_workspaces();
    assert!(!hot.contains(&id_a), "LRU evicts A, hot = {hot:?}");
    assert!(hot.contains(&id_b), "B stays hot, hot = {hot:?}");

    let removed = daemon
        .unmount_workspace(&id_a, false)
        .await
        .expect("unmount a");
    assert!(removed, "A unmounted");
    let hot = daemon.hot_index_workspaces();
    assert!(!hot.contains(&id_a), "unmount forgets A, hot = {hot:?}");
    assert!(
        daemon.engine_manager.embed_broker().is_some(),
        "broker survives an unmount"
    );
    assert!(daemon.get_mounted(&id_b).is_some(), "B stays mounted");
    assert_eq!(daemon.mounted_count(), 1);
}

// ── 1. HTTP routing + isolation ─────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_http_workspace_routing_and_isolation() {
    let env = Env::start().await;
    let id_a = env.mount(&env.root_a).await;
    let id_b = env.mount(&env.root_b).await;
    assert_ne!(id_a, id_b, "distinct roots own distinct identities");

    // /health advertises the daemon flag and the mounted set.
    let health = env.api.get("/health").await;
    assert_eq!(health.status, 200);
    assert_eq!(health.body["ok"], json!(true));
    assert_eq!(health.body["daemon"], json!(true));
    let health_ids: Vec<&str> = health.body["workspaces"]
        .as_array()
        .expect("health workspaces")
        .iter()
        .filter_map(|entry| entry["workspace_id"].as_str())
        .collect();
    assert!(health_ids.contains(&id_a.as_str()));
    assert!(health_ids.contains(&id_b.as_str()));

    // The registry lists the permanent default plus both mounts.
    let listed = env.api.get("/api/workspaces").await;
    assert_eq!(listed.status, 200);
    let rows = listed.body["workspaces"].as_array().expect("workspaces").clone();
    assert_eq!(rows.len(), 3, "default + A + B registered: {listed:?}");
    assert!(rows.iter().all(|row| row["mounted"] == json!(true)));
    assert_eq!(rows[0]["workspace_id"], json!(env.default_id));
    assert_eq!(rows[0]["is_default"], json!(true), "default leads: {listed:?}");
    assert_eq!(
        rows.iter().filter(|row| row["is_default"] == json!(true)).count(),
        1,
        "exactly one default row: {listed:?}"
    );

    // Reorder persists and never demotes the default workspace.
    let reordered = env
        .api
        .patch(
            "/api/workspaces/order",
            json!({ "workspace_ids": [id_b, id_a] }),
        )
        .await;
    assert_eq!(reordered.status, 200, "{:?}", reordered.body);
    let order = &reordered.body["workspaces"];
    assert_eq!(order[0]["workspace_id"], json!(env.default_id));
    assert_eq!(order[1]["workspace_id"], json!(id_b));
    assert_eq!(order[2]["workspace_id"], json!(id_a));
    let persisted = env.api.get("/api/workspaces").await;
    assert_eq!(persisted.body["workspaces"][1]["workspace_id"], json!(id_b));
    assert_eq!(persisted.body["workspaces"][2]["workspace_id"], json!(id_a));

    env.write(&env.root_a, "only_a.txt", "marker-a");
    env.write(&env.root_b, "only_b.txt", "marker-b");

    // Instance-scoped path form: /api/workspaces/{id}/workspace/... → A.
    let file_a = env
        .api
        .get(&format!("/api/workspaces/{id_a}/workspace/file?path=only_a.txt"))
        .await;
    assert_eq!(file_a.status, 200, "{:?}", file_a.body);
    assert_eq!(file_a.workspace_tag.as_deref(), Some(id_a.as_str()));
    assert_eq!(file_a.body["data"]["content"], json!("marker-a"));

    let tree_a = env
        .api
        .get(&format!("/api/workspaces/{id_a}/workspace/tree?path="))
        .await;
    assert_eq!(tree_a.status, 200, "{:?}", tree_a.body);
    assert_eq!(tree_a.workspace_tag.as_deref(), Some(id_a.as_str()));
    assert!(
        tree_a.body.to_string().contains("only_a.txt"),
        "A's tree sees A's file: {}",
        tree_a.body
    );
    assert!(
        !tree_a.body.to_string().contains("only_b.txt"),
        "A's tree must not see B's file: {}",
        tree_a.body
    );

    // A cannot read B's marker, and vice versa.
    let cross_a = env
        .api
        .get(&format!("/api/workspaces/{id_a}/workspace/file?path=only_b.txt"))
        .await;
    assert!(cross_a.status >= 400, "A must not read B's file: {:?}", cross_a.body);
    let file_b = env
        .api
        .get(&format!("/api/workspaces/{id_b}/workspace/file?path=only_b.txt"))
        .await;
    assert_eq!(file_b.status, 200, "{:?}", file_b.body);
    assert_eq!(file_b.workspace_tag.as_deref(), Some(id_b.as_str()));
    let cross_b = env
        .api
        .get(&format!("/api/workspaces/{id_b}/workspace/file?path=only_a.txt"))
        .await;
    assert!(cross_b.status >= 400, "B must not read A's file: {:?}", cross_b.body);

    // Header form: X-Workspace-Id selects the instance.
    let via_header = env
        .api
        .get_as("/api/workspace/file?path=only_a.txt", &id_a)
        .await;
    assert_eq!(via_header.status, 200, "{:?}", via_header.body);
    assert_eq!(via_header.workspace_tag.as_deref(), Some(id_a.as_str()));

    // No header, no workspace_id: the request resolves to the default mount.
    env.write(&env.root_default, "only_default.txt", "marker-default");
    let no_header = env.api.get("/api/workspace/file?path=only_default.txt").await;
    assert_eq!(no_header.status, 200, "{:?}", no_header.body);
    assert_eq!(
        no_header.workspace_tag.as_deref(),
        Some(env.default_id.as_str()),
        "an unnamed request binds to the permanent default workspace"
    );
    assert_eq!(no_header.body["data"]["content"], json!("marker-default"));

    // Global settings are daemon-owned; workspace settings need the id prefix.
    let global_settings = env.api.get("/api/settings").await;
    assert_eq!(global_settings.status, 200, "{:?}", global_settings.body);
    assert!(
        global_settings.workspace_tag.is_none(),
        "a bare /api/settings call must not reach any instance: {:?}",
        global_settings.body
    );
    let ws_engines = env
        .api
        .get(&format!("/api/workspaces/{id_a}/settings/engines"))
        .await;
    assert_eq!(ws_engines.status, 200, "{:?}", ws_engines.body);
    assert_eq!(ws_engines.workspace_tag.as_deref(), Some(id_a.as_str()));
    let bare_engines = env.api.get("/api/settings/engines").await;
    assert_eq!(
        bare_engines.status, 404,
        "workspace-only settings must not answer on the daemon surface: {:?}",
        bare_engines.body
    );

    let unknown_id = env.api.get_as("/api/workspace/tree", "no-such-workspace").await;
    assert_eq!(unknown_id.status, 404, "{:?}", unknown_id.body);
    assert_eq!(unknown_id.error(), "unknown_workspace");

    // Unknown id in the path form is refused before any handler runs.
    let unknown_path = env.api.get("/api/workspaces/no-such-workspace/workspace/tree").await;
    assert_eq!(unknown_path.status, 404, "{:?}", unknown_path.body);
    assert_eq!(unknown_path.error(), "unknown_workspace");
}

// ── 2. Per-workspace turn guard on two different write domains ──────────────

fn engine_body() -> Value {
    json!({ "version": 1, "lsp": { "desired": false, "servers": [] }, "retrieval": { "desired": false } })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_dual_domain_turn_guard_isolation() {
    let env = Env::start().await;
    let state_a = env.mounted(&env.root_a);
    let state_b = env.mounted(&env.root_b);
    let id_a = state_a.workspace_id.clone();
    let id_b = state_b.workspace_id.clone();
    let guard_a = Arc::clone(&state_a.turn_guard);
    assert!(
        !Arc::ptr_eq(&guard_a, &state_b.turn_guard),
        "each workspace owns its own guard"
    );
    // One guard per mounted workspace: default, A and B.
    assert_eq!(env.turn_guards.active_workspaces(), 3);

    guard_a.begin_turn();

    // A's workspace-scoped write domain is closed while its turn runs...
    let blocked = env
        .api
        .put(&format!("/api/workspaces/{id_a}/settings/engines"), engine_body())
        .await;
    assert_eq!(blocked.status, 409, "{:?}", blocked.body);
    assert_eq!(blocked.error(), "turn_in_progress");

    // ...B's is untouched, because the guard is per workspace, not per process.
    let allowed_b = env
        .api
        .put(&format!("/api/workspaces/{id_b}/settings/engines"), engine_body())
        .await;
    assert!(
        allowed_b.status < 300,
        "B must not be gated by A's turn: {:?}",
        allowed_b.body
    );

    // ...and the global domain is never gated by a workspace turn: it is
    // daemon-owned, so it has no workspace prefix to dispatch into.
    let global_log = env
        .api
        .put("/api/settings/log", json!({ "level": "info" }))
        .await;
    assert!(
        global_log.status < 300,
        "the global domain must ignore a workspace turn: {:?}",
        global_log.body
    );
    let prefixed_log = env
        .api
        .put(&format!("/api/workspaces/{id_a}/settings/log"), json!({ "level": "info" }))
        .await;
    assert_eq!(
        prefixed_log.status, 404,
        "install-wide settings are never workspace-scoped: {:?}",
        prefixed_log.body
    );

    guard_a.end_turn();
    let after_turn = env
        .api
        .put(&format!("/api/workspaces/{id_a}/settings/engines"), engine_body())
        .await;
    assert!(after_turn.status < 300, "{:?}", after_turn.body);
}

// ── 3. Read-only usage fanout reaches mounted and cold workspaces ───────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_readonly_usage_fanout_mounted_and_cold() {
    let env = Env::start().await;
    let id_a = env.mounted(&env.root_a).workspace_id.clone();
    let id_b = env.mounted(&env.root_b).workspace_id.clone();

    // C: registered and readable from disk, but never left mounted.
    let id_c = env.mounted(&env.root_c).workspace_id.clone();
    assert!(env
        .daemon
        .unmount_workspace(&id_c, false)
        .await
        .expect("unmount C"));
    assert!(env.daemon.get_mounted(&id_c).is_none(), "C is cold");
    let c_db = env.root_c.join(".litecode").join("sessions.db");
    assert!(c_db.is_file(), "C keeps a valid sessions.db after unmount");

    // Mounted instance: usage comes from the live service, tagged with its id.
    let one_a = env.api.get(&format!("/api/workspaces/{id_a}/usage")).await;
    assert_eq!(one_a.status, 200, "{:?}", one_a.body);
    assert_eq!(one_a.body["workspace_id"], json!(id_a));
    assert_eq!(one_a.body["mounted"], json!(true));
    assert!(one_a.body["usage"].is_object(), "usage payload: {}", one_a.body);

    // Cold instance: read straight from disk, still routed to its own id.
    let one_c = env.api.get(&format!("/api/workspaces/{id_c}/usage")).await;
    assert_eq!(one_c.status, 200, "{:?}", one_c.body);
    assert_eq!(one_c.body["workspace_id"], json!(id_c));
    assert_eq!(one_c.body["mounted"], json!(false));

    // Fanout covers the default, A, B and cold C in one pass.
    let all = env.api.get("/api/workspaces/usage").await;
    assert_eq!(all.status, 200, "{:?}", all.body);
    assert_eq!(all.body["errors"].as_array().map(Vec::len), Some(0), "{:?}", all.body);
    let per_workspace = all.body["per_workspace"].as_array().expect("per_workspace");
    let mut ids: Vec<&str> = per_workspace
        .iter()
        .filter_map(|entry| entry["workspace_id"].as_str())
        .collect();
    ids.sort_unstable();
    let mut expected = vec![
        env.default_id.as_str(),
        id_a.as_str(),
        id_b.as_str(),
        id_c.as_str(),
    ];
    expected.sort_unstable();
    assert_eq!(ids, expected, "fanout must cover every registered workspace");
    assert_eq!(all.body["totals"]["workspaces"], json!(4));

    // A's single-workspace reply is exactly the fanout's A slice: no bleed.
    let slice_a = per_workspace
        .iter()
        .find(|entry| entry["workspace_id"].as_str() == Some(id_a.as_str()))
        .expect("A in fanout");
    assert_eq!(slice_a["usage"], one_a.body["usage"]);

    // Fanning out never mounts the cold workspace.
    assert!(env.daemon.get_mounted(&id_c).is_none(), "C stayed cold");
    let listed = env.api.get("/api/workspaces").await;
    let row_c = listed.body["workspaces"]
        .as_array()
        .expect("workspaces")
        .iter()
        .find(|row| row["workspace_id"].as_str() == Some(id_c.as_str()))
        .expect("C in registry");
    assert_eq!(row_c["mounted"], json!(false));
}

// ── 4. WS multiplexing, lease release and unmount ───────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_ws_multiplexing_and_unmount_lease_release() {
    let env = Env::start().await;
    let id_a = env.mount(&env.root_a).await;
    let id_b = env.mount(&env.root_b).await;
    env.write(&env.root_a, "only_a.txt", "marker-a");

    // An unnamed socket binds to the permanent default workspace.
    let mut ws_default = ws_connect(env.addr, "").await;
    let default_hello = until_method(&mut ws_default, "server/hello").await;
    assert_eq!(
        default_hello["params"]["workspace_id"],
        json!(env.default_id),
        "an unnamed WS binds to the default workspace: {default_hello}"
    );
    let default_stats = until_method(&mut ws_default, "server/stats").await;
    assert!(
        default_stats.get("workspace_id").is_none(),
        "aggregate daemon stats are unscoped: {default_stats}"
    );
    assert!(
        default_stats["params"]["rss_kb"].as_u64().is_some_and(|kb| kb > 0),
        "one sampler covers the whole daemon tree: {default_stats}"
    );
    drop(ws_default);
    // Only an explicit unknown id is a hard rejection.
    let (status, body) = ws_rejection(env.addr, "?workspace_id=no-such-workspace").await;
    assert_eq!(status, 404, "unknown WS: {body}");
    assert_eq!(body["error"], json!("unknown_workspace"));

    // A's socket: hello names the whole workspace set, not just A.
    let mut ws_a = ws_connect(env.addr, &id_a).await;
    let hello = until_method(&mut ws_a, "server/hello").await;
    assert_eq!(hello["params"]["workspace_id"], json!(id_a));
    let hello_ids: Vec<&str> = hello["params"]["workspaces"]
        .as_array()
        .expect("hello workspaces")
        .iter()
        .filter_map(|entry| entry["workspace_id"].as_str())
        .collect();
    assert!(hello_ids.contains(&id_a.as_str()), "hello carries A: {hello}");
    assert!(
        hello_ids.contains(&id_b.as_str()),
        "hello on A must carry every workspace: {hello}"
    );

    // Dynamically mounting D pushes daemon/workspaces and daemon/workspace_roster onto A's open socket.
    let id_d = env.mount(&env.root_d).await;
    let workspaces_ev = until_method(&mut ws_a, "daemon/workspaces").await;
    let mounted_row = workspaces_ev["params"]["workspaces"]
        .as_array()
        .expect("workspaces array")
        .iter()
        .find(|row| row["workspace_id"] == json!(id_d))
        .expect("daemon/workspaces carries newly mounted D");
    assert_eq!(mounted_row["mounted"], json!(true));
    assert!(
        mounted_row["root"].as_str().is_some_and(|root| !root.is_empty()),
        "daemon/workspaces names D's root: {mounted_row}"
    );
    let roster_ev = until_method(&mut ws_a, "daemon/workspace_roster").await;
    assert_eq!(roster_ev["params"]["workspace_id"], json!(id_d));
    assert_eq!(roster_ev["params"]["mounted"], json!(true));

    // B's socket is the control plane witness for A's unmount later.
    let mut ws_b = ws_connect(env.addr, &id_b).await;
    let _ = until_method(&mut ws_b, "server/hello").await;

    // B's lifecycle reaches A's socket tagged with B — cross-workspace fanout.
    // Empty root sessions stay unlisted until content/title/delete; deleting emits SessionRemoved.
    let session_b = new_session(&mut ws_b).await;
    ws_b.send(Message::Text(
        json!({"jsonrpc": "2.0", "id": 102, "method": "session/delete", "params": {"id": session_b}})
            .to_string()
            .into(),
    ))
    .await
    .expect("delete session_b");
    let cross = until_workspace_method(&mut ws_a, "session/lifecycle", &id_b).await;
    assert_eq!(
        frame_workspace(&cross),
        id_b,
        "A's socket must receive B's lifecycle tagged with B: {cross}"
    );
    assert_eq!(
        cross.pointer("/params/session_id").and_then(Value::as_str),
        Some(session_b.as_str()),
        "B's own session must be the one announced: {cross}"
    );

    // A's own lifecycle is delivered once, through the daemon forwarder, and
    // is never re-tagged as B or duplicated.
    let session_a = new_session(&mut ws_a).await;
    ws_a.send(Message::Text(
        json!({"jsonrpc": "2.0", "id": 103, "method": "session/delete", "params": {"id": session_a}})
            .to_string()
            .into(),
    ))
    .await
    .expect("delete session_a");
    let own = drain_for(&mut ws_a, QUIET_WINDOW).await;
    let mut seen: Vec<(String, String, String)> = Vec::new();
    for frame in &own {
        let workspace = frame_workspace(frame);
        // Untagged frames are per-connection replies/snapshots, not lifecycle.
        if workspace.is_empty() {
            continue;
        }
        let params = frame.get("params").cloned().unwrap_or(Value::Null);
        let session_id = params
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if session_id != session_a {
            continue;
        }
        assert_eq!(
            workspace, id_a,
            "A's own session must never be tagged with another workspace: {frame}"
        );
        let event = params
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let key = (method_of(frame).to_string(), event, session_id.to_string());
        assert!(
            !seen.contains(&key),
            "duplicate lifecycle frame on A's own socket: {key:?}"
        );
        seen.push(key);
    }

    // Mid-turn unmount is refused: the turn owns its workspace.
    let state_a = env
        .daemon
        .get_mounted(&id_a)
        .expect("A mounted")
        .state
        .clone();
    let guard_a = Arc::clone(&state_a.turn_guard);
    guard_a.begin_turn();
    let blocked = env.api.delete(&format!("/api/workspaces/{id_a}")).await;
    assert_eq!(
        blocked.status, 409,
        "unmount must not race a live turn: {:?}",
        blocked.body
    );
    assert_eq!(blocked.error(), "turn_in_progress");
    assert!(
        env.daemon.get_mounted(&id_a).is_some(),
        "A stays mounted while its turn runs"
    );
    guard_a.end_turn();

    // Daemon-level RPC: request unified daemon/roster over A's open socket.
    ws_a.send(Message::Text(
        json!({
            "jsonrpc": "2.0",
            "id": 701,
            "method": "daemon/roster",
            "params": {}
        })
        .to_string()
        .into(),
    ))
    .await
    .expect("send daemon/roster");
    let mux_reply = loop {
        let frame = next_frame(&mut ws_a, FRAME_TIMEOUT)
            .await
            .expect("daemon/roster reply");
        if frame.get("id") == Some(&json!(701)) {
            break frame;
        }
    };
    let rosters = mux_reply["result"]["rosters"]
        .as_array()
        .expect("rosters array");
    assert!(
        rosters.iter().any(|r| r["workspace_id"] == json!(id_b)),
        "daemon/roster includes sibling B: {mux_reply}"
    );

    // Unmount A while ws_a is open: A's lane tears down, but the multiplexed WS stays open.
    let removed = env.api.delete(&format!("/api/workspaces/{id_a}")).await;
    assert_eq!(removed.status, 200, "{:?}", removed.body);
    assert_eq!(removed.body["disk_untouched"], json!(true));
    assert!(env.daemon.get_mounted(&id_a).is_none(), "A is unmounted");

    // B's socket sees the unmount, tagged with A.
    let unmounted = until_workspace_method(&mut ws_b, "workspace/unmounted", &id_a).await;
    assert_eq!(unmounted["workspace_id"], json!(id_a));

    // ws_a also sees A's unmount and remains open for sibling workspaces.
    let own_unmount = until_workspace_method(&mut ws_a, "workspace/unmounted", &id_a).await;
    assert_eq!(own_unmount["workspace_id"], json!(id_a));
    ws_a.send(Message::Text(
        json!({
            "jsonrpc": "2.0",
            "id": 702,
            "method": "session/new",
            "workspace_id": id_b,
            "params": {}
        })
        .to_string()
        .into(),
    ))
    .await
    .expect("ws_a stays alive for sibling B");
    let still_alive = loop {
        let frame = next_frame(&mut ws_a, FRAME_TIMEOUT)
            .await
            .expect("ws_a sibling reply after A unmount");
        if frame.get("id") == Some(&json!(702)) {
            break frame;
        }
    };
    assert_eq!(still_alive["workspace_id"], json!(id_b));

    // A write RPC aimed at cold A over ws_a returns structured workspace_not_mounted.
    ws_a.send(Message::Text(
        json!({
            "jsonrpc": "2.0",
            "id": 703,
            "method": "session/new",
            "workspace_id": id_a,
            "params": {}
        })
        .to_string()
        .into(),
    ))
    .await
    .expect("send rpc to unmounted A");
    let cold_err = loop {
        let frame = next_frame(&mut ws_a, FRAME_TIMEOUT)
            .await
            .expect("workspace_not_mounted reply");
        if frame.get("id") == Some(&json!(703)) {
            break frame;
        }
    };
    assert_eq!(cold_err["workspace_id"], json!(id_a));
    assert_eq!(
        cold_err["error"]["data"]["code"],
        json!("workspace_not_mounted"),
        "{cold_err}"
    );

    // The lease is free the moment A unmounts, even with clone handles alive.
    let mut released = None;
    for _ in 0..100 {
        match WorkspaceWriteLease::acquire(&env.root_a.join(".litecode")) {
            Ok(lease) => {
                released = Some(lease);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    assert!(
        released.is_some(),
        "unmounting A must release its WorkspaceWriteLease immediately"
    );
    drop(released);
    // B is still mounted, so it still owns its own folder.
    assert!(
        WorkspaceWriteLease::acquire(&env.root_b.join(".litecode")).is_err(),
        "B keeps its lease while mounted"
    );

    // A's HTTP surface is gone while it is cold.
    let a_gone = env
        .api
        .get(&format!("/api/workspaces/{id_a}/workspace/tree"))
        .await;
    assert!(
        a_gone.status >= 400,
        "A must not serve while unmounted: {:?}",
        a_gone.body
    );

    // Unmount never touches disk, so the same folder remounts cleanly.
    assert!(
        env.root_a.join("only_a.txt").is_file(),
        "unmount must not delete workspace files"
    );
    assert!(
        env.root_a.join(".litecode").join("sessions.db").is_file(),
        "unmount must not delete sessions.db"
    );
    assert!(env.root_a.is_dir(), "unmount must not delete the folder");

    let remounted = env
        .api
        .post(
            "/api/workspaces",
            json!({ "root": env.root_a.to_string_lossy() }),
        )
        .await;
    assert_eq!(
        remounted.status, 200,
        "remount must succeed right after unmount: {:?}",
        remounted.body
    );
    assert_eq!(remounted.body["mounted"], json!(true));
    assert_eq!(remounted.id(), id_a, "same folder, same identity");

    // Upkeep is per mount: a dynamic mount owns its tasks.
    let mounted_a = env.daemon.get_mounted(&id_a).expect("A remounted");
    assert!(mounted_a.upkeep_started(), "remount must start upkeep");
    assert!(
        mounted_a.task_count() > 0,
        "a mounted workspace owns upkeep tasks"
    );
    let mounted_d = env.daemon.get_mounted(&id_d).expect("D mounted");
    assert!(
        mounted_d.upkeep_started() && mounted_d.task_count() > 0,
        "a dynamically mounted workspace owns its upkeep tasks"
    );

    // B is unaffected: its HTTP surface still answers.
    env.write(&env.root_b, "only_b.txt", "marker-b");
    let b_file = env
        .api
        .get(&format!("/api/workspaces/{id_b}/workspace/file?path=only_b.txt"))
        .await;
    assert_eq!(b_file.status, 200, "B still serves: {:?}", b_file.body);
    assert_eq!(env.daemon.mounted_count(), 4, "default, A, B and D are mounted");
}

// ── 5. Cold registry boot + background session roster ──────────────────────

/// A `--daemon` base whose registry is empty and which has mounted nothing yet.
async fn zero_mount_daemon(
    db_path: &Path,
    web_dist: &Path,
) -> (DaemonState, Api, std::net::SocketAddr) {
    let turn_guards = Arc::new(TurnGuardRegistry::new());
    let engine_manager = Arc::new(EngineManager::new());
    let mut writer = SettingsWriter::with_registry(db_path.to_path_buf(), Arc::clone(&turn_guards));
    writer.set_engine_manager(Arc::clone(&engine_manager));
    let daemon = DaemonState::new(
        engine_manager,
        Arc::new(writer),
        turn_guards,
        None,
        db_path.to_path_buf(),
        None,
        true,
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = router::daemon_router(daemon.clone(), web_dist.to_path_buf());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let api = Api::new(addr);
    let mut ready = false;
    for _ in 0..200 {
        if api.get("/health").await.status == 200 {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(ready, "daemon never became ready");
    (daemon, api, addr)
}

/// An empty registry is a healthy daemon; the rail gets its roster over HTTP.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_cold_registry_boot_and_background_sessions_endpoint() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("litecode.db");
    seed_global_db(&db_path);
    let web_dist = dir.path().join("web-dist");
    std::fs::create_dir_all(&web_dist).expect("web dist");
    std::fs::write(web_dist.join("index.html"), "<!DOCTYPE html><html></html>")
        .expect("index.html");
    let (root_a, id_a) = make_workspace(dir.path(), "ws_zero");

    // 1. Cold boot: empty registry, still ready.
    let (daemon, api, addr) = zero_mount_daemon(&db_path, &web_dist).await;
    let health = api.get("/health").await;
    assert_eq!(health.status, 200, "{:?}", health.body);
    assert_eq!(health.body["ok"], json!(true));
    assert_eq!(health.body["daemon"], json!(true));
    assert_eq!(health.body["workspaces"], json!([]));
    assert_eq!(health.body["registered_count"], json!(0), "{:?}", health.body);

    let roster = api.get("/api/workspaces").await;
    assert_eq!(roster.status, 200, "{:?}", roster.body);
    assert_eq!(roster.body["ok"], json!(true));
    assert_eq!(roster.body["workspaces"], json!([]));

    // 2. Mount A, then read its roster without routing a socket there.
    let mounted = api
        .post(
            "/api/workspaces",
            json!({ "root": root_a.to_string_lossy() }),
        )
        .await;
    assert_eq!(mounted.status, 200, "{:?}", mounted.body);
    assert_eq!(mounted.id(), id_a);

    // Legacy HTTP session-list endpoints are retired (404 / 405).
    let retired_one = api.get(&format!("/api/workspaces/{id_a}/sessions")).await;
    assert_eq!(retired_one.status, 404, "legacy per-workspace sessions route must be gone");
    let retired_all = api.get("/api/workspaces/sessions").await;
    assert!(
        retired_all.status == 404 || retired_all.status == 405,
        "legacy bulk sessions route must be gone, got {}",
        retired_all.status
    );

    // 3. The socket handshake pushes both `server/hello` and `daemon/roster`.
    let mut ws = ws_connect(addr, &id_a).await;
    let hello = until_method(&mut ws, "server/hello").await;
    assert_eq!(hello["params"]["workspace_id"], json!(id_a), "{hello}");
    assert_eq!(
        hello["params"]["workspaces"].as_array().map(Vec::len),
        Some(1),
        "hello must carry the one mounted workspace: {hello}"
    );
    let initial_roster = until_method(&mut ws, "daemon/roster").await;
    let ws_a_roster = initial_roster["params"]["rosters"]
        .as_array()
        .expect("rosters")
        .iter()
        .find(|row| row["workspace_id"] == json!(id_a))
        .expect("mounted A in daemon/roster");
    assert_eq!(ws_a_roster["mounted"], json!(true));
    assert!(ws_a_roster["sessions"].is_array());
    assert!(ws_a_roster["folders"].is_array());
    assert!(ws_a_roster["bots"].is_array());

    // Seed one titled session via WS so it is listed even after A unmounts.
    let seeded_sid = new_session(&mut ws).await;
    ws.send(Message::Text(
        json!({
            "jsonrpc": "2.0",
            "id": 901,
            "method": "session/rename",
            "workspace_id": id_a,
            "params": { "id": seeded_sid, "title": "cold readable session" }
        })
        .to_string()
        .into(),
    ))
    .await
    .expect("rename seeded session");
    let mut saw_rename_reply = false;
    let mut saw_roster_push = false;
    while !(saw_rename_reply && saw_roster_push) {
        let frame = next_frame(&mut ws, FRAME_TIMEOUT)
            .await
            .expect("rename reply + daemon/workspace_roster push");
        if frame.get("id") == Some(&json!(901)) {
            assert!(frame.get("error").is_none(), "rename failed: {frame}");
            saw_rename_reply = true;
        }
        if frame.get("method") == Some(&json!("daemon/workspace_roster"))
            && frame.get("workspace_id") == Some(&json!(id_a))
            && frame["params"]["sessions"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|s| s["id"] == json!(seeded_sid) && s["title"] == json!("cold readable session")))
        {
            saw_roster_push = true;
        }
    }
    drop(ws);

    // 4. Unmount keeps the registry row; daemon roster serves cold A read-only without mounting.
    let unmounted = api.delete(&format!("/api/workspaces/{id_a}")).await;
    assert_eq!(unmounted.status, 200, "{:?}", unmounted.body);
    assert!(daemon.get_mounted(&id_a).is_none(), "A is unmounted");
    let cold_snap = daemon.roster_snapshot().await.expect("cold daemon roster snapshot");
    let cold_row = cold_snap
        .rosters
        .iter()
        .find(|row| row.workspace_id == id_a)
        .expect("cold A stays in daemon roster");
    assert!(!cold_row.mounted);
    assert!(
        cold_row.sessions.iter().any(|s| s.id == seeded_sid),
        "cold daemon roster must retain persisted sessions: {:?}",
        cold_row.sessions
    );
    assert!(
        daemon.get_mounted(&id_a).is_none(),
        "cold roster read must not mount workspace A"
    );
    // Cold reads must never acquire WorkspaceWriteLease.
    let lease = WorkspaceWriteLease::acquire(&root_a.join(".litecode"))
        .expect("cold read must leave write lease free");
    drop(lease);

    drop(daemon);
    let rows = litecode::config::global_db::load_workspace_registry(&db_path).expect("registry");
    assert_eq!(rows.len(), 1, "unmount keeps the row: {rows:?}");
    assert_eq!(rows[0].workspace_id, id_a);
    assert!(PathBuf::from(&rows[0].root).is_dir(), "root survives: {rows:?}");

    // The second base starts empty, then replays the registry like run_daemon.
    let (daemon2, api2, _addr2) = zero_mount_daemon(&db_path, &web_dist).await;
    let before = api2.get("/health").await;
    assert_eq!(before.body["workspaces"], json!([]), "{:?}", before.body);
    assert_eq!(before.body["registered_count"], json!(1), "{:?}", before.body);
    for row in &rows {
        let root = PathBuf::from(&row.root);
        if root.is_dir() {
            daemon2
                .mount_workspace(root, None)
                .unwrap_or_else(|error| panic!("auto-remount {}: {error:#}", row.root));
        }
    }
    assert!(daemon2.get_mounted(&id_a).is_some(), "A restored at boot");

    let after = api2.get("/health").await;
    assert_eq!(after.body["daemon"], json!(true));
    assert_eq!(after.body["registered_count"], json!(1));
    let live = after.body["workspaces"].as_array().expect("workspaces");
    assert_eq!(live.len(), 1, "{after:?}");
    assert_eq!(live[0]["workspace_id"], json!(id_a));
    let restored_snap = daemon2.roster_snapshot().await.expect("restored roster");
    let restored_row = restored_snap
        .rosters
        .iter()
        .find(|row| row.workspace_id == id_a)
        .expect("restored A in roster");
    assert!(restored_row.mounted);
    assert!(restored_row.sessions.iter().any(|s| s.id == seeded_sid));

    let _ = api2.delete(&format!("/api/workspaces/{id_a}")).await;
}

// ── 6. Daemon surfaces: permanent default, global engines, aggregated tools ─

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_default_workspace_engine_and_aggregated_tool_surfaces() {
    use litecode::config::schema::{CustomToolDefinition, ToolSchema};
    use litecode::config::workspace::{WorkspaceCustomToolsFile, write_workspace_custom_tools};

    let env = Env::start().await;
    let id_a = env.mount(&env.root_a).await;

    // The permanent default workspace is a mounted registry row with the flag.
    let listed = env.api.get("/api/workspaces").await;
    let rows = listed.body["workspaces"].as_array().expect("workspaces");
    let default_row = rows
        .iter()
        .find(|row| row["workspace_id"] == json!(env.default_id))
        .expect("default row");
    assert_eq!(default_row["is_default"], json!(true), "{default_row}");
    assert_eq!(default_row["mounted"], json!(true), "{default_row}");
    assert_eq!(rows[0]["workspace_id"], json!(env.default_id));

    // It is never unmountable and never removable from the registry.
    let refused = env
        .api
        .delete(&format!("/api/workspaces/{}", env.default_id))
        .await;
    assert_eq!(refused.status, 400, "{:?}", refused.body);
    assert_eq!(refused.error(), "cannot_unmount_default_workspace");
    let refused_remove = env
        .api
        .call(
            Method::DELETE,
            &format!("/api/workspaces/{}?remove=true", env.default_id),
            None,
            None,
        )
        .await;
    assert_eq!(refused_remove.status, 400, "{:?}", refused_remove.body);
    assert_eq!(refused_remove.error(), "cannot_unmount_default_workspace");
    assert!(
        env.daemon.get_mounted(&env.default_id).is_some(),
        "the default workspace survives a refused unmount"
    );

    // Install-wide engines live on the daemon, not on a workspace.
    let engines = env.api.get("/api/daemon/engines").await;
    assert_eq!(engines.status, 200, "{:?}", engines.body);
    assert_eq!(engines.body["ok"], json!(true));
    assert!(
        engines.body["data"]["embed_worker"]["alive"].is_boolean(),
        "{:?}",
        engines.body
    );
    for engine in ["webfetch", "websearch"] {
        assert!(
            engines.body["data"]["shared_engines"][engine].is_object(),
            "{engine} is a daemon engine: {:?}",
            engines.body
        );
    }

    // A workspace definition reaches the aggregate tagged with its own owner.
    let mut file = WorkspaceCustomToolsFile::default();
    file.tools.insert(
        "ws_probe".into(),
        CustomToolDefinition {
            name: "ws_probe".into(),
            description: "workspace scoped".into(),
            schema: ToolSchema {
                schema_type: "object".into(),
                properties: json!({}),
                required: Vec::new(),
            },
            command: "echo".into(),
            args: Vec::new(),
            timeout: 120,
            rules: Vec::new(),
            suite: None,
        },
    );
    write_workspace_custom_tools(&env.root_a, &file).expect("workspace custom tool write");

    let tools = env.api.get("/api/settings/available-tools").await;
    assert_eq!(tools.status, 200, "{:?}", tools.body);
    let cards = tools.body["tools"].as_array().expect("tools");
    assert!(
        cards
            .iter()
            .all(|card| card["origin_scope"].is_string()),
        "every card names its layer: {:?}",
        tools.body
    );
    assert!(
        cards.iter().any(|card| card["origin_scope"] == json!("core")),
        "core cards are present once: {:?}",
        tools.body
    );
    let scoped = cards
        .iter()
        .find(|card| card["id"] == json!("ws_probe"))
        .unwrap_or_else(|| panic!("workspace card missing: {:?}", tools.body));
    assert_eq!(scoped["origin_scope"], json!("workspace"), "{scoped}");
    assert_eq!(scoped["workspace_id"], json!(id_a), "{scoped}");
    assert_eq!(scoped["workspace_name"], json!("ws_a"), "{scoped}");

    // Workspace-scoped settings answer under the workspace URL only.
    let workspace_engines = env
        .api
        .get(&format!("/api/workspaces/{id_a}/settings/engines"))
        .await;
    assert_eq!(workspace_engines.status, 200, "{:?}", workspace_engines.body);
    let daemon_engines = env.api.get("/api/settings/engines").await;
    assert_eq!(daemon_engines.status, 404, "{:?}", daemon_engines.body);
}

// ── 7. A regular row (like `--workspace <custom>`) never steals the default ─

/// Step ③ of `run_daemon` mounts `--workspace` as an ordinary row: the
/// permanent default must keep `is_default` and stay un-unmountable, while the
/// extra folder is normally unmountable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extra_workspace_never_steals_the_permanent_default() {
    let env = Env::start().await;
    // Same mount call `run_daemon` makes for an explicit `--workspace`.
    let id_extra = env.mounted(&env.root_a).workspace_id.clone();
    assert_ne!(id_extra, env.default_id, "two distinct identities");

    let listed = env.api.get("/api/workspaces").await;
    let rows = listed.body["workspaces"].as_array().expect("workspaces");
    assert_eq!(rows.len(), 2, "{listed:?}");
    let default_row = rows
        .iter()
        .find(|row| row["workspace_id"] == json!(env.default_id))
        .expect("default row");
    assert_eq!(default_row["is_default"], json!(true), "{default_row}");
    let extra_row = rows
        .iter()
        .find(|row| row["workspace_id"] == json!(id_extra))
        .expect("extra row");
    assert_eq!(
        extra_row["is_default"],
        json!(false),
        "an explicit folder is an ordinary row: {extra_row}"
    );
    assert_eq!(
        rows.iter().filter(|row| row["is_default"] == json!(true)).count(),
        1,
        "exactly one default row: {listed:?}"
    );
    assert_eq!(rows[0]["workspace_id"], json!(env.default_id));

    // The permanent default is refused, in both shapes.
    let refused = env
        .api
        .delete(&format!("/api/workspaces/{}", env.default_id))
        .await;
    assert_eq!(refused.status, 400, "{:?}", refused.body);
    assert_eq!(refused.error(), "cannot_unmount_default_workspace");
    let refused_remove = env
        .api
        .call(
            Method::DELETE,
            &format!("/api/workspaces/{}?remove=true", env.default_id),
            None,
            None,
        )
        .await;
    assert_eq!(refused_remove.status, 400, "{:?}", refused_remove.body);
    assert!(
        env.daemon.get_mounted(&env.default_id).is_some(),
        "the default workspace stays mounted"
    );

    // The extra folder unmounts normally: the user can close what they opened.
    let closed = env.api.delete(&format!("/api/workspaces/{id_extra}")).await;
    assert_eq!(closed.status, 200, "{:?}", closed.body);
    assert!(env.daemon.get_mounted(&id_extra).is_none(), "extra unmounted");
    assert!(
        env.daemon.get_mounted(&env.default_id).is_some(),
        "the default survives the sibling unmount"
    );
}
