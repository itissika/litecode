//! Behavioral contract tests for subagent spawn: the child session must be a
//! first-class citizen — spawned through the same turn machinery as a main
//! session, reading live configuration, and bound to its own agent's provider.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::config::SettingsWriter;
use crate::config::TurnGuard;
use crate::config::global_db;
use crate::config::resolved::{WorkspaceState, resolve};
use crate::config::schema::{AgentProfile, AgentRole, GlobalSettings};
use crate::engines::WorkspaceEngines;
use crate::ide_base::IdeBaseHandle;
use crate::optional::EngineManager;
use crate::provider_catalog;
use crate::runtime::RuntimeHandle;
use crate::session::SessionService;
use crate::session::manager::SessionManager;
use crate::session::model::TurnResult;
use crate::tools::subagent::{LaunchSpec, SpawnDeps, spawn_child_job};

/// A local endpoint that answers every request with `401 Unauthorized` and
/// counts the hits. A bound port fails in milliseconds and never retries (401 is
/// not a transient status), so a test can assert WHICH provider was called
/// without waiting out the connect-retry budget.
struct TestEndpoint {
    port: u16,
    hits: Arc<std::sync::atomic::AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl TestEndpoint {
    async fn start() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test endpoint");
        let port = listener.local_addr().expect("local addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        stream.read(&mut buf),
                    )
                    .await;
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                        )
                        .await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self { port, hits, task }
    }

    fn hits(&self) -> usize {
        self.hits.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for TestEndpoint {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Two providers on the given local ports; both answer 401 so the child fails
/// fast and the hit counters say which one it actually reached.
fn catalog(p1_port: u16, p2_port: u16) -> String {
    format!(
        r#"version = 1

[[providers]]
id = "p1"
name = "P1"
endpoint = "http://127.0.0.1:{p1_port}/v1"
endpoint_type = "responses"

[[providers]]
id = "p2"
name = "P2"
endpoint = "http://127.0.0.1:{p2_port}/v1"
endpoint_type = "responses"

[[models]]
id = "m1"
provider_id = "p1"
context_window = 32000
max_output = 1024

[[models]]
id = "m2"
provider_id = "p2"
context_window = 32000
max_output = 1024

[[models]]
id = "m3"
provider_id = "p2"
context_window = 32000
max_output = 1024
"#
    )
}

fn settings_with_explore_model(explore_model: &str) -> GlobalSettings {
    GlobalSettings {
        provider_credentials: HashMap::from([
            ("p1".into(), "sk-test".into()),
            ("p2".into(), "sk-test".into()),
        ]),
        agents: HashMap::from([
            (
                "default".into(),
                AgentProfile {
                    role: AgentRole::Primary,
                    model_ref: "p1/m1".into(),
                    allowed_subagents: vec!["explore".into()],
                    ..Default::default()
                },
            ),
            (
                "explore".into(),
                AgentProfile {
                    role: AgentRole::Subagent,
                    model_ref: explore_model.into(),
                    ..Default::default()
                },
            ),
        ]),
        ..Default::default()
    }
}

struct SpawnEnv {
    _dir: tempfile::TempDir,
    sessions: Arc<SessionManager>,
    service: Arc<SessionService>,
    parent: String,
    /// Held only to keep the settings writer alive for the env's lifetime.
    _writer: SettingsWriter,
    /// Parent-side runtime handle whose `resolved` is the snapshot a parent
    /// tool list would have been built against at construction time.
    runtime: RuntimeHandle,
}

/// Build a spawn environment whose global DB currently holds `explore_model`
/// as the explore agent's model_ref. The returned handle's `resolved` is a
/// snapshot of that state (what a parent tool list would have been built
/// against).
async fn spawn_env(explore_model: &str, catalog_toml: &str) -> SpawnEnv {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("litecode.db");

    let global = settings_with_explore_model(explore_model);
    let catalog = Arc::new(
        provider_catalog::ProviderCatalog::parse(
            catalog_toml,
            std::path::Path::new("provider-catalog.toml"),
        )
        .expect("test catalog"),
    );
    provider_catalog::pin(&db_path, catalog);
    {
        let conn = global_db::open(&db_path).unwrap();
        global_db::store::replace_all(&conn, &global).unwrap();
    }

    let workspace = WorkspaceState::new(dir.path());
    let catalog = provider_catalog::shared_for_db(&db_path).unwrap();
    let resolved = resolve(global, workspace.clone(), catalog);

    let turn_guard = Arc::new(TurnGuard::new());
    let sessions = Arc::new(SessionManager::new_for_test(
        Arc::clone(&turn_guard),
        dir.path().join("sessions.db").to_string_lossy().to_string(),
    ));
    let parent = sessions
        .open_session("/proj", "default", None)
        .await
        .expect("parent session");

    let writer = SettingsWriter::with_path(db_path.clone(), turn_guard);
    let revision = writer.revision_handle();

    let engines = WorkspaceEngines::new();
    let ide = IdeBaseHandle::open(
        workspace.workspace_root.as_path(),
        Arc::new(engines.clone()),
    )
    .expect("ide base");

    let runtime = RuntimeHandle::new(
        resolved,
        "default".into(),
        workspace,
        Arc::new(EngineManager::new()),
        Arc::new(engines),
        ide,
        Arc::clone(&revision),
        db_path,
    );
    runtime
        .subagent_hub
        .attach_service(Arc::new(SessionService::new(Arc::clone(&sessions))));

    let service = Arc::new(SessionService::new(Arc::clone(&sessions)));
    SpawnEnv {
        _dir: dir,
        sessions,
        service,
        parent,
        _writer: writer,
        runtime,
    }
}

fn make_deps(env: &SpawnEnv) -> SpawnDeps {
    SpawnDeps {
        runtime: env.runtime.clone(),
        depth: 0,
        service: Arc::clone(&env.service),
    }
}

async fn spawn_and_wait(env: &SpawnEnv, deps: SpawnDeps) -> (String, TurnResult) {
    let spec = LaunchSpec {
        agent_name: "explore".into(),
        responsibility: "research".into(),
        prompt: "report back".into(),
    };
    let (child, turn_id) = spawn_child_job(&deps, &env.parent, "call-contract", spec)
        .await
        .expect("spawn");
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(result) = env.sessions.data().turn_result_blocking(&child, &turn_id) {
                break result;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child turn must settle");
    (child, result)
}

/// First-class contract: the child's LLM traffic goes to the provider resolved
/// from the AGENT's model_ref — never inherited from the parent session's
/// provider. Locked as a regression test for the parent-provider clobber bug.
#[tokio::test]
async fn child_calls_agent_provider_endpoint_not_parent_provider() {
    // Parent runs p1/m1 on p1; explore is configured with p2/m2 on p2. Both
    // endpoints are live and record hits, so the assertion is about routing, not
    // about error text.
    let p1 = TestEndpoint::start().await;
    let p2 = TestEndpoint::start().await;
    let env = spawn_env("p2/m2", &catalog(p1.port, p2.port)).await;

    let deps = make_deps(&env);
    let (_child, result) = spawn_and_wait(&env, deps).await;
    assert!(
        result.reason != "completed",
        "a 401 endpoint must fail the turn; unexpected success: {}",
        result.output
    );
    assert!(
        p2.hits() >= 1,
        "child must call the agent's provider (p2), but p2 saw 0 requests: {}",
        result.output
    );
    assert_eq!(
        p1.hits(),
        0,
        "child must NOT call the parent's provider (p1); p1 saw {} requests: {}",
        p1.hits(),
        result.output
    );
}
