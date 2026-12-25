use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use crate::bot::BotEvent;
use crate::client_protocol::controller::{build_session_list, build_session_list_cold};
use crate::client_protocol::project;
use crate::client_protocol::protocol::{BotInfo, SessionFolder, SessionInfo};
use crate::runtime::observer::TurnPhase;
use crate::serve::daemon::{DaemonState, WorkspaceListEntry};
use crate::session::SessionService;
use crate::session::live::LifecycleEvent;
use crate::session::manager::SessionStatus;

/// Lightweight global roster entry for one registered workspace (mounted or cold).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceRoster {
    pub workspace_id: String,
    #[serde(default)]
    pub revision: u64,
    pub mounted: bool,
    pub sessions: Vec<SessionInfo>,
    pub folders: Vec<SessionFolder>,
    pub bots: Vec<BotInfo>,
}

/// Complete daemon-wide lightweight roster pushed on WS connect/reconnect.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DaemonRosterSnapshot {
    #[serde(default)]
    pub revision: u64,
    pub workspaces: Vec<WorkspaceListEntry>,
    pub rosters: Vec<WorkspaceRoster>,
}

/// In-memory read-side authority for all registered workspaces' sessions,
/// folders, and bots. Disk truth stays per-workspace (`sessions.db` + `bots.json`).
#[derive(Default)]
pub struct DaemonRoster {
    by_workspace: RwLock<HashMap<String, WorkspaceRoster>>,
    revision: AtomicU64,
}

impl DaemonRoster {
    pub fn new() -> Self {
        Self::default()
    }

    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn current_revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Eagerly populate every registered workspace (mounted live or cold read-only).
    pub async fn hydrate_all(&self, daemon: &DaemonState) -> anyhow::Result<()> {
        let d = daemon.clone();
        let entries = tokio::task::spawn_blocking(move || d.list_workspaces()).await??;
        let catalog = crate::provider_catalog::shared_for_db(&daemon.db_path).ok();
        let mut tasks = Vec::with_capacity(entries.len());
        for entry in entries {
            let daemon = daemon.clone();
            let catalog = catalog.clone();
            tasks.push(tokio::spawn(async move {
                load_workspace_roster(&daemon, &entry.workspace_id, Path::new(&entry.root), catalog.as_deref()).await
            }));
        }
        let mut next = HashMap::new();
        for task in tasks {
            match task.await {
                Ok(Ok(roster)) => {
                    next.insert(roster.workspace_id.clone(), roster);
                }
                Ok(Err(error)) => {
                    tracing::warn!(%error, "daemon roster hydrate failed for workspace");
                }
                Err(error) => {
                    tracing::warn!(%error, "daemon roster hydrate task failed");
                }
            }
        }
        let rev = self.next_revision();
        for roster in next.values_mut() {
            roster.revision = rev;
        }
        *self.by_workspace.write().unwrap_or_else(|e| e.into_inner()) = next;
        Ok(())
    }

