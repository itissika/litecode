//! Decentralized context delivery contract tests covering all three pain-point
//! guarantees: 不错 (accurate, no ghost/contradictory state), 不重复 (idempotent,
//! single sync per step), and 不漏 (live updates, post-compaction re-delivery,
//! fault-safe peek→commit→ack).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::SessionDataFixture;
use litecode::agent::{AgentDeps, run as run_agent_loop};
use litecode::config::TurnGuard;
use litecode::runtime::context_providers::default_state_providers;
use litecode::session::manager::SessionManager;
use litecode::session::memory::MemoryUpsertRequest;
use litecode::session::task_state::{TodoItem, TodoStatus};
use litecode::session::{
    ContextCommitEntry, ContextDelivery, ContextDisplay, ContextEventBody, ContextStateBody,
    ContextStateUpdate, EventType, FaultKind, MutationId, SessionData, SessionMutation,
    SessionService, WakePolicy, WorkspaceWriteLease,
};
use litecode::tools::subagent::SubagentHub;
use litecode::types::{
    FunctionToolCall, Item, Result, StopOrigin, ToolResultData, Transcript, user_text,
};

async fn commit_seam_once(sessions: &SessionManager, sid: &str) -> Result<Vec<u64>> {
    let (ack_id, entries) = sessions.peek_context_box(sid);
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let seqs = sessions.commit_context_batch(sid, entries).await?;
    sessions.ack_context_box(sid, &ack_id);
    Ok(seqs)
}

#[tokio::test(flavor = "current_thread")]
async fn no_wrong_subagent_events_are_distinct_and_bash_exit_has_no_running_piggyback() {
    let fixture = SessionDataFixture::new();
    let parent = fixture.create("/proj", "default", None);
    let sessions = Arc::new(fixture.manager());
    let service = Arc::new(SessionService::new(Arc::clone(&sessions)));

    // 1. Subagent stopped vs deleted events carry distinct semantics, wake policies, and display.
    let child_stopped = sessions
        .open_child_session("/proj", "reviewer", None, &parent, "call_stop")
        .await
        .unwrap();
    let child_deleted = sessions
        .open_child_session("/proj", "explore", None, &parent, "call_del")
        .await
        .unwrap();

    let hub = Arc::new(SubagentHub::new());
    hub.attach_service(Arc::clone(&service));

    hub.notify_child_stopped(&parent, &child_stopped, Some("turn-1"), StopOrigin::User);
    assert!(
        !service.has_waking_context(&parent),
        "stopped event must be NoWake"
    );

    hub.notify_child_deleted(&parent, &child_deleted, Some("explore"), StopOrigin::User);
    assert!(
        !service.has_waking_context(&parent),
        "deleted event must be NoWake"
    );

    let seqs = commit_seam_once(&sessions, &parent).await.unwrap();
    assert_eq!(seqs.len(), 2);

    let events = sessions.data().events_blocking(&parent).unwrap();
    let ctx_events: Vec<ContextEventBody> = events
        .iter()
        .filter(|e| matches!(e.event_type, EventType::ContextEvent))
        .map(|e| serde_json::from_value(e.data.clone()).unwrap())
        .collect();
    assert_eq!(ctx_events.len(), 2);

    let stopped = ctx_events
        .iter()
        .find(|e| e.event_id.contains(&child_stopped))
        .expect("stopped event");
    assert!(stopped.visible);
    assert!(stopped.text.contains("status: stopped"), "{}", stopped.text);
    assert!(stopped.text.contains("stopped by user"), "{}", stopped.text);
    let stopped_display = stopped.display.as_ref().expect("stopped display");
    assert!(
        stopped_display.summary.contains("stopped"),
        "{stopped_display:?}"
    );
    assert_eq!(
        stopped_display.target_session_id.as_deref(),
        Some(child_stopped.as_str())
    );

    let deleted = ctx_events
        .iter()
        .find(|e| e.event_id.contains(&child_deleted))
        .expect("deleted event");
    assert!(deleted.visible);
    assert!(deleted.text.contains("status: deleted"), "{}", deleted.text);
    assert!(deleted.text.contains("deleted by user"), "{}", deleted.text);
    let deleted_display = deleted.display.as_ref().expect("deleted display");
    assert!(
        deleted_display.summary.contains("deleted"),
        "{deleted_display:?}"
    );
    assert!(
        deleted_display.target_session_id.is_none(),
        "deleted child must not expose a clickable target_session_id"
    );


}

