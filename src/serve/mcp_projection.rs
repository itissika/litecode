//! Standard MCP resource projection into frontend WebSocket events,
//! session snapshots, and background job controls.
//!
//! - `mind://sessions/{sid}/{todo,plan,memory}` -> `TodoProgress` / `PlanChanged` / `MemoryUpdated`
//! - `coding://jobs` & `coding://jobs/{job_id}` -> `BashJobs` / `bash/tail` / `bash/kill` + `ContextBox` exit wake

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::Value;

use crate::mcp::{
    BUILTIN_CODING_POOL_PREFIX, BUILTIN_MIND_POOL_KEY, McpConnectionPool, McpServerNotification,
};
use crate::runtime::observer::InternalEvent;
use crate::session::SessionService;
use crate::session::context_box::{
    ContextDelivery, ContextDisplay, ContextEventBody, WakePolicy,
};
use crate::session::memory::MemoryEntry;
use crate::session::task_state::{TodoItem, TodoStatus};
use crate::terminal::{BashJobWire, BashJobsSnapshot};

#[derive(Debug, Default)]
pub struct MindSessionSnapshot {
    pub todos: Vec<TodoItem>,
    pub active_plan_path: Option<String>,
    pub memory: Vec<MemoryEntry>,
}

#[derive(Debug, Deserialize)]
struct MindFileState {
    #[serde(default)]
    todos: Vec<TodoItem>,
    #[serde(default)]
    active_plan: Option<MindFilePlan>,
    #[serde(default)]
    memory: MindFileMemory,
}

#[derive(Debug, Deserialize)]
struct MindFilePlan {
    relative_path: String,
    #[serde(default)]
    slug: String,
}

#[derive(Debug, Default, Deserialize)]
struct MindFileMemory {
    #[serde(default)]
    entries: Vec<MemoryEntry>,
}