    /// Return the full ordered daemon roster, lazily filling any workspace not yet cached.
    pub async fn snapshot(&self, daemon: &DaemonState) -> anyhow::Result<DaemonRosterSnapshot> {
        let d = daemon.clone();
        let workspaces = tokio::task::spawn_blocking(move || d.list_workspaces()).await??;
        let missing: Vec<(String, PathBuf)> = {
            let guard = self.by_workspace.read().unwrap_or_else(|e| e.into_inner());
            workspaces
                .iter()
                .filter(|entry| {
                    guard
                        .get(&entry.workspace_id)
                        .is_none_or(|cached| cached.mounted != entry.mounted)
                })
                .map(|entry| (entry.workspace_id.clone(), PathBuf::from(&entry.root)))
                .collect()
        };

        if !missing.is_empty() {
            let catalog = crate::provider_catalog::shared_for_db(&daemon.db_path).ok();
            let mut tasks = Vec::with_capacity(missing.len());
            for (workspace_id, root) in missing {
                let daemon = daemon.clone();
                let catalog = catalog.clone();
                tasks.push(tokio::spawn(async move {
                    load_workspace_roster(&daemon, &workspace_id, &root, catalog.as_deref()).await
                }));
            }
            let mut loaded = Vec::new();
            for task in tasks {
                match task.await {
                    Ok(Ok(roster)) => loaded.push(roster),
                    Ok(Err(error)) => {
                        tracing::warn!(%error, "daemon roster snapshot load failed for workspace");
                    }
                    Err(error) => {
                        tracing::warn!(%error, "daemon roster snapshot task failed");
                    }
                }
            }
            let rev = self.next_revision();
            let mut guard = self.by_workspace.write().unwrap_or_else(|e| e.into_inner());
            for mut roster in loaded {
                let keep_existing = guard
                    .get(&roster.workspace_id)
                    .is_some_and(|cur| cur.mounted == roster.mounted && cur.revision > 0);
                if !keep_existing {
                    roster.revision = rev;
                    guard.insert(roster.workspace_id.clone(), roster);
                }
            }
        }

        let live_ids: HashSet<&str> = workspaces
            .iter()
            .map(|entry| entry.workspace_id.as_str())
            .collect();
        let mut guard = self.by_workspace.write().unwrap_or_else(|e| e.into_inner());
        // Keep any workspace registered in this snapshot OR concurrently mounted during `.await`.
        guard.retain(|id, _| live_ids.contains(id.as_str()) || daemon.get_mounted(id).is_some());
        let revision = self.current_revision();

        let rosters = workspaces
            .iter()
            .map(|entry| {
                guard
                    .get(&entry.workspace_id)
                    .cloned()
                    .unwrap_or_else(|| WorkspaceRoster {
                        workspace_id: entry.workspace_id.clone(),
                        revision,
                        mounted: entry.mounted,
                        sessions: Vec::new(),
                        folders: Vec::new(),
                        bots: Vec::new(),
                    })
            })
            .collect();

        Ok(DaemonRosterSnapshot {
            revision,
            workspaces,
            rosters,
        })
    }

    /// Rebuild one mounted workspace's roster (sessions, folders, bots) from its live instance.
    pub async fn refresh_mounted(
        &self,
        daemon: &DaemonState,
        workspace_id: &str,
    ) -> anyhow::Result<Option<WorkspaceRoster>> {
        let Some(mounted) = daemon.get_mounted(workspace_id) else {
            return Ok(None);
        };
        let resolved = mounted
            .state
            .runtime
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .resolved
            .clone();
        let list = build_session_list(&mounted.state.service, &resolved).await?;
        let bots: Vec<BotInfo> = mounted
            .state
            .bots
            .list()
            .into_iter()
            .map(Into::into)
            .collect();
        // Re-verify the exact mounted instance is still live after `.await` so an
        // in-flight refresh can never resurrect an unmounted or removed workspace.
        let Some(current) = daemon.get_mounted(workspace_id) else {
            return Ok(None);
        };
        if !Arc::ptr_eq(&mounted, &current) {
            return Ok(None);
        }
        let revision = self.next_revision();
        let roster = WorkspaceRoster {
            workspace_id: workspace_id.to_string(),
            revision,
            mounted: true,
            sessions: list.sessions,
            folders: list.folders,
            bots,
        };
        self.by_workspace
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(workspace_id.to_string(), roster.clone());
        Ok(Some(roster))
    }

