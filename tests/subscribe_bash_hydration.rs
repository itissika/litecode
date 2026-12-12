//! `session/subscribe` must hydrate the pushed snapshot with live MCP
//! `coding://jobs` state so (re)subscribe is a full sync point and transient
//! jobs cannot leak as permanently "running" after a missed edge.

mod common;

use std::sync::Arc;

use common::SessionDataFixture;
use litecode::client_protocol::controller::SessionController;
use litecode::config::global_db;
use litecode::config::{ConfigManager, SettingsWriter, TurnGuard, WorkspaceState};
use litecode::engines::WorkspaceEngines;
use litecode::mcp::{BuiltinMcpEndpoints, builtin_mcp_server_defs};
use litecode::optional::EngineManager;
use litecode::runtime::RuntimeHandle;
use litecode::serve::mcp_projection::{read_coding_job_tail, stop_coding_job};
use litecode::session::manager::SessionManager;
use serde_json::json;

fn controller(
    sessions: Arc<SessionManager>,
    workspace_root: &std::path::Path,
) -> SessionController {
    let db = workspace_root.join("global-litecode.db");
    let mut baseline = common::test_resolved("default", &[]).global().clone();
    common::insert_test_llm_registry(&mut baseline, "test-key");
    common::seed_test_catalog(&db, "http://127.0.0.1:9", 128_000);
    global_db::import_into(&db, &baseline).expect("seed global db");

    let guard = Arc::new(TurnGuard::new());
    let engine_manager = Arc::new(EngineManager::new());
    let mut writer = SettingsWriter::with_path(&db, guard);
    writer.set_engine_manager(Arc::clone(&engine_manager));
    let revision = writer.revision_handle();
    let settings = writer.load_settings().expect("load");
    let workspace = WorkspaceState::new(workspace_root);
    let resolved = ConfigManager::resolve(settings, workspace.clone(), common::catalog_for_db(&db));
    let workspace_engines = Arc::new(WorkspaceEngines::new());
    let ide = litecode::ide_base::IdeBaseHandle::open(
        workspace.workspace_root.clone(),
        Arc::clone(&workspace_engines),
    )
    .expect("ide");
    let runtime = RuntimeHandle::new(
        resolved,
        "default".into(),
        workspace,
        engine_manager,
        workspace_engines,
        ide,
        revision,
        &db,
    );
    SessionController::with_turn_guard(runtime, None, sessions).expect("controller")
}

fn snapshot_frame(frames: &[serde_json::Value], sid: &str) -> serde_json::Value {
    frames
        .iter()
        .find(|f| f["method"] == "session/snapshot" && f["params"]["session_id"] == sid)
        .cloned()
        .unwrap_or_else(|| panic!("no session/snapshot frame for {sid}: {frames:?}"))
}

#[tokio::test]
async fn subscribe_hydrates_bash_jobs_and_clears_after_kill() {
    let fixture = SessionDataFixture::new();
    let sid = fixture.create("/proj", "default", None);
    let sessions = Arc::new(fixture.manager());
    let root = fixture.dir.path();
    let mut ctrl = controller(Arc::clone(&sessions), root);

    let defs = builtin_mcp_server_defs(root, &BuiltinMcpEndpoints::default());
    let Some((pool_key, def)) = defs.get("coding").cloned() else {
        eprintln!("skipping subscribe_bash_hydration: coding-mcp binary not built yet");
        return;
    };

    ctrl.runtime
        .mcp_pool
        .start(&pool_key, &def, Some(root.to_path_buf()))
        .await
        .expect("start coding-mcp");
    let exec_res = ctrl
        .runtime
        .mcp_pool
        .call_running_tool_with_meta(
            &pool_key,
            "exec",
            json!({
                "cmd": "echo LITECODE_HYDRATE && sleep 30",
                "background": true
            }),
            Some(json!({ "session_id": sid })),
            15,
        )
        .await
        .expect("spawn background job via coding-mcp");
    let job_id = exec_res["structuredContent"]["job_id"]
        .as_str()
        .unwrap_or_else(|| panic!("expected job_id in structuredContent: {exec_res}"))
        .to_string();

    // 1. (Re)subscribe must carry the live bash job hydrated from `coding://jobs`.
    ctrl.subscribe_checked(&sid).await.unwrap();
    let out = ctrl.take_outgoing_for(&sid);
    let snap = snapshot_frame(&out, &sid);
    assert_eq!(snap["params"]["session_id"], sid);
    let jobs = snap["params"]["bash"]["jobs"]
        .as_array()
        .unwrap_or_else(|| panic!("bash.jobs should be an array: {snap:?}"));
    assert!(
        jobs.iter().any(|j| j["id"] == job_id),
        "hydrated bash.jobs must contain the spawned job {job_id}: {jobs:?}"
    );
    assert!(
        snap["params"].get("meta").is_none(),
        "snapshot must not duplicate meta envelope on the wire: {snap:?}"
    );
    let meta = sessions
        .data()
        .meta_blocking(&sid)
        .expect("read session meta");
    assert_eq!(
        meta.subagent_depth, 0,
        "a root session must hydrate with zero subagent depth"
    );

    // Output tail is readable via `coding://jobs/{job_id}`.
    let tail = read_coding_job_tail(&ctrl.runtime.mcp_pool, &job_id)
        .await
        .expect("job tail must be readable");
    assert!(tail.alive, "background job must still be alive: {tail:?}");

    // 2. After stopping via MCP `coding.stop`, a fresh (re)subscribe must not report it.
    let stopped = stop_coding_job(&ctrl.runtime.mcp_pool, &job_id)
        .await
        .expect("stop_coding_job must locate and stop the job");
    assert!(!stopped.0, "job must no longer be alive after stop");

    ctrl.unsubscribe(&sid);
    ctrl.subscribe_checked(&sid).await.unwrap();
    let out = ctrl.take_outgoing_for(&sid);
    let snap = snapshot_frame(&out, &sid);
    let jobs = snap["params"]["bash"]["jobs"]
        .as_array()
        .unwrap_or_else(|| panic!("bash.jobs should be an array: {snap:?}"));
    assert!(
        !jobs.iter().any(|j| j["id"] == job_id),
        "stopped job must not be hydrated again: {jobs:?}"
    );

    ctrl.runtime.mcp_pool.stop_all().await;
}