#[tokio::test(flavor = "current_thread")]
async fn no_wrong_same_seam_dedup_hidden_merge_and_no_ghost_state_after_compact_or_revert() {
    let fixture = SessionDataFixture::new();
    let sid = fixture.create("/proj", "default", None);
    let sessions = Arc::new(fixture.manager());

    sessions
        .insert_detail_rows(&sid, &[user_text("turn 1"), user_text("turn 2")])
        .await
        .unwrap();

    // Multiple hidden states (with same-key contradiction resolved to latest) + one visible event
    // in the same seam: hidden states merge into ONE ctx/state row; visible event stays separate.
    let seqs = sessions
        .commit_context_batch(
            &sid,
            vec![
                ContextCommitEntry::State(ContextStateUpdate {
                    key: "tasks".into(),
                    version: "v1".into(),
                    text: "Active tasks:\n- old".into(),
                    visible: false,
                    display: None,
                }),
                ContextCommitEntry::State(ContextStateUpdate {
                    key: "env".into(),
                    version: "e1".into(),
                    text: "Environment: cwd /proj".into(),
                    visible: false,
                    display: None,
                }),
                ContextCommitEntry::State(ContextStateUpdate {
                    key: "tasks".into(),
                    version: "v2".into(),
                    text: "Active tasks:\n- latest".into(),
                    visible: false,
                    display: None,
                }),
                ContextCommitEntry::Event(ContextEventBody {
                    source: "bash".into(),
                    event_id: "bash:exit:bg1".into(),
                    text: "Background bash bg1 exited with code 0.".into(),
                    visible: true,
                    display: Some(ContextDisplay {
                        summary: "background terminal exited · bg1 · exit code 0".into(),
                        target_session_id: None,
                    }),
                }),
            ],
        )
        .await
        .unwrap();

    assert_eq!(
        seqs.len(),
        2,
        "two hidden states merge into 1 row + 1 visible event row = 2 rows total"
    );

    let events = sessions.data().events_blocking(&sid).unwrap();
    let state_row = events
        .iter()
        .find(|e| e.seq == seqs[0])
        .expect("merged ctx/state row");
    assert!(matches!(state_row.event_type, EventType::ContextState));
    let state_body: ContextStateBody = serde_json::from_value(state_row.data.clone()).unwrap();
    assert!(!state_body.visible);
    assert_eq!(state_body.entries.len(), 2);
    assert!(state_body.text.contains("Environment: cwd /proj"));
    assert!(state_body.text.contains("- latest"));
    assert!(
        !state_body.text.contains("- old"),
        "contradictory stale state for same key must not appear: {}",
        state_body.text
    );

    // Active spine view tracks latest versions for both merged keys.
    let view = sessions.context_spine_view(&sid).await.unwrap();
    assert_eq!(view.state_version("env"), Some("e1"));
    assert_eq!(view.state_version("tasks"), Some("v2"));

    // Revert back to the second user anchor (seq 1): ctx/state at seqs[0] (> 1) is truncated
    // and disappears from ContextSpineView (no ghost state).
    sessions
        .entry_revert_to_user_anchor(&sid, 1)
        .await
        .unwrap();
    let after_revert = sessions.context_spine_view(&sid).await.unwrap();
    assert!(after_revert.state_version("env").is_none());
    assert!(after_revert.state_version("tasks").is_none());

    // Re-commit state, then compact past it: old state disappears from ContextSpineView.
    sessions
        .commit_context_batch(
            &sid,
            vec![ContextCommitEntry::State(ContextStateUpdate {
                key: "env".into(),
                version: "e1".into(),
                text: "Environment: cwd /proj".into(),
                visible: false,
                display: None,
            })],
        )
        .await
        .unwrap();
    sessions
        .insert_detail_rows(&sid, &[user_text("keep-me")])
        .await
        .unwrap();
    let rows = sessions.data().working_set_blocking(&sid).unwrap();
    let from = rows.first().and_then(|r| r.log_seq).unwrap();
    let keep_seq = rows.last().and_then(|r| r.log_seq).unwrap();
    sessions
        .mutate(SessionMutation::Compact {
            session_id: sid.clone(),
            operation_id: MutationId::new(),
            summary: "summary".into(),
            token_estimate: 5,
            kept_from: Some(keep_seq),
            at: None,
            expected_prior_checkpoint: None,
            expected_from: from,
            usage: None,
            provider_id: None,
        })
        .await
        .unwrap();
    let after_compact = sessions.context_spine_view(&sid).await.unwrap();
    assert!(
        after_compact.state_version("env").is_none(),
        "compacted state must vanish from ContextSpineView automatically"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn no_duplicate_state_and_event_idempotency_survives_compaction_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("sessions.db");
    let lease = WorkspaceWriteLease::acquire(dir.path()).unwrap();

    let sid = {
        let data = SessionData::open(&lease, &db).unwrap();
        let sessions = Arc::new(SessionManager::from_data(Arc::new(TurnGuard::new()), data));
        let sid = sessions
            .open_session("/proj", "default", None)
            .await
            .unwrap();
        sessions
            .insert_detail_rows(&sid, &[user_text("hello")])
            .await
            .unwrap();

        let state = ContextCommitEntry::State(ContextStateUpdate {
            key: "env".into(),
            version: "v1".into(),
            text: "Environment: cwd /proj".into(),
            visible: false,
            display: None,
        });
        let event = ContextCommitEntry::Event(ContextEventBody {
            source: "bash".into(),
            event_id: "bash:exit:bg_dup_1".into(),
            text: "Background bash bg_dup_1 exited with code 0.".into(),
            visible: true,
            display: None,
        });

        let first = sessions
            .commit_context_batch(&sid, vec![state.clone(), event.clone()])
            .await
            .unwrap();
        assert_eq!(first.len(), 2);

        // Immediate repeat: both state (same key+version) and event (same event_id) skip.
        let second = sessions
            .commit_context_batch(&sid, vec![state, event])
            .await
            .unwrap();
        assert!(second.is_empty(), "duplicate batch must skip completely");

        // Compact past the event, then close DB.
        sessions
            .insert_detail_rows(&sid, &[user_text("tail")])
            .await
            .unwrap();
        let rows = sessions.data().working_set_blocking(&sid).unwrap();
        let from = rows.first().and_then(|r| r.log_seq).unwrap();
        let keep_seq = rows.last().and_then(|r| r.log_seq).unwrap();
        sessions
            .mutate(SessionMutation::Compact {
                session_id: sid.clone(),
                operation_id: MutationId::new(),
                summary: "summary".into(),
                token_estimate: 5,
                kept_from: Some(keep_seq),
                at: None,
                expected_prior_checkpoint: None,
                expected_from: from,
                usage: None,
                provider_id: None,
            })
            .await
            .unwrap();
        sessions.data().shutdown();
        sid
    };

    // Reopen SQLite DB: event_id idempotency still blocks re-committing the compacted event,
    // while live state naturally re-delivers because compaction dropped the old state row.
    let data = SessionData::open(&lease, &db).unwrap();
    let sessions = Arc::new(SessionManager::from_data(Arc::new(TurnGuard::new()), data));
    let reopened = sessions
        .commit_context_batch(
            &sid,
            vec![
                ContextCommitEntry::State(ContextStateUpdate {
                    key: "env".into(),
                    version: "v1".into(),
                    text: "Environment: cwd /proj".into(),
                    visible: false,
                    display: None,
                }),
                ContextCommitEntry::Event(ContextEventBody {
                    source: "bash".into(),
                    event_id: "bash:exit:bg_dup_1".into(),
                    text: "Background bash bg_dup_1 exited with code 0.".into(),
                    visible: true,
                    display: None,
                }),
            ],
        )
        .await
        .unwrap();
    assert_eq!(
        reopened.len(),
        1,
        "live state re-delivers after compaction while event_id remains durably deduplicated"
    );
    let committed = sessions.data().events_blocking(&sid).unwrap();
    let row = committed.iter().find(|e| e.seq == reopened[0]).unwrap();
    assert!(matches!(row.event_type, EventType::ContextState));
}

#[tokio::test(flavor = "current_thread")]
async fn no_duplicate_single_seam_sync_even_when_step_compacts() {
    struct CountingDeps {
        order: Vec<&'static str>,
        sync_calls: Arc<AtomicUsize>,
    }

    impl AgentDeps for CountingDeps {
        async fn call_model(&mut self) -> Result<Vec<Item>> {
            self.order.push("call_model");
            Ok(vec![common::assistant_text_item("done", "msg_1")])
        }

        async fn execute_tools(
            &self,
            _tool_uses: &[FunctionToolCall],
            _transcript: &mut Transcript,
            _result_data: &mut Vec<ToolResultData>,
        ) -> Result<()> {
            Ok(())
        }

        async fn should_stop(&self, _output: &[Item]) -> Result<bool> {
            Ok(true)
        }

        async fn compact_if_needed(&self, _step: u64) -> Result<bool> {
            // Simulate a compaction occurring on this step.
            Ok(true)
        }

        async fn sync_request_seam(&mut self, _step: u64) -> Result<()> {
            self.order.push("sync_request_seam");
            self.sync_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn prepare_view(&mut self, _step: u64) -> Result<()> {
            self.order.push("prepare_view");
            Ok(())
        }

        fn is_cancelled(&self) -> bool {
            false
        }
        fn max_steps(&self) -> u32 {
            4
        }
        async fn persist_new(
            &self,
            _items: &[Item],
            _result_data: &[ToolResultData],
        ) -> Result<bool> {
            Ok(false)
        }
        fn begin_step(&mut self, _step: u64) {
            self.order.push("begin_step");
        }
    }

    let sync_calls = Arc::new(AtomicUsize::new(0));
    let mut deps = CountingDeps {
        order: Vec::new(),
        sync_calls: Arc::clone(&sync_calls),
    };
    let _outcome = run_agent_loop(&mut deps).await;
    assert_eq!(
        sync_calls.load(Ordering::SeqCst),
        1,
        "a compacting step must invoke sync_request_seam exactly once"
    );
    assert_eq!(
        deps.order,
        vec![
            "begin_step",
            "sync_request_seam",
            "prepare_view",
            "call_model",
        ]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn no_miss_live_state_changes_without_compaction_and_survives_commit_fault() {
    let fixture = SessionDataFixture::new();
    let sessions = Arc::new(fixture.manager());
    let sid = sessions
        .open_session(&fixture.dir.path().display().to_string(), "default", None)
        .await
        .unwrap();
    let service = Arc::new(SessionService::new(Arc::clone(&sessions)));

    sessions
        .insert_detail_rows(&sid, &[user_text("start")])
        .await
        .unwrap();

    let pool = Arc::new(litecode::mcp::McpConnectionPool::new());
    let defs = litecode::mcp::builtin_mcp_server_defs(
        fixture.dir.path(),
        &litecode::mcp::BuiltinMcpEndpoints::default(),
    );
    let (mind_key, mind_def) = defs
        .get("mind")
        .cloned()
        .expect("mind-mcp binary must be built for context_delivery_contract");
    pool.start(&mind_key, &mind_def, Some(fixture.dir.path().to_path_buf()))
        .await
        .expect("start mind-mcp");

    let todo_uri = format!("mind://sessions/{sid}/todo");
    let plan_uri = format!("mind://sessions/{sid}/plan");
    let mem_uri = format!("mind://sessions/{sid}/memory");
    for uri in [&todo_uri, &plan_uri, &mem_uri] {
        pool.subscribe_resource(&mind_key, uri)
            .await
            .expect("subscribe mind resource");
    }

    let providers = litecode::runtime::context_providers::default_state_providers_with_mcp(
        Arc::clone(&pool),
        mind_key.clone(),
        vec![todo_uri.clone(), plan_uri.clone(), mem_uri.clone()],
    );

    // Seed todo, plan, and memory via real `mind-mcp` tool calls scoped by `_meta.session_id`.
    let meta = Some(serde_json::json!({ "session_id": sid }));
    pool.call_running_tool_with_meta(
        &mind_key,
        "todo_write",
        serde_json::json!({
            "todos": [{
                "id": "t1",
                "content": "ship context box",
                "status": "in_progress"
            }]
        }),
        meta.clone(),
        15,
    )
    .await
    .expect("mind.todo_write");
    let plan_res = pool
        .call_running_tool_with_meta(
            &mind_key,
            "plan_create",
            serde_json::json!({
                "summary": "Rollout plan"
            }),
            meta.clone(),
            15,
        )
        .await
        .expect("mind.plan_create");
    let plan_path = plan_res["structuredContent"]["plan_path"]
        .as_str()
        .expect("plan_create must return plan_path")
        .to_string();
    pool.call_running_tool_with_meta(
        &mind_key,
        "memory_upsert",
        serde_json::json!({
            "entries": [{
                "text": "remember decoupled providers"
            }]
        }),
        meta.clone(),
        15,
    )
    .await
    .expect("mind.memory_upsert");

    // 1. Initial collect merges `env` + MCP mind resources into one hidden ctx/state row;
    //    subsequent collect with no change emits nothing.
    let view1 = sessions.context_spine_view(&sid).await.unwrap();
    assert!(!view1.has_checkpoint());
    for provider in &providers {
        if let Some(update) = provider.collect(&sid, fixture.dir.path(), &view1).await {
            service.deliver_context(
                &sid,
                ContextDelivery::State {
                    update,
                    wake: WakePolicy::NoWake,
                },
            );
        }
    }
    let seqs1 = commit_seam_once(&sessions, &sid).await.unwrap();
    assert_eq!(seqs1.len(), 1, "initial env + mind resources merge into one ctx/state row");
    let events1 = sessions.data().events_blocking(&sid).unwrap();
    let body1: ContextStateBody = serde_json::from_value(
        events1
            .iter()
            .find(|e| e.seq == seqs1[0])
            .unwrap()
            .data
            .clone(),
    )
    .unwrap();
    let keys1: Vec<&str> = body1.entries.iter().map(|e| e.key.as_str()).collect();
    let k_todo = format!("mcp:{mind_key}:{todo_uri}");
    let k_plan = format!("mcp:{mind_key}:{plan_uri}");
    let k_mem = format!("mcp:{mind_key}:{mem_uri}");
    assert_eq!(
        keys1,
        vec!["env", k_todo.as_str(), k_plan.as_str(), k_mem.as_str()],
    );
    assert!(body1.text.contains("ship context box"));
    assert!(body1.text.contains(&plan_path));
    assert!(body1.text.contains("remember decoupled providers"));

    // Changing cwd triggers a live uncompacted `env` update without re-emitting unchanged mind state.
    let alt_cwd = fixture.dir.path().join("subdir");
    let view2 = sessions.context_spine_view(&sid).await.unwrap();
    for provider in &providers {
        if let Some(update) = provider.collect(&sid, &alt_cwd, &view2).await {
            service.deliver_context(
                &sid,
                ContextDelivery::State {
                    update,
                    wake: WakePolicy::NoWake,
                },
            );
        }
    }
    let seqs2 = commit_seam_once(&sessions, &sid).await.unwrap();
    assert_eq!(
        seqs2.len(),
        1,
        "uncompacted env state change must sync without waiting for compaction"
    );

    // 2. After compaction (`has_checkpoint() == true`), `env` + subscribed MCP mind resources
    //    all restore independently and auto-merge into ONE hidden ctx/state row.
    sessions
        .insert_detail_rows(&sid, &[user_text("keep-after-compact")])
        .await
        .unwrap();
    let rows_before_compact = sessions.data().working_set_blocking(&sid).unwrap();
    let from = rows_before_compact.first().and_then(|r| r.log_seq).unwrap();
    let keep_seq = rows_before_compact.last().and_then(|r| r.log_seq).unwrap();
    sessions
        .mutate(SessionMutation::Compact {
            session_id: sid.clone(),
            operation_id: MutationId::new(),
            summary: "compacted summary".into(),
            token_estimate: 10,
            kept_from: Some(keep_seq),
            at: None,
            expected_prior_checkpoint: None,
            expected_from: from,
            usage: None,
            provider_id: None,
        })
        .await
        .unwrap();

    let view_post = sessions.context_spine_view(&sid).await.unwrap();
    assert!(view_post.has_checkpoint());
    for provider in &providers {
        if let Some(update) = provider.collect(&sid, fixture.dir.path(), &view_post).await {
            service.deliver_context(
                &sid,
                ContextDelivery::State {
                    update,
                    wake: WakePolicy::NoWake,
                },
            );
        }
    }
    let seqs_post = commit_seam_once(&sessions, &sid).await.unwrap();
    assert_eq!(
        seqs_post.len(),
        1,
        "post-compaction env + todo + plan + memory must merge into one hidden ctx/state row"
    );
    let events_post = sessions.data().events_blocking(&sid).unwrap();
    let body_post: ContextStateBody = serde_json::from_value(
        events_post
            .iter()
            .find(|e| e.seq == seqs_post[0])
            .unwrap()
            .data
            .clone(),
    )
    .unwrap();
    let keys_post: Vec<&str> = body_post.entries.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(
        keys_post,
        vec!["env", k_todo.as_str(), k_plan.as_str(), k_mem.as_str()],
    );
    assert!(body_post.text.contains("ship context box"));
    assert!(body_post.text.contains(&plan_path));
    assert!(body_post.text.contains("remember decoupled providers"));

    // Already-restored unchanged state must not echo again on the same checkpoint.
    let view_after_restore = sessions.context_spine_view(&sid).await.unwrap();
    for provider in &providers {
        if let Some(update) = provider
            .collect(&sid, fixture.dir.path(), &view_after_restore)
            .await
        {
            service.deliver_context(
                &sid,
                ContextDelivery::State {
                    update,
                    wake: WakePolicy::NoWake,
                },
            );
        }
    }
    assert!(
        commit_seam_once(&sessions, &sid).await.unwrap().is_empty(),
        "already-restored todo/plan/memory must not echo again on the same checkpoint"
    );
    pool.stop_all().await;

    // 3. Commit fault safety: stage an event, inject BeforeCommit failure -> ContextBox keeps it,
    //    then next seam commits it cleanly without losing the event.
    service.deliver_context(
        &sid,
        ContextDelivery::Event {
            body: ContextEventBody {
                source: "bash".into(),
                event_id: "bash:exit:fault_survive".into(),
                text: "Background bash fault_survive exited with code 0.".into(),
                visible: true,
                display: None,
            },
            replace_key: None,
            wake: WakePolicy::WakeIfWatched,
        },
    );

    sessions.data().hooks().inject(FaultKind::BeforeCommit);
    let err = commit_seam_once(&sessions, &sid).await;
    assert!(err.is_err(), "injected BeforeCommit fault must fail commit");
    assert!(
        service.has_waking_context(&sid),
        "failed commit must not drop staged ContextBox items"
    );

    // Retry on the next seam: commits cleanly and acks the box.
    let recovered = commit_seam_once(&sessions, &sid).await.unwrap();
    assert_eq!(recovered.len(), 1);
    assert!(
        !service.has_waking_context(&sid),
        "successful commit must ack ContextBox"
    );

    // 3. AfterCommit fault: SQLite already committed, ack skipped -> next retry hits durable
    //    event_id idempotency and writes zero duplicate rows while acking the box.
    service.deliver_context(
        &sid,
        ContextDelivery::Event {
            body: ContextEventBody {
                source: "bash".into(),
                event_id: "bash:exit:after_commit_fault".into(),
                text: "Background bash after_commit_fault exited with code 0.".into(),
                visible: true,
                display: None,
            },
            replace_key: None,
            wake: WakePolicy::WakeIfWatched,
        },
    );
    sessions.data().hooks().inject(FaultKind::AfterCommit);
    assert!(commit_seam_once(&sessions, &sid).await.is_err());
    assert!(service.has_waking_context(&sid));

    let retry = commit_seam_once(&sessions, &sid).await.unwrap();
    assert!(
        retry.is_empty(),
        "AfterCommit retry must deduplicate against durable event_id"
    );
    assert!(!service.has_waking_context(&sid));
}