    /// Apply one live `LifecycleEvent` in-place. Returns `true` when the event
    /// reveals a newly-listed session that requires a single-workspace refresh.
    pub fn apply_lifecycle(
        &self,
        workspace_id: &str,
        service: &SessionService,
        event: &LifecycleEvent,
    ) -> bool {
        let mut guard = self.by_workspace.write().unwrap_or_else(|e| e.into_inner());
        let Some(roster) = guard.get_mut(workspace_id) else {
            return true;
        };
        match event {
            LifecycleEvent::SessionRemoved { session_id, .. } => {
                roster.sessions.retain(|s| s.id != *session_id);
                false
            }
            LifecycleEvent::SessionAdded {
                session_id,
                project,
                agent_id,
                parent_session_id,
                parent_call_id,
                responsibility,
                updated_at,
            } => {
                if !roster.sessions.iter().any(|s| s.id == *session_id) {
                    roster.sessions.push(SessionInfo {
                        id: session_id.clone(),
                        project: project.clone(),
                        updated_at: *updated_at,
                        preview: String::new(),
                        title: None,
                        folder_id: None,
                        trashed_at: None,
                        assistant_preview: String::new(),
                        running: false,
                        status: "idle".to_string(),
                        turn: None,
                        agent_id: agent_id.clone(),
                        bot: None,
                        model_id: None,
                        api_model_id: String::new(),
                        label: String::new(),
                        parent_session_id: parent_session_id.clone(),
                        parent_call_id: parent_call_id.clone(),
                        responsibility: responsibility.clone(),
                        last_turn_reason: String::new(),
                        last_turn_cancelled_by: None,
                        acp_preset: None,
                    });
                    sort_sessions(&mut roster.sessions);
                }
                false
            }
            LifecycleEvent::TurnStarted {
                session_id,
                progress,
            } => {
                let Some(row) = roster.sessions.iter_mut().find(|s| s.id == *session_id) else {
                    return true;
                };
                let status = service
                    .status(session_id)
                    .unwrap_or(SessionStatus::Running)
                    .as_str()
                    .to_string();
                row.running = status != "idle";
                row.status = status;
                row.turn = Some(project::turn_progress_to_snapshot(progress));
                row.last_turn_reason.clear();
                row.last_turn_cancelled_by = None;
                false
            }
            LifecycleEvent::TurnProgress {
                session_id,
                progress,
            } => {
                let Some(row) = roster.sessions.iter_mut().find(|s| s.id == *session_id) else {
                    return true;
                };
                row.running = true;
                row.status = if matches!(progress.phase, TurnPhase::Cancelling) {
                    "stopping".to_string()
                } else {
                    "running".to_string()
                };
                row.turn = Some(project::turn_progress_to_snapshot(progress));
                false
            }
            LifecycleEvent::TurnStep {
                session_id,
                progress,
                ..
            } => {
                let Some(row) = roster.sessions.iter_mut().find(|s| s.id == *session_id) else {
                    return false;
                };
                row.running = true;
                row.turn = Some(project::turn_progress_to_snapshot(progress));
                false
            }
            LifecycleEvent::TurnFinished {
                session_id,
                reason,
                cancelled_by,
                ..
            } => {
                let Some(row) = roster.sessions.iter_mut().find(|s| s.id == *session_id) else {
                    return false;
                };
                let status = service
                    .status(session_id)
                    .unwrap_or(SessionStatus::Idle)
                    .as_str()
                    .to_string();
                row.running = status != "idle";
                row.status = status;
                row.turn = None;
                if row.parent_session_id.is_some()
                    && let Some(reason_str) = reason
                {
                    row.last_turn_reason = reason_str.clone();
                    row.last_turn_cancelled_by = (reason_str == "cancelled")
                        .then(|| cancelled_by.map(|origin| origin.as_str().to_string()))
                        .flatten();
                }
                false
            }
            LifecycleEvent::SessionStatusChanged { session_id, status } => {
                if let Some(row) = roster.sessions.iter_mut().find(|s| s.id == *session_id) {
                    row.status = status.clone();
                    row.running = status != "idle";
                }
                false
            }
            LifecycleEvent::SessionPreviewUpdated {
                session_id,
                preview,
                assistant_preview,
                updated_at,
            } => {
                let Some(row) = roster.sessions.iter_mut().find(|s| s.id == *session_id) else {
                    return true;
                };
                if let Some(p) = preview {
                    row.preview = p.clone();
                }
                if let Some(ap) = assistant_preview {
                    row.assistant_preview = ap.clone();
                }
                row.updated_at = *updated_at;
                sort_sessions(&mut roster.sessions);
                false
            }
            LifecycleEvent::SessionModelChanged {
                session_id,
                model_id,
                api_model_id,
                label,
            } => {
                if let Some(row) = roster.sessions.iter_mut().find(|s| s.id == *session_id) {
                    row.model_id = model_id.clone();
                    row.api_model_id = api_model_id.clone();
                    row.label = label.clone();
                }
                false
            }
        }
    }

