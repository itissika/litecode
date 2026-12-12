//! TerminalHub — process-scoped interactive PTY session registry for humans.
//!
//! Agent shell execution and background job lifecycle live in `coding-mcp`
//! (`coding://jobs` MCP resources + `coding.stop`).

mod error;
mod pty;
mod shell;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use uuid::Uuid;

pub use error::{TerminalError, TerminalResult};
pub use shell::{ShellSpec, default_shell, shell_command};

use shell::resolve_cwd;

/// Terminate a process and its entire process tree (used by managed local Apps).
pub(crate) fn kill_process_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        let _ = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
        let _ = unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// Wire projection of one background command job from `coding://jobs`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct BashJobWire {
    pub id: String,
    #[serde(default)]
    pub call_id: String,
    pub command_preview: String,
    pub output_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_file: Option<String>,
    pub started_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct BashWaitWire {
    pub call_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watching_id: Option<String>,
    pub started_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<i64>,
}

/// Session-scoped background job snapshot projected from `coding-mcp`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct BashJobsSnapshot {
    #[serde(default)]
    pub jobs: Vec<BashJobWire>,
    #[serde(default)]
    pub waits: Vec<BashWaitWire>,
}

/// UTF-8 lossy payload push (human WS) + exit notification.
#[derive(Debug, Clone)]
pub struct TerminalEvent {
    pub id: String,
    pub kind: TerminalEventKind,
}

#[derive(Debug, Clone)]
pub enum TerminalEventKind {
    Data(String),
    Exit { code: Option<u32> },
}

/// Server-generated identity for one WebSocket connection.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConnectionId(String);

impl ConnectionId {
    pub fn new() -> Self {
        Self(Uuid::new_v4().to_string())
    }
}

impl Default for ConnectionId {
    fn default() -> Self {
        Self::new()
    }
}

struct SessionEntry {
    owner: ConnectionId,
    session: Arc<pty::PtySession>,
    exit_sent: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
pub struct CreatedTerminal {
    pub id: String,
    pub shell: String,
}

#[derive(Debug, Clone)]
pub struct CreateOptions {
    pub cols: u16,
    pub rows: u16,
    pub cwd: Option<PathBuf>,
}

pub struct TerminalHub {
    sessions: Arc<Mutex<HashMap<String, SessionEntry>>>,
    connections: Arc<Mutex<HashMap<ConnectionId, mpsc::UnboundedSender<TerminalEvent>>>>,
}

impl Default for TerminalHub {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalHub {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            connections: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn attach_connection(&self, id: ConnectionId) -> mpsc::UnboundedReceiver<TerminalEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.connections
            .lock()
            .expect("connections lock")
            .insert(id, tx);
        rx
    }

    /// Terminate every interactive PTY on workspace unmount.
    pub fn shutdown_all(&self) {
        self.connections.lock().expect("connections lock").clear();
        let removed: Vec<SessionEntry> = {
            let mut sessions = self.sessions.lock().expect("sessions lock");
            sessions.drain().map(|(_, entry)| entry).collect()
        };
        for entry in removed {
            entry.exit_sent.store(true, Ordering::Release);
            let _ = entry.session.kill();
            let _ = entry.session.try_reap();
        }
    }

    /// Remove and terminate every interactive terminal owned by a disconnected WS.
    pub fn disconnect(&self, caller: &ConnectionId) {
        self.connections
            .lock()
            .expect("connections lock")
            .remove(caller);

        let removed = {
            let mut sessions = self.sessions.lock().expect("sessions lock");
            let ids = sessions
                .iter()
                .filter(|(_, entry)| &entry.owner == caller)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| sessions.remove(&id))
                .collect::<Vec<_>>()
        };
        for entry in removed {
            entry.exit_sent.store(true, Ordering::Release);
            let _ = entry.session.kill();
            entry.session.try_reap();
        }
    }

    fn next_id(prefix: &str) -> String {
        format!("{prefix}_{}", Uuid::new_v4())
    }