#[derive(Debug, Clone, Deserialize)]
struct CodingJobJson {
    job_id: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    command: String,
    #[serde(default)]
    output_file: String,
    #[serde(default)]
    alive: bool,
    #[serde(default)]
    killed: bool,
    #[serde(default)]
    exit_code: Option<i32>,
    #[serde(default)]
    started_at_ms: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CodingJobTail {
    pub text: String,
    pub truncated_on_disk: bool,
    pub alive: bool,
    pub draining: bool,
    pub exit_code: Option<i32>,
}

/// Start the workspace-scoped background task that listens to MCP
/// `notifications/resources/updated` from `mind-mcp` and `coding-mcp`
/// and projects them into frontend WS events + idle auto-wake.
pub fn spawn_mcp_projection_bridge(
    mcp_pool: Arc<McpConnectionPool>,
    service: Arc<SessionService>,
) -> tokio::task::JoinHandle<()> {
    let mut rx = mcp_pool.subscribe_notifications();
    let seen_live_jobs: Arc<Mutex<HashMap<String, HashSet<String>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(McpServerNotification::ResourceUpdated { server_id, uri }) => {
                    if let Some((sid, kind)) = parse_mind_session_uri(&uri) {
                        project_mind_resource(&mcp_pool, &service, &server_id, &uri, sid, kind)
                            .await;
                    } else if uri == "coding://jobs" {
                        project_coding_jobs(&mcp_pool, &service, &server_id, &seen_live_jobs).await;
                    }
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

fn parse_mind_session_uri(uri: &str) -> Option<(&str, &str)> {
    let rest = uri.strip_prefix("mind://sessions/")?;
    let (sid, kind) = rest.split_once('/')?;
    if sid.is_empty() || sid == "*" || !matches!(kind, "todo" | "plan" | "memory") {
        return None;
    }
    Some((sid, kind))
}

async fn read_resource_json(pool: &McpConnectionPool, server_key: &str, uri: &str) -> Option<Value> {
    let contents = pool.read_resource(server_key, uri).await.ok()?;
    let text = contents.into_iter().find_map(|c| c.text)?;
    serde_json::from_str::<Value>(&text).ok()
}

async fn project_mind_resource(
    pool: &McpConnectionPool,
    service: &SessionService,
    server_key: &str,
    uri: &str,
    session_id: &str,
    kind: &str,
) {
    let Some(val) = read_resource_json(pool, server_key, uri).await else {
        return;
    };
    match kind {
        "todo" => {
            let items: Vec<TodoItem> = val
                .get("todos")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let pending = items
                .iter()
                .filter(|t| t.status == TodoStatus::Pending)
                .count();
            let in_progress = items
                .iter()
                .filter(|t| t.status == TodoStatus::InProgress)
                .count();
            let completed = items
                .iter()
                .filter(|t| t.status == TodoStatus::Completed)
                .count();
            let _ = service.publish_internal(
                session_id,
                InternalEvent::TodoProgress {
                    pending,
                    in_progress,
                    completed,
                    items,
                },
            );
        }
        "plan" => {
            let active_plan_path = val
                .get("active_plan")
                .and_then(|p| p.get("path"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let _ = service.publish_internal(
                session_id,
                InternalEvent::PlanChanged { active_plan_path },
            );
        }
        "memory" => {
            let entries: Vec<MemoryEntry> = val
                .get("entries")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let _ = service.publish_internal(session_id, InternalEvent::MemoryUpdated { entries });
        }
        _ => {}
    }
}

async fn project_coding_jobs(
    pool: &McpConnectionPool,
    service: &SessionService,
    server_key: &str,
    seen_live_jobs: &Arc<Mutex<HashMap<String, HashSet<String>>>>,
) {
    let Some(val) = read_resource_json(pool, server_key, "coding://jobs").await else {
        return;
    };
    let jobs: Vec<CodingJobJson> = val
        .get("jobs")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();

    let mut live_by_session: HashMap<String, Vec<BashJobWire>> = HashMap::new();
    let mut touched_sessions: HashSet<String> = HashSet::new();
    let mut current_live_ids: HashSet<String> = HashSet::new();

    for job in &jobs {
        let Some(sid) = job.session_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        touched_sessions.insert(sid.to_string());
        if job.alive {
            current_live_ids.insert(job.job_id.clone());
            live_by_session
                .entry(sid.to_string())
                .or_default()
                .push(job_to_wire(job));
        }
    }

    let newly_finished: Vec<CodingJobJson> = {
        let mut guard = seen_live_jobs.lock().unwrap_or_else(|e| e.into_inner());
        let prev = guard.entry(server_key.to_string()).or_default();
        let finished: Vec<CodingJobJson> = jobs
            .iter()
            .filter(|j| !j.alive && prev.contains(&j.job_id))
            .cloned()
            .collect();
        *prev = current_live_ids;
        finished
    };

    for sid in touched_sessions {
        let snapshot = BashJobsSnapshot {
            jobs: live_by_session.remove(&sid).unwrap_or_default(),
            waits: Vec::new(),
        };
        let _ = service.publish_internal(&sid, InternalEvent::BashJobs { snapshot });
    }

    for job in newly_finished {
        let Some(sid) = job.session_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let status_label = if job.killed {
            "stopped"
        } else {
            "exited"
        };
        let code_str = job
            .exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "null".into());
        let preview = truncate_preview(&job.command, 80);
        let text = format!(
            "source: coding.exec\njob_id: {}\nstatus: {status_label}\nexit_code: {code_str}\ncommand: {preview}\noutput_file: {}",
            job.job_id, job.output_file
        );
        let summary = format!("background job {status_label} · {preview} (exit {code_str})");
        service.deliver_context(
            sid,
            ContextDelivery::Event {
                body: ContextEventBody {
                    source: "coding".into(),
                    event_id: format!("coding:job_exit:{}", job.job_id),
                    text,
                    visible: true,
                    display: Some(ContextDisplay {
                        summary,
                        target_session_id: None,
                    }),
                },
                replace_key: None,
                wake: if job.killed {
                    WakePolicy::NoWake
                } else {
                    WakePolicy::WakeIfWatched
                },
            },
        );
    }
}

fn job_to_wire(job: &CodingJobJson) -> BashJobWire {
    BashJobWire {
        id: job.job_id.clone(),
        call_id: String::new(),
        command_preview: truncate_preview(&job.command, 120),
        output_file: job.output_file.clone(),
        stderr_file: None,
        started_at_ms: job.started_at_ms,
    }
}

fn truncate_preview(s: &str, max_chars: usize) -> String {
    let single: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        single
    } else {
        let mut out: String = single.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn sanitize_mind_session_key(session_id: &str) -> String {
    let trimmed = session_id.trim();
    if trimmed.is_empty() {
        return "default".into();
    }
    let clean: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(96)
        .collect();
    if clean.is_empty() {
        "default".into()
    } else {
        clean
    }
}

/// Read persisted mind-mcp state for a session on cold hydrate (before `mind-mcp`
/// is spawned) or synchronously inside `SessionController::snapshot`.
pub fn load_mind_session_snapshot_sync(
    workspace_root: &Path,
    session_id: &str,
) -> MindSessionSnapshot {
    let path = workspace_root
        .join(".litecode")
        .join("mind")
        .join(format!("{}.json", sanitize_mind_session_key(session_id)));
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return MindSessionSnapshot::default();
    };
    let Ok(parsed) = serde_json::from_str::<MindFileState>(&raw) else {
        return MindSessionSnapshot::default();
    };
    let active_plan_path = parsed.active_plan.and_then(|plan| {
        let candidate = if !plan.relative_path.is_empty() {
            plan.relative_path
        } else if !plan.slug.is_empty() {
            format!(".litecode/plan/{}.md", plan.slug)
        } else {
            return None;
        };
        workspace_root.join(&candidate).is_file().then_some(candidate)
    });
    MindSessionSnapshot {
        todos: parsed.todos,
        active_plan_path,
        memory: parsed.memory.entries,
    }
}

/// Async hydrate via standard MCP `resources/read` when `mind-mcp` is running,
/// falling back to the persisted mind file on cold open.
pub async fn read_mind_session_snapshot(
    workspace_root: &Path,
    pool: &McpConnectionPool,
    session_id: &str,
) -> MindSessionSnapshot {
    if pool.snapshot(BUILTIN_MIND_POOL_KEY).await.status != crate::mcp::McpRunState::Running {
        return load_mind_session_snapshot_sync(workspace_root, session_id);
    }
    let todo_uri = format!("mind://sessions/{session_id}/todo");
    let plan_uri = format!("mind://sessions/{session_id}/plan");
    let mem_uri = format!("mind://sessions/{session_id}/memory");

    let (todo_v, plan_v, mem_v) = tokio::join!(
        read_resource_json(pool, BUILTIN_MIND_POOL_KEY, &todo_uri),
        read_resource_json(pool, BUILTIN_MIND_POOL_KEY, &plan_uri),
        read_resource_json(pool, BUILTIN_MIND_POOL_KEY, &mem_uri),
    );
    let todos = todo_v
        .and_then(|v| v.get("todos").cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let active_plan_path = plan_v
        .and_then(|v| v.get("active_plan").cloned())
        .and_then(|p| p.get("path").and_then(Value::as_str).map(str::to_string));
    let memory = mem_v
        .and_then(|v| v.get("entries").cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    MindSessionSnapshot {
        todos,
        active_plan_path,
        memory,
    }
}

/// Aggregate live background jobs for one session from all running `coding-mcp` instances.
pub async fn read_coding_jobs_snapshot(
    pool: &McpConnectionPool,
    session_id: &str,
) -> BashJobsSnapshot {
    let keys = pool
        .running_keys_with_prefix(BUILTIN_CODING_POOL_PREFIX)
        .await;
    let mut jobs_wire = Vec::new();
    for key in keys {
        if let Some(val) = read_resource_json(pool, &key, "coding://jobs").await
            && let Some(jobs) = val
                .get("jobs")
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<CodingJobJson>>(v).ok())
        {
            for job in jobs {
                if job.alive && job.session_id.as_deref() == Some(session_id) {
                    jobs_wire.push(job_to_wire(&job));
                }
            }
        }
    }
    BashJobsSnapshot {
        jobs: jobs_wire,
        waits: Vec::new(),
    }
}

/// Read output tail for one background job via `coding://jobs/{job_id}`.
pub async fn read_coding_job_tail(
    pool: &McpConnectionPool,
    job_id: &str,
) -> Option<CodingJobTail> {
    let keys = pool
        .running_keys_with_prefix(BUILTIN_CODING_POOL_PREFIX)
        .await;
    let uri = format!("coding://jobs/{job_id}");
    for key in keys {
        if let Some(val) = read_resource_json(pool, &key, &uri).await
            && let Ok(tail) = serde_json::from_value::<CodingJobTail>(val)
        {
            return Some(tail);
        }
    }
    None
}

/// Stop a background job via standard MCP `tools/call("stop", { job_id })`.
pub async fn stop_coding_job(
    pool: &McpConnectionPool,
    job_id: &str,
) -> Option<(bool, Option<i32>)> {
    let keys = pool
        .running_keys_with_prefix(BUILTIN_CODING_POOL_PREFIX)
        .await;
    for key in keys {
        let uri = format!("coding://jobs/{job_id}");
        if read_resource_json(pool, &key, &uri).await.is_none() {
            continue;
        }
        let res = pool
            .call_running_tool(&key, "stop", serde_json::json!({ "job_id": job_id }), 15)
            .await
            .ok()?;
        let sc = res.get("structuredContent");
        let exit_code = sc
            .and_then(|s| s.get("exit_code"))
            .and_then(Value::as_i64)
            .map(|c| c as i32);
        return Some((false, exit_code));
    }
    None
}