    /// Apply one `BotEvent` to the cached bot list. Returns `true` when
    /// session bot-owner metadata should also be refreshed.
    pub fn apply_bot_event(&self, workspace_id: &str, event: &BotEvent) -> bool {
        let mut guard = self.by_workspace.write().unwrap_or_else(|e| e.into_inner());
        let Some(roster) = guard.get_mut(workspace_id) else {
            return true;
        };
        match event {
            BotEvent::Created(bot) | BotEvent::Updated(bot) => {
                let info: BotInfo = bot.clone().into();
                roster.bots.retain(|item| item.id != info.id);
                roster.bots.push(info);
                sort_bots(&mut roster.bots);
                true
            }
            BotEvent::Removed { bot_id, .. } => {
                roster.bots.retain(|item| item.id != *bot_id);
                true
            }
        }
    }

    /// Mark an unmounted-but-registered workspace as cold without dropping its roster.
    pub fn mark_cold(&self, workspace_id: &str) -> Option<WorkspaceRoster> {
        let mut guard = self.by_workspace.write().unwrap_or_else(|e| e.into_inner());
        let roster = guard.get_mut(workspace_id)?;
        roster.mounted = false;
        for session in &mut roster.sessions {
            session.running = false;
            session.status = "idle".to_string();
            session.turn = None;
        }
        Some(roster.clone())
    }

    /// Drop a removed workspace from memory.
    pub fn remove_workspace(&self, workspace_id: &str) {
        self.by_workspace
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(workspace_id);
        self.next_revision();
    }
}

async fn load_workspace_roster(
    daemon: &DaemonState,
    workspace_id: &str,
    root: &Path,
    catalog: Option<&crate::provider_catalog::ProviderCatalog>,
) -> anyhow::Result<WorkspaceRoster> {
    if let Some(mounted) = daemon.get_mounted(workspace_id) {
        let resolved = mounted
            .state
            .runtime
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .resolved
            .clone();
        let list = build_session_list(&mounted.state.service, &resolved).await?;
        let bots: Vec<BotInfo> = mounted
            .state
            .bots
            .list()
            .into_iter()
            .map(Into::into)
            .collect();
        return Ok(WorkspaceRoster {
            workspace_id: workspace_id.to_string(),
            revision: 0,
            mounted: true,
            sessions: list.sessions,
            folders: list.folders,
            bots,
        });
    }
    let list = build_session_list_cold(root, catalog).await?;
    let bots_path = root.join(".litecode").join("bots.json");
    let bots: Vec<BotInfo> = tokio::task::spawn_blocking(move || {
        crate::bot::read_bots_readonly(&bots_path)
            .into_iter()
            .map(Into::into)
            .collect()
    })
    .await
    .unwrap_or_default();
    Ok(WorkspaceRoster {
        workspace_id: workspace_id.to_string(),
        revision: 0,
        mounted: false,
        sessions: list.sessions,
        folders: list.folders,
        bots,
    })
}

fn sort_sessions(sessions: &mut [SessionInfo]) {
    sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
}