    fn start_reaper(
        &self,
        id: String,
        owner: ConnectionId,
        session: Arc<pty::PtySession>,
        exit_sent: Arc<AtomicBool>,
    ) {
        let sessions = Arc::clone(&self.sessions);
        let connections = Arc::clone(&self.connections);
        let _ = std::thread::Builder::new()
            .name(format!("pty-reap-{id}"))
            .spawn(move || {
                while session.is_alive() {
                    session.try_reap();
                    if session.is_alive() {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
                session.try_reap();
                let code = session.exit_code();
                if exit_sent.swap(true, Ordering::AcqRel) {
                    return;
                }
                {
                    let mut sessions = sessions.lock().expect("sessions lock");
                    let same_entry = sessions
                        .get(&id)
                        .is_some_and(|entry| Arc::ptr_eq(&entry.exit_sent, &exit_sent));
                    if same_entry {
                        sessions.remove(&id);
                    }
                }
                let tx = connections
                    .lock()
                    .expect("connections lock")
                    .get(&owner)
                    .cloned();
                if let Some(tx) = tx {
                    let _ = tx.send(TerminalEvent {
                        id,
                        kind: TerminalEventKind::Exit { code },
                    });
                }
            });
    }

    /// Interactive shell session owned by one WebSocket connection.
    pub fn create(
        &self,
        caller: &ConnectionId,
        opts: CreateOptions,
    ) -> TerminalResult<CreatedTerminal> {
        if !self
            .connections
            .lock()
            .expect("connections lock")
            .contains_key(caller)
        {
            return Err(TerminalError::Closed("connection".into()));
        }

        let id = Self::next_id("term");
        let Some(cwd) = opts.cwd.as_deref().filter(|cwd| !cwd.as_os_str().is_empty()) else {
            return Err(TerminalError::MissingWorkspaceRoot);
        };
        let cwd = resolve_cwd(cwd);
        let shell = shell::default_shell();
        let exit_sent = Arc::new(AtomicBool::new(false));

        let connections = Arc::clone(&self.connections);
        let id_data = id.clone();
        let owner_data = caller.clone();
        let exit_sent_data = Arc::clone(&exit_sent);
        let on_data: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |chunk: &str| {
            if exit_sent_data.load(Ordering::Acquire) {
                return;
            }
            let tx = connections
                .lock()
                .expect("connections lock")
                .get(&owner_data)
                .cloned();
            if let Some(tx) = tx {
                let _ = tx.send(TerminalEvent {
                    id: id_data.clone(),
                    kind: TerminalEventKind::Data(chunk.to_string()),
                });
            }
        });

        let sessions = Arc::clone(&self.sessions);
        let connections = Arc::clone(&self.connections);
        let id_exit = id.clone();
        let owner_exit = caller.clone();
        let exit_sent_cb = Arc::clone(&exit_sent);
        let on_exit: Arc<dyn Fn(Option<u32>) + Send + Sync> = Arc::new(move |code| {
            if exit_sent_cb.swap(true, Ordering::AcqRel) {
                return;
            }
            {
                let mut sessions = sessions.lock().expect("sessions lock");
                let same_entry = sessions
                    .get(&id_exit)
                    .is_some_and(|entry| Arc::ptr_eq(&entry.exit_sent, &exit_sent_cb));
                if same_entry {
                    sessions.remove(&id_exit);
                }
            }
            let tx = connections
                .lock()
                .expect("connections lock")
                .get(&owner_exit)
                .cloned();
            if let Some(tx) = tx {
                let _ = tx.send(TerminalEvent {
                    id: id_exit.clone(),
                    kind: TerminalEventKind::Exit { code },
                });
            }
        });
        let session = Arc::new(pty::PtySession::spawn_interactive(
            id.clone(),
            &shell,
            &cwd,
            opts.cols.max(1),
            opts.rows.max(1),
            Some(on_data),
            Some(on_exit),
        )?);
        self.sessions.lock().expect("sessions lock").insert(
            id.clone(),
            SessionEntry {
                owner: caller.clone(),
                session: Arc::clone(&session),
                exit_sent: Arc::clone(&exit_sent),
            },
        );
        if exit_sent.load(Ordering::Acquire) {
            let mut sessions = self.sessions.lock().expect("sessions lock");
            let same_entry = sessions
                .get(&id)
                .is_some_and(|entry| Arc::ptr_eq(&entry.exit_sent, &exit_sent));
            if same_entry {
                sessions.remove(&id);
            }
        }
        self.start_reaper(id.clone(), caller.clone(), session, exit_sent);
        Ok(CreatedTerminal {
            id,
            shell: shell::shell_label(&shell),
        })
    }

    fn owned_session(
        &self,
        caller: &ConnectionId,
        id: &str,
    ) -> TerminalResult<Arc<pty::PtySession>> {
        let sessions = self.sessions.lock().expect("sessions lock");
        sessions
            .get(id)
            .filter(|entry| &entry.owner == caller)
            .map(|entry| Arc::clone(&entry.session))
            .ok_or_else(|| TerminalError::SessionNotFound(id.to_string()))
    }

    pub fn write(&self, caller: &ConnectionId, id: &str, data: &[u8]) -> TerminalResult<()> {
        let session = self.owned_session(caller, id)?;
        session.write(data)
    }

    pub fn resize(
        &self,
        caller: &ConnectionId,
        id: &str,
        cols: u16,
        rows: u16,
    ) -> TerminalResult<()> {
        let session = self.owned_session(caller, id)?;
        session.resize(cols.max(1), rows.max(1))
    }

    pub fn has_session(&self, id: &str) -> bool {
        self.sessions
            .lock()
            .expect("sessions lock")
            .contains_key(id)
    }

    pub fn close(&self, caller: &ConnectionId, id: &str) -> TerminalResult<()> {
        let entry = {
            let mut sessions = self.sessions.lock().expect("sessions lock");
            let is_owner = sessions
                .get(id)
                .is_some_and(|entry| &entry.owner == caller);
            if !is_owner {
                return Err(TerminalError::SessionNotFound(id.to_string()));
            }
            sessions.remove(id).expect("terminal disappeared while locked")
        };
        let _ = entry.session.kill();
        entry.session.try_reap();
        let code = entry.session.exit_code();
        if !entry.exit_sent.swap(true, Ordering::AcqRel) {
            let tx = self
                .connections
                .lock()
                .expect("connections lock")
                .get(caller)
                .cloned();
            if let Some(tx) = tx {
                let _ = tx.send(TerminalEvent {
                    id: id.to_string(),
                    kind: TerminalEventKind::Exit { code },
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts_for_test() -> CreateOptions {
        CreateOptions {
            cols: 80,
            rows: 24,
            cwd: Some(std::env::temp_dir()),
        }
    }

    #[test]
    fn independent_hubs_isolate_sessions_and_events() {
        let hub_a = TerminalHub::new();
        let hub_b = TerminalHub::new();
        let conn_a = ConnectionId::new();
        let conn_b = ConnectionId::new();
        let _rx_a = hub_a.attach_connection(conn_a.clone());
        let _rx_b = hub_b.attach_connection(conn_b.clone());

        let created = hub_a.create(&conn_a, opts_for_test()).expect("spawn");
        assert!(hub_b.write(&conn_b, &created.id, b"hi").is_err());
        hub_a.close(&conn_a, &created.id).expect("close");
    }

    #[test]
    fn create_without_a_cwd_is_rejected() {
        let hub = TerminalHub::new();
        let conn = ConnectionId::new();
        let _rx = hub.attach_connection(conn.clone());
        let err = hub
            .create(&conn, CreateOptions { cols: 80, rows: 24, cwd: None })
            .unwrap_err();
        assert!(matches!(err, TerminalError::MissingWorkspaceRoot));
    }

    #[test]
    fn ids_are_unguessable_uuid_and_distinct() {
        let a = TerminalHub::next_id("term");
        let b = TerminalHub::next_id("term");
        assert_ne!(a, b);
        assert!(a.starts_with("term_"));
    }
}