fn sort_bots(bots: &mut [BotInfo]) {
    bots.sort_by(|left, right| {
        left.sort_order
            .cmp(&right.sort_order)
            .then_with(|| left.created_at.cmp(&right.created_at))
            .then_with(|| left.name.cmp(&right.name))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::{BotBody, BotPosition, BotRecord};
    use crate::session::TurnProgress;
    use crate::session::manager::SessionManager;
    use std::sync::Arc;

    fn sample_session(id: &str, updated_at: i64) -> SessionInfo {
        SessionInfo {
            id: id.to_string(),
            project: "/repo".to_string(),
            updated_at,
            preview: format!("preview-{id}"),
            title: None,
            folder_id: None,
            trashed_at: None,
            assistant_preview: String::new(),
            running: false,
            status: "idle".to_string(),
            turn: None,
            agent_id: "default".to_string(),
            bot: None,
            model_id: None,
            api_model_id: String::new(),
            label: String::new(),
            parent_session_id: None,
            parent_call_id: None,
            responsibility: String::new(),
            last_turn_reason: String::new(),
            last_turn_cancelled_by: None,
            acp_preset: None,
        }
    }

    fn sample_bot(id: &str, name: &str, sort_order: i64) -> BotRecord {
        BotRecord {
            id: id.to_string(),
            name: name.to_string(),
            description: String::new(),
            created_at: 100,
            session_id: format!("sess-{id}"),
            body: BotBody::default(),
            position: BotPosition::default(),
            sort_order,
        }
    }

    #[test]
    fn roster_lifecycle_bot_cold_and_remove_transitions() {
        let manager = Arc::new(SessionManager::ephemeral_registry());
        let service = SessionService::new(manager);
        let roster = DaemonRoster::new();
        roster
            .by_workspace
            .write()
            .unwrap()
            .insert(
                "ws-1".to_string(),
                WorkspaceRoster {
                    revision: 0,
                    workspace_id: "ws-1".to_string(),
                    mounted: true,
                    sessions: vec![sample_session("s-1", 10)],
                    folders: vec![SessionFolder {
                        id: "f-1".to_string(),
                        name: "Work".to_string(),
                        sort_order: 0,
                    }],
                    bots: Vec::new(),
                },
            );

        // Unknown workspace/session requests a refresh.
        assert!(roster.apply_lifecycle(
            "ws-missing",
            &service,
            &LifecycleEvent::SessionRemoved {
                session_id: "s-x".into(),
                parent_session_id: None,
            }
        ));
        assert!(roster.apply_lifecycle(
            "ws-1",
            &service,
            &LifecycleEvent::TurnStarted {
                session_id: "s-unknown".into(),
                progress: TurnProgress {
                    turn_id: "t-0".into(),
                    phase: TurnPhase::CallingLlm,
                    step: 1,
                    step_max: 10,
                    started_at_ms: 1,
                    awaiting_permission: false,
                },
            }
        ));

        // Add + update preview + turn lifecycle keep sessions sorted and in sync.
        assert!(!roster.apply_lifecycle(
            "ws-1",
            &service,
            &LifecycleEvent::SessionAdded {
                session_id: "s-2".into(),
                project: "/repo".into(),
                agent_id: "default".into(),
                parent_session_id: None,
                parent_call_id: None,
                responsibility: String::new(),
                updated_at: 20,
            }
        ));
        assert!(!roster.apply_lifecycle(
            "ws-1",
            &service,
            &LifecycleEvent::TurnStarted {
                session_id: "s-2".into(),
                progress: TurnProgress {
                    turn_id: "t-1".into(),
                    phase: TurnPhase::CallingLlm,
                    step: 1,
                    step_max: 8,
                    started_at_ms: 42,
                    awaiting_permission: false,
                },
            }
        ));
        assert!(!roster.apply_lifecycle(
            "ws-1",
            &service,
            &LifecycleEvent::SessionPreviewUpdated {
                session_id: "s-1".into(),
                preview: Some("newer".into()),
                assistant_preview: Some("reply".into()),
                updated_at: 30,
            }
        ));

        // Bot create/update/remove maintains sort_order.
        assert!(roster.apply_bot_event("ws-1", &BotEvent::Created(sample_bot("b-2", "Zeta", 2))));
        assert!(roster.apply_bot_event("ws-1", &BotEvent::Created(sample_bot("b-1", "Alpha", 1))));
        assert!(roster.apply_bot_event(
            "ws-1",
            &BotEvent::Removed {
                bot_id: "b-2".into(),
                session_id: Some("sess-b-2".into()),
            }
        ));

        // Mark cold resets active turn flags but keeps sessions, folders, and bots intact.
        let cold = roster.mark_cold("ws-1").expect("cold roster");
        assert!(!cold.mounted);
        assert_eq!(
            cold.sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["s-1", "s-2"]
        );
        assert_eq!(cold.sessions[0].preview, "newer");
        assert_eq!(cold.sessions[0].assistant_preview, "reply");
        assert!(!cold.sessions[1].running);
        assert_eq!(cold.sessions[1].status, "idle");
        assert!(cold.sessions[1].turn.is_none());
        assert_eq!(cold.folders.len(), 1);
        assert_eq!(
            cold.bots.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
            vec!["b-1"]
        );

        // Remove workspace drops it completely.
        roster.remove_workspace("ws-1");
        assert!(roster.mark_cold("ws-1").is_none());
    }
}
